//! Listener apply state: the applied-listener snapshot and agent acknowledgements.
//!
//! Port-site listener changes are not hot-reloadable: the data plane has to
//! bind a new listener set (zero-downtime replacement). The console therefore
//! shows a two-phase state machine:
//!
//! 1. a listener-affecting edit writes `sites.listener_state = 'pending'` and
//!    leaves the `applied_*` snapshot untouched;
//! 2. `POST /sites/{id}/apply` snapshots the desired listener fields into the
//!    `applied_*` columns, computes a generation hash over the whole applied
//!    listener set and writes it into `sites.listener_generation`; the data
//!    plane acknowledges that generation in its heartbeat, which the control
//!    plane records on `agents.listener_generation` / `agents.listener_error`.
//!
//! `000130` created the port-site columns without a notion of "what the data
//! plane is actually serving", so every existing row is backfilled as applied
//! and synced: `applied_* = listen_*`, `applied_enabled = true`,
//! `listener_state = 'synced'`.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();

        // ── 1. sites: applied listener snapshot + apply state ───────────────
        db.execute_unprepared(
            "ALTER TABLE sites \
                 ADD COLUMN IF NOT EXISTS applied_listen_addr text, \
                 ADD COLUMN IF NOT EXISTS applied_listen_port integer, \
                 ADD COLUMN IF NOT EXISTS applied_protocol text, \
                 ADD COLUMN IF NOT EXISTS applied_socket_opts jsonb, \
                 ADD COLUMN IF NOT EXISTS applied_enabled boolean NOT NULL DEFAULT true, \
                 ADD COLUMN IF NOT EXISTS listener_state text NOT NULL DEFAULT 'synced', \
                 ADD COLUMN IF NOT EXISTS listener_error text, \
                 ADD COLUMN IF NOT EXISTS listener_generation text, \
                 ADD COLUMN IF NOT EXISTS listener_requested_at timestamptz",
        )
        .await?;

        // Existing rows have been serving whatever `listen_*` says since 000130.
        // A newly created site keeps `applied_* = NULL` until it is applied:
        // the data plane reads these columns to decide which listeners it
        // should run (NULL = never applied, not part of the bundle).
        db.execute_unprepared(
            "UPDATE sites \
                SET applied_listen_addr = listen_addr, \
                    applied_listen_port = listen_port, \
                    applied_protocol = protocol, \
                    applied_socket_opts = socket_opts, \
                    applied_enabled = true, \
                    listener_state = 'synced'",
        )
        .await?;

        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_listener_state \
                     CHECK (listener_state IN ('synced', 'pending', 'applying', 'failed', 'unsupported')); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;
        db.execute_unprepared(
            "DO $$ BEGIN \
                 ALTER TABLE sites ADD CONSTRAINT ck_sites_applied_listen_port \
                     CHECK (applied_listen_port BETWEEN 1 AND 65535); \
             EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        )
        .await?;

        // ── 2. agents: what the data plane last reported ────────────────────
        // Written by the gRPC heartbeat handler (`record_listener_report`);
        // `NULL` means the agent has never reported (older builds).
        db.execute_unprepared(
            "ALTER TABLE agents \
                 ADD COLUMN IF NOT EXISTS listener_generation text, \
                 ADD COLUMN IF NOT EXISTS listener_error text, \
                 ADD COLUMN IF NOT EXISTS listener_reported_at timestamptz",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            "ALTER TABLE agents \
                 DROP COLUMN IF EXISTS listener_reported_at, \
                 DROP COLUMN IF EXISTS listener_error, \
                 DROP COLUMN IF EXISTS listener_generation",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE sites \
                 DROP CONSTRAINT IF EXISTS ck_sites_applied_listen_port, \
                 DROP CONSTRAINT IF EXISTS ck_sites_listener_state",
        )
        .await?;
        db.execute_unprepared(
            "ALTER TABLE sites \
                 DROP COLUMN IF EXISTS listener_requested_at, \
                 DROP COLUMN IF EXISTS listener_generation, \
                 DROP COLUMN IF EXISTS listener_error, \
                 DROP COLUMN IF EXISTS listener_state, \
                 DROP COLUMN IF EXISTS applied_enabled, \
                 DROP COLUMN IF EXISTS applied_socket_opts, \
                 DROP COLUMN IF EXISTS applied_protocol, \
                 DROP COLUMN IF EXISTS applied_listen_port, \
                 DROP COLUMN IF EXISTS applied_listen_addr",
        )
        .await?;
        Ok(())
    }
}
