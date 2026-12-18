/// Upper bound for one gRPC message on the control-plane channel.
///
/// A full `SiteConfig` carries every site's rules; a deployment with a large
/// global IP group (hundreds of thousands of CIDRs) used to exceed tonic's
/// 4 MiB default and the agent could never sync. Both the server and the
/// agent client must raise their limits to this value.
pub const MAX_GRPC_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// Generated gRPC code for PingWAF control plane protocol
#[allow(clippy::all)]
#[allow(warnings)]
pub mod control_plane {
    tonic::include_proto!("pingwaf");
}

// Re-export commonly used types at crate root for convenience
pub use control_plane::*;

impl WafAutoBan {
    pub const RECOMMENDED: Self = Self {
        enabled: false,
        window_secs: 60,
        threshold: 5,
        duration_secs: 300,
    };

    pub const LEGACY: Self = Self {
        enabled: true,
        window_secs: 60,
        threshold: 1,
        duration_secs: 600,
    };

    pub fn is_valid(&self) -> bool {
        (1..=600).contains(&self.window_secs)
            && (1..=100).contains(&self.threshold)
            && (1..=86400).contains(&self.duration_secs)
    }

    pub fn is_legacy_behavior(&self) -> bool {
        self.enabled && self.threshold == 1 && self.duration_secs == 600
    }
}

/// Effective policy of one virtual site, serialized into
/// `RuleBundle.vsite_policies_json` keyed by virtual-site id.
///
/// Contract §4.3: scalar/single-row policies prefer the port-site row when it
/// exists (otherwise the virtual-site row); rule/list policies are the union
/// with port-site rows first. The control plane resolves that merge and ships
/// the result here so the data plane can switch a request's policy set purely
/// from its matched location name.
///
/// `inherit_site_policy` is kept for compatibility with older bundles that
/// only carried an inheritance marker (`inherit_site_policy: true` and no
/// policy fields): such an entry falls back to the port-site policy as before.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct VsitePolicy {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub virtual_site_id: String,
    #[serde(default)]
    pub inherit_site_policy: bool,
    #[serde(default)]
    pub waf: Option<WafConfig>,
    #[serde(default)]
    pub rate_limit_rules: Vec<RateLimitRule>,
    #[serde(default)]
    pub ip_access_rules: Vec<IpAccessRule>,
    #[serde(default)]
    pub geo: Option<GeoConfig>,
    #[serde(default)]
    pub cache_rules: Vec<CacheRule>,
    #[serde(default)]
    pub challenge: Option<ChallengeConfig>,
    #[serde(default)]
    pub rewrite_rules: Vec<RewriteRule>,
    #[serde(default)]
    pub error_pages: Vec<CustomErrorPage>,
    #[serde(default)]
    pub bot_protection: Option<BotProtectionConfig>,
    #[serde(default)]
    pub path_exceptions: Vec<PathException>,
}
