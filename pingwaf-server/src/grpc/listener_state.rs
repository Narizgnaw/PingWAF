//! Effective port-site listener state shared by the gRPC config builder.
//!
//! Migration 000130 added the desired listener columns (`listen_addr`,
//! `listen_port`, `protocol`, `socket_opts`) to `sites`. A follow-up
//! migration (000131) adds the *applied* columns (`applied_listen_*`,
//! `listener_state`) that distinguish a site whose listener is running from a
//! newly created pending one. Because both migrations can land in different
//! branches, this module discovers the actual schema once at runtime and:
//!
//! * reads `applied_*` when they exist, otherwise falls back to `listen_*`;
//! * excludes pending sites (no applied listener yet) from the delivered
//!   configuration only when the applied columns exist;
//! * falls back to every enabled site when the state columns are absent, empty
//!   or the raw query fails, so an older schema keeps working unchanged.
//!
//! Swap the fallback to `applied_*` later by changing the expression list
//! below — nothing else in `grpc/config.rs` needs to change.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement, Value,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

/// Column names present on `sites` (cached once per process).
static SITE_COLUMNS: LazyLock<OnceCell<HashSet<String>>> =
    LazyLock::new(OnceCell::new);
/// Whether the `site_ports` table exists (cached once per process).
static SITE_PORTS_TABLE: LazyLock<OnceCell<bool>> =
    LazyLock::new(OnceCell::new);

async fn site_ports_table(db: &DatabaseConnection) -> bool {
    *SITE_PORTS_TABLE
        .get_or_init(|| async {
            let statement = Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
                 WHERE table_name = 'site_ports') AS present",
                Vec::<Value>::new(),
            );
            match db.query_one(statement).await {
                Ok(Some(row)) => {
                    row.try_get::<bool>("", "present").unwrap_or(false)
                },
                _ => false,
            }
        })
        .await
}

async fn site_columns(db: &DatabaseConnection) -> &'static HashSet<String> {
    SITE_COLUMNS
        .get_or_init(|| async {
            let statement = Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT column_name::text FROM information_schema.columns \
                 WHERE table_name = 'sites'",
                Vec::<Value>::new(),
            );
            match db.query_all(statement).await {
                Ok(rows) => rows
                    .iter()
                    .filter_map(|row| {
                        row.try_get::<String>("", "column_name").ok()
                    })
                    .collect(),
                Err(_) => HashSet::new(),
            }
        })
        .await
}

/// One last-applied listener for a port site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveListener {
    pub site_id: Uuid,
    pub addr: String,
    pub port: u16,
    pub protocol: String,
    /// Canonical JSON string of the effective `socket_opts` object.
    pub socket_opts: String,
    pub listener_state: String,
    /// The listener row has been applied (not a pending new site).
    pub applied: bool,
    /// Active site whose listener is effective.
    pub enabled: bool,
}

/// Whether the schema carries the applied-listener columns.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppliedSchema {
    pub applied_addr: bool,
    pub applied_port: bool,
    pub applied_protocol: bool,
    pub applied_socket_opts: bool,
    pub listener_state: bool,
    /// Migration 000132's multi-port table exists.
    pub site_ports: bool,
}

impl AppliedSchema {
    /// True when the schema can tell a pending site from an applied one:
    /// either the multi-port table exists or the legacy applied columns do.
    pub fn can_filter_pending(&self) -> bool {
        self.site_ports || (self.applied_addr && self.applied_port)
    }
}

pub async fn applied_schema(db: &DatabaseConnection) -> AppliedSchema {
    let cols = site_columns(db).await;
    AppliedSchema {
        applied_addr: cols.contains("applied_listen_addr"),
        applied_port: cols.contains("applied_listen_port"),
        applied_protocol: cols.contains("applied_protocol"),
        applied_socket_opts: cols.contains("applied_socket_opts"),
        listener_state: cols.contains("listener_state"),
        site_ports: site_ports_table(db).await,
    }
}

/// Loads the effective listeners keyed by site id.
///
/// Returns `Ok(None)` when the applied columns do not exist: the caller then
/// falls back to every enabled site's `listen_*` columns. A raw query failure
/// also degrades to `Ok(None)` (logged by the caller) rather than dropping
/// every listener from the data plane.
pub async fn load_effective_listeners(
    db: &DatabaseConnection,
) -> Result<Option<(AppliedSchema, HashMap<Uuid, Vec<EffectiveListener>>)>, DbErr>
{
    let schema = applied_schema(db).await;
    if !schema.can_filter_pending() {
        return Ok(None);
    }
    if schema.site_ports {
        // Multi-port source of truth. `pending_delete` rows whose `applied`
        // is true stay effective until the next apply physically deletes
        // them; rows of a pending new site have `applied = false` and are
        // excluded from the delivered bundle by the caller.
        let sql = "SELECT sp.site_id::text AS site_id, \
                          COALESCE(sp.applied_listen_addr, sp.listen_addr)::text AS addr, \
                          COALESCE(sp.applied_listen_port, sp.listen_port)::int AS port, \
                          COALESCE(sp.applied_protocol, sp.protocol)::text AS protocol, \
                          COALESCE(sp.applied_socket_opts, sp.socket_opts)::text AS socket_opts, \
                          COALESCE(s.listener_state, '')::text AS listener_state, \
                          (sp.applied AND sp.applied_listen_addr IS NOT NULL \
                              AND sp.applied_listen_port IS NOT NULL) AS applied, \
                          sp.enabled AS port_enabled, \
                          (s.status = 'active') AS active, \
                          (sp.listen_addr = s.listen_addr \
                              AND sp.listen_port = s.listen_port) AS primary_match \
                   FROM site_ports sp \
                   JOIN sites s ON s.id = sp.site_id \
                   ORDER BY primary_match DESC, sp.created_at ASC, sp.id ASC";
        let statement = Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            Vec::<Value>::new(),
        );
        let rows = db.query_all(statement).await?;
        let mut map: HashMap<Uuid, Vec<EffectiveListener>> = HashMap::new();
        for row in rows {
            let Ok(site_text) = row.try_get::<String>("", "site_id") else {
                continue;
            };
            let Ok(site_id) = Uuid::parse_str(&site_text) else {
                continue;
            };
            let addr: String = row.try_get("", "addr").unwrap_or_default();
            let addr = addr.trim().to_string();
            let port = row.try_get::<i32>("", "port").unwrap_or(0);
            let addr_present = !addr.is_empty();
            let port_u16 = u16::try_from(port).unwrap_or(0);
            let applied_flag =
                row.try_get::<bool>("", "applied").unwrap_or(false);
            let applied = applied_flag && addr_present && port_u16 > 0;
            let active = row.try_get::<bool>("", "active").unwrap_or(false);
            let port_enabled =
                row.try_get::<bool>("", "port_enabled").unwrap_or(true);
            let listener_state = row
                .try_get::<String>("", "listener_state")
                .unwrap_or_default();
            let protocol: String =
                row.try_get("", "protocol").unwrap_or_default();
            let socket_opts: String =
                row.try_get("", "socket_opts").unwrap_or_default();
            let enabled = active && applied && port_enabled;
            if addr.is_empty() || port_u16 == 0 {
                continue;
            }
            map.entry(site_id).or_default().push(EffectiveListener {
                site_id,
                addr,
                port: port_u16,
                protocol: if protocol.trim().is_empty() {
                    "http".to_string()
                } else {
                    protocol.trim().to_ascii_lowercase()
                },
                socket_opts: pingwaf_vhost::canonical_json(&socket_opts),
                listener_state,
                applied,
                enabled,
            });
        }
        return Ok(Some((schema, map)));
    }
    let addr_expr = if schema.applied_addr {
        "COALESCE(applied_listen_addr, listen_addr)"
    } else {
        "listen_addr"
    };
    let port_expr = if schema.applied_port {
        "COALESCE(applied_listen_port, listen_port)"
    } else {
        "listen_port"
    };
    let protocol_expr = if schema.applied_protocol {
        "COALESCE(applied_protocol, protocol)"
    } else {
        "protocol"
    };
    let socket_expr = if schema.applied_socket_opts {
        "COALESCE(applied_socket_opts, socket_opts)"
    } else {
        "socket_opts"
    };
    let state_expr = if schema.listener_state {
        "COALESCE(listener_state, '')"
    } else {
        "''"
    };
    let applied_present_expr = format!(
        "({} IS NOT NULL AND {} IS NOT NULL)",
        if schema.applied_addr {
            "applied_listen_addr"
        } else {
            "listen_addr"
        },
        if schema.applied_port {
            "applied_listen_port"
        } else {
            "listen_port"
        }
    );
    let sql = format!(
        "SELECT id::text AS id, {addr_expr}::text AS addr, \
                {port_expr}::int AS port, {protocol_expr}::text AS protocol, \
                {socket_expr}::text AS socket_opts, {state_expr}::text AS listener_state, \
                {applied_present_expr} AS applied_present, \
                (status = 'active') AS active \
         FROM sites"
    );
    let statement = Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        Vec::<Value>::new(),
    );
    let rows = db.query_all(statement).await?;
    let mut map: HashMap<Uuid, Vec<EffectiveListener>> = HashMap::new();
    for row in rows {
        let Ok(id_text) = row.try_get::<String>("", "id") else {
            continue;
        };
        let Ok(site_id) = Uuid::parse_str(&id_text) else {
            continue;
        };
        let applied_present =
            row.try_get::<bool>("", "applied_present").unwrap_or(false);
        let active = row.try_get::<bool>("", "active").unwrap_or(true);
        let listener_state = row
            .try_get::<String>("", "listener_state")
            .unwrap_or_default();
        // A site whose listener has never been applied (applied_* NULL) is
        // pending and must not enter the bundle; paused sites do not listen
        // either but keep their rules in the map with enabled=false so the
        // caller can decide.
        let addr: String = row.try_get("", "addr").unwrap_or_default();
        let port = row.try_get::<i32>("", "port").unwrap_or(0);
        let protocol: String = row.try_get("", "protocol").unwrap_or_default();
        let socket_opts: String =
            row.try_get("", "socket_opts").unwrap_or_default();
        let applied = applied_present && !addr.trim().is_empty() && port > 0;
        let enabled = active && applied;
        map.entry(site_id).or_default().push(EffectiveListener {
            site_id,
            addr: addr.trim().to_string(),
            port: u16::try_from(port).unwrap_or(0),
            protocol: if protocol.trim().is_empty() {
                "http".to_string()
            } else {
                protocol.trim().to_ascii_lowercase()
            },
            socket_opts: pingwaf_vhost::canonical_json(&socket_opts),
            listener_state,
            applied,
            enabled,
        });
    }
    Ok(Some((schema, map)))
}

/// Computes the listener generation over the effective listeners using the
/// shared `pingwaf_vhost::listener_generation_with_site` definition.
pub fn generation_from_listeners(listeners: &[EffectiveListener]) -> String {
    let entries: Vec<(String, String, u16, String, String)> = listeners
        .iter()
        .filter(|listener| !listener.addr.is_empty() && listener.port > 0)
        .map(|listener| {
            (
                listener.site_id.to_string(),
                listener.addr.clone(),
                listener.port,
                listener.protocol.clone(),
                listener.socket_opts.clone(),
            )
        })
        .collect();
    pingwaf_vhost::listener_generation_with_site(&entries)
}

/// Generation over the applied/effective listener set from the database.
/// Falls back to every active site's `listen_*` columns when neither the
/// multi-port table nor the applied columns exist.
pub async fn effective_listener_generation(db: &DatabaseConnection) -> String {
    match load_effective_listeners(db).await {
        Ok(Some((_schema, map))) => {
            let listeners: Vec<EffectiveListener> = map
                .into_values()
                .flatten()
                .filter(|listener| listener.enabled)
                .collect();
            generation_from_listeners(&listeners)
        },
        Ok(None) => fallback_generation(db).await,
        Err(err) => {
            tracing::warn!(error = %err, "listener state query failed; falling back to listen_* columns");
            fallback_generation(db).await
        },
    }
}

async fn fallback_generation(db: &DatabaseConnection) -> String {
    let statement = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id::text AS id, listen_addr::text AS addr, listen_port::int AS port, \
                protocol::text AS protocol, socket_opts::text AS socket_opts \
         FROM sites WHERE status = 'active' AND listen_port > 0",
        Vec::<Value>::new(),
    );
    let Ok(rows) = db.query_all(statement).await else {
        return pingwaf_vhost::listener_generation_with_site(&[]);
    };
    let entries: Vec<(String, String, u16, String, String)> = rows
        .iter()
        .filter_map(|row| {
            let site_id = row.try_get::<String>("", "id").ok()?;
            let addr =
                row.try_get::<String>("", "addr").ok()?.trim().to_string();
            let port = row.try_get::<i32>("", "port").ok()?;
            let protocol = row
                .try_get::<String>("", "protocol")
                .unwrap_or_else(|_| "http".to_string());
            let socket_opts =
                row.try_get::<String>("", "socket_opts").unwrap_or_default();
            Some((
                site_id,
                addr,
                u16::try_from(port).ok().filter(|port| *port > 0)?,
                protocol.trim().to_ascii_lowercase(),
                socket_opts,
            ))
        })
        .collect();
    pingwaf_vhost::listener_generation_with_site(&entries)
}

/// Column names present on `agents` (cached once per process).
static AGENT_COLUMNS: LazyLock<OnceCell<HashSet<String>>> =
    LazyLock::new(OnceCell::new);

async fn agent_columns(db: &DatabaseConnection) -> &'static HashSet<String> {
    AGENT_COLUMNS
        .get_or_init(|| async {
            let statement = Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT column_name::text FROM information_schema.columns \
                 WHERE table_name = 'agents'",
                Vec::<Value>::new(),
            );
            match db.query_all(statement).await {
                Ok(rows) => rows
                    .iter()
                    .filter_map(|row| {
                        row.try_get::<String>("", "column_name").ok()
                    })
                    .collect(),
                Err(_) => HashSet::new(),
            }
        })
        .await
}

/// Writes the heartbeat's listener generation / error into the `agents` row
/// when the columns exist (they may be added by a parallel API branch). When
/// absent nothing is written; the heartbeat values still drive
/// `reconcile_agent_config` / logging.
pub async fn persist_agent_listener_state(
    db: &DatabaseConnection,
    agent_id: Uuid,
    generation: &str,
    error: &str,
) {
    let cols = agent_columns(db).await;
    let has_generation = cols.contains("listener_generation");
    let has_error = cols.contains("listener_error");
    if !has_generation && !has_error {
        static WARNED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!(
                "agents table has no listener_generation/listener_error columns yet; listener heartbeat state not persisted"
            );
        }
        return;
    }
    let (sql, values) = match (has_generation, has_error) {
        (true, true) => (
            "UPDATE agents SET listener_generation = $1, listener_error = $2 WHERE id = $3",
            vec![
                Value::from(generation.to_string()),
                Value::from(error.to_string()),
                Value::from(agent_id),
            ],
        ),
        (true, false) => (
            "UPDATE agents SET listener_generation = $1 WHERE id = $2",
            vec![Value::from(generation.to_string()), Value::from(agent_id)],
        ),
        (false, true) => (
            "UPDATE agents SET listener_error = $1 WHERE id = $2",
            vec![Value::from(error.to_string()), Value::from(agent_id)],
        ),
        (false, false) => return,
    };
    let statement =
        Statement::from_sql_and_values(DbBackend::Postgres, sql, values);
    if let Err(err) = db.execute(statement).await {
        tracing::warn!(%agent_id, error = %err, "could not persist listener heartbeat state");
    }
}
