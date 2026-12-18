//! PingWAF control plane server.
//!
//! This crate provides the central management plane for PingWAF:
//! - A REST API (Axum) consumed by the React dashboard
//! - A gRPC service (tonic) consumed by the edge agents
//! - PostgreSQL persistence via SeaORM with automatic migrations
//!
//! The public entry point is [`start_server`], which boots both listeners and
//! blocks until a shutdown signal is received.

pub mod ai;
pub mod api;
pub mod asn;
pub mod auth;
pub mod boot_history;
pub mod config;
pub mod config_backup;
pub mod config_backup_crypto;
pub mod config_backup_targets;
pub mod config_catalog;
pub mod config_history;
pub mod config_restore;
pub mod defaults;
pub mod es;
pub mod frontend;
pub mod grpc;
pub mod mcp;
pub mod migration;
pub mod models;
pub mod monitoring;
pub mod notify;
pub mod pki;
pub mod policy_merge;
pub mod site_cert;
pub mod subscription;
pub mod tls;
pub mod tls_posture;
pub mod tunnel_policy;
pub mod tunnel_token;

pub use config::ServerConfig;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use pingwaf_proto::control_plane::control_plane_server::ControlPlaneServer;
use sea_orm::{ConnectOptions, Database};
use sea_orm_migration::MigratorTrait;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;

use crate::api::state::AppState;

mod acme_state_sync;
mod site_cert_renewal;
use crate::es::{ensure_index_template, ElasticsearchClient};
use crate::grpc::{AgentRegistry, ControlPlaneService};
use crate::migration::Migrator;
use crate::models::{instance_setting, role, user};

/// Binds a TCP listener with `SO_REUSEPORT` on Unix.
///
/// All-in-one listener reconciliation starts the replacement while the old
/// process is still serving. The data-plane sockets are handed over through
/// pingora's upgrade socket, but the Axum admin port, the gRPC port (and
/// optionally the tunnel port) are not pingora listeners. `SO_REUSEPORT`
/// lets the replacement bind them alongside the old process; the old process
/// stops accepting and exits once its data plane has drained.
fn bind_tcp_reuseport(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let domain = if addr.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let socket = socket2::Socket::new(
        domain,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    let listener: std::net::TcpListener = socket.into();
    TcpListener::from_std(listener)
}

/// Starts the PingWAF control plane server.
///
/// This function:
/// 1. Validates the configuration
/// 2. Connects to PostgreSQL
/// 3. Runs pending schema migrations
/// 4. Seeds the default administrator account when the database is empty
/// 5. Boots the HTTP REST API and gRPC control plane in parallel
/// 6. Blocks until `SIGINT` / `SIGTERM`
pub async fn start_server(mut config: ServerConfig) -> anyhow::Result<()> {
    // ── 1. Validate ──────────────────────────────────────────────────────────
    config.validate()?;

    tracing::info!(
        http_addr = %config.http_addr,
        grpc_addr = %config.grpc_addr,
        db = %config.db_url_redacted(),
        "starting PingWAF control plane"
    );

    // ── 2. Connect to PostgreSQL ─────────────────────────────────────────────
    let mut opts = ConnectOptions::new(config.db_url.as_str());
    opts.max_connections(config.db_max_connections)
        .min_connections(config.db_min_connections)
        // A saturated pool used to make a 100-site sync wait out SQLx's
        // default acquire timeout (30s) before surfacing an error. Fail the
        // request sooner so the API/gRPC layer can return a bounded error and
        // the agent can retry, instead of pinning a request task.
        .acquire_timeout(Duration::from_secs(5))
        .sqlx_logging(true);

    let db = Database::connect(opts).await.map_err(|err| {
        anyhow::anyhow!("failed to connect to PostgreSQL: {err}")
    })?;
    tracing::info!("database connection established");

    // ── 3. Run migrations ────────────────────────────────────────────────────
    Migrator::up(&db, None)
        .await
        .map_err(|err| anyhow::anyhow!("migration failed: {err}"))?;
    tracing::info!("schema migrations applied");

    // Load the MaxMind ASN database (when one is configured) before the first
    // log batch arrives: the read is file I/O, so it runs on a blocking thread
    // rather than inside the ingestion path. A missing database is not an
    // error — `access_logs.asn` then stays NULL and the ASN ranking is empty.
    if let Err(error) = tokio::task::spawn_blocking(|| {
        crate::asn::warm();
        // The name mapping is also a lazy file read; warm it here so the first
        // analytics request never touches the filesystem.
        crate::asn::warm_names();
    })
    .await
    {
        tracing::warn!(%error, "ASN warm-up task failed");
    }

    // Apply retention at startup as well as in the daily monitor: a scope that
    // has not produced a new version recently must not keep expired rows.
    match config_history::prune_expired(&db).await {
        Ok(deleted) if deleted > 0 => {
            tracing::info!(
                deleted,
                "expired configuration versions pruned at startup"
            );
        },
        Ok(_) => {},
        Err(error) => {
            tracing::warn!(error = %error, "startup configuration-version prune failed");
        },
    }

    if let Err(error) = config_backup::reset_stale_uploads(&db).await {
        tracing::warn!(error = %error, "stale backup-upload recovery failed at startup");
    }
    if let Err(error) = config_backup::prune_backups(&db).await {
        tracing::warn!(error = %error, "startup backup-record prune failed");
    }

    // ── 3a. Record this start ───────────────────────────────────────────────
    // The control plane cannot announce its own death (an OOM kill runs no
    // code), so each start writes a row and the gap to the previous row is the
    // previous process's uptime. Best-effort: a control plane that cannot
    // record its own boot still has to serve traffic.
    // Kept for the stop row written at shutdown: the uptime it reports is the
    // gap between this timestamp and the moment the process is asked to leave.
    let started_at = chrono::Utc::now();
    match boot_history::record_boot(&db, boot_history::version(), &hostname())
        .await
    {
        Ok(row) => tracing::info!(
            booted_at = %row.booted_at,
            reason = %row.reason,
            previous_uptime_secs = ?row.previous_uptime_seconds,
            "control plane boot recorded"
        ),
        Err(err) => tracing::warn!(
            error = %err,
            "could not record the control plane boot"
        ),
    }

    // ── 3b. Pin the JWT secret for the life of the instance ────────────────
    resolve_jwt_secret(&db, &mut config).await?;

    // The tunnel session-token key is derived from the JWT secret, so it must
    // be initialised *after* `resolve_jwt_secret` replaced a public placeholder
    // with the persisted random secret. Deriving it before that point pinned
    // the signing key to the placeholder published in this repository: the
    // public half travels in every rule bundle, which made the private half
    // computable by anyone who knew a tunnel id.
    crate::tunnel_token::init(&config.jwt_secret);

    // ── 4. Seed default admin ────────────────────────────────────────────────
    seed_admin(&db, &config).await?;
    // The 80/443 system port sites: the migration seeds them only when users
    // already existed at migration time (a fresh database has none). Runs
    // after `seed_admin` and is idempotent across restarts.
    match ensure_system_sites(&db).await {
        Ok(created) if created > 0 => {
            tracing::info!(created, "seeded default system port sites");
        },
        Ok(_) => {},
        Err(err) => {
            tracing::warn!(
                error = %err,
                "could not seed the default system port sites"
            );
        },
    }
    // Best-effort like every seed: boot must not fail over the default group.
    if let Err(err) = defaults::seed_ip_group_defaults(&db).await {
        tracing::warn!(
            error = %err,
            "could not seed the built-in Cloudflare IP group"
        );
    }

    // ── 5. Parse addresses early (before config moves into Arc) ─────────────
    let http_addr: SocketAddr = config.http_addr.parse().map_err(|e| {
        anyhow::anyhow!("invalid http_addr '{}': {e}", config.http_addr)
    })?;
    let grpc_addr: SocketAddr = config.grpc_addr.parse().map_err(|e| {
        anyhow::anyhow!("invalid grpc_addr '{}': {e}", config.grpc_addr)
    })?;

    // ── 6. Build shared state ────────────────────────────────────────────────
    let agents = AgentRegistry::new();
    let shared_config = Arc::new(config);

    // ── 6b. Optional Elasticsearch log shipper ──────────────────────────────
    // Started only when configured and enabled. Any failure here is logged and
    // swallowed: the control plane must boot (PostgreSQL-only) even if ES is
    // down or misconfigured.
    let es_client = match shared_config.elasticsearch.as_ref() {
        Some(es_config) if es_config.is_active() => {
            match ElasticsearchClient::new(es_config.clone()).await {
                Ok(client) => {
                    let client = Arc::new(client);
                    if let Err(err) = ensure_index_template(&client).await {
                        tracing::warn!(
                            error = %err,
                            "could not install the elasticsearch index template"
                        );
                    }
                    Some(client)
                },
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        "failed to start the elasticsearch shipper, continuing without it"
                    );
                    None
                },
            }
        },
        _ => None,
    };

    // Shared by the gRPC service (which fills it from agent heartbeats) and the
    // REST API (which serves `/api/v1/cache/status` from it).
    let cache_status = crate::grpc::CacheStatusRegistry::new();

    // ── 6c. Control plane HTTPS ─────────────────────────────────────────────
    // The dashboard is served over TLS so browsers treat it as a secure origin
    // (WebAuthn passkeys refuse plain http outside localhost). The certificate
    // is stored in the database and handed to the listener here, before it
    // starts accepting; a later upload swaps it in place.
    let control_tls =
        Arc::new(tls::ControlPlaneTls::new(shared_config.tls_enabled));

    let state = AppState {
        db: db.clone(),
        config: shared_config.clone(),
        agents: agents.clone(),
        es: es_client.clone(),
        cache_status: cache_status.clone(),
        control_tls: control_tls.clone(),
        protection: Arc::new(api::self_protection::SelfProtection::new()),
    };

    // All-in-one: the embedded data plane issues ACME certificates into its
    // local acme_state.toml. Mirror them into site_certificates so every
    // agent receives the PEM instead of each trying (and failing) its own
    // HTTP-01 order. A server-only deployment has no path and skips this.
    if let Some(path) = shared_config.acme_state_path.as_deref() {
        acme_state_sync::spawn(state.clone(), std::path::PathBuf::from(path));
    }

    // ── 6d. Control plane self-protection ───────────────────────────────────
    // Load the initial policy (access log, IP allowlist, WAF), start the log
    // writer and the background refresher; the latter is what picks up edits
    // made by another process, e.g. the `pingwaf security` CLI.
    match api::self_protection::refresh(&db).await {
        Ok(policy) => {
            tracing::info!(
                access_log_enabled = policy.access_log_enabled,
                allowlist_enabled = policy.allowlist_enabled,
                waf_enabled = policy.waf_enabled,
                "control plane self-protection loaded"
            );
            state.protection.store(policy);
        },
        Err(err) => tracing::warn!(
            error = %err,
            "could not load control plane protection settings; starting with protection disabled"
        ),
    }
    state.protection.spawn_writer(db.clone());
    let _protection_handle =
        api::self_protection::start_refresh_task(state.clone());

    // ── 6e. Observation mode watcher ────────────────────────────────────────
    // Picks up `defense_settings` edits made by another process (the
    // `pingwaf mode` CLI) and fans them out to the agents.
    let _defense_watch_handle =
        api::defense::start_watch_task(state.clone()).await;

    // ── 6f. Notification system ─────────────────────────────────────────────
    // Installed once so REST handlers and the gRPC ingest can raise alerts
    // without threading a handle through every constructor. The reload loop
    // picks up channel edits (including from another instance), and the
    // self-monitor watches the control plane host's own resources.
    let notify_manager = notify::init(db.clone());
    notify_manager.reload().await;
    let _notify_reload_handle = start_notify_reload_loop(state.clone());
    let _self_monitor_handle = notify::self_monitor::start(state.clone());

    if control_tls.is_enabled() {
        match api::system_tls::load_active_certificate(&state).await {
            Ok(Some(certificate)) => tracing::info!(
                subject = %certificate.subject_dn,
                expires = %certificate.not_after,
                "control plane HTTPS enabled with the stored certificate"
            ),
            Ok(None) => {
                let certificate =
                    api::system_tls::bootstrap_self_signed(&state).await?;
                tracing::warn!(
                    subject = %certificate.subject_dn,
                    "control plane HTTPS enabled with a freshly generated \
                     self-signed certificate; upload a real one from \
                     Settings → Control plane HTTPS"
                );
            },
            Err(err) => {
                // A stored certificate that cannot be loaded must not take the
                // console down: generate a fresh self-signed pair (the old row
                // is kept for inspection) and say so loudly.
                tracing::error!(
                    error = %err,
                    "the stored control plane certificate could not be loaded, \
                     falling back to a self-signed one"
                );
                api::system_tls::bootstrap_self_signed(&state).await?;
            },
        }
    } else {
        tracing::warn!(
            "control plane HTTPS is disabled; passkeys require a secure origin, \
             so terminate TLS in front of this listener"
        );
    }

    // ── 7. HTTP (Axum) ───────────────────────────────────────────────────────
    let http_listener = bind_tcp_reuseport(http_addr).map_err(|err| {
        anyhow::anyhow!("failed to bind HTTP address {http_addr}: {err}")
    })?;
    let router = api::build_router(state.clone());
    if control_tls.is_enabled() {
        tracing::info!(%http_addr, "REST API and dashboard listening (HTTPS)");
    } else {
        tracing::info!(%http_addr, "REST API and dashboard listening (HTTP)");
    }

    // ── 8. gRPC (tonic) ──────────────────────────────────────────────────────
    let grpc_listener = bind_tcp_reuseport(grpc_addr).map_err(|err| {
        anyhow::anyhow!("failed to bind gRPC address {grpc_addr}: {err}")
    })?;

    let mut grpc_builder = tonic::transport::Server::builder();
    if shared_config.grpc_tls_enabled() {
        match (&shared_config.grpc_tls_cert, &shared_config.grpc_tls_key) {
            (Some(cert_path), Some(key_path)) => {
                let cert =
                    std::fs::read_to_string(cert_path).map_err(|err| {
                        anyhow::anyhow!(
                        "failed to read gRPC TLS certificate {cert_path}: {err}"
                    )
                    })?;
                let key = std::fs::read_to_string(key_path).map_err(|err| {
                    anyhow::anyhow!(
                        "failed to read gRPC TLS key {key_path}: {err}"
                    )
                })?;
                grpc_builder = configure_grpc_tls(grpc_builder, &cert, &key)?;
                tracing::info!(
                    %grpc_addr,
                    "gRPC control plane listening (TLS, configured certificate)"
                );
            },
            (None, None) => {
                // Default TLS mode without explicit certificate files: serve the
                // certificate the console uses, generating a self-signed pair on
                // first boot. Agents pin it through `server_ca_cert` (or the CA
                // the all-in-one mode injects inline).
                let row = match api::system_tls::load_active_certificate(&state)
                    .await
                {
                    Ok(Some(row)) => Some(row),
                    Ok(None) => None,
                    Err(err) => {
                        // A stored certificate that cannot be loaded must not
                        // take the control plane down: a fresh self-signed
                        // pair replaces it (the old row stays for inspection).
                        tracing::error!(
                            error = %err,
                            "the stored control plane certificate could not \
                             be loaded for gRPC, falling back to a self-signed one"
                        );
                        None
                    },
                };
                let row = match row {
                    Some(row) => row,
                    None => {
                        api::system_tls::bootstrap_self_signed(&state).await?
                    },
                };
                let source = row.source.clone();
                grpc_builder = configure_grpc_tls(
                    grpc_builder,
                    &row.cert_pem,
                    &row.key_pem,
                )?;
                tracing::info!(
                    %grpc_addr,
                    certificate_source = %source,
                    "gRPC control plane listening (TLS)"
                );
            },
            _ => {
                return Err(anyhow::anyhow!(
                    "grpc_tls_cert and grpc_tls_key must be configured together"
                ));
            },
        }
    } else {
        tracing::warn!(
            %grpc_addr,
            "gRPC control plane is running without TLS (degraded); \
             agent traffic is plaintext — set grpc_tls_mode = \"tls\" to encrypt it"
        );
    }

    let control_plane_service = ControlPlaneService::new(
        db.clone(),
        shared_config.clone(),
        agents.clone(),
        es_client.clone(),
        cache_status,
    );
    // A full-site bundle can exceed tonic's 4 MiB defaults (a large global IP
    // group alone is ~1.5 MB per copy); raise both directions and negotiate
    // Zstd, which the agent client also enables.
    let grpc_server = ControlPlaneServer::new(control_plane_service)
        .max_decoding_message_size(pingwaf_proto::MAX_GRPC_MESSAGE_SIZE)
        .max_encoding_message_size(pingwaf_proto::MAX_GRPC_MESSAGE_SIZE)
        .accept_compressed(tonic::codec::CompressionEncoding::Zstd)
        .send_compressed(tonic::codec::CompressionEncoding::Zstd);

    // ── 9. Start agent health monitor ───────────────────────────────────────
    let monitor_config =
        monitoring::MonitorConfig::from_server_config(&shared_config);
    let _monitor_handle = monitoring::start_health_monitor(
        db.clone(),
        shared_config.clone(),
        monitor_config,
        agents.clone(),
    );

    // ── 9b. Start the IP group subscription scheduler ───────────────────────
    // Seed the built-in snapshot groups first so a fresh install boots with
    // current Google/Yandex ranges; failures are non-fatal (logged).
    if let Err(err) = api::ip_groups::seed_builtin_groups(&db).await {
        tracing::warn!(
            error = %err,
            "failed to seed built-in IP group subscriptions"
        );
    }
    let _sync_handle =
        api::ip_groups::start_subscription_sync_scheduler(state.clone());

    // ── 9c. Start the log retention sweeper ─────────────────────────────────
    let _retention_handle = api::logs::start_retention_scheduler(state.clone());

    // ── 9d. Start the certificate expiry scanner ────────────────────────────
    let _cert_expiry_handle = notify::cert_expiry::start(db.clone());

    // ── 9e. Issue and renew the generated site certificates ─────────────────
    // A site that enables HTTPS with the self-signed mode used to push a TLS
    // listener with no certificate, so every handshake failed. The same scan
    // also repairs the rows a previous version left without material — a site
    // whose selected certificate or ACME order never delivered (issue #132) —
    // by issuing the generated fallback leaf. Run it before the first config
    // push, and keep it renewed from here on.
    match site_cert_renewal::reconcile(&state).await {
        Ok(0) => {},
        Ok(count) => {
            tracing::info!(count, "issued self-signed site certificates")
        },
        Err(err) => tracing::warn!(
            error = %err,
            "self-signed certificate reconcile failed"
        ),
    }
    let _site_cert_handle = site_cert_renewal::spawn(state.clone());

    // ── 10. Spawn and wait for shutdown ─────────────────────────────────────
    // Both servers are spawned so a control-plane drain (zero-downtime
    // listener handover) can close their listeners and finish in-flight
    // requests WITHOUT returning from `start_server`: the old process must
    // stay alive until pingora has handed its listening fds to the
    // replacement. The process exits through pingora's graceful-upgrade path.
    let http_task = tokio::spawn({
        let control_tls = control_tls.clone();
        async move {
            if let Err(err) =
                serve_http(http_listener, router, control_tls).await
            {
                tracing::error!(error = %err, "HTTP server error");
            }
        }
    });
    let grpc_task = tokio::spawn(async move {
        if let Err(err) = grpc_builder
            .add_service(grpc_server)
            .serve_with_incoming_shutdown(
                TcpListenerStream::new(grpc_listener),
                shutdown_wait(),
            )
            .await
        {
            tracing::error!(error = %err, "gRPC server error");
        }
    });

    tokio::select! {
        _ = shutdown_signal() => {
            // Real shutdown: both servers also observe the signal through
            // `shutdown_wait()` and finish their in-flight requests.
            let _ = tokio::join!(http_task, grpc_task);
        }
        _ = control_plane_drain_requested() => {
            tracing::info!(
                "control plane draining listeners for listener handover"
            );
            // Stop accepting new connections, let in-flight requests finish.
            let _ = tokio::join!(http_task, grpc_task);
            tracing::info!(
                "control plane listeners closed; waiting for the handover process to exit"
            );
            // Pingora exits this process after the graceful-upgrade drain;
            // returning here would shut the all-in-one agent down too early,
            // before its sockets have been handed over.
            std::future::pending::<()>().await;
        }
    }

    // ── 10a. Record the clean stop ──────────────────────────────────────────
    // Written *before* the rest of the shutdown so a slow Elasticsearch flush
    // cannot cost the row. This is what tells the next start that this process
    // was asked to stop rather than killed: the gap between two boots cannot
    // say, because a redeploy and a crash are both followed by a start seconds
    // later. Best-effort — a control plane that cannot write it still exits.
    if let Err(err) =
        boot_history::record_stop(&db, &hostname(), started_at).await
    {
        tracing::warn!(error = %err, "could not record the clean shutdown");
    }

    // ── 11. Graceful Elasticsearch shutdown ─────────────────────────────────
    // Flush any buffered documents and stop the background tasks before exit.
    if let Some(client) = es_client {
        if let Err(err) = client.shutdown().await {
            tracing::warn!(error = %err, "elasticsearch shipper did not shut down cleanly");
        }
    }

    tracing::info!("PingWAF control plane shut down");
    Ok(())
}

/// Reloads the notification channels and settings every minute, so edits made
/// outside this process (the CLI, another instance) are picked up.
/// The machine this control plane is running on, as `/etc/hostname` reports
/// it, falling back to `HOSTNAME` / `COMPUTERNAME`.
///
/// Same resolution the agent uses, so a control plane and an agent on one host
/// agree on its name. Recorded with each boot so a move between hosts is
/// visible in the history rather than implied.
fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|value| value.trim().to_string())
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "unknown".to_string())
}

fn start_notify_reload_loop(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            if let Some(manager) = notify::global() {
                manager.reload().await;
            }
            let _ = &state;
        }
    })
}

/// Pins the JWT signing secret for the lifetime of the instance.
///
/// The project is open source, so the built-in default secret is public and
/// must never secure a real deployment. When the operator did not configure a
/// secret, a random one is generated on first boot and persisted in
/// `instance_settings`; every later boot reuses it. Explicit configuration
/// always wins.
async fn resolve_jwt_secret(
    db: &sea_orm::DatabaseConnection,
    config: &mut ServerConfig,
) -> anyhow::Result<()> {
    use sea_orm::{ActiveModelTrait, EntityTrait, Set};

    const JWT_SECRET_KEY: &str = "jwt_secret";

    if !config.uses_default_jwt_secret() {
        return Ok(());
    }

    tracing::warn!(
        "JWT secret is the public placeholder; a random secret is persisted \
         and used instead"
    );

    let existing = instance_setting::Entity::find_by_id(JWT_SECRET_KEY)
        .one(db)
        .await?;
    if let Some(row) = existing {
        config.jwt_secret = row.value;
        tracing::info!("reusing the JWT secret generated on first boot");
        return Ok(());
    }

    // 256 bits of entropy from two UUIDv4 payloads, the same generator the
    // API keys use.
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    instance_setting::ActiveModel {
        key: Set(JWT_SECRET_KEY.to_string()),
        value: Set(secret.clone()),
        updated_at: Set(chrono::Utc::now()),
    }
    .insert(db)
    .await?;
    config.jwt_secret = secret;
    tracing::info!("generated and persisted a random JWT secret (first boot)");
    Ok(())
}

/// Ensures the two system port sites (`0.0.0.0:80` HTTP and `0.0.0.0:443`
/// HTTPS) exist. The `000130` migration only seeds them when a user already
/// exists; a fresh database gets its admin from `seed_admin` and its system
/// sites here. Idempotent: a restart finds both rows and changes nothing.
///
/// Returns the number of sites created (0, 1 or 2).
pub async fn ensure_system_sites(
    db: &sea_orm::DatabaseConnection,
) -> Result<usize, sea_orm::DbErr> {
    use crate::models::site;
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set,
        TransactionTrait,
    };

    let users = user::Entity::find().all(db).await?;
    // Earliest admin, otherwise earliest user; the hidden `system` principal
    // is never an owner.
    let owner = users
        .iter()
        .filter(|user| user.role != role::SYSTEM)
        .min_by_key(|user| {
            (user.role != role::ADMIN, user.created_at, user.id)
        });
    let Some(owner) = owner else {
        return Ok(0);
    };

    let mut created = 0usize;
    for (port, protocol, name) in [
        (80i32, "http", "默认 HTTP (80)"),
        (443i32, "https", "默认 HTTPS (443)"),
    ] {
        // One transaction per site: a lost insert race aborts only that
        // transaction, leaving the other site's seed unaffected.
        let txn = db.begin().await?;
        let existing = site::Entity::find()
            .filter(site::Column::ListenAddr.eq("0.0.0.0"))
            .filter(site::Column::ListenPort.eq(port))
            .one(&txn)
            .await?;
        if let Some(existing) = existing {
            // A system site created before migration 000132 (or by a fresh
            // seed that raced) must still own its port row.
            let has_port = crate::models::site_ports::Entity::find()
                .filter(
                    crate::models::site_ports::Column::SiteId.eq(existing.id),
                )
                .one(&txn)
                .await?
                .is_some();
            if !has_port {
                let now = chrono::Utc::now();
                crate::models::site_ports::ActiveModel {
                    id: Set(uuid::Uuid::new_v4()),
                    site_id: Set(existing.id),
                    listen_addr: Set("0.0.0.0".to_string()),
                    listen_port: Set(port),
                    protocol: Set(protocol.to_string()),
                    socket_opts: Set(serde_json::json!({})),
                    enabled: Set(true),
                    applied: Set(true),
                    applied_listen_addr: Set(Some("0.0.0.0".to_string())),
                    applied_listen_port: Set(Some(port)),
                    applied_protocol: Set(Some(protocol.to_string())),
                    applied_socket_opts: Set(Some(serde_json::json!({}))),
                    pending_delete: Set(false),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(&txn)
                .await?;
            }
            txn.commit().await?;
            continue;
        }
        let now = chrono::Utc::now();
        let id = uuid::Uuid::new_v4();
        let insert = site::ActiveModel {
            id: Set(id),
            user_id: Set(owner.id),
            name: Set(name.to_string()),
            domain: Set(String::new()),
            alternate_domains: Set(Vec::new()),
            target_tags: Set(Vec::new()),
            status: Set(crate::models::site_status::ACTIVE.to_string()),
            plan: Set("free".to_string()),
            cache_quota_mb: Set(crate::defaults::DEFAULT_CACHE_QUOTA_MB),
            cache_max_file_size_mb: Set(None),
            cache_type_limits_mb: Set(None),
            cache_type_policy: Set(None),
            image_optimization: Set(None),
            response_compression_enabled: Set(false),
            trust_proxy_headers: Set(false),
            trusted_header: Set(
                crate::models::trusted_header::DEFAULT.to_string()
            ),
            trust_last_hop: Set(true),
            failover_policy: Set("inherit".to_string()),
            trusted_proxy_ranges: Set(Vec::new()),
            trusted_proxy_group_ids: Set(Vec::new()),
            forwarded_headers: Set("append".to_string()),
            origin_verify_cert: Set(None),
            downstream_timeout_secs: Set(
                crate::defaults::DEFAULT_SITE_DOWNSTREAM_TIMEOUT_SECS,
            ),
            response_replace: Set(None),
            listen_addr: Set("0.0.0.0".to_string()),
            listen_port: Set(port),
            protocol: Set(protocol.to_string()),
            is_system: Set(true),
            unmatched_action: Set(
                crate::models::unmatched_action::NOT_FOUND.to_string()
            ),
            custom_response: Set(serde_json::json!({})),
            static_site: Set(serde_json::json!({})),
            socket_opts: Set(serde_json::json!({})),
            ip_acl_default: Set(
                crate::models::ip_acl_default::ALLOW.to_string()
            ),
            https_redirect: Set(false),
            applied_listen_addr: Set(Some("0.0.0.0".to_string())),
            applied_listen_port: Set(Some(port)),
            applied_protocol: Set(Some(protocol.to_string())),
            applied_socket_opts: Set(Some(serde_json::json!({}))),
            applied_enabled: Set(true),
            listener_state: Set(
                crate::models::listener_state::SYNCED.to_string()
            ),
            listener_error: Set(None),
            listener_generation: Set(None),
            listener_requested_at: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        };
        match insert.insert(&txn).await {
            Ok(site_row) => {
                crate::models::site_ports::ActiveModel {
                    id: Set(uuid::Uuid::new_v4()),
                    site_id: Set(site_row.id),
                    listen_addr: Set("0.0.0.0".to_string()),
                    listen_port: Set(port),
                    protocol: Set(protocol.to_string()),
                    socket_opts: Set(serde_json::json!({})),
                    enabled: Set(true),
                    applied: Set(true),
                    applied_listen_addr: Set(Some("0.0.0.0".to_string())),
                    applied_listen_port: Set(Some(port)),
                    applied_protocol: Set(Some(protocol.to_string())),
                    applied_socket_opts: Set(Some(serde_json::json!({}))),
                    pending_delete: Set(false),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(&txn)
                .await?;
                txn.commit().await?;
                created += 1;
            },
            // A concurrent boot inserted the same listener first; the unique
            // index decides and this is still an idempotent start.
            Err(err) if err.to_string().contains("duplicate key") => {
                txn.rollback().await?;
            },
            Err(err) => {
                let _ = txn.rollback().await;
                return Err(err);
            },
        }
    }
    Ok(created)
}

/// Seeds the default administrator account if no console account exists yet,
/// then ensures the hidden system principal and reassigns machine keys to it.
async fn seed_admin(
    db: &sea_orm::DatabaseConnection,
    config: &ServerConfig,
) -> anyhow::Result<()> {
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

    let count = user::Entity::find()
        .filter(user::Column::Role.ne(role::SYSTEM))
        .count(db)
        .await?;
    if count > 0 {
        tracing::debug!(
            users = count,
            "console users already exist, skipping admin seed"
        );
    } else {
        // Check if the configured admin already exists (idempotent restart).
        let existing = user::Entity::find()
            .filter(user::Column::Email.eq(&config.default_admin_email))
            .filter(user::Column::Role.ne(role::SYSTEM))
            .one(db)
            .await?;
        if existing.is_none() {
            let password_hash = auth::hash_password(
                &config.default_admin_password,
            )
            .map_err(|err| {
                anyhow::anyhow!("failed to hash admin password: {err}")
            })?;

            let now = chrono::Utc::now();
            let admin = user::ActiveModel {
                id: sea_orm::Set(uuid::Uuid::new_v4()),
                email: sea_orm::Set(config.default_admin_email.clone()),
                password_hash: sea_orm::Set(password_hash),
                auth_source: sea_orm::Set(
                    crate::models::auth_source::LOCAL.to_string(),
                ),
                break_glass: sea_orm::Set(false),
                name: sea_orm::Set(Some("Administrator".to_string())),
                role: sea_orm::Set(role::ADMIN.to_string()),
                disabled: sea_orm::Set(false),
                // The default password ships in the repository: force a change on
                // first login.
                must_change_password: sea_orm::Set(true),
                token_version: sea_orm::Set(0),
                created_at: sea_orm::Set(now),
                updated_at: sea_orm::Set(now),
            };

            use sea_orm::ActiveModelTrait;
            admin.insert(db).await?;

            if config.default_admin_password == config::DEFAULT_ADMIN_PASSWORD {
                tracing::warn!(
                    email = %config.default_admin_email,
                    "default administrator credentials are active; the dashboard \
                     forces a password change at first login"
                );
            }

            tracing::info!(
                email = %config.default_admin_email,
                "default administrator account created"
            );
        }
    }

    seed_system_user(db).await?;
    Ok(())
}

/// Returns the hidden service account that owns deployment-level machine
/// credentials, creating it on first boot.
///
/// The account has role `system`: it authenticates API keys but cannot sign in
/// to the console and is hidden from user management. Keeping bootstrap and
/// enrollment keys under it means disabling or renaming an administrator can
/// no longer strand the embedded agent or an enrolled edge.
pub async fn seed_system_user(
    db: &sea_orm::DatabaseConnection,
) -> anyhow::Result<user::Model> {
    use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter};

    use crate::models::auth_source;

    if let Some(existing) = user::Entity::find()
        .filter(user::Column::Role.eq(role::SYSTEM))
        .one(db)
        .await?
    {
        reassign_system_agent_keys(db, existing.id).await?;
        return Ok(existing);
    }

    let mut email = "system@pingwaf.local".to_string();
    let taken = user::Entity::find()
        .filter(user::Column::Email.eq(email.clone()))
        .one(db)
        .await?;
    if taken.is_some() {
        email =
            format!("system+{}@pingwaf.local", uuid::Uuid::new_v4().simple());
    }

    // The password is random and never surfaced: this account only exists to
    // own machine credentials and is rejected by every console login path.
    let password = crate::api::keys::generate_key();
    let password_hash = auth::hash_password(&password).map_err(|err| {
        anyhow::anyhow!("failed to hash system account password: {err}")
    })?;
    let now = chrono::Utc::now();
    let created = user::ActiveModel {
        id: sea_orm::Set(uuid::Uuid::new_v4()),
        email: sea_orm::Set(email.clone()),
        password_hash: sea_orm::Set(password_hash),
        auth_source: sea_orm::Set(auth_source::LOCAL.to_string()),
        break_glass: sea_orm::Set(false),
        name: sea_orm::Set(Some("System".to_string())),
        role: sea_orm::Set(role::SYSTEM.to_string()),
        disabled: sea_orm::Set(false),
        must_change_password: sea_orm::Set(true),
        token_version: sea_orm::Set(0),
        created_at: sea_orm::Set(now),
        updated_at: sea_orm::Set(now),
    }
    .insert(db)
    .await?;
    tracing::info!(
        user_id = %created.id,
        email = %email,
        "system service account created for machine credentials"
    );
    reassign_system_agent_keys(db, created.id).await?;
    Ok(created)
}

/// Moves the system-minted agent keys (all-in-one bootstrap and enrollment
/// keys) to the system principal without rotating their hashes, so existing
/// agent rows keep their identity.
async fn reassign_system_agent_keys(
    db: &sea_orm::DatabaseConnection,
    system_user_id: uuid::Uuid,
) -> anyhow::Result<()> {
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, Set,
    };

    use crate::api::keys::{AGENT_ENROLLMENT_PREFIX, BOOTSTRAP_KEY_NAME};
    use crate::models::api_key;

    let keys = api_key::Entity::find()
        .filter(
            Condition::any()
                .add(api_key::Column::Name.eq(BOOTSTRAP_KEY_NAME))
                .add(
                    api_key::Column::Name.starts_with(AGENT_ENROLLMENT_PREFIX),
                ),
        )
        .all(db)
        .await?;
    for row in keys {
        if row.user_id == system_user_id {
            continue;
        }
        let key_id = row.id;
        let mut active: api_key::ActiveModel = row.into();
        active.user_id = Set(system_user_id);
        active.update(db).await?;
        tracing::info!(
            %key_id,
            "reassigned system agent key to the system principal"
        );
    }
    Ok(())
}

/// Full bootstrap for all-in-one mode: connect to the database, run
/// migrations, seed the admin user, and create a bootstrap API key.
/// Returns the plaintext API key for the embedded agent.
pub async fn bootstrap_and_seed_api_key(
    config: &ServerConfig,
) -> anyhow::Result<String> {
    let mut opts = ConnectOptions::new(config.db_url.as_str());
    opts.max_connections(2).sqlx_logging(false);

    let db = Database::connect(opts).await.map_err(|err| {
        anyhow::anyhow!("bootstrap: failed to connect to PostgreSQL: {err}")
    })?;

    Migrator::up(&db, None)
        .await
        .map_err(|err| anyhow::anyhow!("bootstrap: migration failed: {err}"))?;

    seed_admin(&db, config).await?;
    // The embedded agent starts before `start_server` seeds the 80/443 system
    // port sites; create them here too so its first config snapshot has them.
    if let Err(err) = ensure_system_sites(&db).await {
        tracing::warn!(error = %err, "could not seed the default system port sites");
    }
    seed_bootstrap_api_key(&db).await
}

/// Resolves the CA PEM the embedded agent pins for the local gRPC listener.
///
/// All-in-one mode serves gRPC over TLS by default with the certificate the
/// console uses, so the agent needs that certificate as its trust anchor.
/// Explicit certificate files win; otherwise the stored control plane
/// certificate is used, generating (and persisting) a self-signed pair on
/// first boot — `start_server` later picks the same row up. Returns `None`
/// when the gRPC listener runs without TLS.
pub async fn embedded_agent_ca_pem(
    config: &ServerConfig,
) -> anyhow::Result<Option<String>> {
    if !config.grpc_tls_enabled() {
        return Ok(None);
    }
    if let Some(cert_path) = &config.grpc_tls_cert {
        let pem = std::fs::read_to_string(cert_path).map_err(|err| {
            anyhow::anyhow!(
                "failed to read gRPC TLS certificate {cert_path}: {err}"
            )
        })?;
        return Ok(Some(pem));
    }

    let mut opts = ConnectOptions::new(config.db_url.as_str());
    opts.max_connections(2).sqlx_logging(false);
    let db = Database::connect(opts).await.map_err(|err| {
        anyhow::anyhow!("bootstrap: failed to connect to PostgreSQL: {err}")
    })?;

    use crate::models::{control_plane_certificate, tls_source};
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
        Set,
    };

    match control_plane_certificate::Entity::find()
        .filter(control_plane_certificate::Column::IsActive.eq(true))
        .order_by_desc(control_plane_certificate::Column::CreatedAt)
        .one(&db)
        .await?
    {
        Some(row) => Ok(Some(row.cert_pem)),
        None => {
            let sans = config.effective_tls_sans();
            let material = crate::pki::tls::generate_self_signed(
                config::DEFAULT_TLS_COMMON_NAME,
                &sans,
                crate::api::system_tls::DEFAULT_SELF_SIGNED_DAYS,
            )
            .map_err(|err| anyhow::anyhow!("{err}"))?;
            let key_pem = material.key_pem.clone().ok_or_else(|| {
                anyhow::anyhow!("the generated key is missing")
            })?;
            let meta = &material.meta;
            control_plane_certificate::ActiveModel {
                id: Set(uuid::Uuid::new_v4()),
                source: Set(tls_source::SELF_SIGNED.to_string()),
                cert_pem: Set(material.cert_pem.clone()),
                key_pem: Set(key_pem),
                subject_dn: Set(meta.subject_dn.clone()),
                common_name: Set(meta.common_name.clone()),
                sans: Set(serde_json::json!(sans)),
                serial: Set(meta.serial.clone()),
                fingerprint_sha256: Set(meta.fingerprint_sha256.clone()),
                not_before: Set(crate::api::mtls::to_utc(meta.not_before)),
                not_after: Set(crate::api::mtls::to_utc(meta.not_after)),
                is_active: Set(true),
                created_by: Set(None),
                created_at: Set(chrono::Utc::now()),
            }
            .insert(&db)
            .await?;
            tracing::info!(
                "generated the first self-signed control plane certificate \
                 (all-in-one bootstrap)"
            );
            Ok(Some(material.cert_pem))
        },
    }
}

use crate::api::keys::BOOTSTRAP_KEY_NAME;
const BOOTSTRAP_KEY_FILE: &str = "/var/lib/pingwaf/bootstrap_api_key";

/// Seeds a bootstrap API key for all-in-one mode.
///
/// The plaintext is persisted in the data dir and reused across restarts:
/// agent rows are re-identified by (hostname, api_key_id), so rotating the
/// key on every startup would strand the previous agent row as an offline
/// ghost. Rotation only happens when the key file and the database row
/// disagree (first boot, row deleted from the UI, restored database).
/// Returns the plaintext key value.
pub async fn seed_bootstrap_api_key(
    db: &sea_orm::DatabaseConnection,
) -> anyhow::Result<String> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    use crate::api::keys::generate_key;
    use crate::auth::password::{hash_password_with_cost, verify_password};
    use crate::models::api_key;

    const KEY_HASH_COST: u32 = 10;

    let system = seed_system_user(db).await?;

    let existing = api_key::Entity::find()
        .filter(api_key::Column::Name.eq(BOOTSTRAP_KEY_NAME))
        .one(db)
        .await?;

    if let Some(row) = &existing {
        if let Ok(saved) = std::fs::read_to_string(BOOTSTRAP_KEY_FILE) {
            let saved = saved.trim();
            if !saved.is_empty()
                && verify_password(saved, &row.key_hash).unwrap_or(false)
            {
                tracing::debug!(
                    key_id = %row.id,
                    "reusing persisted bootstrap API key"
                );
                return Ok(saved.to_string());
            }
        }
    }

    if let Some(existing) = existing {
        api_key::Entity::delete_by_id(existing.id).exec(db).await?;
        tracing::debug!(old_key_id = %existing.id, "rotated bootstrap API key");
    }

    let plaintext = generate_key();
    let key_hash = hash_password_with_cost(&plaintext, KEY_HASH_COST)
        .map_err(|e| anyhow::anyhow!("failed to hash bootstrap key: {e}"))?;

    let model = api_key::ActiveModel {
        id: sea_orm::Set(uuid::Uuid::new_v4()),
        user_id: sea_orm::Set(system.id),
        name: sea_orm::Set(BOOTSTRAP_KEY_NAME.to_string()),
        key_hash: sea_orm::Set(key_hash),
        key_prefix: sea_orm::Set(plaintext[..8].to_string()),
        permissions: sea_orm::Set(vec!["agent".to_string()]),
        expires_at: sea_orm::Set(None),
        last_used_at: sea_orm::Set(None),
        created_at: sea_orm::Set(chrono::Utc::now()),
    };

    use sea_orm::ActiveModelTrait;
    model.insert(db).await?;

    if let Err(e) = persist_bootstrap_key(plaintext.as_str()) {
        tracing::warn!(
            error = %e,
            path = BOOTSTRAP_KEY_FILE,
            "failed to persist bootstrap API key; the embedded agent will get a fresh key and agent identity on every restart"
        );
    }

    tracing::info!("bootstrap API key created for all-in-one agent");
    Ok(plaintext)
}

/// Writes the bootstrap key plaintext to a root-owned file (0600) inside the
/// persistent data dir.
fn persist_bootstrap_key(plaintext: &str) -> std::io::Result<()> {
    use std::io::Write;

    let path = std::path::Path::new(BOOTSTRAP_KEY_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(plaintext.as_bytes())?;
    Ok(())
}

/// Wires a PEM certificate pair into the gRPC server builder.
fn configure_grpc_tls(
    builder: tonic::transport::Server,
    cert_pem: &str,
    key_pem: &str,
) -> anyhow::Result<tonic::transport::Server> {
    let tls = tonic::transport::server::ServerTlsConfig::new()
        .identity(tonic::transport::Identity::from_pem(cert_pem, key_pem));
    builder
        .tls_config(tls)
        .map_err(|err| anyhow::anyhow!("failed to configure gRPC TLS: {err}"))
}

/// Set when the control plane should stop accepting new connections because a
/// zero-downtime listener handover has replaced this process. The listeners
/// are closed gracefully (in-flight requests finish) so the replacement process
/// becomes the only one accepting on the shared `SO_REUSEPORT` admin/gRPC
/// ports — without this, the old process keeps winning the kernel accept
/// lottery for the ~5s pingora CLOSE_TIMEOUT drain and resets those requests
/// when it exits.
static CONTROL_PLANE_DRAIN_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static CONTROL_PLANE_DRAIN_NOTIFY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Ask this process's control-plane listeners to drain: stop accepting new
/// connections, let in-flight requests finish. Safe to call from any thread;
/// a later call is a no-op. Used by the listener reconcile handover.
pub fn request_control_plane_drain() {
    CONTROL_PLANE_DRAIN_REQUESTED
        .store(true, std::sync::atomic::Ordering::SeqCst);
    CONTROL_PLANE_DRAIN_NOTIFY.notify_waiters();
}

async fn control_plane_drain_requested() {
    let notified = CONTROL_PLANE_DRAIN_NOTIFY.notified();
    if CONTROL_PLANE_DRAIN_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    notified.await;
}

/// Returns a future that resolves when the process receives SIGINT or SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::terminate(),
        )
        .expect("failed to install SIGTERM handler")
        .recv()
        .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("received SIGINT"),
        _ = terminate => tracing::info!("received SIGTERM"),
    }
}

/// Helper: a future that resolves on a shutdown signal or a control-plane
/// drain request (used by axum's / tonic's graceful-shutdown hooks).
async fn shutdown_wait() {
    tokio::select! {
        _ = shutdown_signal() => {}
        _ = control_plane_drain_requested() => {
            tracing::info!("control plane draining for listener handover")
        }
    }
}

/// Serves the REST API and the dashboard, over TLS when it is enabled.
///
/// The TLS case uses a mixed listener so cleartext probes still get an HTTP
/// answer; connecting the listener to `ConnInfo` is what lets the redirect
/// middleware tell the two kinds of connection apart.
async fn serve_http(
    listener: TcpListener,
    router: axum::Router,
    control_tls: Arc<tls::ControlPlaneTls>,
) -> std::io::Result<()> {
    if control_tls.is_enabled() {
        let listener =
            tls::MixedListener::new(listener, control_tls.acceptor())?;
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<tls::ConnInfo>(),
        )
        .with_graceful_shutdown(shutdown_wait())
        .await
    } else {
        // Connect info is wired here too: the self-protection middlewares
        // need the TCP peer even when TLS is handled elsewhere.
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<tls::ConnInfo>(),
        )
        .with_graceful_shutdown(shutdown_wait())
        .await
    }
}

#[cfg(test)]
mod tests {
    /// The tunnel session-token key is derived from the JWT secret, and the
    /// public half travels in every rule bundle. Deriving it before
    /// `resolve_jwt_secret` replaced the public placeholder pinned the signing
    /// key to a value published in this repository — the private half was then
    /// computable by anyone who knew a tunnel id. This asserts the ordering at
    /// the source level: `resolve_jwt_secret` must run first.
    #[test]
    fn the_tunnel_key_is_derived_from_the_resolved_secret() {
        let source = include_str!("lib.rs");
        let resolve = source
            .find("resolve_jwt_secret(&db, &mut config).await?")
            .expect("resolve_jwt_secret is called");
        let init = source
            .find("crate::tunnel_token::init(&config.jwt_secret)")
            .expect("the tunnel signer is initialised");
        assert!(
            resolve < init,
            "the tunnel signer must be initialised after the JWT secret is \
             resolved, or a deployment on the public placeholder signs tokens \
             with a key anyone can derive"
        );
    }
}
