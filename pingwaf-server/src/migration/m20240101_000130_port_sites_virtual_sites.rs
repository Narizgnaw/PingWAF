//! Port sites and virtual sites.
//!
//! A `sites` row becomes a listener (address + port + protocol) with
//! unmatched-request handling and listener options. Host/path routing splits
//! into `virtual_sites` (host/header/query/cookie/method/IP matching) and
//! `virtual_site_routes` (the renamed `site_routes`, now owned by a virtual
//! site). Policy tables gain a nullable `virtual_site_id`: `NULL` is the
//! port-level policy (higher priority), a value is the virtual-site policy.
//!
//! Data migration (contract §2.5): create the two system port sites
//! (`0.0.0.0:80` and `0.0.0.0:443`), turn every legacy site row into a virtual
//! site that keeps the old site's UUID, repoint origin pools / upstreams /
//! routes / policies to the port site + virtual site, then delete the legacy
//! site rows. On an empty database (no users) the data step is a no-op; the
//! service seeds system sites on first start.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// Tables that gain a nullable `virtual_site_id` column. Kept as a constant so
/// the schema and data steps cannot drift apart.
const VIRTUAL_SITE_TABLES: &[&str] = &[
    "rules",
    "rule_groups",
    "rate_limit_rules",
    "cache_rules",
    "waf_settings",
    "ip_access_rules",
    "geo_rules",
    "site_path_exceptions",
    "error_pages",
    "rewrite_rules",
    "bot_protection",
    "challenge_settings",
    "site_basic_auth",
    "site_oidc",
    "site_ai_crawl_settings",
    "site_ai_bot_policies",
    "site_certificates",
    "site_ssl",
    "site_certificate_links",
    "ip_group_sites",
    "mtls_cas",
    "mtls_client_certificates",
    "visitor_site_grants",
];

/// Tables whose `(site_id, ...)` uniqueness must include the virtual site.
/// Each entry is `(table, unique constraint/index name, down-SQL hint)`.
const DROP_UNIQUE_STATEMENTS: &[&str] = &[
    "ALTER TABLE site_ssl DROP CONSTRAINT IF EXISTS site_ssl_site_id_key",
    "ALTER TABLE waf_settings DROP CONSTRAINT IF EXISTS waf_settings_site_id_key",
    "ALTER TABLE geo_rules DROP CONSTRAINT IF EXISTS geo_rules_site_id_key",
    "ALTER TABLE bot_protection DROP CONSTRAINT IF EXISTS bot_protection_site_id_key",
    "ALTER TABLE challenge_settings DROP CONSTRAINT IF EXISTS challenge_settings_site_id_key",
    "ALTER TABLE site_basic_auth DROP CONSTRAINT IF EXISTS site_basic_auth_site_id_key",
    "ALTER TABLE site_oidc DROP CONSTRAINT IF EXISTS site_oidc_site_id_key",
    "ALTER TABLE site_ai_crawl_settings DROP CONSTRAINT IF EXISTS site_ai_crawl_settings_site_id_key",
    "ALTER TABLE site_ai_bot_policies DROP CONSTRAINT IF EXISTS uq_site_ai_bot_policies_site_bot",
    "ALTER TABLE site_path_exceptions DROP CONSTRAINT IF EXISTS uq_site_path_exceptions_site_path",
    "ALTER TABLE sites DROP CONSTRAINT IF EXISTS sites_domain_key",
    "DROP INDEX IF EXISTS uq_sites_domain",
];

const ZERO_UUID: &str = "'00000000-0000-0000-0000-000000000000'::uuid";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();

        // ── 1. sites becomes a port listener ────────────────────────────────
        db.execute_unprepared(
            "ALTER TABLE sites \
                 ADD COLUMN IF NOT EXISTS listen_addr text NOT NULL DEFAULT '0.0.0.0', \
                 ADD COLUMN IF NOT EXISTS listen_port integer NOT NULL DEFAULT 80, \
                 ADD COLUMN IF NOT EXISTS protocol text NOT NULL DEFAULT 'http', \
                 ADD COLUMN IF NOT EXISTS is_system boolean NOT NULL DEFAULT false, \
                 ADD COLUMN IF NOT EXISTS unmatched_action text NOT NULL DEFAULT 'not_found', \
                 ADD COLUMN IF NOT EXISTS custom_response jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 ADD COLUMN IF NOT EXISTS static_site jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 ADD COLUMN IF NOT EXISTS socket_opts jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 ADD COLUMN IF NOT EXISTS ip_acl_default text NOT NULL DEFAULT 'allow', \
                 ADD COLUMN IF NOT EXISTS https_redirect boolean NOT NULL DEFAULT false",
        )
        .await?;

        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_protocol \
                     CHECK (protocol IN ('http', 'https')); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_unmatched_action \
                     CHECK (unmatched_action IN ('not_found', 'custom_response', 'drop')); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_ip_acl_default \
                     CHECK (ip_acl_default IN ('allow', 'deny')); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_listen_port \
                     CHECK (listen_port BETWEEN 1 AND 65535); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;

        // Domain uniqueness moves into `virtual_sites.hosts`; a port site may
        // have an empty domain (the console creates listener-only sites).
        for statement in DROP_UNIQUE_STATEMENTS {
            db.execute_unprepared(statement).await?;
        }

        // ── 2. virtual_sites ────────────────────────────────────────────────
        db.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS virtual_sites (\
                 id uuid PRIMARY KEY, \
                 site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, \
                 name text NOT NULL, \
                 remark text, \
                 enabled boolean NOT NULL DEFAULT true, \
                 priority integer NOT NULL DEFAULT 100 \
                     CHECK (priority >= 0 AND priority <= 1000000), \
                 is_default boolean NOT NULL DEFAULT false, \
                 hosts jsonb NOT NULL DEFAULT '[]'::jsonb, \
                 match_headers jsonb NOT NULL DEFAULT '[]'::jsonb, \
                 match_query jsonb NOT NULL DEFAULT '[]'::jsonb, \
                 match_cookies jsonb NOT NULL DEFAULT '[]'::jsonb, \
                 match_methods text[] NOT NULL DEFAULT '{}', \
                 match_ip_ranges text[] NOT NULL DEFAULT '{}', \
                 default_pool_id uuid REFERENCES site_upstream_pools(id) ON DELETE SET NULL, \
                 static_site jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 settings jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 created_at timestamptz NOT NULL DEFAULT now(), \
                 updated_at timestamptz NOT NULL DEFAULT now(), \
                 CONSTRAINT uq_virtual_sites_site_name UNIQUE (site_id, name) \
             )",
        )
        .await?;
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_virtual_sites_site_default \
             ON virtual_sites (site_id) WHERE is_default",
        )
        .await?;
        db.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_virtual_sites_site_priority \
             ON virtual_sites (site_id, priority DESC, id)",
        )
        .await?;

        // ── 3. site_routes → virtual_site_routes ────────────────────────────
        db.execute_unprepared(
            "DO $$ BEGIN \
                 IF to_regclass('site_routes') IS NOT NULL \
                    AND to_regclass('virtual_site_routes') IS NULL THEN \
                     ALTER TABLE site_routes RENAME TO virtual_site_routes; \
                 END IF; \
             END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 IF EXISTS (SELECT 1 FROM information_schema.columns \
                            WHERE table_name = 'virtual_site_routes' \
                              AND column_name = 'site_id') THEN \
                     ALTER TABLE virtual_site_routes RENAME COLUMN site_id TO virtual_site_id; \
                 END IF; \
             END $$",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE virtual_site_routes \
                 ADD COLUMN IF NOT EXISTS set_headers jsonb NOT NULL DEFAULT '[]'::jsonb",
        )
        .await?;
        // The old FK pointed at `sites`; legacy site rows are about to be
        // removed, so drop it now and attach the new one after the virtual
        // sites exist.
        db.execute_unprepared(
            "ALTER TABLE virtual_site_routes \
                 DROP CONSTRAINT IF EXISTS fk_site_routes_site_id",
        )
        .await?;
        db.execute_unprepared("DROP INDEX IF EXISTS idx_site_routes_site_id")
            .await?;
        db.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_virtual_site_routes_virtual_site_id \
             ON virtual_site_routes (virtual_site_id)",
        )
        .await?;

        // ── 4. policy tables gain virtual_site_id ───────────────────────────
        for table in VIRTUAL_SITE_TABLES {
            db.execute_unprepared(&format!(
                "ALTER TABLE {table} \
                     ADD COLUMN IF NOT EXISTS virtual_site_id uuid \
                     REFERENCES virtual_sites(id) ON DELETE CASCADE"
            ))
            .await?;
            db.execute_unprepared(&format!(
                "CREATE INDEX IF NOT EXISTS idx_{table}_virtual_site_id \
                 ON {table} (virtual_site_id)"
            ))
            .await?;
        }

        // Uniqueness now includes the virtual site. `COALESCE` maps site-level
        // rows (NULL) to one bucket so each site keeps at most one row.
        for table in [
            "waf_settings",
            "geo_rules",
            "bot_protection",
            "challenge_settings",
            "site_basic_auth",
            "site_oidc",
            "site_ai_crawl_settings",
        ] {
            db.execute_unprepared(&format!(
                "CREATE UNIQUE INDEX IF NOT EXISTS uq_{table}_site_vsite \
                 ON {table} (site_id, COALESCE(virtual_site_id, {ZERO_UUID}))"
            ))
            .await?;
        }
        db.execute_unprepared(&format!(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_site_ai_bot_policies_site_vsite_bot \
             ON site_ai_bot_policies (site_id, COALESCE(virtual_site_id, {ZERO_UUID}), bot_id)"
        ))
        .await?;
        db.execute_unprepared(&format!(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_site_path_exceptions_site_vsite_path \
             ON site_path_exceptions (site_id, COALESCE(virtual_site_id, {ZERO_UUID}), path)"
        ))
        .await?;
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_site_ssl_site_default \
             ON site_ssl (site_id) WHERE virtual_site_id IS NULL",
        )
        .await?;
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_site_ssl_site_vsite \
             ON site_ssl (site_id, virtual_site_id) WHERE virtual_site_id IS NOT NULL",
        )
        .await?;

        // ── 5. Legacy data migration ────────────────────────────────────────
        db.execute_unprepared(
            "DO $$ \
             DECLARE \
                 owner_id uuid; \
                 http_id uuid := md5('pingwaf:system-site:http')::uuid; \
                 https_id uuid := md5('pingwaf:system-site:https')::uuid; \
                 rec record; \
             BEGIN \
                 SELECT id INTO owner_id FROM users \
                  ORDER BY (role = 'admin') DESC, created_at ASC LIMIT 1; \
                 IF owner_id IS NULL THEN \
                     RETURN; \
                 END IF; \
                 IF NOT EXISTS (SELECT 1 FROM sites \
                                WHERE is_system AND listen_addr = '0.0.0.0' AND listen_port = 80) THEN \
                     INSERT INTO sites (id, user_id, name, domain, status, plan, \
                                        created_at, updated_at, listen_addr, \
                                        listen_port, protocol, is_system) \
                     VALUES (http_id, owner_id, '默认 HTTP (80)', '', 'active', 'free', \
                             now(), now(), '0.0.0.0', 80, 'http', true); \
                 END IF; \
                 IF NOT EXISTS (SELECT 1 FROM sites \
                                WHERE is_system AND listen_addr = '0.0.0.0' AND listen_port = 443) THEN \
                     INSERT INTO sites (id, user_id, name, domain, status, plan, \
                                        created_at, updated_at, listen_addr, \
                                        listen_port, protocol, is_system) \
                     VALUES (https_id, owner_id, '默认 HTTPS (443)', '', 'active', 'free', \
                             now(), now(), '0.0.0.0', 443, 'https', true); \
                 END IF; \
             END $$",
        )
        .await?;

        // Reset the temporary map (autocommit-safe: no ON COMMIT DROP).
        db.execute_unprepared("DROP TABLE IF EXISTS _pingwaf_site_map")
            .await?;
        db.execute_unprepared(
            "CREATE TABLE _pingwaf_site_map AS \
             SELECT s.id AS old_id, \
                    CASE WHEN coalesce((SELECT ssl.https_enabled FROM site_ssl ssl \
                                        WHERE ssl.site_id = s.id AND ssl.virtual_site_id IS NULL \
                                        LIMIT 1), false) \
                         THEN md5('pingwaf:system-site:https')::uuid \
                         ELSE md5('pingwaf:system-site:http')::uuid \
                    END AS port_id \
             FROM sites s \
             WHERE NOT s.is_system",
        )
        .await?;
        // Virtual sites keep the legacy site UUID for stable references.
        db.execute_unprepared(
            "INSERT INTO virtual_sites (id, site_id, name, remark, enabled, \
                                        priority, is_default, hosts, static_site, \
                                        settings, default_pool_id, created_at, updated_at) \
             SELECT m.old_id, m.port_id, s.name, NULL, s.status = 'active', \
                    100, \
                    row_number() OVER (PARTITION BY m.port_id ORDER BY s.created_at, s.id) = 1, \
                    coalesce(( \
                        SELECT jsonb_agg(jsonb_build_object( \
                            'type', CASE WHEN h LIKE '*.%' THEN 'wildcard' ELSE 'exact' END, \
                            'value', h)) \
                        FROM ( \
                            SELECT s.domain AS h WHERE s.domain <> '' \
                            UNION ALL \
                            SELECT unnest(s.alternate_domains) \
                        ) hs WHERE h IS NOT NULL AND h <> '' \
                    ), '[]'::jsonb), \
                    '{}'::jsonb, '{}'::jsonb, \
                    (SELECT p.id FROM site_upstream_pools p \
                      WHERE p.site_id = s.id AND p.is_default \
                      ORDER BY p.created_at LIMIT 1), \
                    s.created_at, s.updated_at \
             FROM sites s JOIN _pingwaf_site_map m ON m.old_id = s.id",
        )
        .await?;

        // Routes already carry the legacy site UUID in `virtual_site_id`
        // (renamed column), which is now the virtual-site UUID. Attach the FK.
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE virtual_site_routes \
                     ADD CONSTRAINT fk_virtual_site_routes_virtual_site_id \
                     FOREIGN KEY (virtual_site_id) REFERENCES virtual_sites(id) \
                     ON DELETE CASCADE; \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;

        // Pools/upstreams move to the port site; pool names that collide after
        // the merge get the legacy site's short id appended.
        db.execute_unprepared(
            "DO $$ \
             DECLARE \
                 rec record; \
                 guard integer; \
             BEGIN \
                 FOR rec IN SELECT old_id, port_id FROM _pingwaf_site_map ORDER BY old_id LOOP \
                     guard := 0; \
                     LOOP \
                         UPDATE site_upstream_pools p \
                            SET name = left(p.name, 80) || '-' || left(rec.old_id::text, 8) \
                          WHERE p.site_id = rec.old_id \
                            AND EXISTS (SELECT 1 FROM site_upstream_pools q \
                                        WHERE q.site_id = rec.port_id AND q.name = p.name); \
                         EXIT WHEN NOT EXISTS ( \
                             SELECT 1 FROM site_upstream_pools p \
                              WHERE p.site_id = rec.old_id \
                                AND EXISTS (SELECT 1 FROM site_upstream_pools q \
                                            WHERE q.site_id = rec.port_id AND q.name = p.name)); \
                         guard := guard + 1; \
                         EXIT WHEN guard > 10; \
                     END LOOP; \
                     UPDATE site_upstream_pools SET site_id = rec.port_id WHERE site_id = rec.old_id; \
                     UPDATE site_upstreams SET site_id = rec.port_id WHERE site_id = rec.old_id; \
                 END LOOP; \
             END $$",
        )
        .await?;

        // Policy rows: site_id becomes the port site, virtual_site_id becomes
        // the legacy site (now virtual site) UUID.
        for table in [
            "rules",
            "rule_groups",
            "rate_limit_rules",
            "cache_rules",
            "waf_settings",
            "ip_access_rules",
            "geo_rules",
            "site_path_exceptions",
            "rewrite_rules",
            "bot_protection",
            "challenge_settings",
            "site_basic_auth",
            "site_oidc",
            "site_ai_crawl_settings",
            "site_ai_bot_policies",
            "site_certificates",
            "site_ssl",
            "mtls_cas",
            "mtls_client_certificates",
            "visitor_site_grants",
        ] {
            db.execute_unprepared(&format!(
                "UPDATE {table} t SET virtual_site_id = t.site_id, site_id = m.port_id \
                 FROM _pingwaf_site_map m WHERE t.site_id = m.old_id"
            ))
            .await?;
        }

        // Tables where the legacy site id is not the virtual-site key.
        for table in [
            "agent_blocked_ips",
            "agent_sites",
            "certificate_events",
            "security_events",
            "access_logs",
        ] {
            db.execute_unprepared(&format!(
                "UPDATE {table} t SET site_id = m.port_id \
                 FROM _pingwaf_site_map m WHERE t.site_id = m.old_id"
            ))
            .await?;
        }

        // Composite-key tables: drop the PK before re-keying so two legacy
        // sites merged onto one port cannot collide mid-update, then dedupe
        // and restore the key.
        db.execute_unprepared(
            "ALTER TABLE ip_group_sites DROP CONSTRAINT IF EXISTS ip_group_sites_pkey",
        )
        .await?;
        db.execute_unprepared(
            "UPDATE ip_group_sites t SET site_id = m.port_id \
             FROM _pingwaf_site_map m WHERE t.site_id = m.old_id",
        )
        .await?;
        db.execute_unprepared(
            "DELETE FROM ip_group_sites a USING ip_group_sites b \
             WHERE a.ctid < b.ctid \
               AND a.ip_group_id = b.ip_group_id AND a.site_id = b.site_id",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE ip_group_sites \
                 ADD PRIMARY KEY (ip_group_id, site_id)",
        )
        .await?;

        db.execute_unprepared(
            "ALTER TABLE site_certificate_links \
                 DROP CONSTRAINT IF EXISTS site_certificate_links_pkey",
        )
        .await?;
        db.execute_unprepared(
            "UPDATE site_certificate_links t \
                SET virtual_site_id = t.site_id, site_id = m.port_id \
             FROM _pingwaf_site_map m WHERE t.site_id = m.old_id",
        )
        .await?;
        db.execute_unprepared(
            "DELETE FROM site_certificate_links a USING site_certificate_links b \
             WHERE a.ctid < b.ctid \
               AND a.site_id = b.site_id AND a.certificate_id = b.certificate_id",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE site_certificate_links \
                 ADD PRIMARY KEY (site_id, certificate_id)",
        )
        .await?;

        // Legacy site rows are no longer referenced; drop them.
        db.execute_unprepared(
            "DELETE FROM sites s USING _pingwaf_site_map m WHERE s.id = m.old_id",
        )
        .await?;
        db.execute_unprepared("DROP TABLE IF EXISTS _pingwaf_site_map")
            .await?;

        // ── 6. Listener uniqueness ──────────────────────────────────────────
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_sites_listener \
             ON sites (listen_addr, listen_port)",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("DROP INDEX IF EXISTS uq_sites_listener")
            .await?;
        db.execute_unprepared(
            "ALTER TABLE virtual_site_routes \
                 DROP CONSTRAINT IF EXISTS fk_virtual_site_routes_virtual_site_id",
        )
        .await?;
        for table in VIRTUAL_SITE_TABLES {
            db.execute_unprepared(&format!(
                "ALTER TABLE {table} DROP COLUMN IF EXISTS virtual_site_id"
            ))
            .await?;
        }
        db.execute_unprepared(
            "DO $$ BEGIN \
                 IF to_regclass('virtual_site_routes') IS NOT NULL \
                    AND to_regclass('site_routes') IS NULL THEN \
                     ALTER TABLE virtual_site_routes RENAME TO site_routes; \
                     ALTER TABLE site_routes RENAME COLUMN virtual_site_id TO site_id; \
                 END IF; \
             END $$",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE virtual_site_routes DROP COLUMN IF EXISTS set_headers",
        )
        .await?;
        db.execute_unprepared("DROP TABLE IF EXISTS virtual_sites")
            .await?;
        db.execute_unprepared(
            "ALTER TABLE sites \
                 DROP COLUMN IF EXISTS https_redirect, \
                 DROP COLUMN IF EXISTS ip_acl_default, \
                 DROP COLUMN IF EXISTS socket_opts, \
                 DROP COLUMN IF EXISTS static_site, \
                 DROP COLUMN IF EXISTS custom_response, \
                 DROP COLUMN IF EXISTS unmatched_action, \
                 DROP COLUMN IF EXISTS is_system, \
                 DROP COLUMN IF EXISTS protocol, \
                 DROP COLUMN IF EXISTS listen_port, \
                 DROP COLUMN IF EXISTS listen_addr",
        )
        .await?;
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_sites_domain ON sites (domain)",
        )
        .await?;
        Ok(())
    }
}
