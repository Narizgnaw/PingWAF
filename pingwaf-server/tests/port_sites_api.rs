//! Port-site / virtual-site REST API contract tests (contract §4).
//!
//! `#[ignore]`d like the other database tests: they **drop and recreate the
//! `public` schema**, so point them at a throwaway database only:
//!
//! ```text
//! PINGWAF_TEST_DB_URL=postgres://pingwaf:***@localhost:5432/pingwaf_schema \
//!   cargo test -p pingwaf-server --test port_sites_api -- --ignored --nocapture
//! ```

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, Database,
    DatabaseConnection, EntityTrait, QueryFilter, Set,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use pingwaf_server::api::state::AppState;
use pingwaf_server::api::{sites, virtual_sites};
use pingwaf_server::auth::create_token;
use pingwaf_server::config::ServerConfig;
use pingwaf_server::grpc::AgentRegistry;
use pingwaf_server::migration::Migrator;
use pingwaf_server::models::{
    agent, site, site_routes, user, virtual_sites as virtual_sites_model,
};

const ADMIN_PORT: i32 = 19080;
const GRPC_PORT: i32 = 19090;

async fn fresh_db() -> DatabaseConnection {
    let url = std::env::var("PINGWAF_TEST_DB_URL")
        .expect("set PINGWAF_TEST_DB_URL to a throwaway PostgreSQL database");
    let db = Database::connect(&url).await.expect("connect");
    db.execute_unprepared(
        "DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;",
    )
    .await
    .expect("reset schema");
    Migrator::up(&db, None).await.expect("run migrations");
    db
}

struct Harness {
    db: DatabaseConnection,
    router: Router,
    token: String,
    user_id: Uuid,
}

async fn setup() -> Harness {
    let db = fresh_db().await;
    let now = chrono::Utc::now();
    let user_id = Uuid::new_v4();
    user::ActiveModel {
        id: Set(user_id),
        email: Set("admin@example.com".to_string()),
        password_hash: Set("not-a-real-hash".to_string()),
        auth_source: Set("local".to_string()),
        break_glass: Set(false),
        name: Set(Some("Admin".to_string())),
        role: Set("admin".to_string()),
        disabled: Set(false),
        must_change_password: Set(false),
        token_version: Set(0),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&db)
    .await
    .expect("insert admin");
    pingwaf_server::ensure_system_sites(&db)
        .await
        .expect("seed system sites");

    let mut config = ServerConfig::default();
    config.http_addr = format!("127.0.0.1:{ADMIN_PORT}");
    config.grpc_addr = format!("127.0.0.1:{GRPC_PORT}");
    config.jwt_secret = "port-sites-api-test-secret".to_string();
    let state = AppState::new(db.clone(), config, AgentRegistry::new());
    let router = Router::new()
        .merge(sites::routes())
        .merge(virtual_sites::routes())
        .with_state(state);
    let token = create_token(
        user_id,
        "admin@example.com",
        "admin",
        0,
        "port-sites-api-test-secret",
        1,
    )
    .expect("mint token");
    Harness {
        db,
        router,
        token,
        user_id,
    }
}

impl Harness {
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {}", self.token));
        let payload = match body {
            Some(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(value.to_string())
            },
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(builder.body(payload).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
            .await
            .expect("body");
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn create_site(&self, name: &str, addr: &str, port: i32) -> Value {
        let (status, body) = self
            .call(
                "POST",
                "/sites",
                Some(json!({
                    "name": name,
                    "listen_addr": addr,
                    "listen_port": port,
                    "protocol": "http",
                    "target_tags": [],
                    "status": "active",
                    "unmatched_action": "not_found",
                    "custom_response": {},
                    "static_site": {},
                    "socket_opts": {},
                    "ip_acl_default": "allow",
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "create site: {body}");
        body
    }

    async fn create_pool(&self, site_id: &str, name: &str) -> String {
        let (status, body) = self
            .call(
                "POST",
                &format!("/sites/{site_id}/upstream-pools"),
                Some(json!({ "name": name, "lb_algorithm": "round_robin" })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "create pool: {body}");
        let pool_id = body["id"].as_str().expect("pool id").to_string();
        let (status, upstream) = self
            .call(
                "POST",
                &format!("/sites/{site_id}/upstreams"),
                Some(json!({
                    "address": "127.0.0.1:18101",
                    "weight": 1,
                    "tls": false,
                    "pool_id": pool_id,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "create upstream: {upstream}");
        pool_id
    }

    async fn create_vsite(
        &self,
        site_id: &str,
        payload: Value,
    ) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/sites/{site_id}/virtual-sites"),
            Some(payload),
        )
        .await
    }
}

fn vsite_body(
    name: &str,
    pool_id: &str,
    hosts: Value,
    is_default: bool,
) -> Value {
    json!({
        "name": name,
        "remark": "",
        "enabled": true,
        "priority": 100,
        "is_default": is_default,
        "hosts": hosts,
        "match_headers": [],
        "match_query": [],
        "match_cookies": [],
        "match_methods": [],
        "match_ip_ranges": [],
        "default_pool_id": pool_id,
        "static_site": {},
        "settings": {},
    })
}

#[tokio::test]
#[ignore = "needs PINGWAF_TEST_DB_URL pointing at a throwaway PostgreSQL"]
async fn port_sites_api_contract() {
    let h = setup().await;

    // ── system sites + list shape ────────────────────────────────────────
    let (status, list) =
        h.call("GET", "/sites?page=1&page_size=200", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let items = list["items"].as_array().expect("items");
    let system: Vec<&Value> = items
        .iter()
        .filter(|item| item["is_system"] == true)
        .collect();
    assert_eq!(system.len(), 2, "two system port sites: {list}");
    assert!(items.iter().all(|item| {
        item.get("listen_addr").is_some()
            && item.get("listen_port").is_some()
            && item.get("protocol").is_some()
            && item.get("is_system").is_some()
            && item.get("listener_state").is_some()
            && item.get("virtual_site_count").is_some()
    }));
    let http_system = system
        .iter()
        .find(|item| item["listen_port"] == 80)
        .expect("80 site");
    assert_eq!(http_system["protocol"], "http");
    assert_eq!(http_system["listener_state"], "synced");
    let https_system = system
        .iter()
        .find(|item| item["listen_port"] == 443)
        .expect("443 site");
    assert_eq!(https_system["protocol"], "https");

    // Seeding twice is idempotent.
    assert_eq!(pingwaf_server::ensure_system_sites(&h.db).await.unwrap(), 0);

    // ── system site cannot be deleted ────────────────────────────────────
    let system_id = http_system["id"].as_str().unwrap();
    let (status, body) =
        h.call("DELETE", &format!("/sites/{system_id}"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "site.system_protected");

    // ── reserved port → 422 site.port_reserved ───────────────────────────
    let (status, body) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "reserved",
                "listen_addr": "127.0.0.1",
                "listen_port": ADMIN_PORT,
                "protocol": "http",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "site.port_reserved");

    // ── create port site → pending, not applied yet ──────────────────────
    let site = h.create_site("main-site", "127.0.0.1", 19101).await;
    let site_id = site["id"].as_str().expect("site id").to_string();
    assert_eq!(site["listener_state"], "pending", "{site}");
    assert_eq!(site["listen_port"], 19101);
    assert_eq!(site["is_system"], false);
    let (status, detail) =
        h.call("GET", &format!("/sites/{site_id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["site"]["listener_state"], "pending");
    let row = site::Entity::find_by_id(Uuid::parse_str(&site_id).unwrap())
        .one(&h.db)
        .await
        .unwrap()
        .unwrap();
    assert!(!row.applied_enabled, "new listener not applied yet");

    // ── duplicate listener → 409 site.listener_conflict + details ────────
    let (status, body) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "conflict",
                "listen_addr": "127.0.0.1",
                "listen_port": 19101,
                "protocol": "http",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "site.listener_conflict");
    assert_eq!(
        body["error"]["details"]["conflict_site_id"],
        site_id.as_str()
    );

    // ── wildcard address overlaps a specific one on the same port ────────
    let (status, body) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "wildcard-conflict",
                "listen_addr": "0.0.0.0",
                "listen_port": 19101,
                "protocol": "http",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "site.listener_conflict");

    // ── validation: bad port / protocol / socket opts → 422 ──────────────
    for payload in [
        json!({"name": "bad-port", "listen_addr": "127.0.0.1", "listen_port": 70000}),
        json!({"name": "bad-proto", "listen_addr": "127.0.0.1", "listen_port": 19103, "protocol": "ftp"}),
        json!({"name": "bad-socket", "listen_addr": "127.0.0.1", "listen_port": 19103, "socket_opts": {"backlog": 0}}),
        json!({"name": "bad-socket-buf", "listen_addr": "127.0.0.1", "listen_port": 19103, "socket_opts": {"rcvbuf": 512}}),
        json!({"name": "bad-socket-filter", "listen_addr": "127.0.0.1", "listen_port": 19103, "socket_opts": {"accept_filter": "bogus"}}),
        json!({"name": "bad-addr", "listen_addr": "not-an-ip", "listen_port": 19103}),
    ] {
        let (status, body) = h.call("POST", "/sites", Some(payload)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    // Valid socket opts are accepted and persisted.
    let (status, body) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "sockets",
                "listen_addr": "127.0.0.1",
                "listen_port": 19104,
                "socket_opts": {
                    "backlog": 2048,
                    "rcvbuf": 4096,
                    "sndbuf": 0,
                    "so_keepalive": {"idle_secs": 30, "interval_secs": 10, "count": 5},
                    "accept_filter": "httpready",
                    "reuseport": true,
                    "fastopen": 10,
                    "ipv6only": false,
                    "deferred": false,
                    "proxy_protocol": false
                }
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["socket_opts"]["backlog"], 2048);

    // ── non-listener edit keeps listener_state; listener edit → pending ──
    let (status, body) = h
        .call(
            "PUT",
            &format!("/sites/{site_id}"),
            Some(json!({
                "ip_acl_default": "deny",
                "unmatched_action": "custom_response",
                "custom_response": {"status_code": 418, "body": "teapot"},
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["listener_state"], "pending", "create already pending");
    assert_eq!(body["ip_acl_default"], "deny");

    // ── virtual sites ────────────────────────────────────────────────────
    let pool_id = h.create_pool(&site_id, "pool-a").await;

    // Invalid regex host → 422 vhost.validation_failed with details.errors.
    let (status, body) = h
        .create_vsite(
            &site_id,
            vsite_body(
                "bad",
                &pool_id,
                json!([{"type": "regex", "value": "("}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "vhost.validation_failed");
    assert!(
        body["error"]["details"]["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty()),
        "{body}"
    );

    // Non-default with no matcher → 422.
    let (status, body) = h
        .create_vsite(&site_id, vsite_body("empty", &pool_id, json!([]), false))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "vhost.validation_failed");

    // Valid exact host.
    let host_a = "a.example.test";
    let (status, first) = h
        .create_vsite(
            &site_id,
            vsite_body(
                "exact",
                &pool_id,
                json!([{"type": "exact", "value": host_a}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let first_id = first["id"].as_str().unwrap().to_string();
    assert_eq!(first["hosts"][0]["value"], host_a);
    assert_eq!(first["route_count"], 0);

    // Duplicate exact host → 409 vhost.host_conflict.
    let (status, body) = h
        .create_vsite(
            &site_id,
            vsite_body(
                "dup",
                &pool_id,
                json!([{"type": "exact", "value": host_a}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "vhost.host_conflict");

    // Default virtual site, then a second one → 409 vhost.default_conflict.
    let (status, default) = h
        .create_vsite(
            &site_id,
            vsite_body("fallback", &pool_id, json!([]), true),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{default}");
    let fallback_id = default["id"].as_str().unwrap().to_string();
    let (status, body) = h
        .create_vsite(
            &site_id,
            vsite_body("fallback2", &pool_id, json!([]), true),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "vhost.default_conflict");

    // Empty default = catch-all.
    let (status, default_resp) =
        h.call("GET", &format!("/sites/{site_id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        default_resp["site"]["virtual_site_count"], 2,
        "two virtual sites: {default_resp}"
    );

    // ── routes on a virtual site ─────────────────────────────────────────
    let route_url = format!("/sites/{site_id}/virtual-sites/{first_id}/routes");
    let (status, body) = h
        .call(
            "POST",
            &route_url,
            Some(json!({
                "name": "bad-strip",
                "match_type": "exact",
                "path": "/x",
                "pool_id": pool_id,
                "strip_prefix": true,
                "enabled": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "strip on exact: {body}");

    let (status, route) = h
        .call(
            "POST",
            &route_url,
            Some(json!({
                "name": "api",
                "match_type": "prefix",
                "path": "/api",
                "priority": 100,
                "pool_id": pool_id,
                "strip_prefix": true,
                "set_headers": [{"name": "X-Test", "value": "1", "mode": "add"}],
                "enabled": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().unwrap().to_string();
    assert_eq!(route["set_headers"][0]["name"], "X-Test");
    assert_eq!(route["strip_prefix"], true);

    // List + detail + update + delete.
    let (status, routes) = h.call("GET", &route_url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(routes.as_array().unwrap().len(), 1);
    let (status, updated) = h
        .call(
            "PUT",
            &format!("{route_url}/{route_id}"),
            Some(json!({"priority": 200, "strip_prefix": false})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["priority"], 200);
    assert_eq!(updated["strip_prefix"], false);
    let (status, body) = h
        .call(
            "PUT",
            &format!("{route_url}/{route_id}"),
            Some(json!({"upstream_host": "forced.example.test"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["upstream_host"], "forced.example.test");

    // ── simulator ────────────────────────────────────────────────────────
    let (status, sim) = h
        .call(
            "POST",
            &format!("/sites/{site_id}/route-simulate"),
            Some(json!({
                "host": host_a,
                "method": "GET",
                "path": "/api/users?x=1",
                "headers": {},
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sim}");
    assert_eq!(sim["matched"], true, "{sim}");
    assert_eq!(sim["virtual_site"]["id"], first_id.as_str());
    assert_eq!(sim["route"]["id"], route_id.as_str());
    assert_eq!(sim["pool"]["id"], pool_id.as_str());
    assert_eq!(sim["normalized"]["path"], "/api/users");
    assert_eq!(sim["normalized"]["query"], "x=1");
    assert!(sim["trace"].as_array().is_some_and(|t| !t.is_empty()));

    // strip_prefix was turned off in the update above: path passes through.
    let (status, sim) = h
        .call(
            "POST",
            &format!("/sites/{site_id}/route-simulate"),
            Some(
                json!({"host": host_a, "method": "GET", "path": "/api/users"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sim}");
    assert_eq!(sim["normalized"]["upstream_path"], "/api/users");

    // Unknown host falls back to the default virtual site.
    let (status, sim) = h
        .call(
            "POST",
            &format!("/sites/{site_id}/route-simulate"),
            Some(json!({"host": "other.example.test", "method": "GET", "path": "/"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sim}");
    assert_eq!(sim["matched"], true);
    assert_eq!(sim["virtual_site"]["id"], fallback_id.as_str());
    assert_eq!(sim["route"], Value::Null);
    assert_eq!(sim["pool"]["id"], pool_id.as_str());

    // Delete route.
    let (status, _) = h
        .call("DELETE", &format!("{route_url}/{route_id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // ── reorder ──────────────────────────────────────────────────────────
    let (status, second) = h
        .create_vsite(
            &site_id,
            vsite_body(
                "second",
                &pool_id,
                json!([{"type": "exact", "value": "b.example.test"}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let second_id = second["id"].as_str().unwrap().to_string();
    let (status, body) = h
        .call(
            "PUT",
            &format!("/sites/{site_id}/virtual-sites/reorder"),
            Some(json!({"order": [&second_id, &first_id, &fallback_id]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items[0]["id"], second_id.as_str());
    assert_eq!(items[1]["id"], first_id.as_str());
    assert!(items[0]["priority"].as_i64() > items[1]["priority"].as_i64());

    // Reorder with a missing id → 422.
    let (status, body) = h
        .call(
            "PUT",
            &format!("/sites/{site_id}/virtual-sites/reorder"),
            Some(json!({"order": [second_id]})), // missing two ids
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // ── virtual-site certificate ─────────────────────────────────────────
    let ssl_url = format!("/sites/{site_id}/virtual-sites/{first_id}/ssl");
    let (status, body) = h.call("GET", &ssl_url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Value::Null);
    let (status, body) = h
        .call(
            "PUT",
            &ssl_url,
            Some(json!({
                "domain": host_a,
                "https_enabled": true,
                "self_signed": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["domain"], host_a);
    assert_eq!(body["virtual_site_id"], first_id.as_str());
    assert_eq!(body["https_enabled"], true);
    assert_eq!(body["has_certificate"], true);

    // ── apply state machine ──────────────────────────────────────────────
    let (status, apply) = h
        .call("POST", &format!("/sites/{site_id}/apply"), Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{apply}");
    assert_eq!(apply["state"], "applying");
    let generation = apply["generation"].as_str().expect("generation");
    assert!(!generation.is_empty());

    let row = site::Entity::find_by_id(Uuid::parse_str(&site_id).unwrap())
        .filter(site::Column::Id.eq(Uuid::parse_str(&site_id).unwrap()))
        .one(&h.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.listener_state, "applying");
    assert!(row.applied_enabled, "pending site is applied now");
    assert_eq!(row.listener_generation.as_deref(), Some(generation));

    // No agent has acknowledged yet: apply-status stays applying.
    let (status, status_body) = h
        .call("GET", &format!("/sites/{site_id}/apply-status"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["listener_state"], "applying");
    assert_eq!(status_body["generation"], generation);
    assert_eq!(status_body["agents"].as_array().unwrap().len(), 0);

    // Register an online agent (scope = all sites by default). Agents are
    // visible only while their API key exists.
    let now = chrono::Utc::now();
    let api_key_id = Uuid::new_v4();
    pingwaf_server::models::api_key::ActiveModel {
        id: Set(api_key_id),
        user_id: Set(h.user_id),
        name: Set("agent-key".to_string()),
        key_hash: Set("hash".to_string()),
        key_prefix: Set("pw_test".to_string()),
        permissions: Set(vec!["agent".to_string()]),
        expires_at: Set(None),
        last_used_at: Set(None),
        created_at: Set(now),
    }
    .insert(&h.db)
    .await
    .expect("insert api key");
    let agent_id = Uuid::new_v4();
    agent::ActiveModel {
        id: Set(agent_id),
        site_id: Set(None),
        site_scope: Set("all".to_string()),
        tags: Set(Vec::new()),
        acme_issuer: Set(false),
        hostname: Set("test-agent".to_string()),
        display_name: Set(None),
        ip_address: Set("127.0.0.1".to_string()),
        public_ip: Set(None),
        private_ip: Set(None),
        peer_ip: Set(None),
        peer_ip_seen_at: Set(None),
        version: Set(Some("test".to_string())),
        os_info: Set(None),
        cpu_cores: Set(None),
        memory_bytes: Set(None),
        total_memory_bytes: Set(None),
        used_memory_bytes: Set(None),
        process_rss_bytes: Set(None),
        status: Set("online".to_string()),
        api_key_id: Set(Some(api_key_id)),
        config_hash: Set(None),
        last_heartbeat: Set(Some(now)),
        last_config_sync_at: Set(None),
        last_policy_sync_at: Set(None),
        registered_at: Set(now),
        tunnel_ingress_addr: Set(None),
        tunnel_listener_addr: Set(None),
        tunnel_cert_sha256: Set(None),
        tunnel_listener_error: Set(None),
    }
    .insert(&h.db)
    .await
    .expect("insert agent");

    let (status, status_body) = h
        .call("GET", &format!("/sites/{site_id}/apply-status"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["listener_state"], "applying");
    assert_eq!(status_body["agents"].as_array().unwrap().len(), 1);
    assert_eq!(status_body["agents"][0]["id"], agent_id.to_string());
    assert_eq!(status_body["agents"][0]["state"], "applying");

    // The heartbeat handler records the agent's reported generation.
    pingwaf_server::models::agents::record_listener_report(
        &h.db,
        agent_id,
        Some(generation),
        None,
    )
    .await
    .expect("record report");

    let (status, status_body) = h
        .call("GET", &format!("/sites/{site_id}/apply-status"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["listener_state"], "synced", "{status_body}");
    assert_eq!(status_body["generation"], generation);
    assert_eq!(status_body["agents"][0]["state"], "synced");

    let row = site::Entity::find_by_id(Uuid::parse_str(&site_id).unwrap())
        .one(&h.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.listener_state, "synced");

    // An agent-reported listener error moves the site to failed.
    let (status, _) = h
        .call(
            "PUT",
            &format!("/sites/{site_id}"),
            Some(json!({"listen_port": 19105})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, apply) = h
        .call("POST", &format!("/sites/{site_id}/apply"), Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{apply}");
    let new_generation = apply["generation"].as_str().unwrap().to_string();
    assert_ne!(
        new_generation, generation,
        "listener change bumps generation"
    );
    pingwaf_server::models::agents::record_listener_report(
        &h.db,
        agent_id,
        Some(generation),
        Some("bind 127.0.0.1:19105: address already in use"),
    )
    .await
    .expect("record failure");
    let (status, status_body) = h
        .call("GET", &format!("/sites/{site_id}/apply-status"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["listener_state"], "failed", "{status_body}");
    assert!(
        status_body["error"]
            .as_str()
            .is_some_and(|error| error.contains("address already in use")),
        "{status_body}"
    );
    assert_eq!(status_body["agents"][0]["state"], "failed");

    // ── legacy API compatibility (T23): creates a vsite + pool ───────────
    let (status, legacy) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "legacy-site",
                "domain": "legacy.example.test",
                "upstream_address": "127.0.0.1:18102",
                "status": "active",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{legacy}");
    assert_eq!(legacy["listen_port"], 80, "legacy shape carries the system HTTP port");
    let legacy_site_id = legacy["id"].as_str().unwrap().to_string();
    let (status, vsites) = h
        .call(
            "GET",
            &format!("/sites/{legacy_site_id}/virtual-sites"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vsites}");
    let found = vsites["items"].as_array().is_some_and(|items| {
        items.iter().any(|vsite| {
            vsite["hosts"].as_array().is_some_and(|hosts| {
                hosts.iter().any(|host| {
                    host["type"] == "exact"
                        && host["value"] == "legacy.example.test"
                })
            })
        })
    });
    assert!(
        found,
        "legacy POST /sites must create a virtual site: {vsites}"
    );

    // ── virtual site deletion + site deletion ────────────────────────────
    let (status, _) = h
        .call(
            "DELETE",
            &format!("/sites/{site_id}/virtual-sites/{second_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) =
        h.call("DELETE", &format!("/sites/{site_id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let remaining = virtual_sites_model::Entity::find()
        .filter(
            virtual_sites_model::Column::SiteId
                .eq(Uuid::parse_str(&site_id).unwrap()),
        )
        .all(&h.db)
        .await
        .unwrap();
    assert!(remaining.is_empty(), "virtual sites cascade with the site");

    // Site owner recorded.
    let owned = site::Entity::find()
        .filter(site::Column::UserId.eq(h.user_id))
        .all(&h.db)
        .await
        .unwrap();
    assert!(!owned.is_empty());
}

#[tokio::test]
#[ignore = "needs PINGWAF_TEST_DB_URL pointing at a throwaway PostgreSQL"]
async fn site_snapshot_captures_virtual_sites_and_routes_and_rollback_restores_pool()
{
    use pingwaf_server::config_history::{self, VersionScope};

    let h = setup().await;

    // Legacy attach lands on the applied/synced system HTTP site and reports
    // the real listener port (`POST /sites {domain, upstream_address}`).
    let (status, legacy) = h
        .call(
            "POST",
            "/sites",
            Some(json!({
                "name": "legacy-sync",
                "domain": "legacy-sync.example.test",
                "upstream_address": "127.0.0.1:18102",
                "status": "active",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{legacy}");
    assert_eq!(legacy["listen_port"], 80, "legacy response listen_port");
    assert_eq!(legacy["listener_state"], "synced", "legacy target site state");

    let site = h.create_site("snap-site", "127.0.0.1", 18290).await;
    let site_id = site["id"].as_str().expect("site id").to_string();
    let site_uuid = Uuid::parse_str(&site_id).unwrap();
    let pool_a = h.create_pool(&site_id, "pool-a").await;
    let pool_b = h.create_pool(&site_id, "pool-b").await;
    let (status, vsite) = h
        .create_vsite(
            &site_id,
            vsite_body(
                "snap-api",
                &pool_a,
                json!([{"type": "exact", "value": "snap.example.test"}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{vsite}");
    let vsite_id = vsite["id"].as_str().expect("vsite id").to_string();
    let (status, route) = h
        .call(
            "POST",
            &format!("/sites/{site_id}/virtual-sites/{vsite_id}/routes"),
            Some(json!({
                "name": "api",
                "match_type": "prefix",
                "path": "/api",
                "pool_id": pool_a,
                "enabled": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().expect("route id").to_string();

    // Another site's rows must not leak into this site's snapshot.
    let other = h.create_site("other-site", "127.0.0.1", 18291).await;
    let other_id = other["id"].as_str().expect("other id").to_string();
    let other_pool = h.create_pool(&other_id, "other-pool").await;
    let (status, other_vsite) = h
        .create_vsite(
            &other_id,
            vsite_body(
                "other-api",
                &other_pool,
                json!([{"type": "exact", "value": "other.example.test"}]),
                false,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{other_vsite}");
    let other_vsite_id = other_vsite["id"].as_str().unwrap().to_string();
    let (status, other_route) = h
        .call(
            "POST",
            &format!(
                "/sites/{other_id}/virtual-sites/{other_vsite_id}/routes"
            ),
            Some(json!({
                "name": "other",
                "match_type": "prefix",
                "path": "/other",
                "pool_id": other_pool,
                "enabled": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{other_route}");
    let other_route_id = other_route["id"].as_str().unwrap().to_string();

    let snapshot =
        config_history::capture_site_snapshot(&h.db, site_uuid)
            .await
            .expect("capture site snapshot");
    let tables = snapshot["tables"].as_object().expect("tables object");
    let vsites = tables
        .get("virtual_sites")
        .and_then(Value::as_array)
        .expect("virtual_sites table captured");
    assert_eq!(vsites.len(), 1, "only this site's virtual sites: {vsites:?}");
    assert_eq!(vsites[0]["id"], vsite_id);
    let routes = tables
        .get("virtual_site_routes")
        .and_then(Value::as_array)
        .expect("virtual_site_routes table captured");
    assert_eq!(routes.len(), 1, "only this site's routes: {routes:?}");
    assert_eq!(routes[0]["id"], route_id);
    assert_eq!(routes[0]["virtual_site_id"], vsite_id);
    assert!(routes.iter().all(|row| row["id"] != other_route_id));

    // Rollback restores the vsite's default_pool_id to the snapshot value.
    let version_id =
        config_history::record_version(&h.db, VersionScope::Site(site_uuid), "api", Some("test@example.com"), "snap-pool-hash")
            .await
            .expect("record version")
            .expect("version row");
    let (status, updated) = h
        .call(
            "PUT",
            &format!("/sites/{site_id}/virtual-sites/{vsite_id}"),
            Some(vsite_body(
                "snap-api",
                &pool_b,
                json!([{"type": "exact", "value": "snap.example.test"}]),
                false,
            )),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["default_pool_id"], pool_b.as_str());
    let outcome = config_history::rollback(&h.db, version_id, Some("test@example.com"))
        .await
        .expect("rollback");
    assert_eq!(outcome.restored_version, version_id);
    let restored = virtual_sites_model::Entity::find_by_id(
        Uuid::parse_str(&vsite_id).unwrap(),
    )
    .one(&h.db)
    .await
    .unwrap()
    .expect("vsite still exists");
    assert_eq!(
        restored.default_pool_id.map(|id| id.to_string()),
        Some(pool_a.clone()),
        "rollback must restore the virtual site default_pool_id"
    );
    // Routes survive the rollback too (deleted and re-inserted through the
    // virtual-site scoped filter).
    let routes = site_routes::Entity::find()
        .filter(
            site_routes::Column::VirtualSiteId
                .eq(Uuid::parse_str(&vsite_id).unwrap()),
        )
        .all(&h.db)
        .await
        .unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].id.to_string(), route_id);
}
