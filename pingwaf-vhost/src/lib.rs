//! Virtual-site matching primitives shared by the control plane and the data
//! plane.
//!
//! A port site (`sites`) owns one or more virtual sites (`virtual_sites`).
//! Each virtual site declares what requests it wants (`VirtualSiteMatchSpec`)
//! and how specific that declaration is. This crate is deliberately pure: no
//! database, no async runtime, no I/O. Everything here is deterministic and
//! unit-testable.

use std::net::IpAddr;

use ipnet::IpNet;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// Maximum number of regex host patterns a single virtual site may declare.
pub const MAX_HOST_REGEX: usize = 16;

/// Longest accepted hostname, in bytes (after port and trailing dots are
/// removed).
pub const MAX_HOST_LEN: usize = 253;
/// Longest accepted label inside a hostname.
pub const MAX_LABEL_LEN: usize = 63;

/// One host match pattern of a virtual site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum HostPattern {
    /// Exact hostname (normalized case-insensitively).
    Exact(String),
    /// Single-label wildcard, e.g. `*.example.com`. `*` matches exactly one
    /// DNS label (never empty, never containing a dot).
    Wildcard(String),
    /// Anchored regular expression (case-insensitive).
    Regex(String),
}

/// Operator a [`Condition`] applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CondOp {
    /// The header/query parameter/cookie is present (any value).
    Exists,
    /// At least one value equals `value` (`case_sensitive` decides how).
    Equals,
}

/// One header, query parameter or cookie condition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub name: String,
    pub op: CondOp,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub case_sensitive: bool,
}

/// The cross-dimensional AND match spec of a virtual site.
///
/// Within a dimension the entries are ORed by the caller (any host pattern,
/// any method, any CIDR), condition rows (`match_headers`, `match_query`,
/// `match_cookies`) are combined with logical AND, and all populated dimensions are combined with AND.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualSiteMatchSpec {
    #[serde(default)]
    pub hosts: Vec<HostPattern>,
    #[serde(default)]
    pub match_headers: Vec<Condition>,
    #[serde(default)]
    pub match_query: Vec<Condition>,
    #[serde(default)]
    pub match_cookies: Vec<Condition>,
    #[serde(default)]
    pub match_methods: Vec<String>,
    #[serde(default)]
    pub match_ip_ranges: Vec<String>,
}

/// Compact virtual-site description used for ordering and selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualSiteSpec {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    pub is_default: bool,
    pub spec: VirtualSiteMatchSpec,
}

/// Request facts extracted once per request and reused across candidates.
#[derive(Clone, Debug)]
pub struct RequestFacts<'a> {
    pub host: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub headers: &'a [(String, String)],
    pub cookies: &'a [(String, String)],
    pub client_ip: Option<IpAddr>,
}

/// Validation failure for a spec or a single condition/CIDR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecError {
    /// Field path, e.g. `hosts[1]` or `match_headers[0].value`.
    pub field: String,
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

impl SpecError {
    fn new(
        field: impl Into<String>,
        code: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field: field.into(),
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} ({})", self.field, self.message, self.code)
    }
}

impl std::error::Error for SpecError {}

// ── Host normalization ───────────────────────────────────────────────────

/// Normalizes a request `Host` value (or configured exact host):
/// strips the port, one or more trailing dots, ASCII-lowercases, validates
/// label syntax and length, and canonicalizes IPv6/IPv4 literals. Punycode
/// (`xn--…`) passes through as ordinary ASCII labels. Returns `None` when the
/// value is empty or not a legal host.
pub fn normalize_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Bracketed IPv6 literal with optional port: `[::1]:8080`.
    if let Some(rest) = trimmed.strip_prefix('[') {
        let close = rest.find(']')?;
        let addr_text = &rest[..close];
        let after = &rest[close + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        let addr: std::net::Ipv6Addr = addr_text.parse().ok()?;
        return Some(format!("[{}]", addr));
    }

    // Bare IPv6 literal (no port). Host headers are supposed to bracket them,
    // but configuration/SNI inputs sometimes omit the brackets.
    if trimmed.matches(':').count() > 1 {
        let addr: std::net::Ipv6Addr = trimmed.parse().ok()?;
        return Some(format!("[{addr}]"));
    }

    // Strip an optional `:port` suffix (only one colon can remain here).
    let host_port = trimmed.rsplit_once(':');
    let host = match host_port {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            host
        },
        None => trimmed,
    };

    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    if lower.len() > MAX_HOST_LEN {
        return None;
    }

    // IPv4 literal canonicalization.
    if let Ok(addr) = lower.parse::<std::net::Ipv4Addr>() {
        return Some(addr.to_string());
    }

    let mut labels = 0usize;
    for label in lower.split('.') {
        if label.is_empty() || label.len() > MAX_LABEL_LEN {
            return None;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return None;
        }
        if !label.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || b == b'-'
                || b == b'_'
        }) {
            return None;
        }
        labels += 1;
    }
    if labels == 0 {
        return None;
    }
    Some(lower)
}

/// Normalizes a request path: cuts the query string and fragment, ensures a
/// leading `/`, collapses repeated slashes, resolves `.`/`..` segments and
/// drops a trailing slash (except for the root path). Path matching stays
/// case-sensitive.
pub fn normalize_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_tail = trimmed.split(['?', '#']).next().unwrap_or("");
    if without_tail.is_empty() {
        return "/".to_string();
    }

    let mut segments: Vec<&str> = Vec::new();
    for segment in without_tail.split('/') {
        match segment {
            "" | "." => {},
            ".." => {
                segments.pop();
            },
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

// ── Validation ───────────────────────────────────────────────────────────

/// Removes the `*.` prefix of a wildcard host pattern and validates that the
/// remaining suffix is a legal normalized host with at least one dot (or an
/// IP-like suffix is rejected).
fn validate_wildcard(value: &str) -> Result<String, SpecError> {
    let Some(suffix) = value.strip_prefix("*.") else {
        return Err(SpecError::new(
            "host",
            "host.invalid_wildcard",
            format!("wildcard host '{value}' must start with '*.'"),
        ));
    };
    if suffix.contains('*') {
        return Err(SpecError::new(
            "host",
            "host.invalid_wildcard",
            format!(
                "wildcard host '{value}' may only use '*' as the first label"
            ),
        ));
    }
    let Some(normalized) = normalize_host(suffix) else {
        return Err(SpecError::new(
            "host",
            "host.invalid",
            format!("wildcard host '{value}' has an invalid suffix"),
        ));
    };
    if !normalized.contains('.') {
        return Err(SpecError::new(
            "host",
            "host.invalid_wildcard",
            format!("wildcard host '{value}' needs a dotted suffix"),
        ));
    }
    Ok(format!("*.{normalized}"))
}

fn validate_host_pattern(
    index: usize,
    pattern: &HostPattern,
    regex_count: &mut usize,
) -> Result<(), SpecError> {
    let field = format!("hosts[{index}]");
    match pattern {
        HostPattern::Exact(value) => {
            let Some(normalized) = normalize_host(value) else {
                return Err(SpecError::new(
                    field,
                    "host.invalid",
                    format!("'{value}' is not a valid host"),
                ));
            };
            if normalized != value.trim().trim_end_matches('.') {
                // Only dotted-case / trailing-dot differences are harmless, but
                // reject values carrying a scheme, path or port.
                if normalized != value.trim().to_ascii_lowercase() {
                    return Err(SpecError::new(
                        field,
                        "host.not_normalized",
                        format!(
                            "host '{value}' must not carry a port, scheme or path"
                        ),
                    ));
                }
            }
            Ok(())
        },
        HostPattern::Wildcard(value) => validate_wildcard(value)
            .map(|_| ())
            .map_err(|err| SpecError {
                field: field.to_string(),
                ..err
            }),
        HostPattern::Regex(value) => {
            *regex_count += 1;
            if *regex_count > MAX_HOST_REGEX {
                return Err(SpecError::new(
                    field,
                    "host.too_many_regex",
                    format!(
                        "at most {MAX_HOST_REGEX} regex host patterns are allowed"
                    ),
                ));
            }
            if value.len() > 512 {
                return Err(SpecError::new(
                    field,
                    "host.regex_too_long",
                    "host regex must be at most 512 characters",
                ));
            }
            let anchored = format!("^(?:{value})$");
            Regex::new(&anchored).map_err(|err| {
                SpecError::new(
                    field,
                    "host.invalid_regex",
                    format!("invalid host regex: {err}"),
                )
            })?;
            Ok(())
        },
    }
}

fn anchor_host_regex(value: &str) -> String {
    let inner = value.strip_prefix('^').unwrap_or(value);
    let inner = inner.strip_suffix('$').unwrap_or(inner);
    format!("(?i-u)^(?:{inner})$")
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Validates one condition row. Header/query/cookie names must be non-empty
/// HTTP token names (header names are case-insensitive; the caller decides
/// which character set applies — this validator accepts any RFC 7230 token).
pub fn validate_condition(c: &Condition) -> Result<(), SpecError> {
    if c.name.is_empty() {
        return Err(SpecError::new(
            "name",
            "condition.name_required",
            "condition name must not be empty",
        ));
    }
    if c.name.len() > 128 {
        return Err(SpecError::new(
            "name",
            "condition.name_too_long",
            "condition name must be at most 128 characters",
        ));
    }
    if !c.name.bytes().all(is_token_char) {
        return Err(SpecError::new(
            "name",
            "condition.invalid_name",
            format!("'{}' is not a valid header/query/cookie name", c.name),
        ));
    }
    match c.op {
        CondOp::Exists => {
            if c.value.as_deref().is_some_and(|v| !v.is_empty()) {
                return Err(SpecError::new(
                    "value",
                    "condition.value_not_allowed",
                    "an exists condition must not carry a value",
                ));
            }
        },
        CondOp::Equals => {
            let Some(value) = c.value.as_deref() else {
                return Err(SpecError::new(
                    "value",
                    "condition.value_required",
                    "an equals condition requires a value",
                ));
            };
            if value.len() > 4096 {
                return Err(SpecError::new(
                    "value",
                    "condition.value_too_long",
                    "condition value must be at most 4096 characters",
                ));
            }
            if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
                return Err(SpecError::new(
                    "value",
                    "condition.invalid_value",
                    "condition value must not contain control characters",
                ));
            }
        },
    }
    Ok(())
}

/// Parses a list of CIDR/IP strings into `IpNet` values. Bare IPs are treated
/// as host routes (`/32` or `/128`).
pub fn parse_cidrs(list: &[String]) -> Result<Vec<IpNet>, SpecError> {
    let mut parsed = Vec::with_capacity(list.len());
    for (index, raw) in list.iter().enumerate() {
        let text = raw.trim();
        let net = if let Ok(net) = text.parse::<IpNet>() {
            net.trunc()
        } else if let Ok(ip) = text.parse::<IpAddr>() {
            IpNet::from(ip)
        } else {
            return Err(SpecError::new(
                format!("match_ip_ranges[{index}]"),
                "ip.invalid",
                format!("'{raw}' is not a valid IP or CIDR"),
            ));
        };
        parsed.push(net);
    }
    Ok(parsed)
}

/// Validates a whole virtual-site match spec. `is_default` relaxes the
/// requirement that at least one matcher is populated (a default site is the
/// fallback and may be fully wildcard).
pub fn validate_match_spec(
    spec: &VirtualSiteMatchSpec,
    is_default: bool,
) -> Result<(), Vec<SpecError>> {
    let mut errors = Vec::new();

    let mut regex_count = 0usize;
    for (index, pattern) in spec.hosts.iter().enumerate() {
        if let Err(err) =
            validate_host_pattern(index, pattern, &mut regex_count)
        {
            errors.push(err);
        }
    }
    // Duplicate hosts are rejected: two entries that normalize to the same
    // pattern inside one site are almost always an operator mistake.
    let mut seen_hosts = std::collections::BTreeSet::new();
    for (index, pattern) in spec.hosts.iter().enumerate() {
        let key = match pattern {
            HostPattern::Exact(v) => format!(
                "exact:{}",
                v.trim().trim_end_matches('.').to_ascii_lowercase()
            ),
            HostPattern::Wildcard(v) => {
                format!("wildcard:{}", v.trim().to_ascii_lowercase())
            },
            HostPattern::Regex(v) => format!("regex:{v}"),
        };
        if !seen_hosts.insert(key) {
            errors.push(SpecError::new(
                format!("hosts[{index}]"),
                "host.duplicate",
                "duplicate host pattern in the same virtual site",
            ));
        }
    }

    let check_conditions =
        |list: &[Condition], prefix: &str, errors: &mut Vec<SpecError>| {
            for (index, condition) in list.iter().enumerate() {
                if let Err(err) = validate_condition(condition) {
                    errors.push(SpecError {
                        field: format!("{prefix}[{index}].{}", err.field),
                        ..err
                    });
                }
            }
        };
    check_conditions(&spec.match_headers, "match_headers", &mut errors);
    check_conditions(&spec.match_query, "match_query", &mut errors);
    check_conditions(&spec.match_cookies, "match_cookies", &mut errors);

    let mut seen_methods = std::collections::BTreeSet::new();
    for (index, method) in spec.match_methods.iter().enumerate() {
        let normalized = method.trim().to_ascii_uppercase();
        if normalized.is_empty() || !normalized.bytes().all(is_token_char) {
            errors.push(SpecError::new(
                format!("match_methods[{index}]"),
                "method.invalid",
                format!("'{method}' is not a valid HTTP method"),
            ));
            continue;
        }
        if !seen_methods.insert(normalized) {
            errors.push(SpecError::new(
                format!("match_methods[{index}]"),
                "method.duplicate",
                format!("duplicate method '{method}'"),
            ));
        }
    }

    if let Err(err) = parse_cidrs(&spec.match_ip_ranges) {
        errors.push(err);
    }

    if !is_default
        && spec.hosts.is_empty()
        && spec.match_headers.is_empty()
        && spec.match_query.is_empty()
        && spec.match_cookies.is_empty()
        && spec.match_methods.is_empty()
        && spec.match_ip_ranges.is_empty()
    {
        errors.push(SpecError::new(
            "spec",
            "spec.empty",
            "a non-default virtual site needs at least one match condition",
        ));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

// ── Matching ─────────────────────────────────────────────────────────────

/// Matches one host pattern against a raw request host.
///
/// * Exact compares normalized hosts case-insensitively.
/// * Wildcard `*.a.com` matches exactly one extra label (`x.a.com`), never the
///   apex (`a.com`) and never more than one label (`a.b.a.com`).
/// * Regex is anchored and case-insensitive.
pub fn matches_host(p: &HostPattern, host: &str) -> bool {
    let Some(normalized) = normalize_host(host) else {
        return false;
    };
    match p {
        HostPattern::Exact(value) => {
            normalize_host(value).is_some_and(|pattern| pattern == normalized)
        },
        HostPattern::Wildcard(value) => {
            let Some(raw_suffix) = value.strip_prefix("*.") else {
                return false;
            };
            let Ok(suffix) =
                validate_wildcard(format!("*.{raw_suffix}").as_str())
            else {
                return false;
            };
            let suffix = &suffix[2..];
            let Some(label_part) =
                normalized.strip_suffix(&format!(".{suffix}"))
            else {
                return false;
            };
            !label_part.is_empty() && !label_part.contains('.')
        },
        HostPattern::Regex(value) => {
            let anchored = anchor_host_regex(value);
            Regex::new(&anchored)
                .map(|regex| regex.is_match(&normalized))
                .unwrap_or(false)
        },
    }
}

fn condition_matches(
    condition: &Condition,
    pairs: &[(String, String)],
    names_case_insensitive: bool,
) -> bool {
    let name_matches = |candidate: &str| {
        if names_case_insensitive {
            condition.name.eq_ignore_ascii_case(candidate)
        } else {
            condition.name == candidate
        }
    };
    match condition.op {
        CondOp::Exists => pairs.iter().any(|(name, _)| name_matches(name)),
        CondOp::Equals => {
            let Some(expected) = condition.value.as_deref() else {
                return false;
            };
            pairs.iter().any(|(name, value)| {
                if !name_matches(name) {
                    return false;
                }
                if condition.case_sensitive {
                    value == expected
                } else {
                    value.eq_ignore_ascii_case(expected)
                }
            })
        },
    }
}

fn query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    let Some(query) = query else {
        return Vec::new();
    };
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let plus_to_space = |text: &str| text.replace('+', " ");
            let decode = |text: &str| {
                urlencoding::decode(&plus_to_space(text))
                    .map(|v| v.into_owned())
                    .unwrap_or_else(|_| text.to_string())
            };
            (decode(name), decode(value))
        })
        .collect()
}

fn method_matches(methods: &[String], method: &str) -> bool {
    methods
        .iter()
        .any(|candidate| candidate.trim().eq_ignore_ascii_case(method.trim()))
}

/// Matches a request against a virtual-site spec. Empty dimensions are
/// ignored; populated dimensions are combined with AND.
pub fn matches(req: &RequestFacts<'_>, spec: &VirtualSiteMatchSpec) -> bool {
    let _ = req.path; // reserved for future path-level matching

    if !spec.hosts.is_empty()
        && !spec.hosts.iter().any(|p| matches_host(p, req.host))
    {
        return false;
    }

    if spec
        .match_headers
        .iter()
        .any(|c| !condition_matches(c, req.headers, true))
    {
        return false;
    }

    if !spec.match_query.is_empty() {
        let pairs = query_pairs(req.query);
        if spec
            .match_query
            .iter()
            .any(|c| !condition_matches(c, &pairs, false))
        {
            return false;
        }
    }

    if spec
        .match_cookies
        .iter()
        .any(|c| !condition_matches(c, req.cookies, false))
    {
        return false;
    }

    if !spec.match_methods.is_empty()
        && !method_matches(&spec.match_methods, req.method)
    {
        return false;
    }

    if !spec.match_ip_ranges.is_empty() {
        let Some(ip) = req.client_ip else {
            return false;
        };
        let Ok(nets) = parse_cidrs(&spec.match_ip_ranges) else {
            return false;
        };
        if !nets.iter().any(|net| net.contains(&ip)) {
            return false;
        }
    }

    true
}

/// Specificity score used as the tie-breaker after `priority` when ordering
/// virtual sites. Higher is more specific. The exact numbers are part of the
/// contract's ordering behaviour, not an external ABI.
pub fn specificity(spec: &VirtualSiteMatchSpec) -> i64 {
    let host_score = spec
        .hosts
        .iter()
        .map(|pattern| match pattern {
            HostPattern::Exact(value) => 10_000 + value.len() as i64,
            HostPattern::Wildcard(value) => 5_000 + value.len() as i64,
            HostPattern::Regex(value) => 1_000 + value.len() as i64,
        })
        .max()
        .unwrap_or(0);
    let header_score = spec.match_headers.len() as i64 * 100;
    let query_score = spec.match_query.len() as i64 * 60;
    let cookie_score = spec.match_cookies.len() as i64 * 60;
    let method_score = spec.match_methods.len() as i64 * 40;
    let ip_score = spec.match_ip_ranges.len() as i64 * 80;
    host_score
        + header_score
        + query_score
        + cookie_score
        + method_score
        + ip_score
}

fn cmp_regular(a: &VirtualSiteSpec, b: &VirtualSiteSpec) -> std::cmp::Ordering {
    b.priority
        .cmp(&a.priority)
        .then_with(|| specificity(&b.spec).cmp(&specificity(&a.spec)))
        .then_with(|| a.id.cmp(&b.id))
}

/// Orders virtual sites for matching: non-default sites first, then default
/// sites; within each group `priority` desc, `specificity` desc, `id` asc.
/// The total order is deterministic even when priorities tie.
pub fn sort_vsites(vsites: &mut [VirtualSiteSpec]) {
    vsites.sort_by(|a, b| {
        a.is_default
            .cmp(&b.is_default)
            .then_with(|| cmp_regular(a, b))
    });
}

/// Returns the first enabled matching virtual site in the given order. A
/// default site is only considered after every regular site failed to match,
/// which makes it the fallback for unmatched requests.
pub fn match_vsite<'a>(
    req: &RequestFacts<'_>,
    ordered: &'a [VirtualSiteSpec],
) -> Option<&'a VirtualSiteSpec> {
    for vsite in ordered {
        if !vsite.enabled || vsite.is_default {
            continue;
        }
        if matches(req, &vsite.spec) {
            return Some(vsite);
        }
    }
    ordered
        .iter()
        .find(|vsite| vsite.enabled && vsite.is_default)
}

/// Whether at least one enabled default virtual site exists in the list.
pub fn has_enabled_default(vsites: &[VirtualSiteSpec]) -> bool {
    vsites.iter().any(|vsite| vsite.enabled && vsite.is_default)
}

/// True when the request matched no virtual site and no default fallback
/// exists, i.e. the port site's `unmatched_action` applies.
pub fn is_unmatched(
    vsites: &[VirtualSiteSpec],
    matched: Option<&VirtualSiteSpec>,
) -> bool {
    matched.is_none() && !has_enabled_default(vsites)
}

/// Compiles a location weight in the `u16` space (pingap weight).
///
/// * `band = min(1000, 60000 / max(1, vsite_total))`, at least 1.
/// * Non-default sites are ranked from the bottom: `(rank_from_bottom + 1) * band`.
///   `rank_from_top` is the zero-based index in the `sort_vsites` order.
/// * Default sites get band 0, so they always sort below regular sites.
/// * `route_rank` is the intra-site route component; it is clamped below the
///   band (and below 1000 for the default band) so a route within one site can
///   never outrank the base location of a higher-priority virtual site.
/// * The result saturates at `65535` instead of overflowing/wrapping.
pub fn compile_location_weight(
    rank_from_top: usize,
    vsite_total: usize,
    route_rank: usize,
    is_default: bool,
) -> u16 {
    let total = vsite_total.max(1);
    let band = (60_000 / total).clamp(1, 1_000);
    if is_default {
        let component = route_rank.min(999) as u64;
        return component.min(65_535) as u16;
    }
    let rank_from_bottom =
        total.saturating_sub(1).saturating_sub(rank_from_top);
    let base = (rank_from_bottom as u64 + 1) * band as u64;
    let component = route_rank.min(band.saturating_sub(1)) as u64;
    (base + component).min(65_535) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(
        host: &'a str,
        headers: &'a [(String, String)],
        cookies: &'a [(String, String)],
    ) -> RequestFacts<'a> {
        RequestFacts {
            host,
            method: "GET",
            path: "/",
            query: None,
            headers,
            cookies,
            client_ip: None,
        }
    }

    fn exact(host: &str) -> HostPattern {
        HostPattern::Exact(host.to_string())
    }

    fn vsite(
        id: &str,
        priority: i32,
        spec: VirtualSiteMatchSpec,
    ) -> VirtualSiteSpec {
        VirtualSiteSpec {
            id: id.to_string(),
            name: id.to_string(),
            enabled: true,
            priority,
            is_default: false,
            spec,
        }
    }

    fn host_spec(hosts: Vec<HostPattern>) -> VirtualSiteMatchSpec {
        VirtualSiteMatchSpec {
            hosts,
            ..Default::default()
        }
    }

    #[test]
    fn normalize_host_handles_case_port_and_trailing_dot() {
        assert_eq!(
            normalize_host("Example.COM").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("Example.COM:8080").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("example.com.").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("example.com.:443").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("  api.example.com  ").as_deref(),
            Some("api.example.com")
        );
        assert_eq!(
            normalize_host("xn--bcher-kva.example").as_deref(),
            Some("xn--bcher-kva.example")
        );
    }

    #[test]
    fn normalize_host_handles_ip_literals() {
        assert_eq!(normalize_host("127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(
            normalize_host("127.0.0.1:8080").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(normalize_host("[::1]").as_deref(), Some("[::1]"));
        assert_eq!(normalize_host("[::1]:8443").as_deref(), Some("[::1]"));
        assert_eq!(
            normalize_host("[2001:DB8::1]:443").as_deref(),
            Some("[2001:db8::1]")
        );
        assert_eq!(
            normalize_host("2001:db8::1").as_deref(),
            Some("[2001:db8::1]")
        );
        assert_eq!(normalize_host("[::1"), None);
        assert_eq!(normalize_host("[::1]:"), None);
        assert_eq!(normalize_host("[::1]:abc"), None);
    }

    #[test]
    fn normalize_host_rejects_invalid_values() {
        assert_eq!(normalize_host(""), None);
        assert_eq!(normalize_host("   "), None);
        assert_eq!(normalize_host("."), None);
        assert_eq!(normalize_host("a..b"), None);
        assert_eq!(normalize_host("-bad.example.com"), None);
        assert_eq!(normalize_host("bad-.example.com"), None);
        assert_eq!(normalize_host("exa mple.com"), None);
        assert_eq!(normalize_host("evil.com/path"), None);
        assert_eq!(normalize_host("evil.com@other.com"), None);
        assert_eq!(normalize_host("*.example.com"), None);
        assert_eq!(normalize_host("example.com:notaport"), None);
        assert_eq!(normalize_host(&"a".repeat(64)), None);
        let long = format!("{}.com", "a".repeat(250));
        assert_eq!(normalize_host(&long), None);
    }

    #[test]
    fn normalize_path_collapses_and_resolves() {
        assert_eq!(normalize_path(""), "/");
        assert_eq!(normalize_path("/"), "/");
        assert_eq!(normalize_path("/a/b"), "/a/b");
        assert_eq!(normalize_path("/a/b/"), "/a/b");
        assert_eq!(normalize_path("//a///b"), "/a/b");
        assert_eq!(normalize_path("/a/./b/../c"), "/a/c");
        assert_eq!(normalize_path("/a/b?x=1"), "/a/b");
        assert_eq!(normalize_path("/a/b#frag"), "/a/b");
        assert_eq!(normalize_path("/../../etc"), "/etc");
        assert_eq!(normalize_path("relative/path"), "/relative/path");
    }

    #[test]
    fn wildcard_matches_single_label_only() {
        let pattern = HostPattern::Wildcard("*.example.com".to_string());
        assert!(matches_host(&pattern, "api.example.com"));
        assert!(matches_host(&pattern, "API.EXAMPLE.COM"));
        assert!(matches_host(&pattern, "api.example.com:443"));
        assert!(!matches_host(&pattern, "example.com"));
        assert!(!matches_host(&pattern, "a.b.example.com"));
        assert!(!matches_host(&pattern, "notexample.com"));
        assert!(!matches_host(&pattern, ""));
    }

    #[test]
    fn exact_and_regex_hosts_anchor() {
        assert!(matches_host(&exact("api.example.com"), "API.example.com"));
        assert!(!matches_host(
            &exact("api.example.com"),
            "x.api.example.com"
        ));
        assert!(!matches_host(
            &exact("api.example.com"),
            "api.example.com.evil.net"
        ));

        let regex =
            HostPattern::Regex(r"^api[0-9]+\.example\.com$".to_string());
        assert!(matches_host(&regex, "api12.example.com"));
        assert!(!matches_host(&regex, "api12.example.com.evil.net"));
        assert!(!matches_host(&regex, "xapi12.example.com"));

        // A regex that is not self-anchored is still anchored by the matcher,
        // so it must match the whole normalized host.
        let unanchored = HostPattern::Regex("api[0-9]+".to_string());
        assert!(matches_host(&unanchored, "api7"));
        assert!(!matches_host(&unanchored, "api7.example.com"));
        assert!(!matches_host(&unanchored, "xapi7"));
    }

    #[test]
    fn conditions_match_multivalue_and_case() {
        let headers = vec![
            ("X-Tenant".to_string(), "B".to_string()),
            ("X-Tenant".to_string(), "c".to_string()),
        ];
        let cookies = vec![("session".to_string(), "AbC".to_string())];

        let exists = Condition {
            name: "x-tenant".to_string(),
            op: CondOp::Exists,
            value: None,
            case_sensitive: false,
        };
        let eq_insensitive = Condition {
            name: "X-Tenant".to_string(),
            op: CondOp::Equals,
            value: Some("b".to_string()),
            case_sensitive: false,
        };
        let eq_second = Condition {
            name: "x-tenant".to_string(),
            op: CondOp::Equals,
            value: Some("c".to_string()),
            case_sensitive: false,
        };
        let eq_sensitive_fail = Condition {
            name: "x-tenant".to_string(),
            op: CondOp::Equals,
            value: Some("b".to_string()),
            case_sensitive: true,
        };
        let spec = VirtualSiteMatchSpec {
            match_headers: vec![exists.clone(), eq_insensitive.clone()],
            ..Default::default()
        };
        let r = req("example.com", &headers, &cookies);
        assert!(matches(&r, &spec));

        let spec_second = VirtualSiteMatchSpec {
            match_headers: vec![eq_second.clone()],
            ..Default::default()
        };
        assert!(matches(&r, &spec_second));

        let spec_case = VirtualSiteMatchSpec {
            match_headers: vec![eq_sensitive_fail.clone()],
            ..Default::default()
        };
        assert!(!matches(&r, &spec_case));

        let spec_cookie = VirtualSiteMatchSpec {
            match_cookies: vec![Condition {
                name: "session".to_string(),
                op: CondOp::Equals,
                value: Some("abc".to_string()),
                case_sensitive: false,
            }],
            ..Default::default()
        };
        assert!(matches(&r, &spec_cookie));

        let qspec = VirtualSiteMatchSpec {
            match_query: vec![Condition {
                name: "tenant".to_string(),
                op: CondOp::Equals,
                value: Some("a b".to_string()),
                case_sensitive: false,
            }],
            ..Default::default()
        };
        let qreq = RequestFacts {
            host: "example.com",
            method: "GET",
            path: "/",
            query: Some("x=1&tenant=a%20b&tenant=c"),
            headers: &[],
            cookies: &[],
            client_ip: None,
        };
        assert!(matches(&qreq, &qspec));
        let qreq_plus = RequestFacts {
            query: Some("tenant=a+b"),
            ..qreq.clone()
        };
        assert!(matches(&qreq_plus, &qspec));
    }

    #[test]
    fn method_cidr_and_and_semantics() {
        let headers = vec![("x-tag".to_string(), "v".to_string())];
        let base = RequestFacts {
            host: "api.example.com",
            method: "POST",
            path: "/v1",
            query: None,
            headers: &headers,
            cookies: &[],
            client_ip: Some("10.0.0.5".parse().unwrap()),
        };
        let spec = VirtualSiteMatchSpec {
            hosts: vec![exact("api.example.com")],
            match_headers: vec![Condition {
                name: "x-tag".to_string(),
                op: CondOp::Equals,
                value: Some("v".to_string()),
                case_sensitive: false,
            }],
            match_methods: vec!["post".to_string()],
            match_ip_ranges: vec![
                "10.0.0.0/8".to_string(),
                "192.168.0.0/16".to_string(),
            ],
            ..Default::default()
        };
        assert!(matches(&base, &spec));

        let wrong_method = RequestFacts {
            method: "GET",
            ..base.clone()
        };
        assert!(!matches(&wrong_method, &spec));
        let wrong_ip = RequestFacts {
            client_ip: Some("172.16.0.1".parse().unwrap()),
            ..base.clone()
        };
        assert!(!matches(&wrong_ip, &spec));
        // Missing/untrusted client IP never satisfies a CIDR restriction.
        let no_ip = RequestFacts {
            client_ip: None,
            ..base.clone()
        };
        assert!(!matches(&no_ip, &spec));
        let wrong_host = RequestFacts {
            host: "other.example.com",
            ..base.clone()
        };
        assert!(!matches(&wrong_host, &spec));
    }

    #[test]
    fn parse_cidrs_accepts_bare_ips_and_rejects_garbage() {
        let nets = parse_cidrs(&[
            "10.0.0.0/8".into(),
            "192.168.1.5".into(),
            "::1".into(),
        ])
        .unwrap();
        assert_eq!(nets.len(), 3);
        assert!(nets[0].contains(&"10.20.30.40".parse::<IpAddr>().unwrap()));
        assert!(nets[1].contains(&"192.168.1.5".parse::<IpAddr>().unwrap()));
        assert!(!nets[1].contains(&"192.168.1.6".parse::<IpAddr>().unwrap()));
        let err = parse_cidrs(&["not-an-ip".into()]).unwrap_err();
        assert_eq!(err.field, "match_ip_ranges[0]");
        assert_eq!(err.code, "ip.invalid");
    }

    #[test]
    fn validate_condition_and_spec_errors() {
        let missing_value = Condition {
            name: "x".into(),
            op: CondOp::Equals,
            value: None,
            case_sensitive: false,
        };
        assert_eq!(
            validate_condition(&missing_value).unwrap_err().code,
            "condition.value_required"
        );

        let bad_name = Condition {
            name: "bad name".into(),
            op: CondOp::Exists,
            value: None,
            case_sensitive: false,
        };
        assert_eq!(
            validate_condition(&bad_name).unwrap_err().code,
            "condition.invalid_name"
        );

        let exists_with_value = Condition {
            name: "x".into(),
            op: CondOp::Exists,
            value: Some("v".into()),
            case_sensitive: false,
        };
        assert_eq!(
            validate_condition(&exists_with_value).unwrap_err().code,
            "condition.value_not_allowed"
        );

        let empty = VirtualSiteMatchSpec::default();
        assert!(validate_match_spec(&empty, true).is_ok());
        let errors = validate_match_spec(&empty, false).unwrap_err();
        assert_eq!(errors[0].code, "spec.empty");

        let bad_spec = VirtualSiteMatchSpec {
            hosts: vec![
                HostPattern::Wildcard("example.com".into()),
                HostPattern::Exact("bad host".into()),
                HostPattern::Regex("(".into()),
            ],
            match_methods: vec!["GET".into(), "get".into()],
            match_ip_ranges: vec!["300.1.1.1/8".into()],
            ..Default::default()
        };
        let errors = validate_match_spec(&bad_spec, false).unwrap_err();
        let codes: Vec<_> = errors.iter().map(|e| e.code.as_str()).collect();
        assert!(codes.contains(&"host.invalid_wildcard"));
        assert!(codes.contains(&"host.invalid"));
        assert!(codes.contains(&"host.invalid_regex"));
        assert!(codes.contains(&"method.duplicate"));
        assert!(codes.contains(&"ip.invalid"));

        let too_many = VirtualSiteMatchSpec {
            hosts: (0..=MAX_HOST_REGEX)
                .map(|i| HostPattern::Regex(format!(r"h{i}\.example\.com")))
                .collect(),
            ..Default::default()
        };
        let errors = validate_match_spec(&too_many, false).unwrap_err();
        assert!(errors.iter().any(|e| e.code == "host.too_many_regex"));

        let dup = VirtualSiteMatchSpec {
            hosts: vec![exact("API.example.com"), exact("api.example.com.")],
            ..Default::default()
        };
        let errors = validate_match_spec(&dup, false).unwrap_err();
        assert!(errors.iter().any(|e| e.code == "host.duplicate"));
    }

    #[test]
    fn serde_matches_the_documented_json_shape() {
        let hosts: Vec<HostPattern> = serde_json::from_str(
            r#"[{"type":"exact","value":"api.example.com"},{"type":"wildcard","value":"*.a.com"},{"type":"regex","value":"~^x$"}]"#,
        )
        .unwrap();
        assert_eq!(hosts.len(), 3);
        let encoded = serde_json::to_value(&hosts[0]).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({"type":"exact","value":"api.example.com"})
        );

        let condition: Condition = serde_json::from_str(
            r#"{"name":"x-tenant","op":"equals","value":"b"}"#,
        )
        .unwrap();
        assert_eq!(condition.op, CondOp::Equals);
        assert!(!condition.case_sensitive);

        let spec: VirtualSiteMatchSpec =
            serde_json::from_str(r#"{"hosts":[],"match_methods":["GET"]}"#)
                .unwrap();
        assert_eq!(spec.match_methods, vec!["GET".to_string()]);
        assert!(spec.match_headers.is_empty());
    }

    #[test]
    fn specificity_prefers_exact_over_wildcard_over_regex() {
        let exact_spec = host_spec(vec![exact("api.example.com")]);
        let wildcard_spec =
            host_spec(vec![HostPattern::Wildcard("*.example.com".into())]);
        let regex_spec = host_spec(vec![HostPattern::Regex("api.*".into())]);
        assert!(specificity(&exact_spec) > specificity(&wildcard_spec));
        assert!(specificity(&wildcard_spec) > specificity(&regex_spec));
        assert!(
            specificity(&regex_spec)
                > specificity(&VirtualSiteMatchSpec::default())
        );

        let with_header = VirtualSiteMatchSpec {
            hosts: vec![exact("api.example.com")],
            match_headers: vec![Condition {
                name: "x".into(),
                op: CondOp::Exists,
                value: None,
                case_sensitive: false,
            }],
            ..Default::default()
        };
        assert!(specificity(&with_header) > specificity(&exact_spec));
    }

    #[test]
    fn sort_vsites_is_total_and_keeps_default_last() {
        let mut sites = vec![
            VirtualSiteSpec {
                id: "d".into(),
                name: "default".into(),
                enabled: true,
                priority: 500,
                is_default: true,
                spec: VirtualSiteMatchSpec::default(),
            },
            vsite(
                "b",
                100,
                host_spec(vec![HostPattern::Wildcard("*.example.com".into())]),
            ),
            vsite("a", 100, host_spec(vec![exact("api.example.com")])),
            vsite(
                "c",
                200,
                host_spec(vec![HostPattern::Wildcard(
                    "*.low.example.com".into(),
                )]),
            ),
            vsite("e", 100, host_spec(vec![exact("api.example.com")])),
        ];
        sort_vsites(&mut sites);
        let ids: Vec<_> = sites.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "a", "e", "b", "d"]);

        // Priority wins over specificity.
        let mut high_priority_wild = vec![
            vsite(
                "wild",
                500,
                host_spec(vec![HostPattern::Wildcard("*.example.com".into())]),
            ),
            vsite("exact", 100, host_spec(vec![exact("api.example.com")])),
        ];
        sort_vsites(&mut high_priority_wild);
        assert_eq!(high_priority_wild[0].id, "wild");

        // Repeated sorts are stable/deterministic.
        let snapshot: Vec<_> = sites.iter().map(|s| s.id.clone()).collect();
        sort_vsites(&mut sites);
        let again: Vec<_> = sites.iter().map(|s| s.id.clone()).collect();
        assert_eq!(snapshot, again);
    }

    #[test]
    fn match_vsite_falls_back_to_default_after_regular_sites() {
        let headers: Vec<(String, String)> = vec![];
        let cookies: Vec<(String, String)> = vec![];
        let r = req("api.example.com", &headers, &cookies);
        let mut sites = vec![
            VirtualSiteSpec {
                id: "default".into(),
                name: "default".into(),
                enabled: true,
                priority: 1_000_000,
                is_default: true,
                spec: VirtualSiteMatchSpec::default(),
            },
            vsite("api", 100, host_spec(vec![exact("api.example.com")])),
            vsite("other", 100, host_spec(vec![exact("other.example.com")])),
        ];
        sort_vsites(&mut sites);
        let matched = match_vsite(&r, &sites).unwrap();
        assert_eq!(matched.id, "api");
        assert!(!is_unmatched(&sites, Some(matched)));

        let r_other = req("unknown.example.com", &headers, &cookies);
        let matched = match_vsite(&r_other, &sites).unwrap();
        assert_eq!(matched.id, "default");

        // Without a default the same request is unmatched.
        let no_default: Vec<_> =
            sites.iter().filter(|s| !s.is_default).cloned().collect();
        assert!(match_vsite(&r_other, &no_default).is_none());
        assert!(is_unmatched(&no_default, None));

        // Disabled sites never match, including a disabled default.
        let mut disabled = sites.clone();
        for s in &mut disabled {
            s.enabled = false;
        }
        assert!(match_vsite(&r, &disabled).is_none());
        assert!(is_unmatched(&disabled, None));
    }

    #[test]
    fn empty_spec_matches_any_request() {
        let r = req("whatever.example.com", &[], &[]);
        assert!(matches(&r, &VirtualSiteMatchSpec::default()));
    }

    #[test]
    fn location_weight_mapping_is_monotonic_and_bounded() {
        // Same-site route components stay inside the band.
        let base = compile_location_weight(0, 3, 0, false);
        let route_exact = compile_location_weight(0, 3, 900, false);
        let route_prefix = compile_location_weight(0, 3, 40, false);
        assert!(route_exact > base);
        assert!(route_prefix > base);
        assert!(route_exact > route_prefix);

        // Every location of a higher-ranked vsite outranks every location of
        // the next vsite below it.
        for rank in 0..5 {
            let low_min = compile_location_weight(rank, 6, 0, false);
            let low_max = compile_location_weight(rank, 6, 999_999, false);
            let next_max = compile_location_weight(rank + 1, 6, 999_999, false);
            assert!(low_min > next_max, "rank {rank}: {low_min} <= {next_max}");
            assert!(low_max > next_max);
        }

        // Default sites sort below every regular site.
        let default_max = compile_location_weight(0, 6, 999_999, true);
        let lowest_regular = compile_location_weight(5, 6, 0, false);
        assert!(default_max < lowest_regular);

        // Overflow: 100k virtual sites and huge route rank never wraps.
        let huge = compile_location_weight(0, 100_000, usize::MAX, false);
        assert!(huge <= 65_535);
        assert_eq!(huge, 65_535);
        assert_eq!(compile_location_weight(0, 1, 0, false), 1_000);
        assert_eq!(compile_location_weight(0, 1, 0, true), 0);
        // Band compresses when > 60 vsites are present so the top stays in u16.
        let top = compile_location_weight(0, 100, 0, false);
        assert_eq!(top, 100 * 600);
        assert!(top <= 65_535);
    }
}

// ── Listener generation (shared by control plane and data plane) ─────────

/// Canonicalizes a JSON string so semantically equal socket-option objects
/// hash identically regardless of key order or whitespace. Non-JSON input is
/// returned trimmed so callers never fail on legacy/corrupt rows.
pub fn canonical_json(input: &str) -> String {
    fn canonicalize(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                let mut sorted = std::collections::BTreeMap::new();
                for (key, value) in map {
                    sorted.insert(key, canonicalize(value));
                }
                serde_json::Value::Object(sorted.into_iter().collect())
            },
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items.into_iter().map(canonicalize).collect(),
            ),
            other => other,
        }
    }
    match serde_json::from_str::<serde_json::Value>(input) {
        Ok(value) => serde_json::to_string(&canonicalize(value))
            .unwrap_or_else(|_| input.trim().to_string()),
        Err(_) => input.trim().to_string(),
    }
}

/// Computes the listener generation shared by `RuleBundle.listener_generation`
/// (control plane) and the data plane heartbeat: sha256 of the effective
/// listener entries sorted by `(addr, port, protocol, socket_opts)`; the
/// returned string is the first 16 lowercase hex characters.
///
/// `socket_opts_json` is canonicalized first, so `{"reuseport":true}` and
/// `{ "reuseport" : true }` produce the same generation.
pub fn listener_generation(
    entries: &[(String, u16, String, String)],
) -> String {
    use sha2::{Digest, Sha256};
    let mut canonical: Vec<(String, u16, String, String)> = entries
        .iter()
        .map(|(addr, port, protocol, socket_opts)| {
            (
                addr.trim().to_ascii_lowercase(),
                *port,
                protocol.trim().to_ascii_lowercase(),
                canonical_json(socket_opts),
            )
        })
        .collect();
    canonical.sort();
    let mut hasher = Sha256::new();
    for (addr, port, protocol, socket_opts) in &canonical {
        hasher.update(addr.as_bytes());
        hasher.update(b":");
        hasher.update(port.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(protocol.as_bytes());
        hasher.update(b"|");
        hasher.update(socket_opts.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    hex::encode(digest)[..16].to_string()
}

/// Computes the listener generation shared by `RuleBundle.listener_generation`
/// (control plane) and the data plane heartbeat: sha256 of the effective
/// listener entries sorted by `(site_id, addr, port, protocol, socket_opts)`;
/// the returned string is the first 16 lowercase hex characters.
///
/// Unlike the legacy single-port definition this includes the owning site id
/// (moving a port between sites changes the generation) and is used for the
/// multi-port data model (`site_ports`).
pub fn listener_generation_with_site(
    entries: &[(String, String, u16, String, String)],
) -> String {
    use sha2::{Digest, Sha256};
    let mut canonical: Vec<(String, String, u16, String, String)> = entries
        .iter()
        .map(|(site_id, addr, port, protocol, socket_opts)| {
            (
                site_id.trim().to_string(),
                addr.trim().to_ascii_lowercase(),
                *port,
                protocol.trim().to_ascii_lowercase(),
                canonical_json(socket_opts),
            )
        })
        .collect();
    canonical.sort();
    let mut hasher = Sha256::new();
    for (site_id, addr, port, protocol, socket_opts) in &canonical {
        hasher.update(site_id.as_bytes());
        hasher.update(b"|");
        hasher.update(addr.as_bytes());
        hasher.update(b":");
        hasher.update(port.to_string().as_bytes());
        hasher.update(b"|");
        hasher.update(protocol.as_bytes());
        hasher.update(b"|");
        hasher.update(socket_opts.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    hex::encode(digest)[..16].to_string()
}

#[cfg(test)]
mod listener_generation_tests {
    use super::*;

    fn entry(
        addr: &str,
        port: u16,
        proto: &str,
        opts: &str,
    ) -> (String, u16, String, String) {
        (addr.to_string(), port, proto.to_string(), opts.to_string())
    }

    fn entry_with_site(
        site: &str,
        addr: &str,
        port: u16,
        proto: &str,
        opts: &str,
    ) -> (String, String, u16, String, String) {
        (
            site.to_string(),
            addr.to_string(),
            port,
            proto.to_string(),
            opts.to_string(),
        )
    }

    #[test]
    fn generation_with_site_is_order_and_whitespace_independent() {
        let a = listener_generation_with_site(&[
            entry_with_site(
                "site-a",
                "0.0.0.0",
                443,
                "https",
                r#"{"reuseport":true,"fastopen":10}"#,
            ),
            entry_with_site("site-b", "0.0.0.0", 80, "http", "{}"),
        ]);
        let b = listener_generation_with_site(&[
            entry_with_site("site-b", "0.0.0.0", 80, "HTTP", r#"{ }"#),
            entry_with_site(
                "site-a",
                "0.0.0.0",
                443,
                "https",
                r#"{ "fastopen": 10, "reuseport": true }"#,
            ),
        ]);
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn generation_with_site_changes_with_site_id() {
        let one = listener_generation_with_site(&[entry_with_site(
            "site-a", "0.0.0.0", 80, "http", "{}",
        )]);
        let two = listener_generation_with_site(&[entry_with_site(
            "site-b", "0.0.0.0", 80, "http", "{}",
        )]);
        assert_ne!(one, two);
    }

    #[test]
    fn generation_is_order_and_whitespace_independent() {
        let a = listener_generation(&[
            entry(
                "0.0.0.0",
                443,
                "https",
                r#"{"reuseport":true,"fastopen":10}"#,
            ),
            entry("0.0.0.0", 80, "http", "{}"),
        ]);
        let b = listener_generation(&[
            entry("0.0.0.0", 80, "HTTP", r#"{ }"#),
            entry(
                "0.0.0.0",
                443,
                "https",
                r#"{ "fastopen": 10, "reuseport": true }"#,
            ),
        ]);
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn generation_changes_with_port_protocol_or_socket_opts() {
        let base = listener_generation(&[entry("0.0.0.0", 80, "http", "{}")]);
        assert_ne!(
            base,
            listener_generation(&[entry("0.0.0.0", 8080, "http", "{}")])
        );
        assert_ne!(
            base,
            listener_generation(&[entry("0.0.0.0", 80, "https", "{}")])
        );
        assert_ne!(
            base,
            listener_generation(&[entry(
                "0.0.0.0",
                80,
                "http",
                r#"{"reuseport":true}"#
            )])
        );
        assert_ne!(
            base,
            listener_generation(&[entry("127.0.0.1", 80, "http", "{}")])
        );
    }
}
