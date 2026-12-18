//! Two-level policy resolution: port-site policy (`virtual_site_id IS NULL`)
//! versus virtual-site policy (`virtual_site_id = Some(vsite)`).
//!
//! Contract §4.3:
//! - Scalar/singleton policies: the site-level row wins when present,
//!   otherwise the virtual-site row, otherwise the system default.
//! - Rule/list policies: both sets apply (union). Site-level entries are
//!   evaluated/present first; a virtual-site entry with the same key
//!   (rule name, path, error-page scope+status) is dropped so the site-level
//!   definition overrides it.
//! - IP access rules: site-level rules sorted by priority, then virtual-site
//!   rules sorted by priority, then `sites.ip_acl_default`.
//!
//! The loaders below are public so the gRPC bundle builder and the route
//! simulator can share one implementation of the contract.

use std::collections::HashSet;
use std::hash::Hash;

use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbErr, EntityTrait, QueryFilter,
};
use uuid::Uuid;

use crate::models::{
    bot_protection, cache_rules, challenge_settings, error_pages, geo_rules,
    ip_access_rules, path_exceptions, rate_limit_rules, rewrite_rules, rule,
    rule_groups, site, waf_settings,
};

/// Scalar policy resolution: site-level row first, then virtual-site row.
pub fn effective_scalar<T>(site: Option<T>, vsite: Option<T>) -> Option<T> {
    site.or(vsite)
}

/// Rule/list merge: site entries first, then virtual-site entries. Entries
/// whose key already appeared are dropped, so the site-level definition wins
/// over the virtual-site one (first wins).
pub fn merge_rules<T, K, F>(site: Vec<T>, vsite: Vec<T>, key: F) -> Vec<T>
where
    K: Eq + Hash,
    F: Fn(&T) -> K,
{
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(site.len() + vsite.len());
    for item in site.into_iter().chain(vsite.into_iter()) {
        if seen.insert(key(&item)) {
            out.push(item);
        }
    }
    out
}

/// Merge rule-like policies keyed by name.
pub fn merge_by_name<T, F>(site: Vec<T>, vsite: Vec<T>, name: F) -> Vec<T>
where
    F: Fn(&T) -> String,
{
    merge_rules(site, vsite, |item| name(item))
}

/// Merge path exceptions keyed by `(path, match_type)`.
pub fn merge_path_exceptions(
    site: Vec<path_exceptions::Model>,
    vsite: Vec<path_exceptions::Model>,
) -> Vec<path_exceptions::Model> {
    merge_rules(site, vsite, |row| {
        (row.path.clone(), row.match_type.clone())
    })
}

/// Merge error pages keyed by `(scope, status_code)`.
pub fn merge_error_pages(
    site: Vec<error_pages::Model>,
    vsite: Vec<error_pages::Model>,
) -> Vec<error_pages::Model> {
    merge_rules(site, vsite, |row| (row.scope.clone(), row.status_code))
}

/// IP access rule evaluation order: all site-level rules (sorted by priority,
/// then name), then all virtual-site rules (same ordering). A virtual-site
/// rule whose name matches a site-level rule is dropped (site overrides).
pub fn merge_ip_access_rules(
    mut site: Vec<ip_access_rules::Model>,
    mut vsite: Vec<ip_access_rules::Model>,
) -> Vec<ip_access_rules::Model> {
    let sort = |rows: &mut Vec<ip_access_rules::Model>| {
        rows.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.name.cmp(&b.name))
        });
    };
    sort(&mut site);
    sort(&mut vsite);
    let site_names: HashSet<String> =
        site.iter().map(|r| r.name.clone()).collect();
    let mut out = site;
    out.extend(vsite.into_iter().filter(|r| !site_names.contains(&r.name)));
    out
}

/// Merged WAF rules: site rules first, then virtual-site rules (same-name
/// site rule wins).
pub fn merge_waf_rules(
    site: Vec<rule::Model>,
    vsite: Vec<rule::Model>,
) -> Vec<rule::Model> {
    merge_by_name(site, vsite, |row| row.name.clone())
}

/// Merged rate-limit rules: site rules first, then virtual-site rules.
pub fn merge_rate_limit_rules(
    site: Vec<rate_limit_rules::Model>,
    vsite: Vec<rate_limit_rules::Model>,
) -> Vec<rate_limit_rules::Model> {
    merge_by_name(site, vsite, |row| row.name.clone())
}

/// Merged cache rules: site rules first, then virtual-site rules.
pub fn merge_cache_rules(
    site: Vec<cache_rules::Model>,
    vsite: Vec<cache_rules::Model>,
) -> Vec<cache_rules::Model> {
    merge_by_name(site, vsite, |row| row.name.clone())
}

/// Merged rewrite rules: site rules first, then virtual-site rules.
pub fn merge_rewrite_rules(
    site: Vec<rewrite_rules::Model>,
    vsite: Vec<rewrite_rules::Model>,
) -> Vec<rewrite_rules::Model> {
    merge_by_name(site, vsite, |row| row.name.clone())
}

/// Merged rule groups: site groups first, then virtual-site groups.
pub fn merge_rule_groups(
    site: Vec<rule_groups::Model>,
    vsite: Vec<rule_groups::Model>,
) -> Vec<rule_groups::Model> {
    merge_by_name(site, vsite, |row| row.name.clone())
}

fn scoped_condition<C: ColumnTrait>(
    site_col: &C,
    vsite_col: &C,
    site_id: Uuid,
    virtual_site_id: Option<Uuid>,
) -> Condition {
    let mut condition = Condition::all().add(site_col.clone().eq(site_id));
    condition = condition.add(match virtual_site_id {
        Some(vsite) => Condition::any()
            .add(vsite_col.clone().is_null())
            .add(vsite_col.clone().eq(vsite)),
        None => Condition::all().add(vsite_col.clone().is_null()),
    });
    condition
}

macro_rules! scoped_list_loader {
    ($name:ident, $entity:ident, $merge:expr) => {
        /// Load site-level plus virtual-site rows and merge them per §4.3.
        pub async fn $name(
            db: &impl ConnectionTrait,
            site_id: Uuid,
            virtual_site_id: Option<Uuid>,
        ) -> Result<Vec<$entity::Model>, DbErr> {
            let condition = scoped_condition(
                &$entity::Column::SiteId,
                &$entity::Column::VirtualSiteId,
                site_id,
                virtual_site_id,
            );
            let rows =
                $entity::Entity::find().filter(condition).all(db).await?;
            let mut site_rows = Vec::new();
            let mut vsite_rows = Vec::new();
            for row in rows {
                if row.virtual_site_id.is_some() {
                    vsite_rows.push(row);
                } else {
                    site_rows.push(row);
                }
            }
            Ok($merge(site_rows, vsite_rows))
        }
    };
}

scoped_list_loader!(
    load_effective_ip_access_rules,
    ip_access_rules,
    merge_ip_access_rules
);
scoped_list_loader!(load_effective_waf_rules, rule, merge_waf_rules);
scoped_list_loader!(load_effective_rule_groups, rule_groups, merge_rule_groups);
scoped_list_loader!(
    load_effective_rate_limit_rules,
    rate_limit_rules,
    merge_rate_limit_rules
);
scoped_list_loader!(load_effective_cache_rules, cache_rules, merge_cache_rules);
scoped_list_loader!(
    load_effective_path_exceptions,
    path_exceptions,
    merge_path_exceptions
);
scoped_list_loader!(
    load_effective_rewrite_rules,
    rewrite_rules,
    merge_rewrite_rules
);

macro_rules! scoped_scalar_loader {
    ($name:ident, $entity:ident) => {
        /// Load the effective singleton: site-level row wins over virtual-site.
        pub async fn $name(
            db: &impl ConnectionTrait,
            site_id: Uuid,
            virtual_site_id: Option<Uuid>,
        ) -> Result<Option<$entity::Model>, DbErr> {
            let condition = scoped_condition(
                &$entity::Column::SiteId,
                &$entity::Column::VirtualSiteId,
                site_id,
                virtual_site_id,
            );
            let rows =
                $entity::Entity::find().filter(condition).all(db).await?;
            let mut site_row = None;
            let mut vsite_row = None;
            for row in rows {
                if row.virtual_site_id.is_some() {
                    vsite_row = Some(row);
                } else {
                    site_row = Some(row);
                }
            }
            Ok(effective_scalar(site_row, vsite_row))
        }
    };
}

scoped_scalar_loader!(load_effective_waf_settings, waf_settings);
scoped_scalar_loader!(load_effective_geo_rules, geo_rules);
scoped_scalar_loader!(load_effective_bot_protection, bot_protection);
scoped_scalar_loader!(load_effective_challenge_settings, challenge_settings);

/// Error pages have no `site_id`; `virtual_site_id IS NULL` is the global /
/// port-site page, a value is the virtual-site override.
pub async fn load_effective_error_pages(
    db: &impl ConnectionTrait,
    virtual_site_id: Option<Uuid>,
) -> Result<Vec<error_pages::Model>, DbErr> {
    let mut condition = Condition::all();
    condition = condition.add(match virtual_site_id {
        Some(vsite) => Condition::any()
            .add(error_pages::Column::VirtualSiteId.is_null())
            .add(error_pages::Column::VirtualSiteId.eq(vsite)),
        None => {
            Condition::all().add(error_pages::Column::VirtualSiteId.is_null())
        },
    });
    let rows = error_pages::Entity::find()
        .filter(condition)
        .all(db)
        .await?;
    let mut site_rows = Vec::new();
    let mut vsite_rows = Vec::new();
    for row in rows {
        if row.virtual_site_id.is_some() {
            vsite_rows.push(row);
        } else {
            site_rows.push(row);
        }
    }
    Ok(merge_error_pages(site_rows, vsite_rows))
}

/// Reads the port site's IP ACL default (`allow` / `deny`). A missing site
/// reports the schema default `allow`.
pub async fn load_ip_acl_default(
    db: &impl ConnectionTrait,
    site_id: Uuid,
) -> Result<String, DbErr> {
    Ok(site::Entity::find_by_id(site_id)
        .one(db)
        .await?
        .map(|row| row.ip_acl_default)
        .unwrap_or_else(|| crate::models::ip_acl_default::ALLOW.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn waf_row(
        id: Uuid,
        site_id: Uuid,
        vsite: Option<Uuid>,
        waf_enabled: bool,
        mode: &str,
        monitor_categories: Vec<String>,
    ) -> waf_settings::Model {
        waf_settings::Model {
            id,
            site_id,
            virtual_site_id: vsite,
            waf_enabled,
            mode: mode.to_string(),
            paranoia_level: 2,
            advanced_mode: false,
            monitor_categories,
            monitor_stacks: Vec::new(),
            monitor_managed_rules: Vec::new(),
            body_stage_timeout_secs: 30,
            auto_ban: serde_json::json!({}),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn ip_row(
        site_id: Uuid,
        vsite: Option<Uuid>,
        name: &str,
        priority: i32,
    ) -> ip_access_rules::Model {
        ip_access_rules::Model {
            id: Uuid::new_v4(),
            site_id,
            virtual_site_id: vsite,
            group_id: None,
            name: name.to_string(),
            ip_ranges: vec!["10.0.0.1".to_string()],
            action: "block".to_string(),
            note: None,
            enabled: true,
            path: String::new(),
            match_type: "prefix".to_string(),
            priority,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn rule_row(
        site_id: Uuid,
        vsite: Option<Uuid>,
        name: &str,
        action: &str,
    ) -> rule::Model {
        rule::Model {
            id: Uuid::new_v4(),
            group_id: None,
            site_id,
            virtual_site_id: vsite,
            name: name.to_string(),
            description: None,
            expression: "true".to_string(),
            action: action.to_string(),
            severity: 3,
            tags: Vec::new(),
            enabled: true,
            mode: "block".to_string(),
            priority: 0,
            managed_rule_id: None,
            skip_rule_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn scalar_site_row_overrides_vsite_row() {
        let site_id = Uuid::new_v4();
        let vsite_id = Uuid::new_v4();
        let site_row =
            waf_row(Uuid::new_v4(), site_id, None, true, "block", vec![]);
        let vsite_row = waf_row(
            Uuid::new_v4(),
            site_id,
            Some(vsite_id),
            false,
            "monitor",
            vec!["sqli".to_string()],
        );

        let merged =
            effective_scalar(Some(site_row.clone()), Some(vsite_row.clone()))
                .unwrap();
        assert!(merged.waf_enabled);
        assert_eq!(merged.mode, "block");

        // Without a site-level row the virtual-site row applies.
        let merged = effective_scalar(None, Some(vsite_row.clone())).unwrap();
        assert_eq!(merged.id, vsite_row.id);
        assert_eq!(merged.mode, "monitor");

        // Neither row -> system default (None).
        assert!(effective_scalar::<waf_settings::Model>(None, None).is_none());
    }

    #[test]
    fn ip_rules_site_evaluated_first_and_overrides_same_name() {
        let site_id = Uuid::new_v4();
        let vsite_id = Uuid::new_v4();
        let site_allow = ip_row(site_id, None, "shared", 10);
        let site_block = ip_row(site_id, None, "block-all", 5);
        let vsite_allow = ip_row(site_id, Some(vsite_id), "vsite-allow", 1);
        let vsite_shadowed = ip_row(site_id, Some(vsite_id), "shared", 1);

        let merged = merge_ip_access_rules(
            vec![site_allow.clone(), site_block.clone()],
            vec![vsite_allow.clone(), vsite_shadowed],
        );

        // Priority order inside the site band, then virtual-site rules.
        let names: Vec<&str> =
            merged.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, vec!["block-all", "shared", "vsite-allow"]);
        // The same-name virtual-site rule was overridden by the site one.
        assert_eq!(merged[1].virtual_site_id, None);
        assert_eq!(merged[1].id, site_allow.id);
        // Virtual-site rule keeps its scope marker.
        assert_eq!(merged[2].virtual_site_id, Some(vsite_id));
    }

    #[test]
    fn waf_rules_union_site_first_and_same_name_site_wins() {
        let site_id = Uuid::new_v4();
        let vsite_id = Uuid::new_v4();
        let site_rule = rule_row(site_id, None, "dup", "block");
        let vsite_rule = rule_row(site_id, Some(vsite_id), "dup", "log");
        let vsite_only = rule_row(site_id, Some(vsite_id), "only-vsite", "log");

        let merged = merge_waf_rules(
            vec![site_rule.clone()],
            vec![vsite_rule, vsite_only.clone()],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, site_rule.id);
        assert_eq!(merged[0].action, "block");
        assert_eq!(merged[1].id, vsite_only.id);
    }

    #[test]
    fn site_level_only_lists_exclude_vsite_rows() {
        let rows =
            vec![("site", None::<Uuid>), ("vsite", Some(Uuid::new_v4()))];
        let mut site_rows = Vec::new();
        let mut vsite_rows = Vec::new();
        for (name, scope) in rows {
            let row = rule_row(Uuid::new_v4(), scope, name, "block");
            if row.virtual_site_id.is_some() {
                vsite_rows.push(row);
            } else {
                site_rows.push(row);
            }
        }
        let merged = merge_waf_rules(site_rows, Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name, "site");
    }
}
