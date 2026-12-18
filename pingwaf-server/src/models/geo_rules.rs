//! `geo_rules` — per-site geographic restriction configuration.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize,
)]
#[sea_orm(table_name = "geo_rules")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub site_id: Uuid,
    /// `None` = port-site policy; `Some` = virtual-site policy.
    pub virtual_site_id: Option<Uuid>,
    pub enabled: bool,
    pub mode: String,
    pub countries: Vec<String>,
    pub blocked_asns: Vec<String>,
    pub block_unknown: bool,
    pub action: String,
    /// Empty = the whole site; otherwise geo restrictions only apply to
    /// matching request paths.
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_match_type")]
    pub match_type: String,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

fn default_match_type() -> String {
    "prefix".to_string()
}
