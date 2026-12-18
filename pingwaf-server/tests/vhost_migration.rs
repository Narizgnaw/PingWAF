//! Port-sites / virtual-sites migration checks.
//!
//! These tests are `#[ignore]` because they need a throwaway PostgreSQL
//! database (`PINGWAF_TEST_DB_URL`). They **drop and recreate the `public`
//! schema**, so point them at a disposable database only:
//!
//! ```text
//! PINGWAF_TEST_DB_URL=postgres://pingwaf:pingwaf@localhost:5432/pingwaf_schema \
//!   cargo test -p pingwaf-server --test vhost_migration -- --ignored --nocapture
//! ```

use pingwaf_server::migration::Migrator;
use sea_orm::{
    ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use sea_orm_migration::MigratorTrait;

async fn fresh_db() -> DatabaseConnection {
    let url = std::env::var("PINGWAF_TEST_DB_URL")
        .expect("set PINGWAF_TEST_DB_URL to a throwaway PostgreSQL database");
    let db = Database::connect(&url).await.expect("connect");
    db.execute_unprepared(
        "DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;",
    )
    .await
    .expect("reset schema");
    db
}

async fn scalar(db: &DatabaseConnection, sql: &str) -> Option<String> {
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            sql.to_string(),
        ))
        .await
        .expect("query");
    row.and_then(|row| row.try_get::<String>("", "v").ok())
}

#[tokio::test]
#[ignore = "needs PINGWAF_TEST_DB_URL pointing at a throwaway PostgreSQL"]
async fn empty_database_migrates_cleanly() {
    let db = fresh_db().await;
    Migrator::up(&db, None).await.expect("run migrations");

    for (table, column) in [
        ("sites", "listen_addr"),
        ("sites", "listen_port"),
        ("sites", "protocol"),
        ("sites", "is_system"),
        ("sites", "unmatched_action"),
        ("sites", "custom_response"),
        ("sites", "static_site"),
        ("sites", "socket_opts"),
        ("sites", "ip_acl_default"),
        ("sites", "https_redirect"),
        ("virtual_sites", "hosts"),
        ("virtual_sites", "is_default"),
        ("virtual_sites", "match_methods"),
        ("virtual_site_routes", "virtual_site_id"),
        ("virtual_site_routes", "set_headers"),
        ("rules", "virtual_site_id"),
        ("rule_groups", "virtual_site_id"),
        ("ip_access_rules", "virtual_site_id"),
        ("rate_limit_rules", "virtual_site_id"),
        ("cache_rules", "virtual_site_id"),
        ("waf_settings", "virtual_site_id"),
        ("site_path_exceptions", "virtual_site_id"),
        ("error_pages", "virtual_site_id"),
        ("rewrite_rules", "virtual_site_id"),
        ("geo_rules", "virtual_site_id"),
        ("bot_protection", "virtual_site_id"),
        ("challenge_settings", "virtual_site_id"),
    ] {
        let found = scalar(
            &db,
            &format!(
                "SELECT 'yes' AS v FROM information_schema.columns \
                 WHERE table_name = '{table}' AND column_name = '{column}'"
            ),
        )
        .await;
        assert_eq!(found.as_deref(), Some("yes"), "{table}.{column} missing");
    }

    // Old table name is gone, new unique listener index exists.
    assert_eq!(
        scalar(
            &db,
            "SELECT 'yes' AS v FROM pg_tables WHERE tablename = 'site_routes'"
        )
        .await,
        None
    );
    assert_eq!(
        scalar(
            &db,
            "SELECT 'yes' AS v FROM pg_indexes \
             WHERE indexname = 'uq_sites_listener'"
        )
        .await,
        Some("yes".to_string())
    );

    // Empty database has no users: no system sites are seeded by the migration.
    assert_eq!(
        scalar(&db, "SELECT count(*)::text AS v FROM sites")
            .await
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        scalar(&db, "SELECT count(*)::text AS v FROM virtual_sites")
            .await
            .as_deref(),
        Some("0")
    );
}

#[tokio::test]
#[ignore = "needs PINGWAF_TEST_DB_URL pointing at a throwaway PostgreSQL"]
async fn legacy_sites_become_virtual_sites_on_system_port_sites() {
    let db = fresh_db().await;
    // Apply everything up to (but not including) the port-sites migration.
    Migrator::up(&db, Some(129))
        .await
        .expect("run migrations 1..129");

    let user_id = uuid::Uuid::new_v4();
    let plain_site = uuid::Uuid::new_v4();
    let tls_site = uuid::Uuid::new_v4();
    let pool_id = uuid::Uuid::new_v4();
    let tls_pool_id = uuid::Uuid::new_v4();
    let route_id = uuid::Uuid::new_v4();
    let rule_id = uuid::Uuid::new_v4();
    let waf_id = uuid::Uuid::new_v4();
    let ssl_id = uuid::Uuid::new_v4();

    for sql in [
        format!(
            "INSERT INTO users (id, email, password_hash, created_at, updated_at) \
             VALUES ('{user_id}', 'admin@example.com', 'hash', now(), now())"
        ),
        format!(
            "INSERT INTO sites (id, user_id, name, domain, alternate_domains, \
                                created_at, updated_at) \
             VALUES ('{plain_site}', '{user_id}', 'Plain', 'plain.example.com', \
                     ARRAY['www.plain.example.com', '*.cdn.plain.example.com'], \
                     now(), now())"
        ),
        format!(
            "INSERT INTO sites (id, user_id, name, domain, alternate_domains, \
                                created_at, updated_at) \
             VALUES ('{tls_site}', '{user_id}', 'TLS', 'tls.example.com', \
                     '{{}}'::text[], now(), now())"
        ),
        format!(
            "INSERT INTO site_upstream_pools (id, site_id, name, lb_algorithm, \
                                              is_default, created_at) \
             VALUES ('{pool_id}', '{plain_site}', 'default', 'round_robin', \
                     true, now())"
        ),
        format!(
            "INSERT INTO site_upstream_pools (id, site_id, name, lb_algorithm, \
                                              is_default, created_at) \
             VALUES ('{tls_pool_id}', '{tls_site}', 'default', 'round_robin', \
                     true, now())"
        ),
        format!(
            "INSERT INTO site_upstreams (id, site_id, pool_id, name, address, \
                                         weight, tls, health_status, created_at) \
             VALUES ('{}', '{plain_site}', '{pool_id}', 'origin', \
                     '10.0.0.1:8080', 1, false, 'unknown', now())",
            uuid::Uuid::new_v4()
        ),
        format!(
            "INSERT INTO site_routes (id, site_id, name, match_type, path, \
                                      enabled, pool_id, strip_prefix, created_at) \
             VALUES ('{route_id}', '{plain_site}', 'api', 'prefix', '/api', \
                     true, '{pool_id}', false, now())"
        ),
        format!(
            "INSERT INTO rules (id, site_id, name, expression, created_at, updated_at) \
             VALUES ('{rule_id}', '{plain_site}', 'r1', 'http.uri == \"/x\"', \
                     now(), now())"
        ),
        format!(
            "INSERT INTO waf_settings (id, site_id, created_at, updated_at) \
             VALUES ('{waf_id}', '{plain_site}', now(), now())"
        ),
        format!(
            "INSERT INTO site_ssl (id, site_id, domain, created_at) \
             VALUES ('{ssl_id}', '{tls_site}', 'tls.example.com', now())"
        ),
        format!(
            "UPDATE site_ssl SET https_enabled = true WHERE id = '{ssl_id}'"
        ),
    ] {
        db.execute_unprepared(&sql).await.expect("seed legacy data");
    }

    // Apply only the port-sites migration.
    let migrations = Migrator::migrations();
    let migration = migrations
        .iter()
        .find(|m| m.name().contains("000130_port_sites_virtual_sites"))
        .expect("port-sites migration registered");
    use sea_orm_migration::SchemaManager;
    let manager = SchemaManager::new(&db);
    migration
        .up(&manager)
        .await
        .expect("run port-sites migration");

    let http_id = scalar(
        &db,
        "SELECT id::text AS v FROM sites WHERE listen_addr = '0.0.0.0' AND listen_port = 80",
    )
    .await
    .expect("system HTTP site");
    let https_id = scalar(
        &db,
        "SELECT id::text AS v FROM sites WHERE listen_addr = '0.0.0.0' AND listen_port = 443",
    )
    .await
    .expect("system HTTPS site");
    assert_ne!(http_id, https_id);
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT count(*)::text AS v FROM sites \
                 WHERE id = '{http_id}' AND is_system AND protocol = 'http'"
            )
        )
        .await
        .as_deref(),
        Some("1")
    );
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT count(*)::text AS v FROM sites \
                 WHERE id = '{https_id}' AND is_system AND protocol = 'https'"
            )
        )
        .await
        .as_deref(),
        Some("1")
    );

    // Legacy sites are gone; virtual sites keep the old UUIDs.
    assert_eq!(
        scalar(&db, "SELECT count(*)::text AS v FROM sites")
            .await
            .as_deref(),
        Some("2")
    );
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT site_id::text AS v FROM virtual_sites \
                 WHERE id = '{plain_site}' AND is_default"
            )
        )
        .await
        .as_deref(),
        Some(http_id.as_str())
    );
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT site_id::text AS v FROM virtual_sites WHERE id = '{tls_site}'"
            )
        )
        .await
        .as_deref(),
        Some(https_id.as_str())
    );

    // Hosts: domain + alternates, wildcard prefixed entries become wildcard.
    let hosts = scalar(
        &db,
        &format!("SELECT hosts::text AS v FROM virtual_sites WHERE id = '{plain_site}'"),
    )
    .await
    .expect("hosts json");
    assert!(hosts.contains("\"type\": \"exact\""), "{hosts}");
    assert!(hosts.contains("plain.example.com"), "{hosts}");
    assert!(hosts.contains("\"type\": \"wildcard\""), "{hosts}");
    assert!(hosts.contains("*.cdn.plain.example.com"), "{hosts}");

    // Pool, upstream and route follow the port site / virtual site.
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT site_id::text AS v FROM site_upstream_pools WHERE id = '{pool_id}'"
            )
        )
        .await
        .as_deref(),
        Some(http_id.as_str())
    );
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT virtual_site_id::text AS v FROM virtual_site_routes WHERE id = '{route_id}'"
            )
        )
        .await
        .as_deref(),
        Some(plain_site.to_string().as_str())
    );
    // Policy rows: site_id = port site, virtual_site_id = legacy site (vsite).
    for (table, id) in [("rules", rule_id), ("waf_settings", waf_id)] {
        assert_eq!(
            scalar(
                &db,
                &format!(
                    "SELECT site_id::text || '/' || virtual_site_id::text AS v \
                     FROM {table} WHERE id = '{id}'"
                )
            )
            .await
            .as_deref(),
            Some(format!("{http_id}/{}", plain_site).as_str()),
            "{table} not re-keyed"
        );
    }
    // TLS row: site_id = 443 port site, virtual_site_id = legacy site.
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT site_id::text || '/' || virtual_site_id::text AS v \
                 FROM site_ssl WHERE id = '{ssl_id}'"
            )
        )
        .await
        .as_deref(),
        Some(format!("{https_id}/{tls_site}").as_str())
    );

    // The default pool link on the virtual site survives.
    assert_eq!(
        scalar(
            &db,
            &format!(
                "SELECT default_pool_id::text AS v FROM virtual_sites WHERE id = '{plain_site}'"
            )
        )
        .await
        .as_deref(),
        Some(pool_id.to_string().as_str())
    );

    // Listener uniqueness is enforced after the conversion.
    let err = db
        .execute_unprepared(&format!(
            "INSERT INTO sites (id, user_id, name, domain, created_at, updated_at, \
                                listen_addr, listen_port) \
             VALUES ('{}', '{user_id}', 'dup', '', now(), now(), '0.0.0.0', 80)",
            uuid::Uuid::new_v4()
        ))
        .await;
    assert!(err.is_err(), "duplicate listener must be rejected");
}
