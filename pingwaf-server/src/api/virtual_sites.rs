//! Virtual sites, their routes, per-virtual-site certificates and the matching
//! simulator (contract §4.2).
//!
//! A virtual site belongs to one port site (`sites`). It owns the request
//! match spec (host/header/query/cookie/method/IP), a default origin pool and
//! its route table. Virtual sites are listed in `pingwaf_vhost::sort_vsites`
//! order — the same order the data plane uses to pick a location — so the
//! console and the simulator show exactly what the edge will do.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait,
    QueryFilter, QueryOrder, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::common::{
    load_site_read, load_site_write, non_empty, normalise_domain, parse_uuid,
    require_write, AppJson,
};
use crate::api::error::ApiError;
use crate::api::sites::{
    apply_cert_action, enrich_ssl_response, ensure_pool_belongs_to_site,
    ensure_pool_can_serve, ensure_route_ip_group, normalise_static_site,
    normalised_exact_hosts, replacement_material, require_cert_source,
    touch_site, validate_route, SslResponse, TlsPosture, TlsPostureRequest,
    UpsertSslRequest,
};
use crate::api::state::AppState;
use crate::auth::AuthUser;
use crate::grpc::notify_config_changed;
use crate::models::{
    acme_challenge, ip_groups, pq_mode, site_routes, site_ssl,
    site_upstream_pools, site_upstreams, tls_version, virtual_sites,
};
use crate::site_cert::{self, CertAction, StoredCert};
use pingwaf_vhost::{
    match_vsite, normalize_host, normalize_path, sort_vsites,
    validate_match_spec, Condition, HostPattern, RequestFacts, SpecError,
    VirtualSiteMatchSpec, VirtualSiteSpec,
};

const VHOST_VALIDATION_CODE: &str = "vhost.validation_failed";
const VHOST_HOST_CONFLICT_CODE: &str = "vhost.host_conflict";
const VHOST_DEFAULT_CONFLICT_CODE: &str = "vhost.default_conflict";
const VHOST_NAME_CONFLICT_CODE: &str = "vhost.name_conflict";

/// Routes contributed to `/api/v1` (merged next to `sites::routes`).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sites/{site_id}/virtual-sites", get(list).post(create))
        .route("/sites/{site_id}/virtual-sites/reorder", put(reorder))
        .route(
            "/sites/{site_id}/virtual-sites/{vs_id}",
            get(show).put(update).delete(remove),
        )
        .route("/sites/{site_id}/virtual-sites/{vs_id}/clone", post(clone))
        .route(
            "/sites/{site_id}/virtual-sites/{vs_id}/routes",
            get(list_routes).post(create_route),
        )
        .route(
            "/sites/{site_id}/virtual-sites/{vs_id}/routes/{route_id}",
            put(update_route).delete(delete_route),
        )
        .route(
            "/sites/{site_id}/virtual-sites/{vs_id}/ssl",
            get(show_ssl).put(upsert_ssl).delete(delete_ssl),
        )
        .route("/sites/{site_id}/route-simulate", post(simulate))
}

fn default_true() -> bool {
    true
}

fn default_priority() -> i32 {
    100
}

/// Public representation of a virtual site.
#[derive(Debug, Clone, Serialize)]
pub struct VirtualSiteResponse {
    pub id: Uuid,
    pub site_id: Uuid,
    pub name: String,
    pub remark: Option<String>,
    pub enabled: bool,
    pub priority: i32,
    pub is_default: bool,
    pub hosts: Value,
    pub match_headers: Value,
    pub match_query: Value,
    pub match_cookies: Value,
    pub match_methods: Vec<String>,
    pub match_ip_ranges: Vec<String>,
    pub default_pool_id: Option<Uuid>,
    pub static_site: Value,
    pub settings: Value,
    pub route_count: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<virtual_sites::Model> for VirtualSiteResponse {
    fn from(model: virtual_sites::Model) -> Self {
        Self {
            id: model.id,
            site_id: model.site_id,
            name: model.name,
            remark: model.remark,
            enabled: model.enabled,
            priority: model.priority,
            is_default: model.is_default,
            hosts: model.hosts,
            match_headers: model.match_headers,
            match_query: model.match_query,
            match_cookies: model.match_cookies,
            match_methods: model.match_methods,
            match_ip_ranges: model.match_ip_ranges,
            default_pool_id: model.default_pool_id,
            static_site: model.static_site,
            settings: model.settings,
            route_count: 0,
            created_at: model.created_at,
            updated_at: model.updated_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct VirtualSiteList {
    items: Vec<VirtualSiteResponse>,
}

/// Converts a list of `SpecError`s into the contract's 422 envelope.
fn validation_failed(errors: Vec<SpecError>) -> ApiError {
    ApiError::Unprocessable("virtual site validation failed".to_string())
        .with_code(VHOST_VALIDATION_CODE)
        .with_details(json!({ "errors": errors }))
}

fn spec_error(
    field: &str,
    code: &str,
    message: impl Into<String>,
) -> SpecError {
    SpecError {
        field: field.to_string(),
        code: code.to_string(),
        message: message.into(),
    }
}

/// Parses the hosts JSON array into typed patterns, collecting per-entry
/// errors instead of failing the request with a bare 400.
fn parse_hosts(
    values: &[Value],
    errors: &mut Vec<SpecError>,
) -> Vec<HostPattern> {
    let mut out = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        match serde_json::from_value::<HostPattern>(value.clone()) {
            Ok(pattern) => out.push(pattern),
            Err(err) => errors.push(spec_error(
                &format!("hosts[{index}]"),
                "host.invalid",
                format!("invalid host pattern: {err}"),
            )),
        }
    }
    out
}

fn parse_conditions(
    values: &[Value],
    prefix: &str,
    errors: &mut Vec<SpecError>,
) -> Vec<Condition> {
    let mut out = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        match serde_json::from_value::<Condition>(value.clone()) {
            Ok(condition) => out.push(condition),
            Err(err) => errors.push(spec_error(
                &format!("{prefix}[{index}]"),
                "condition.invalid",
                format!("invalid condition: {err}"),
            )),
        }
    }
    out
}

/// Builds the typed match spec from request JSON arrays.
fn build_spec(
    hosts: &[Value],
    headers: &[Value],
    query: &[Value],
    cookies: &[Value],
    methods: &[String],
    ip_ranges: &[String],
) -> Result<VirtualSiteMatchSpec, Vec<SpecError>> {
    let mut errors = Vec::new();
    let spec = VirtualSiteMatchSpec {
        hosts: parse_hosts(hosts, &mut errors),
        match_headers: parse_conditions(headers, "match_headers", &mut errors),
        match_query: parse_conditions(query, "match_query", &mut errors),
        match_cookies: parse_conditions(cookies, "match_cookies", &mut errors),
        match_methods: methods.to_vec(),
        match_ip_ranges: ip_ranges.to_vec(),
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(spec)
}

/// Best-effort spec of a stored row (invalid rows sort as empty specs; they
/// cannot be created through the API, so this only keeps a list readable if a
/// row was edited in the database).
fn stored_spec(row: &virtual_sites::Model) -> VirtualSiteMatchSpec {
    let hosts = row
        .hosts
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    serde_json::from_value::<HostPattern>(item.clone()).ok()
                })
                .collect()
        })
        .unwrap_or_default();
    let condition = |value: &Value| -> Vec<Condition> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        serde_json::from_value::<Condition>(item.clone()).ok()
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    VirtualSiteMatchSpec {
        hosts,
        match_headers: condition(&row.match_headers),
        match_query: condition(&row.match_query),
        match_cookies: condition(&row.match_cookies),
        match_methods: row.match_methods.clone(),
        match_ip_ranges: row.match_ip_ranges.clone(),
    }
}

pub(crate) fn spec_of(row: &virtual_sites::Model) -> VirtualSiteSpec {
    VirtualSiteSpec {
        id: row.id.to_string(),
        name: row.name.clone(),
        enabled: row.enabled,
        priority: row.priority,
        is_default: row.is_default,
        spec: stored_spec(row),
    }
}

/// Route counts per virtual site.
pub(crate) async fn route_counts<C: ConnectionTrait>(
    db: &C,
    vsite_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, u64>, DbErr> {
    use sea_orm::{EntityTrait as _, QuerySelect};
    if vsite_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows = site_routes::Entity::find()
        .select_only()
        .column(site_routes::Column::VirtualSiteId)
        .column_as(site_routes::Column::Id.count(), "count")
        .filter(site_routes::Column::VirtualSiteId.is_in(vsite_ids.to_vec()))
        .group_by(site_routes::Column::VirtualSiteId)
        .into_tuple::<(Uuid, i64)>()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, count)| (id, count.max(0) as u64))
        .collect())
}

/// Loads every virtual site of a port site in `sort_vsites` order.
async fn ordered_vsites<C: ConnectionTrait>(
    db: &C,
    site_id: Uuid,
) -> Result<Vec<virtual_sites::Model>, DbErr> {
    let rows = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(site_id))
        .all(db)
        .await?;
    let mut specs: Vec<VirtualSiteSpec> = rows.iter().map(spec_of).collect();
    sort_vsites(&mut specs);
    let by_id: std::collections::HashMap<Uuid, virtual_sites::Model> =
        rows.into_iter().map(|row| (row.id, row)).collect();
    let mut ordered = Vec::with_capacity(specs.len());
    for spec in specs {
        if let Ok(id) = Uuid::parse_str(&spec.id) {
            if let Some(row) = by_id.get(&id) {
                ordered.push(row.clone());
            }
        }
    }
    Ok(ordered)
}

/// Loads every virtual site of the given sites in `sort_vsites` order,
/// grouped by site id (batched for the site tree endpoint).
pub(crate) async fn ordered_vsites_by_site<C: ConnectionTrait>(
    db: &C,
    site_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Vec<virtual_sites::Model>>, DbErr> {
    let mut out: std::collections::HashMap<Uuid, Vec<virtual_sites::Model>> =
        std::collections::HashMap::new();
    if site_ids.is_empty() {
        return Ok(out);
    }
    let rows = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.is_in(site_ids.to_vec()))
        .all(db)
        .await?;
    let mut grouped: std::collections::HashMap<
        Uuid,
        Vec<virtual_sites::Model>,
    > = std::collections::HashMap::new();
    for row in rows {
        grouped.entry(row.site_id).or_default().push(row);
    }
    for (site_id, rows) in grouped {
        let mut specs: Vec<VirtualSiteSpec> =
            rows.iter().map(spec_of).collect();
        sort_vsites(&mut specs);
        let by_id: std::collections::HashMap<Uuid, virtual_sites::Model> =
            rows.into_iter().map(|row| (row.id, row)).collect();
        let mut ordered = Vec::with_capacity(specs.len());
        for spec in specs {
            if let Ok(id) = Uuid::parse_str(&spec.id) {
                if let Some(row) = by_id.get(&id) {
                    ordered.push(row.clone());
                }
            }
        }
        out.insert(site_id, ordered);
    }
    Ok(out)
}

async fn ensure_vsite<C: ConnectionTrait>(
    db: &C,
    site_id: Uuid,
    vsite_id: Uuid,
) -> Result<virtual_sites::Model, ApiError> {
    virtual_sites::Entity::find_by_id(vsite_id)
        .filter(virtual_sites::Column::SiteId.eq(site_id))
        .one(db)
        .await?
        .ok_or_else(|| {
            ApiError::NotFound(format!("virtual site {vsite_id} not found"))
        })
}

/// Rejects a duplicate virtual-site name inside one port site.
async fn ensure_name_available<C: ConnectionTrait>(
    db: &C,
    site_id: Uuid,
    name: &str,
    exclude: Option<Uuid>,
) -> Result<(), ApiError> {
    let mut query = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(site_id))
        .filter(virtual_sites::Column::Name.eq(name));
    if let Some(id) = exclude {
        query = query.filter(virtual_sites::Column::Id.ne(id));
    }
    if let Some(existing) = query.one(db).await? {
        return Err(ApiError::Conflict(format!(
            "virtual site '{}' already exists on this port site",
            existing.name
        ))
        .with_code(VHOST_NAME_CONFLICT_CODE)
        .with_details(json!({ "conflict_virtual_site_id": existing.id })));
    }
    Ok(())
}

/// Rejects a second default virtual site inside one port site.
async fn ensure_default_available<C: ConnectionTrait>(
    db: &C,
    site_id: Uuid,
    exclude: Option<Uuid>,
) -> Result<(), ApiError> {
    let mut query = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(site_id))
        .filter(virtual_sites::Column::IsDefault.eq(true));
    if let Some(id) = exclude {
        query = query.filter(virtual_sites::Column::Id.ne(id));
    }
    if let Some(existing) = query.one(db).await? {
        return Err(ApiError::Conflict(format!(
            "virtual site '{}' is already the default for this port site",
            existing.name
        ))
        .with_code(VHOST_DEFAULT_CONFLICT_CODE)
        .with_details(json!({
            "conflict_virtual_site_id": existing.id,
            "conflict_virtual_site_name": existing.name,
        })));
    }
    Ok(())
}

/// Rejects an exact host another virtual site of the same port site serves.
async fn ensure_hosts_available<C: ConnectionTrait>(
    db: &C,
    site_id: Uuid,
    spec: &VirtualSiteMatchSpec,
    exclude: Option<Uuid>,
) -> Result<(), ApiError> {
    let exact_hosts: Vec<String> = spec
        .hosts
        .iter()
        .filter_map(|pattern| match pattern {
            HostPattern::Exact(value) => normalize_host(value),
            _ => None,
        })
        .collect();
    if exact_hosts.is_empty() {
        return Ok(());
    }
    let mut query = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(site_id));
    if let Some(id) = exclude {
        query = query.filter(virtual_sites::Column::Id.ne(id));
    }
    for row in query.all(db).await? {
        let existing = normalised_exact_hosts(&row.hosts);
        for host in &exact_hosts {
            if existing.contains(host) {
                return Err(ApiError::Conflict(format!(
                    "host '{host}' is already served by virtual site '{}'",
                    row.name
                ))
                .with_code(VHOST_HOST_CONFLICT_CODE)
                .with_details(json!({
                    "host": host,
                    "conflict_virtual_site_id": row.id,
                    "conflict_virtual_site_name": row.name,
                })));
            }
        }
    }
    Ok(())
}

/// Validates the full candidate (spec + static page + settings) before it is
/// written, returning the canonical static_site/settings JSON.
fn validate_candidate(
    spec: &VirtualSiteMatchSpec,
    is_default: bool,
    name: &str,
    priority: i32,
    static_site: &Value,
    settings: &Value,
) -> Result<(Value, Value), ApiError> {
    let mut errors = Vec::new();
    if name.trim().is_empty() || name.len() > 128 {
        errors.push(spec_error(
            "name",
            "name.invalid",
            "name must be 1-128 characters",
        ));
    }
    if !(0..=1_000_000).contains(&priority) {
        errors.push(spec_error(
            "priority",
            "priority.range",
            "priority must be between 0 and 1000000",
        ));
    }
    if let Err(mut spec_errors) = validate_match_spec(spec, is_default) {
        errors.append(&mut spec_errors);
    }
    let static_site = match normalise_static_site(if static_site.is_null() {
        None
    } else {
        Some(static_site)
    }) {
        Ok(value) => value,
        Err(err) => {
            errors.push(spec_error(
                "static_site",
                "static_site.invalid",
                err.to_string(),
            ));
            Value::Null
        },
    };
    let settings = if settings.is_null() {
        json!({})
    } else if settings.is_object() {
        settings.clone()
    } else {
        errors.push(spec_error(
            "settings",
            "settings.invalid",
            "settings must be a JSON object",
        ));
        json!({})
    };
    if !errors.is_empty() {
        return Err(validation_failed(errors));
    }
    Ok((static_site, settings))
}

#[derive(Debug, Deserialize)]
pub struct CreateVirtualSiteRequest {
    pub name: String,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub hosts: Vec<Value>,
    #[serde(default)]
    pub match_headers: Vec<Value>,
    #[serde(default)]
    pub match_query: Vec<Value>,
    #[serde(default)]
    pub match_cookies: Vec<Value>,
    #[serde(default)]
    pub match_methods: Vec<String>,
    #[serde(default)]
    pub match_ip_ranges: Vec<String>,
    #[serde(default)]
    pub default_pool_id: Option<Uuid>,
    #[serde(default)]
    pub static_site: Option<Value>,
    #[serde(default)]
    pub settings: Option<Value>,
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateVirtualSiteRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub hosts: Option<Vec<Value>>,
    #[serde(default)]
    pub match_headers: Option<Vec<Value>>,
    #[serde(default)]
    pub match_query: Option<Vec<Value>>,
    #[serde(default)]
    pub match_cookies: Option<Vec<Value>>,
    #[serde(default)]
    pub match_methods: Option<Vec<String>>,
    #[serde(default)]
    pub match_ip_ranges: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialise_present_option")]
    pub default_pool_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub static_site: Option<Value>,
    #[serde(default)]
    pub settings: Option<Value>,
}

/// Distinguishes "field absent" (`None`) from "field present with null"
/// (`Some(None)`) for nullable update fields.
fn deserialise_present_option<'de, D, T>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// `GET /api/v1/sites/{site_id}/virtual-sites`
async fn list(
    State(state): State<AppState>,
    current: AuthUser,
    Path(site_id): Path<String>,
) -> Result<Json<VirtualSiteList>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    load_site_read(&state.db, id, &current).await?;

    let ordered = ordered_vsites(&state.db, id).await?;
    let ids: Vec<Uuid> = ordered.iter().map(|row| row.id).collect();
    let counts = route_counts(&state.db, &ids).await?;
    let items = ordered
        .into_iter()
        .map(|row| {
            let mut response: VirtualSiteResponse = row.into();
            response.route_count =
                counts.get(&response.id).copied().unwrap_or(0);
            response
        })
        .collect();
    Ok(Json(VirtualSiteList { items }))
}

/// `POST /api/v1/sites/{site_id}/virtual-sites`
async fn create(
    State(state): State<AppState>,
    current: AuthUser,
    Path(site_id): Path<String>,
    AppJson(payload): AppJson<CreateVirtualSiteRequest>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;

    let name = payload.name.trim().to_string();
    let spec = build_spec(
        &payload.hosts,
        &payload.match_headers,
        &payload.match_query,
        &payload.match_cookies,
        &payload.match_methods,
        &payload.match_ip_ranges,
    )
    .map_err(validation_failed)?;
    let static_site = payload.static_site.clone().unwrap_or_else(|| json!({}));
    let settings = payload.settings.clone().unwrap_or_else(|| json!({}));
    let (static_site, settings) = validate_candidate(
        &spec,
        payload.is_default,
        &name,
        payload.priority,
        &static_site,
        &settings,
    )?;

    ensure_name_available(&state.db, id, &name, None).await?;
    if payload.is_default {
        ensure_default_available(&state.db, id, None).await?;
    }
    ensure_hosts_available(&state.db, id, &spec, None).await?;
    if let Some(pool_id) = payload.default_pool_id {
        ensure_pool_belongs_to_site(&state, id, pool_id).await?;
    }

    let timestamp = Utc::now();
    let model = virtual_sites::ActiveModel {
        id: Set(Uuid::new_v4()),
        site_id: Set(id),
        name: Set(name),
        remark: Set(non_empty(&payload.remark)),
        enabled: Set(payload.enabled),
        priority: Set(payload.priority),
        is_default: Set(payload.is_default),
        hosts: Set(serde_json::to_value(&spec.hosts).unwrap_or(json!([]))),
        match_headers: Set(
            serde_json::to_value(&spec.match_headers).unwrap_or(json!([]))
        ),
        match_query: Set(
            serde_json::to_value(&spec.match_query).unwrap_or(json!([]))
        ),
        match_cookies: Set(
            serde_json::to_value(&spec.match_cookies).unwrap_or(json!([]))
        ),
        match_methods: Set(spec.match_methods.clone()),
        match_ip_ranges: Set(spec.match_ip_ranges.clone()),
        default_pool_id: Set(payload.default_pool_id),
        static_site: Set(static_site),
        settings: Set(settings),
        created_at: Set(timestamp),
        updated_at: Set(timestamp),
    }
    .insert(&state.db)
    .await
    .map_err(map_vhost_constraint)?;

    tracing::info!(site_id = %id, virtual_site = %model.id, "virtual site created");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;

    Ok(
        (StatusCode::CREATED, Json(VirtualSiteResponse::from(model)))
            .into_response(),
    )
}

/// Maps a race-lost unique-index violation onto the contract codes.
fn map_vhost_constraint(err: DbErr) -> ApiError {
    let text = err.to_string();
    if text.contains("uq_virtual_sites_site_default") {
        ApiError::Conflict(
            "this port site already has a default virtual site".to_string(),
        )
        .with_code(VHOST_DEFAULT_CONFLICT_CODE)
    } else if text.contains("uq_virtual_sites_site_name") {
        ApiError::Conflict(
            "a virtual site with this name already exists".to_string(),
        )
        .with_code(VHOST_NAME_CONFLICT_CODE)
    } else {
        ApiError::from(err)
    }
}

/// `GET /api/v1/sites/{site_id}/virtual-sites/{vs_id}`
async fn show(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
) -> Result<Json<VirtualSiteResponse>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_read(&state.db, id, &current).await?;
    let model = ensure_vsite(&state.db, id, vsid).await?;
    let mut response: VirtualSiteResponse = model.into();
    response.route_count = route_counts(&state.db, &[vsid])
        .await?
        .get(&vsid)
        .copied()
        .unwrap_or(0);
    Ok(Json(response))
}

/// `PUT /api/v1/sites/{site_id}/virtual-sites/{vs_id}`
async fn update(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
    AppJson(payload): AppJson<UpdateVirtualSiteRequest>,
) -> Result<Json<VirtualSiteResponse>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    let row = ensure_vsite(&state.db, id, vsid).await?;

    let name = payload
        .name
        .map(|value| value.trim().to_string())
        .unwrap_or_else(|| row.name.clone());
    let remark = match payload.remark {
        Some(value) => non_empty(&Some(value)),
        None => row.remark.clone(),
    };
    let enabled = payload.enabled.unwrap_or(row.enabled);
    let priority = payload.priority.unwrap_or(row.priority);
    let is_default = payload.is_default.unwrap_or(row.is_default);

    let hosts_values = payload
        .hosts
        .unwrap_or_else(|| row.hosts.as_array().cloned().unwrap_or_default());
    let headers_values = payload.match_headers.unwrap_or_else(|| {
        row.match_headers.as_array().cloned().unwrap_or_default()
    });
    let query_values = payload.match_query.unwrap_or_else(|| {
        row.match_query.as_array().cloned().unwrap_or_default()
    });
    let cookies_values = payload.match_cookies.unwrap_or_else(|| {
        row.match_cookies.as_array().cloned().unwrap_or_default()
    });
    let methods = payload
        .match_methods
        .unwrap_or_else(|| row.match_methods.clone());
    let ip_ranges = payload
        .match_ip_ranges
        .unwrap_or_else(|| row.match_ip_ranges.clone());
    let spec = build_spec(
        &hosts_values,
        &headers_values,
        &query_values,
        &cookies_values,
        &methods,
        &ip_ranges,
    )
    .map_err(validation_failed)?;
    let static_site_source = payload
        .static_site
        .clone()
        .unwrap_or_else(|| row.static_site.clone());
    let settings_source = payload
        .settings
        .clone()
        .unwrap_or_else(|| row.settings.clone());
    let (static_site, settings) = validate_candidate(
        &spec,
        is_default,
        &name,
        priority,
        &static_site_source,
        &settings_source,
    )?;

    let default_pool_id = match payload.default_pool_id {
        Some(value) => {
            if let Some(pool_id) = value {
                ensure_pool_belongs_to_site(&state, id, pool_id).await?;
            }
            value
        },
        None => row.default_pool_id,
    };

    ensure_name_available(&state.db, id, &name, Some(vsid)).await?;
    if is_default {
        ensure_default_available(&state.db, id, Some(vsid)).await?;
    }
    ensure_hosts_available(&state.db, id, &spec, Some(vsid)).await?;

    let mut active: virtual_sites::ActiveModel = row.into();
    active.name = Set(name);
    active.remark = Set(remark);
    active.enabled = Set(enabled);
    active.priority = Set(priority);
    active.is_default = Set(is_default);
    active.hosts = Set(serde_json::to_value(&spec.hosts).unwrap_or(json!([])));
    active.match_headers =
        Set(serde_json::to_value(&spec.match_headers).unwrap_or(json!([])));
    active.match_query =
        Set(serde_json::to_value(&spec.match_query).unwrap_or(json!([])));
    active.match_cookies =
        Set(serde_json::to_value(&spec.match_cookies).unwrap_or(json!([])));
    active.match_methods = Set(spec.match_methods.clone());
    active.match_ip_ranges = Set(spec.match_ip_ranges.clone());
    active.default_pool_id = Set(default_pool_id);
    active.static_site = Set(static_site);
    active.settings = Set(settings);
    active.updated_at = Set(Utc::now());

    let updated = active
        .update(&state.db)
        .await
        .map_err(map_vhost_constraint)?;
    tracing::info!(site_id = %id, virtual_site = %vsid, "virtual site updated");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;

    let mut response: VirtualSiteResponse = updated.into();
    response.route_count = route_counts(&state.db, &[vsid])
        .await?
        .get(&vsid)
        .copied()
        .unwrap_or(0);
    Ok(Json(response))
}

/// `DELETE /api/v1/sites/{site_id}/virtual-sites/{vs_id}`
async fn remove(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;
    virtual_sites::Entity::delete_by_id(vsid)
        .exec(&state.db)
        .await?;
    tracing::info!(site_id = %id, virtual_site = %vsid, "virtual site removed");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Deserialize)]
pub struct CloneVirtualSiteRequest {
    pub name: String,
    #[serde(default)]
    pub remark: Option<String>,
}

/// `POST /api/v1/sites/{site_id}/virtual-sites/{vs_id}/clone`
async fn clone(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
    AppJson(payload): AppJson<CloneVirtualSiteRequest>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    let source = ensure_vsite(&state.db, id, vsid).await?;
    let name = payload.name.trim().to_string();
    if name.is_empty() || name.len() > 128 {
        return Err(validation_failed(vec![spec_error(
            "name",
            "name.invalid",
            "name must be 1-128 characters",
        )]));
    }
    ensure_name_available(&state.db, id, &name, None).await?;
    let spec = stored_spec(&source);
    ensure_hosts_available(&state.db, id, &spec, None).await?;

    let timestamp = Utc::now();
    let new_id = Uuid::new_v4();
    let txn = state.db.begin().await?;
    let inserted = virtual_sites::ActiveModel {
        id: Set(new_id),
        site_id: Set(id),
        name: Set(name),
        remark: Set(
            non_empty(&payload.remark).or_else(|| source.remark.clone())
        ),
        enabled: Set(source.enabled),
        priority: Set(source.priority),
        is_default: Set(false),
        hosts: Set(source.hosts.clone()),
        match_headers: Set(source.match_headers.clone()),
        match_query: Set(source.match_query.clone()),
        match_cookies: Set(source.match_cookies.clone()),
        match_methods: Set(source.match_methods.clone()),
        match_ip_ranges: Set(source.match_ip_ranges.clone()),
        default_pool_id: Set(source.default_pool_id),
        static_site: Set(source.static_site.clone()),
        settings: Set(source.settings.clone()),
        created_at: Set(timestamp),
        updated_at: Set(timestamp),
    }
    .insert(&txn)
    .await
    .map_err(map_vhost_constraint)?;

    let routes = site_routes::Entity::find()
        .filter(site_routes::Column::VirtualSiteId.eq(vsid))
        .all(&txn)
        .await?;
    for route in routes {
        site_routes::ActiveModel {
            id: Set(Uuid::new_v4()),
            virtual_site_id: Set(new_id),
            name: Set(route.name),
            match_type: Set(route.match_type),
            path: Set(route.path),
            priority: Set(route.priority),
            enabled: Set(route.enabled),
            pool_id: Set(route.pool_id),
            ip_group_id: Set(route.ip_group_id),
            strip_prefix: Set(route.strip_prefix),
            rewrite_path: Set(route.rewrite_path),
            upstream_host: Set(route.upstream_host),
            set_headers: Set(route.set_headers),
            created_at: Set(timestamp),
        }
        .insert(&txn)
        .await?;
    }
    txn.commit().await?;

    tracing::info!(site_id = %id, source = %vsid, clone = %new_id, "virtual site cloned");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    let mut response: VirtualSiteResponse = inserted.into();
    response.route_count = route_counts(&state.db, &[new_id])
        .await?
        .get(&new_id)
        .copied()
        .unwrap_or(0);
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

#[derive(Debug, Deserialize)]
pub struct ReorderRequest {
    pub order: Vec<String>,
}

/// `PUT /api/v1/sites/{site_id}/virtual-sites/reorder`
///
/// Rewrites `priority` so the given order becomes the `sort_vsites` order:
/// higher priority first, strict and within 0..=1000000.
async fn reorder(
    State(state): State<AppState>,
    current: AuthUser,
    Path(site_id): Path<String>,
    AppJson(payload): AppJson<ReorderRequest>,
) -> Result<Json<VirtualSiteList>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;

    let existing = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(id))
        .all(&state.db)
        .await?;
    let mut ordered_ids = Vec::with_capacity(payload.order.len());
    for raw in &payload.order {
        let vsid = parse_uuid(raw, "virtual site id")?;
        if ordered_ids.contains(&vsid) {
            return Err(validation_failed(vec![spec_error(
                "order",
                "order.duplicate",
                format!("virtual site {vsid} appears more than once"),
            )]));
        }
        ordered_ids.push(vsid);
    }
    let existing_ids: std::collections::BTreeSet<Uuid> =
        existing.iter().map(|row| row.id).collect();
    let ordered_set: std::collections::BTreeSet<Uuid> =
        ordered_ids.iter().copied().collect();
    if existing_ids != ordered_set {
        return Err(validation_failed(vec![spec_error(
            "order",
            "order.mismatch",
            "order must list every virtual site of this port site exactly once",
        )]));
    }

    let total = ordered_ids.len() as i32;
    let txn = state.db.begin().await?;
    let now = Utc::now();
    for (index, vsid) in ordered_ids.iter().enumerate() {
        // Distinct descending priorities: top gets total*100, last gets 100.
        let priority = (total - index as i32) * 100;
        let row = existing
            .iter()
            .find(|row| row.id == *vsid)
            .cloned()
            .expect("order ids validated against existing rows");
        let mut active: virtual_sites::ActiveModel = row.into();
        active.priority = Set(priority);
        active.updated_at = Set(now);
        active.update(&txn).await?;
    }
    txn.commit().await?;

    tracing::info!(site_id = %id, "virtual sites reordered");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;

    let ordered = ordered_vsites(&state.db, id).await?;
    let ids: Vec<Uuid> = ordered.iter().map(|row| row.id).collect();
    let counts = route_counts(&state.db, &ids).await?;
    let items = ordered
        .into_iter()
        .map(|row| {
            let mut response: VirtualSiteResponse = row.into();
            response.route_count =
                counts.get(&response.id).copied().unwrap_or(0);
            response
        })
        .collect();
    Ok(Json(VirtualSiteList { items }))
}

// ── Routes ────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct SetHeaderRule {
    pub name: String,
    pub value: String,
    #[serde(default = "default_set_header_mode")]
    pub mode: String,
}

fn default_set_header_mode() -> String {
    "set".to_string()
}

#[derive(Debug, Deserialize)]
pub struct CreateVirtualSiteRouteRequest {
    pub name: String,
    pub match_type: String,
    pub path: String,
    #[serde(default)]
    pub priority: Option<i32>,
    pub pool_id: Uuid,
    #[serde(default)]
    pub ip_group_id: Option<Uuid>,
    #[serde(default)]
    pub strip_prefix: bool,
    #[serde(default)]
    pub rewrite_path: Option<String>,
    #[serde(default)]
    pub upstream_host: Option<String>,
    #[serde(default)]
    pub set_headers: Option<Vec<SetHeaderRule>>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateVirtualSiteRouteRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub match_type: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub pool_id: Option<Uuid>,
    #[serde(default, deserialize_with = "deserialise_present_option")]
    pub ip_group_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub strip_prefix: Option<bool>,
    #[serde(default, deserialize_with = "deserialise_present_option")]
    pub rewrite_path: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialise_present_option")]
    pub upstream_host: Option<Option<String>>,
    #[serde(default)]
    pub set_headers: Option<Vec<SetHeaderRule>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Validates route `set_headers` entries (`{name, value, mode: set|add}`).
fn normalise_set_headers(
    rules: Option<&Vec<SetHeaderRule>>,
) -> Result<Value, ApiError> {
    let Some(rules) = rules else {
        return Ok(json!([]));
    };
    if rules.len() > 64 {
        return Err(ApiError::BadRequest(
            "set_headers may carry at most 64 entries".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(rules.len());
    for (index, rule) in rules.iter().enumerate() {
        let name = rule.name.trim();
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || b"!#$%&'*+-.^_`|~".contains(&byte)
            })
        {
            return Err(ApiError::BadRequest(format!(
                "set_headers[{index}].name '{name}' is not a valid HTTP header name"
            )));
        }
        if rule.value.len() > 4096
            || rule.value.contains('\r')
            || rule.value.contains('\n')
            || rule.value.contains('\0')
        {
            return Err(ApiError::BadRequest(format!(
                "set_headers[{index}].value must be a single line of at most 4096 characters"
            )));
        }
        let mode = rule.mode.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "set" | "add") {
            return Err(ApiError::BadRequest(format!(
                "set_headers[{index}].mode '{mode}' must be 'set' or 'add'"
            )));
        }
        out.push(json!({
            "name": name,
            "value": rule.value,
            "mode": mode,
        }));
    }
    Ok(Value::Array(out))
}

/// `GET /api/v1/sites/{site_id}/virtual-sites/{vs_id}/routes`
async fn list_routes(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
) -> Result<Json<Vec<site_routes::Model>>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_read(&state.db, id, &current).await?;
    ensure_vsite(&state.db, id, vsid).await?;
    let rows = site_routes::Entity::find()
        .filter(site_routes::Column::VirtualSiteId.eq(vsid))
        .order_by_desc(site_routes::Column::Priority)
        .order_by_asc(site_routes::Column::CreatedAt)
        .all(&state.db)
        .await?;
    Ok(Json(rows))
}

/// `POST /api/v1/sites/{site_id}/virtual-sites/{vs_id}/routes`
async fn create_route(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
    AppJson(payload): AppJson<CreateVirtualSiteRouteRequest>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;

    let name = payload.name.trim().to_string();
    let match_type = payload.match_type.trim().to_string();
    let path = payload.path.trim().to_string();
    let rewrite_path = non_empty(&payload.rewrite_path);
    let upstream_host = non_empty(&payload.upstream_host);
    validate_route(
        &name,
        &match_type,
        &path,
        payload.priority,
        payload.strip_prefix,
        rewrite_path.as_deref(),
        upstream_host.as_deref(),
    )?;
    ensure_pool_can_serve(&state, id, payload.pool_id).await?;
    if let Some(group_id) = payload.ip_group_id {
        ensure_route_ip_group(&state, group_id).await?;
    }
    let set_headers = normalise_set_headers(payload.set_headers.as_ref())?;

    let model = site_routes::ActiveModel {
        id: Set(Uuid::new_v4()),
        virtual_site_id: Set(vsid),
        name: Set(name),
        match_type: Set(match_type),
        path: Set(path),
        priority: Set(payload.priority),
        enabled: Set(payload.enabled),
        pool_id: Set(payload.pool_id),
        ip_group_id: Set(payload.ip_group_id),
        strip_prefix: Set(payload.strip_prefix),
        rewrite_path: Set(rewrite_path),
        upstream_host: Set(upstream_host),
        set_headers: Set(set_headers),
        created_at: Set(Utc::now()),
    }
    .insert(&state.db)
    .await?;

    tracing::info!(site_id = %id, virtual_site = %vsid, route = %model.id, "route added");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    Ok((StatusCode::CREATED, Json(model)).into_response())
}

/// `PUT /api/v1/sites/{site_id}/virtual-sites/{vs_id}/routes/{route_id}`
async fn update_route(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id, route_id)): Path<(String, String, String)>,
    AppJson(payload): AppJson<UpdateVirtualSiteRouteRequest>,
) -> Result<Json<site_routes::Model>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    let target = parse_uuid(&route_id, "route id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;

    let row = site_routes::Entity::find_by_id(target)
        .filter(site_routes::Column::VirtualSiteId.eq(vsid))
        .one(&state.db)
        .await?
        .ok_or_else(|| {
            ApiError::NotFound(format!("route {target} not found"))
        })?;

    if let Some(pool_id) = payload.pool_id {
        ensure_pool_can_serve(&state, id, pool_id).await?;
    }
    if let Some(Some(group_id)) = payload.ip_group_id {
        ensure_route_ip_group(&state, group_id).await?;
    }

    let name = non_empty(&payload.name).unwrap_or_else(|| row.name.clone());
    let match_type = non_empty(&payload.match_type)
        .unwrap_or_else(|| row.match_type.clone());
    let path = non_empty(&payload.path).unwrap_or_else(|| row.path.clone());
    let priority = payload
        .priority
        .map(|priority| (priority > 0).then_some(priority))
        .unwrap_or(row.priority);
    let strip_prefix = payload.strip_prefix.unwrap_or(row.strip_prefix);
    let rewrite_path = match payload.rewrite_path.as_ref() {
        Some(value) => non_empty(value),
        None => row.rewrite_path.clone(),
    };
    let upstream_host = match payload.upstream_host.as_ref() {
        Some(value) => non_empty(value),
        None => row.upstream_host.clone(),
    };
    validate_route(
        &name,
        &match_type,
        &path,
        priority,
        strip_prefix,
        rewrite_path.as_deref(),
        upstream_host.as_deref(),
    )?;

    let mut active: site_routes::ActiveModel = row.into();
    if payload.name.is_some() {
        active.name = Set(name);
    }
    if payload.match_type.is_some() {
        active.match_type = Set(match_type);
    }
    if payload.path.is_some() {
        active.path = Set(path);
    }
    if payload.priority.is_some() {
        active.priority = Set(priority);
    }
    if let Some(enabled) = payload.enabled {
        active.enabled = Set(enabled);
    }
    if let Some(pool_id) = payload.pool_id {
        active.pool_id = Set(pool_id);
    }
    if let Some(ip_group_id) = payload.ip_group_id {
        active.ip_group_id = Set(ip_group_id);
    }
    if payload.strip_prefix.is_some() {
        active.strip_prefix = Set(strip_prefix);
    }
    if payload.rewrite_path.is_some() {
        active.rewrite_path = Set(rewrite_path);
    }
    if payload.upstream_host.is_some() {
        active.upstream_host = Set(upstream_host);
    }
    if let Some(rules) = payload.set_headers.as_ref() {
        active.set_headers = Set(normalise_set_headers(Some(rules))?);
    }

    let updated = active.update(&state.db).await?;
    tracing::info!(site_id = %id, route = %target, "route updated");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    Ok(Json(updated))
}

/// `DELETE /api/v1/sites/{site_id}/virtual-sites/{vs_id}/routes/{route_id}`
async fn delete_route(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id, route_id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    let target = parse_uuid(&route_id, "route id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;
    let deleted = site_routes::Entity::delete_by_id(target)
        .filter(site_routes::Column::VirtualSiteId.eq(vsid))
        .exec(&state.db)
        .await?;
    if deleted.rows_affected == 0 {
        return Err(ApiError::NotFound(format!("route {target} not found")));
    }
    tracing::info!(site_id = %id, route = %target, "route removed");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ── Per-virtual-site certificate ─────────────────────────────────────────

/// `GET /api/v1/sites/{site_id}/virtual-sites/{vs_id}/ssl`
async fn show_ssl(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
) -> Result<Json<Option<SslResponse>>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_read(&state.db, id, &current).await?;
    ensure_vsite(&state.db, id, vsid).await?;
    let row = site_ssl::Entity::find()
        .filter(site_ssl::Column::SiteId.eq(id))
        .filter(site_ssl::Column::VirtualSiteId.eq(vsid))
        .one(&state.db)
        .await?;
    let mut response = row.map(SslResponse::from);
    if let Some(response) = response.as_mut() {
        enrich_ssl_response(&state.db, id, response).await?;
    }
    Ok(Json(response))
}

/// `PUT /api/v1/sites/{site_id}/virtual-sites/{vs_id}/ssl`
async fn upsert_ssl(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
    AppJson(payload): AppJson<UpsertSslRequest>,
) -> Result<Json<SslResponse>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;

    let domain = normalise_domain(&payload.domain)?;
    if let Some(challenge) = non_empty(&payload.acme_challenge_type) {
        if !acme_challenge::is_valid(&challenge) {
            return Err(ApiError::BadRequest(format!(
                "unknown ACME challenge type '{challenge}'"
            )));
        }
    }
    let uploaded_cert = payload
        .cert_pem
        .as_deref()
        .is_some_and(|pem| !pem.trim().is_empty());
    let uploaded_key = payload
        .key_pem
        .as_deref()
        .is_some_and(|pem| !pem.trim().is_empty());
    if uploaded_cert != uploaded_key {
        return Err(ApiError::BadRequest(
            "cert_pem and key_pem must be provided together".to_string(),
        ));
    }
    let uploaded_pair = uploaded_cert;
    let expires_at = match non_empty(&payload.expires_at) {
        Some(raw) => {
            Some(crate::api::common::parse_datetime(&raw, "expires_at")?)
        },
        None => None,
    };

    let mut tls: TlsPostureRequest = payload.tls.clone();
    if tls.https_enabled.is_none()
        && payload.cert_pem.is_some()
        && payload.key_pem.is_some()
    {
        tls.https_enabled = Some(true);
    }

    let txn = state.db.begin().await?;
    let existing = site_ssl::Entity::find()
        .filter(site_ssl::Column::SiteId.eq(id))
        .filter(site_ssl::Column::VirtualSiteId.eq(vsid))
        .one(&txn)
        .await?;

    // The virtual-site certificate is its own posture: start from the stored
    // row (or the defaults) and overlay this request.
    let current_posture = match &existing {
        Some(row) => TlsPosture::from_model(row),
        None => TlsPosture::unset(),
    };
    let mut next = current_posture.merged(&tls)?;
    let acme_email = match payload.acme_email.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        },
        None => existing
            .as_ref()
            .and_then(|row| row.acme_email.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
    };
    if uploaded_pair || acme_email.is_some() {
        next.self_signed = false;
    }

    super::common::validate_acme_dns_provider(
        payload.acme_dns_provider.as_deref(),
        payload.acme_challenge_type.as_deref(),
        payload.acme_dns_config.as_ref().or_else(|| {
            existing
                .as_ref()
                .and_then(|row| row.acme_dns_config.as_ref())
        }),
    )?;

    let selected = match next.certificate_id {
        Some(cert_id) => site_certificates_lookup(&txn, cert_id).await?,
        None => None,
    };
    let replacement = replacement_material(uploaded_pair, selected.as_ref());
    let stored = match &existing {
        Some(row) => StoredCert {
            issuer: row.issuer.as_deref(),
            cert_pem: row.cert_pem.as_deref(),
            expires_at: row.expires_at,
        },
        None => StoredCert::default(),
    };
    let action = site_cert::resolve(
        next.self_signed,
        &domain,
        &[],
        stored,
        replacement,
        Utc::now(),
    )
    .map_err(|err| {
        ApiError::Internal(format!(
            "cannot issue the virtual site certificate: {err}"
        ))
    })?;

    let inline = match &action {
        CertAction::Set(_) => true,
        CertAction::Clear => false,
        CertAction::Keep => {
            stored.cert_pem.is_some_and(|pem| !pem.trim().is_empty())
        },
    };
    let has_selected = next.certificate_id.is_some() || uploaded_pair;
    require_cert_source(
        next.https_enabled,
        next.self_signed,
        inline,
        has_selected,
        acme_email.as_deref(),
    )?;

    let model = match existing {
        Some(row) => {
            let row_id = row.id;
            let mut active: site_ssl::ActiveModel = row.into();
            active.domain = Set(domain);
            if let Some(cert) = payload.cert_pem.clone() {
                active.cert_pem = Set(non_empty(&Some(cert)));
            }
            if let Some(key) = payload.key_pem.clone() {
                active.key_pem = Set(non_empty(&Some(key)));
            }
            if !next.self_signed {
                active.issuer = Set(payload.issuer.clone());
                active.expires_at = Set(expires_at);
            }
            active.auto_renew = Set(payload.auto_renew);
            active.acme_email = Set(acme_email.clone());
            active.acme_challenge_type =
                Set(non_empty(&payload.acme_challenge_type));
            active.acme_dns_provider =
                Set(non_empty(&payload.acme_dns_provider));
            if let Some(config) = payload.acme_dns_config.clone() {
                active.acme_dns_config = Set(Some(config));
            }
            next.apply_to(&mut active, replacement);
            apply_cert_action(&mut active, &action);
            let updated = active.update(&txn).await?;
            tracing::info!(site_id = %id, virtual_site = %vsid, ssl = %row_id, "virtual site SSL updated");
            updated
        },
        None => {
            let row_id = Uuid::new_v4();
            let mut active = site_ssl::ActiveModel {
                id: Set(row_id),
                site_id: Set(id),
                virtual_site_id: Set(Some(vsid)),
                cert_pem: Set(non_empty(&payload.cert_pem)),
                key_pem: Set(non_empty(&payload.key_pem)),
                issuer: Set(non_empty(&payload.issuer)),
                domain: Set(domain),
                expires_at: Set(expires_at),
                auto_renew: Set(payload.auto_renew),
                acme_email: Set(acme_email.clone()),
                acme_challenge_type: Set(non_empty(
                    &payload.acme_challenge_type,
                )),
                acme_dns_provider: Set(non_empty(&payload.acme_dns_provider)),
                acme_dns_config: Set(payload.acme_dns_config.clone()),
                https_enabled: Set(false),
                min_tls_version: Set(tls_version::TLS_12.to_string()),
                max_tls_version: Set(None),
                pq_mode: Set(pq_mode::PREFER.to_string()),
                last_tls_version: Set(None),
                last_kx_group: Set(None),
                last_pq: Set(None),
                last_posture_at: Set(None),
                last_tls_backend: Set(None),
                last_pq_available: Set(None),
                self_signed: Set(false),
                certificate_id: Set(None),
                mtls_enabled: Set(false),
                mtls_client_ca: Set(None),
                mtls_organization: Set(None),
                mtls_require_client_cert: Set(false),
                hsts_enabled: Set(false),
                hsts_max_age: Set(0),
                always_use_https: Set(false),
                http1_enabled: Set(true),
                http2_enabled: Set(true),
                created_at: Set(Utc::now()),
            };
            next.apply_to(&mut active, replacement);
            apply_cert_action(&mut active, &action);
            let inserted = active.insert(&txn).await?;
            tracing::info!(site_id = %id, virtual_site = %vsid, ssl = %row_id, "virtual site SSL created");
            inserted
        },
    };
    txn.commit().await?;

    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;

    let mut response: SslResponse = model.into();
    enrich_ssl_response(&state.db, id, &mut response).await?;
    Ok(Json(response))
}

async fn site_certificates_lookup<C: ConnectionTrait>(
    db: &C,
    cert_id: Uuid,
) -> Result<Option<crate::models::site_certificates::Model>, DbErr> {
    use crate::models::site_certificates;
    site_certificates::Entity::find_by_id(cert_id).one(db).await
}

/// `DELETE /api/v1/sites/{site_id}/virtual-sites/{vs_id}/ssl`
async fn delete_ssl(
    State(state): State<AppState>,
    current: AuthUser,
    Path((site_id, vs_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let vsid = parse_uuid(&vs_id, "virtual site id")?;
    load_site_write(&state.db, id, &current).await?;
    require_write(&current)?;
    ensure_vsite(&state.db, id, vsid).await?;
    site_ssl::Entity::delete_many()
        .filter(site_ssl::Column::SiteId.eq(id))
        .filter(site_ssl::Column::VirtualSiteId.eq(vsid))
        .exec(&state.db)
        .await?;
    tracing::info!(site_id = %id, virtual_site = %vsid, "virtual site SSL removed");
    touch_site(&state, id).await?;
    notify_config_changed(&state, id, Some(&current.email)).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ── Match simulator ───────────────────────────────────────────────────────

#[derive(Debug, Deserialize, Default)]
pub struct RouteSimulateRequest {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub cookies: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub client_ip: Option<String>,
    #[serde(default)]
    pub sni: Option<String>,
}

#[derive(Debug, Serialize)]
struct SimulatedRoute {
    route: site_routes::Model,
    upstream_path: String,
}

/// Route ordering inside one virtual site: explicit priority first (higher
/// wins), then exact > regex > prefix, then the longer path, then id.
fn route_sort_key(route: &site_routes::Model) -> (i32, i32, usize, Uuid) {
    let priority = route.priority.unwrap_or(0);
    let kind = match route.match_type.as_str() {
        "exact" => 2,
        "regex" => 1,
        _ => 0,
    };
    (priority, kind, route.path.len(), route.id)
}

fn route_matches_path(route: &site_routes::Model, path: &str) -> bool {
    match route.match_type.as_str() {
        "exact" => path == route.path,
        "regex" => regex::Regex::new(&route.path)
            .map(|regex| regex.is_match(path))
            .unwrap_or(false),
        _ => {
            let prefix = route.path.trim_end_matches('/');
            if prefix.is_empty() {
                // "/" matches every path.
                return path.starts_with('/');
            }
            path == prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        },
    }
}

/// Path forwarded to the origin for a matched route (rewrite > strip > as-is).
fn upstream_path(route: &site_routes::Model, path: &str) -> String {
    if let Some(rewrite) = route.rewrite_path.as_deref() {
        let trimmed = rewrite.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if route.strip_prefix && route.match_type == "prefix" {
        let prefix = route.path.trim_end_matches('/');
        if let Some(rest) = path.strip_prefix(prefix) {
            if rest.is_empty() {
                return "/".to_string();
            }
            if rest.starts_with('/') {
                return rest.to_string();
            }
        }
    }
    path.to_string()
}

/// `POST /api/v1/sites/{site_id}/route-simulate`
///
/// Pure read: the same `pingwaf_vhost` ordering, matching and route selection
/// the data plane runs, with a trace of every candidate considered.
async fn simulate(
    State(state): State<AppState>,
    current: AuthUser,
    Path(site_id): Path<String>,
    AppJson(payload): AppJson<RouteSimulateRequest>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_uuid(&site_id, "site id")?;
    let site = load_site_read(&state.db, id, &current).await?;

    let raw_host = payload.host.clone().unwrap_or_default();
    let raw_path = payload.path.clone().unwrap_or_else(|| "/".to_string());
    let method = payload
        .method
        .as_deref()
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "GET".to_string());
    let normalized_host = normalize_host(&raw_host);
    let path_part = raw_path.split('?').next().unwrap_or("/");
    let query_from_path = raw_path.split_once('?').map(|(_, q)| q.to_string());
    let normalized_path = normalize_path(path_part);
    let query = payload
        .query
        .clone()
        .map(|value| value.trim_start_matches('?').to_string())
        .filter(|value| !value.is_empty())
        .or(query_from_path);
    let client_ip = payload
        .client_ip
        .as_deref()
        .and_then(|raw| raw.trim().parse::<std::net::IpAddr>().ok());

    // Header pairs: the supplied map plus `Cookie` header parsing for the
    // cookie dimension (mirrors what the edge sees).
    let mut headers: Vec<(String, String)> = payload
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let mut cookies: Vec<(String, String)> = payload
        .cookies
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    for (name, value) in &payload.headers {
        if name.eq_ignore_ascii_case("cookie") {
            for part in value.split(';') {
                let part = part.trim();
                if let Some((key, val)) = part.split_once('=') {
                    cookies
                        .push((key.trim().to_string(), val.trim().to_string()));
                }
            }
        }
    }
    // Also expose the cookie pairs as a `cookie` header for completeness.
    if !cookies.is_empty()
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
    {
        let joined = cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        headers.push(("cookie".to_string(), joined));
    }

    let facts = RequestFacts {
        host: normalized_host.as_deref().unwrap_or(raw_host.as_str()),
        method: &method,
        path: &normalized_path,
        query: query.as_deref(),
        headers: &headers,
        cookies: &cookies,
        client_ip,
    };

    let mut trace: Vec<Value> = Vec::new();
    trace.push(json!({
        "step": "normalize",
        "host": normalized_host,
        "method": method,
        "path": normalized_path,
        "query": query,
        "client_ip": payload.client_ip,
        "sni": payload.sni,
    }));

    let rows = virtual_sites::Entity::find()
        .filter(virtual_sites::Column::SiteId.eq(id))
        .all(&state.db)
        .await?;
    let mut specs: Vec<VirtualSiteSpec> = rows.iter().map(spec_of).collect();
    sort_vsites(&mut specs);
    trace.push(json!({
        "step": "order",
        "candidates": specs.iter().map(|spec| json!({
            "id": spec.id,
            "name": spec.name,
            "priority": spec.priority,
            "is_default": spec.is_default,
            "enabled": spec.enabled,
        })).collect::<Vec<_>>(),
    }));

    let matched_spec = match_vsite(&facts, &specs);
    let mut matched: Option<virtual_sites::Model> = None;
    if let Some(spec) = matched_spec {
        trace.push(json!({
            "step": "match",
            "virtual_site_id": spec.id,
            "virtual_site_name": spec.name,
            "is_default": spec.is_default,
        }));
        matched = rows
            .iter()
            .find(|row| row.id.to_string() == spec.id)
            .cloned();
    } else {
        trace.push(json!({
            "step": "match",
            "result": "no virtual site matched",
            "unmatched_action": site.unmatched_action,
        }));
    }

    let mut normalized = json!({
        "host": normalized_host,
        "method": method,
        "path": normalized_path,
        "query": query,
        "client_ip": payload.client_ip,
        "sni": payload.sni,
    });

    let Some(vsite) = matched else {
        return Ok(Json(json!({
            "matched": false,
            "virtual_site": Value::Null,
            "route": Value::Null,
            "pool": Value::Null,
            "normalized": normalized,
            "trace": trace,
            "unmatched_action": site.unmatched_action,
            "custom_response": site.custom_response,
            "static_site": site.static_site,
            "reason": "no virtual site matched",
        })));
    };

    // Route selection inside the matched virtual site.
    let mut routes = site_routes::Entity::find()
        .filter(site_routes::Column::VirtualSiteId.eq(vsite.id))
        .all(&state.db)
        .await?;
    routes.sort_by_key(|a| std::cmp::Reverse(route_sort_key(a)));

    // IP-group gating: a route whose group does not cover a supplied client IP
    // is skipped (when no client IP was supplied the gate is ignored).
    let mut group_ranges: std::collections::HashMap<Uuid, Vec<ipnet::IpNet>> =
        std::collections::HashMap::new();
    for group_id in routes.iter().filter_map(|route| route.ip_group_id) {
        if group_ranges.contains_key(&group_id) {
            continue;
        }
        let nets = ip_groups::Entity::find_by_id(group_id)
            .one(&state.db)
            .await?
            .and_then(|group| pingwaf_vhost::parse_cidrs(&group.ip_ranges).ok())
            .unwrap_or_default();
        group_ranges.insert(group_id, nets);
    }

    let mut selected: Option<SimulatedRoute> = None;
    for route in routes {
        if !route.enabled {
            trace.push(json!({
                "step": "route",
                "route_id": route.id,
                "route_name": route.name,
                "matched": false,
                "reason": "route disabled",
            }));
            continue;
        }
        if let (Some(group_id), Some(ip)) = (route.ip_group_id, client_ip) {
            let covered = group_ranges
                .get(&group_id)
                .is_some_and(|nets| nets.iter().any(|net| net.contains(&ip)));
            if !covered {
                trace.push(json!({
                    "step": "route",
                    "route_id": route.id,
                    "route_name": route.name,
                    "matched": false,
                    "reason": "client IP outside the route IP group",
                }));
                continue;
            }
        }
        if !route_matches_path(&route, &normalized_path) {
            trace.push(json!({
                "step": "route",
                "route_id": route.id,
                "route_name": route.name,
                "matched": false,
                "reason": "path mismatch",
            }));
            continue;
        }
        trace.push(json!({
            "step": "route",
            "route_id": route.id,
            "route_name": route.name,
            "matched": true,
            "priority": route.priority,
            "match_type": route.match_type,
            "path": route.path,
        }));
        let path_out = upstream_path(&route, &normalized_path);
        let upstream = match &query {
            Some(q) => format!("{path_out}?{q}"),
            None => path_out.clone(),
        };
        if let Some(obj) = normalized.as_object_mut() {
            obj.insert("upstream_path".to_string(), json!(path_out));
            obj.insert("upstream_path_with_query".to_string(), json!(upstream));
            obj.insert("upstream_host".to_string(), json!(route.upstream_host));
        }
        selected = Some(SimulatedRoute {
            route,
            upstream_path: path_out,
        });
        break;
    }

    let (route, pool_id) = match &selected {
        Some(selected) => {
            (Some(selected.route.clone()), Some(selected.route.pool_id))
        },
        None => {
            trace.push(json!({
                "step": "route",
                "result": "no route matched; falling back to the virtual site default pool",
            }));
            (None, vsite.default_pool_id)
        },
    };
    if let Some(obj) = normalized.as_object_mut() {
        obj.insert("pool_id".to_string(), json!(pool_id));
        obj.insert("default_pool_id".to_string(), json!(vsite.default_pool_id));
    }

    let pool = match pool_id {
        Some(pool_id) => {
            site_upstream_pools::Entity::find_by_id(pool_id)
                .one(&state.db)
                .await?
        },
        None => None,
    };
    let upstreams = match pool_id {
        Some(pool_id) => {
            site_upstreams::Entity::find()
                .filter(site_upstreams::Column::PoolId.eq(pool_id))
                .all(&state.db)
                .await?
        },
        None => Vec::new(),
    };

    trace.push(json!({
        "step": "result",
        "virtual_site_id": vsite.id,
        "route_id": route.as_ref().map(|r| r.id),
        "pool_id": pool.as_ref().map(|p| p.id),
        "upstream_path": selected.as_ref().map(|r| r.upstream_path.clone()),
    }));

    let mut vsite_response = VirtualSiteResponse::from(vsite);
    vsite_response.route_count = route_counts(&state.db, &[vsite_response.id])
        .await?
        .get(&vsite_response.id)
        .copied()
        .unwrap_or(0);

    Ok(Json(json!({
        "matched": true,
        "virtual_site": vsite_response,
        "route": route,
        "pool": pool,
        "upstreams": upstreams,
        "normalized": normalized,
        "trace": trace,
        "unmatched_action": Value::Null,
        "static_site": if vsite_response.static_site.is_null() {
            json!({})
        } else {
            vsite_response.static_site.clone()
        },
        "reason": Value::Null,
    })))
}
