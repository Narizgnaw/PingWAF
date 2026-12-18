//! Site multi-port table: a site owns 1..N listener ports.
//!
//! `sites` keeps its `listen_addr/listen_port/protocol/socket_opts` columns as
//! a mirror of the primary (first) port for old clients and list queries. The
//! data plane reads effective listeners from `site_ports`:
//!
//! * `listen_*` is the desired value;
//! * `applied_*` is the snapshot taken by `POST /sites/{id}/apply`;
//! * `pending_delete` rows are removed ports that stay effective until the
//!   next apply physically deletes them, so the old listener keeps serving
//!   during the pending window.
//!
//! The partial unique index only covers live rows (`NOT pending_delete`) so a
//! removed port can be re-added (or moved to another site) before the old row
//! is cleaned up at apply time.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();

        // ── 1. site_ports ──────────────────────────────────────────────────
        db.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS site_ports ( \
                 id uuid PRIMARY KEY, \
                 site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE, \
                 listen_addr text NOT NULL DEFAULT '0.0.0.0', \
                 listen_port integer NOT NULL, \
                 protocol text NOT NULL DEFAULT 'http', \
                 socket_opts jsonb NOT NULL DEFAULT '{}'::jsonb, \
                 enabled boolean NOT NULL DEFAULT true, \
                 applied boolean NOT NULL DEFAULT false, \
                 applied_listen_addr text, \
                 applied_listen_port integer, \
                 applied_protocol text, \
                 applied_socket_opts jsonb, \
                 pending_delete boolean NOT NULL DEFAULT false, \
                 created_at timestamptz NOT NULL DEFAULT now(), \
                 updated_at timestamptz NOT NULL DEFAULT now() \
             )",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE site_ports ADD CONSTRAINT ck_site_ports_protocol \
                     CHECK (protocol IN ('http', 'https')); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE site_ports ADD CONSTRAINT ck_site_ports_listen_port \
                     CHECK (listen_port BETWEEN 1 AND 65535); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_site_ports_listener \
             ON site_ports (listen_addr, listen_port) WHERE NOT pending_delete",
        )
        .await?;
        db.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_site_ports_site \
             ON site_ports (site_id)",
        )
        .await?;

        // ── 2. Backfill one row per legacy site ─────────────────────────────
        // Invalid `listen_port` rows (outside 1..=65535) are skipped; the
        // sites table already enforces the range, but a hand-edited schema
        // from an older release may not. `applied` is true when the site had
        // ever been applied (`applied_enabled` or a non-null applied port).
        db.execute_unprepared(
            "INSERT INTO site_ports ( \
                 id, site_id, listen_addr, listen_port, protocol, socket_opts, \
                 enabled, applied, applied_listen_addr, applied_listen_port, \
                 applied_protocol, applied_socket_opts, pending_delete, \
                 created_at, updated_at \
             ) \
             SELECT gen_random_uuid(), s.id, \
                    COALESCE(NULLIF(s.listen_addr, ''), '0.0.0.0'), \
                    s.listen_port, \
                    CASE WHEN lower(COALESCE(s.protocol, '')) = 'https' THEN 'https' ELSE 'http' END, \
                    COALESCE(s.socket_opts, '{}'::jsonb), \
                    true, \
                    (COALESCE(s.applied_enabled, false) \
                        OR s.applied_listen_port IS NOT NULL), \
                    COALESCE(s.applied_listen_addr, s.listen_addr, '0.0.0.0'), \
                    COALESCE(s.applied_listen_port, s.listen_port), \
                    COALESCE(s.applied_protocol, s.protocol, 'http'), \
                    COALESCE(s.applied_socket_opts, s.socket_opts, '{}'::jsonb), \
                    false, \
                    s.created_at, s.updated_at \
             FROM sites s \
             WHERE s.listen_port BETWEEN 1 AND 65535 \
               AND NOT EXISTS (SELECT 1 FROM site_ports sp WHERE sp.site_id = s.id)",
        )
        .await?;

        // System sites (80/443) must always have a port row even if a bad
        // legacy listen_port was skipped above.
        db.execute_unprepared(
            "DO $$ DECLARE r record; BEGIN \
                 FOR r IN SELECT * FROM sites WHERE is_system AND NOT EXISTS \
                     (SELECT 1 FROM site_ports sp WHERE sp.site_id = sites.id) \
                 LOOP \
                     INSERT INTO site_ports ( \
                         id, site_id, listen_addr, listen_port, protocol, \
                         socket_opts, enabled, applied, applied_listen_addr, \
                         applied_listen_port, applied_protocol, \
                         applied_socket_opts, pending_delete, created_at, \
                         updated_at \
                     ) VALUES ( \
                         gen_random_uuid(), r.id, \
                         COALESCE(NULLIF(r.listen_addr, ''), '0.0.0.0'), \
                         CASE WHEN r.listen_port BETWEEN 1 AND 65535 THEN r.listen_port \
                              WHEN lower(COALESCE(r.protocol, 'http')) = 'https' THEN 443 \
                              ELSE 80 END, \
                         CASE WHEN lower(COALESCE(r.protocol, '')) = 'https' THEN 'https' ELSE 'http' END, \
                         COALESCE(r.socket_opts, '{}'::jsonb), \
                         true, true, \
                         COALESCE(r.applied_listen_addr, r.listen_addr, '0.0.0.0'), \
                         CASE WHEN COALESCE(r.applied_listen_port, r.listen_port) BETWEEN 1 AND 65535 \
                              THEN r.applied_listen_port ELSE r.listen_port END, \
                         COALESCE(r.applied_protocol, r.protocol, 'http'), \
                         COALESCE(r.applied_socket_opts, r.socket_opts, '{}'::jsonb), \
                         false, r.created_at, r.updated_at \
                     ); \
                 END LOOP; \
             END $$",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("DROP TABLE IF EXISTS site_ports")
            .await?;
        Ok(())
    }
}
