//! Port-site + virtual-site configuration compilation (contract §5).
//!
//! Each enabled port site becomes one Pingap server (`site_<short id>`) on
//! `listen_addr:listen_port` with `global_certificates` for HTTPS and the
//! nginx-style socket options mapped onto `ServerConf`. Each enabled virtual
//! site contributes a base location (hosts / header / query / cookie /
//! method / IP conditions, default pool) and one location per route, all
//! weighted with `pingwaf_vhost::compile_location_weight` after ordering the
//! virtual sites with `pingwaf_vhost::sort_vsites`.

use super::*;

/// Stable short id used in server/location names.
pub(super) fn short_site_id(site_id: &str) -> String {
    let short: String = site_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if short.is_empty() {
        "site".to_string()
    } else {
        short
    }
}

/// Compact but collision-free id for virtual-site/route location names
/// (first 4 + last 4 alphanumerics of the UUID): `aaaa0001`, `aaaa0002`.
fn location_short_id(id: &str) -> String {
    let alnum: String =
        id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if alnum.len() <= 8 {
        alnum
    } else {
        format!("{}{}", &alnum[..4], &alnum[alnum.len() - 4..])
    }
}

/// Formats `addr:port`, bracketing bare IPv6 literals (`[::]:443`).
fn listen_addr_string(addr: &str, port: u16) -> String {
    let addr = addr.trim();
    if addr.is_empty() {
        return format!("0.0.0.0:{port}");
    }
    if addr.contains(':') && !addr.starts_with('[') {
        format!("[{addr}]:{port}")
    } else {
        format!("{addr}:{port}")
    }
}

fn escape_host_regex_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 2);
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('\\');
            out.push(ch);
        }
    }
    out
}

/// Compiles a virtual site's hosts into pingap's comma-separated `host`:
/// exact stays as-is, single-label wildcard `*.a.com` becomes the anchored
/// regex `~^[^.]+\.a\.com$`, regex gets the `~` prefix.
fn compile_vsite_hosts(spec: &VirtualSiteMatchSpec) -> Option<String> {
    let mut compiled = Vec::new();
    for host in &spec.hosts {
        match host {
            HostPattern::Exact(value) => {
                let value = value.trim();
                if !value.is_empty() {
                    compiled.push(value.to_string());
                }
            },
            HostPattern::Wildcard(value) => {
                if let Some(suffix) = value.trim().strip_prefix("*.") {
                    compiled.push(format!(
                        "~^[^.]+\\.{}$",
                        escape_host_regex_literal(suffix)
                    ));
                } else if !value.trim().is_empty() {
                    compiled.push(value.trim().to_string());
                }
            },
            HostPattern::Regex(value) => {
                let value = value.trim();
                if !value.is_empty() {
                    compiled.push(format!("~{value}"));
                }
            },
        }
    }
    if compiled.is_empty() {
        None
    } else {
        Some(compiled.join(","))
    }
}

/// `"name:value"` / `"name"` match conditions understood by pingap.
fn compile_conditions(conditions: &[Condition]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for condition in conditions {
        let name = condition.name.trim();
        if name.is_empty() {
            continue;
        }
        match condition.op {
            pingwaf_vhost::CondOp::Exists => out.push(name.to_string()),
            pingwaf_vhost::CondOp::Equals => {
                let value = condition.value.as_deref().unwrap_or_default();
                out.push(format!("{name}:{value}"));
            },
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn compile_methods(methods: &[String]) -> Option<Vec<String>> {
    let out: Vec<String> = methods
        .iter()
        .map(|method| method.trim().to_ascii_uppercase())
        .filter(|method| !method.is_empty())
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

fn host_values(spec: &VirtualSiteMatchSpec) -> Vec<String> {
    spec.hosts
        .iter()
        .map(|host| match host {
            HostPattern::Exact(value)
            | HostPattern::Wildcard(value)
            | HostPattern::Regex(value) => value.trim().to_ascii_lowercase(),
        })
        .filter(|value| !value.is_empty())
        .collect()
}

fn ip_ranges_for_location(
    route_ranges: &[String],
    vsite_ranges: &[String],
) -> Option<Vec<String>> {
    let source = if !route_ranges.is_empty() {
        route_ranges
    } else {
        vsite_ranges
    };
    if source.is_empty() {
        None
    } else {
        Some(source.to_vec())
    }
}

/// Default priority component of a route without an explicit `priority`:
/// exact 900, regex 500, prefix min(400, len*4).
fn default_route_priority(route: &VsRoute) -> i32 {
    match route.match_type.as_str() {
        "exact" => 900,
        "regex" => 500,
        _ => (route.path.chars().count().saturating_mul(4)).min(400) as i32,
    }
}

/// Specificity tie-breaker among routes of the same priority: exact beats
/// regex beats a longer prefix beats a shorter prefix.
fn route_specificity(route: &VsRoute) -> (u8, usize) {
    match route.match_type.as_str() {
        "exact" => (3, route.path.chars().count()),
        "regex" => (2, route.path.chars().count()),
        _ => (1, route.path.chars().count()),
    }
}

/// Orders a virtual site's enabled routes so the compiled weights agree with
/// the operator's intent regardless of database/insertion order:
/// `(priority desc, specificity desc, id asc)`. Routes without an explicit
/// priority use their default specificity as the priority.
fn sort_routes(routes: &mut Vec<&VsRoute>) {
    routes.sort_by(|a, b| {
        let priority_a =
            a.priority.unwrap_or_else(|| default_route_priority(a));
        let priority_b =
            b.priority.unwrap_or_else(|| default_route_priority(b));
        priority_b
            .cmp(&priority_a)
            .then_with(|| route_specificity(b).cmp(&route_specificity(a)))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Route component by sorted rank: 900 - rank*4, floored at 50, so every
/// route outranks the vsite base location (component 0) and the site static
/// page (950) still wins over every route.
fn route_component_for_rank(rank: usize) -> usize {
    900usize.saturating_sub(rank.saturating_mul(4)).max(50)
}

fn route_location_path(route: &VsRoute) -> String {
    match route.match_type.as_str() {
        "exact" => format!("={}", route.path),
        "regex" => format!("~{}", route.path),
        _ => route.path.clone(),
    }
}

/// Builds a `mock` plugin instance that answers with the given status/body.
fn mock_plugin_conf(
    status_code: u16,
    content_type: &str,
    body: &str,
    headers: &[HeaderOp],
    path: Option<&str>,
) -> PluginConf {
    let mut conf = PluginConf::new();
    conf.insert(
        "category".to_string(),
        toml::Value::String("mock".to_string()),
    );
    if let Some(path) = path {
        conf.insert("path".to_string(), toml::Value::String(path.to_string()));
    }
    conf.insert(
        "status".to_string(),
        toml::Value::Integer(i64::from(status_code)),
    );
    let mut header_lines: Vec<toml::Value> = Vec::new();
    let mut has_content_type = false;
    for header in headers {
        let name = header.name.trim();
        if name.is_empty() {
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        header_lines
            .push(toml::Value::String(format!("{}: {}", name, header.value)));
    }
    if !has_content_type && !content_type.trim().is_empty() {
        header_lines
            .push(toml::Value::String(format!("Content-Type: {content_type}")));
    }
    conf.insert("headers".to_string(), toml::Value::Array(header_lines));
    conf.insert("data".to_string(), toml::Value::String(body.to_string()));
    conf
}

/// Builds all upstream pools for one site (shared with the port-site path).
fn build_site_upstreams(
    site_id: &str,
    site: &pingwaf_agent::cache::SiteRules,
    cached: &CachedRules,
) -> (HashMap<String, UpstreamConf>, Vec<String>, Option<String>) {
    let mut upstreams: HashMap<String, UpstreamConf> = HashMap::new();
    let mut pool_keys: Vec<String> = Vec::new();
    let mut default_key: Option<String> = None;
    for (i, up) in site.upstreams.iter().enumerate() {
        if up.peers.is_empty() {
            continue;
        }
        let name = if up.pool_id.is_empty() {
            if site.upstreams.len() == 1 {
                format!("{site_id}_upstream")
            } else {
                format!("{site_id}_upstream_{i}")
            }
        } else {
            up.pool_id.clone()
        };
        let addrs: Vec<String> = up
            .peers
            .iter()
            .filter_map(|p| {
                let addr = p
                    .address
                    .strip_prefix("https://")
                    .or_else(|| p.address.strip_prefix("http://"))
                    .unwrap_or(&p.address);
                let addr = if up.tunnel_id.is_empty() {
                    addr.to_string()
                } else {
                    let target =
                        pingwaf_tunnel::protocol::normalize_pool_target(
                            addr, p.tls,
                        )?;
                    tunnel_bridge_addr(&up.tunnel_id, &target)?.to_string()
                };
                Some(if p.weight > 1 {
                    format!("{} {}", addr, p.weight)
                } else {
                    addr
                })
            })
            .collect();
        if addrs.is_empty() {
            continue;
        }
        let multi_peer = up.peers.len() > 1;
        let conf = UpstreamConf {
            addrs,
            algo: sanitize_algo(&up.algo),
            sni: if up.sni.is_empty() {
                None
            } else {
                Some(up.sni.clone())
            },
            verify_cert: up.verify_cert,
            curves: pq_curves(&up.pq_mode, &cached.upstream_pq_mode),
            ipv4_only: (up.address_family == "ipv4").then_some(true),
            address_family: Some(up.address_family.clone()),
            connection_timeout: if up.connection_timeout_ms > 0 {
                Some(Duration::from_millis(up.connection_timeout_ms as u64))
            } else {
                None
            },
            read_timeout: if up.read_timeout_ms > 0 {
                Some(Duration::from_millis(up.read_timeout_ms as u64))
            } else {
                None
            },
            write_timeout: if up.write_timeout_ms > 0 {
                Some(Duration::from_millis(up.write_timeout_ms as u64))
            } else {
                None
            },
            health_check: up
                .health_check
                .as_ref()
                .filter(|h| h.enabled)
                .map(|h| health_check_url(&name, h)),
            enable_backend_stats: multi_peer.then_some(true),
            circuit_break_max_consecutive_failures: multi_peer.then_some(5),
            circuit_break_max_failure_percent: multi_peer.then_some(50),
            circuit_break_min_requests_threshold: multi_peer.then_some(10),
            circuit_break_open_duration: multi_peer
                .then_some(Duration::from_secs(10)),
            enable_unhealthy_fallback: multi_peer.then_some(true),
            ..Default::default()
        };
        if up.is_default {
            default_key = Some(name.clone());
        }
        pool_keys.push(name.clone());
        upstreams.insert(name, conf);
    }
    (upstreams, pool_keys, default_key)
}

fn vsite_settings_upstream_host(vsite: &VirtualSiteRules) -> Option<String> {
    vsite
        .settings
        .get("upstream_host")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[allow(clippy::too_many_arguments)]
fn compile_static_location(
    site_id: &str,
    vsite_id: &str,
    static_site: &StaticSiteConfig,
    host: Option<&str>,
    conds: &VirtualSiteMatchSpec,
    weight: u16,
    site_plugins: &[String],
    plugins: &mut HashMap<String, PluginConf>,
    locations: &mut HashMap<String, LocationConf>,
    names: &mut Vec<String>,
) {
    let loc_name =
        format!("{}_{}_static", site_id, location_short_id(vsite_id));
    let plugin_name = format!("{loc_name}_mock");
    let status = if static_site.status_code == 0 {
        200
    } else {
        static_site.status_code
    };
    plugins.insert(
        plugin_name.clone(),
        mock_plugin_conf(
            status,
            "text/html; charset=utf-8",
            &static_site.index_html,
            &[],
            Some("/"),
        ),
    );
    let mut loc_plugins = site_plugins.to_vec();
    loc_plugins.push(plugin_name);
    locations.insert(
        loc_name.clone(),
        LocationConf {
            upstream: None,
            host: host.map(str::to_string),
            path: Some("=/".to_string()),
            plugins: Some(loc_plugins),
            weight: Some(weight),
            match_headers: compile_conditions(&conds.match_headers),
            match_query: compile_conditions(&conds.match_query),
            match_cookies: compile_conditions(&conds.match_cookies),
            match_methods: compile_methods(&conds.match_methods),
            match_ip_ranges: (!conds.match_ip_ranges.is_empty())
                .then(|| conds.match_ip_ranges.clone()),
            ..Default::default()
        },
    );
    names.push(loc_name);
}

/// Compiles all port sites (`listen_port != 0`) into per-site Pingap servers.
/// Reserved domain key for a port site's fallback (default) certificate.
/// It never matches a real SNI so per-virtual-site certificates keep their
/// own hostnames; unmatched names fall back to it through `is_default`.
pub const DEFAULT_CERT_SNI: &str = "pingwaf-default.invalid";

pub(super) fn convert_port_sites(
    cached: &CachedRules,
    cache_dir: &Path,
) -> PingapConfig {
    let enable_reverse_proxy_headers = env_flag_is_true(
        std::env::var("PINGWAF_ENABLE_REVERSE_PROXY_HEADERS")
            .ok()
            .as_deref(),
    );
    let has_cache_rules = cached
        .sites
        .values()
        .any(|site| site_has_cache_policy(site));

    let mut upstreams: HashMap<String, UpstreamConf> = HashMap::new();
    let mut locations: HashMap<String, LocationConf> = HashMap::new();
    let mut certificates: HashMap<String, CertificateConf> = HashMap::new();
    let mut plugins: HashMap<String, PluginConf> = HashMap::new();

    let mut waf_conf = PluginConf::new();
    waf_conf.insert(
        "category".to_string(),
        toml::Value::String("waf".to_string()),
    );
    waf_conf.insert(
        "mode".to_string(),
        toml::Value::String("monitor".to_string()),
    );
    waf_conf.insert(
        "body_stage_timeout_secs".to_string(),
        toml::Value::Integer(waf_body_stage_timeout_secs(None)),
    );
    plugins.insert(WAF_PLUGIN_NAME.to_string(), waf_conf);
    plugins.insert(
        CHALLENGE_PLUGIN_NAME.to_string(),
        toml::from_str::<PluginConf>(r###"category = "challenge""###)
            .unwrap_or_default(),
    );
    plugins.insert(
        REWRITE_PLUGIN_NAME.to_string(),
        toml::from_str::<PluginConf>(r###"category = "rewrite""###)
            .unwrap_or_default(),
    );
    plugins.insert(
        ERROR_PAGE_PLUGIN_NAME.to_string(),
        toml::from_str::<PluginConf>(r###"category = "error_page""###)
            .unwrap_or_default(),
    );
    let global_cache = cached.global_cache.clone().unwrap_or_default();
    let cache_enabled = has_cache_rules && global_cache.master_enabled();
    if cache_enabled {
        let mut cache_conf = PluginConf::new();
        cache_conf.insert(
            "category".to_string(),
            toml::Value::String("cache".to_string()),
        );
        let directory = match global_cache.max_space_mb() {
            0 => cache_dir.to_string_lossy().to_string(),
            space_mb => {
                format!("{}?max_size={space_mb}mb", cache_dir.to_string_lossy())
            },
        };
        cache_conf
            .insert("directory".to_string(), toml::Value::String(directory));
        cache_conf.insert(
            "max_file_size".to_string(),
            toml::Value::String(format!(
                "{}mb",
                global_cache.max_file_size_mb()
            )),
        );
        let default_ttl = global_cache.default_edge_ttl_seconds();
        if default_ttl > 0 {
            cache_conf.insert(
                "max_ttl".to_string(),
                toml::Value::String(format!("{default_ttl}s")),
            );
        }
        plugins.insert(CACHE_PLUGIN_NAME.to_string(), cache_conf);
    }
    let location_plugins: Vec<String> = vec![
        WAF_PLUGIN_NAME.to_string(),
        CHALLENGE_PLUGIN_NAME.to_string(),
        REWRITE_PLUGIN_NAME.to_string(),
        ERROR_PAGE_PLUGIN_NAME.to_string(),
    ];
    let cache_plugin = cache_enabled.then(|| CACHE_PLUGIN_NAME.to_string());
    let server_header = match &cached.server_header {
        Some(ServerHeaderPolicy::Custom(value)) => {
            Some(ServerHeader::Value(value.clone()))
        },
        Some(ServerHeaderPolicy::Hidden) => Some(ServerHeader::Disabled(false)),
        None => None,
    };

    let mut sites: Vec<(&Arc<str>, &Arc<pingwaf_agent::cache::SiteRules>)> =
        cached.sites.iter().collect();
    sites.sort_by(|a, b| a.0.cmp(b.0));

    let mut servers: HashMap<String, PingapServerConf> = HashMap::new();
    for (site_id, site) in sites {
        let site_id_str: &str = site_id;
        let site_loc_prefix = short_site_id(site_id_str);
        let site_downstream_timeout_secs = if site.downstream_timeout_secs == 0
        {
            60
        } else {
            site.downstream_timeout_secs.min(3600)
        };
        let (site_upstreams, pool_keys, default_key) =
            build_site_upstreams(site_id_str, site, cached);
        upstreams.extend(site_upstreams);
        let fallback_key = default_key.clone().or_else(|| {
            if site.virtual_sites.is_empty() {
                pool_keys.first().cloned()
            } else {
                None
            }
        });

        // Plugin assembly for this site (same order as the legacy path).
        let mut site_plugins = site_ai_file_plugins(
            site_id_str,
            site.ai_crawl.as_ref(),
            &mut plugins,
        );
        site_plugins.extend(location_plugins.clone());
        site_plugins.extend(site_oidc_plugin(
            site_id_str,
            site.oidc.as_ref(),
            &mut plugins,
        ));
        if let Some(cache_plugin) = &cache_plugin {
            site_plugins.push(cache_plugin.clone());
        }
        site_plugins.extend(site_image_optim_plugin(
            site_id_str,
            site.cache_settings
                .as_ref()
                .and_then(|settings| settings.image_optimization.as_ref()),
            &mut plugins,
        ));
        site_plugins.extend(site_posture_plugins(
            site_id_str,
            site.ssl_config.as_ref(),
            &mut plugins,
        ));
        site_plugins.extend(site_response_replace_plugin(
            site_id_str,
            site.response_replace.as_ref(),
            &mut plugins,
        ));
        if site
            .cache_settings
            .as_ref()
            .is_some_and(|settings| settings.response_compression_enabled)
        {
            site_plugins.push("pingap:compression".to_string());
        }

        let mut site_http1 = false;
        let mut site_http2 = false;
        let mut site_pq_modes: Vec<String> = Vec::new();
        let mut site_mtls_ca_bundle = String::new();
        if let Some(ssl) = site.ssl_config.as_ref().filter(|ssl| ssl.enabled) {
            site_http1 |= ssl.http1_enabled.unwrap_or(true);
            site_http2 |= ssl.http2_enabled.unwrap_or(true);
            site_pq_modes.push(ssl.pq_mode.clone());
            if ssl.mtls_enabled && !ssl.mtls_client_ca.trim().is_empty() {
                site_mtls_ca_bundle.push_str(ssl.mtls_client_ca.trim());
                site_mtls_ca_bundle.push('\n');
            }
        }

        // Virtual sites in `sort_vsites` order (enabled only, default last).
        let mut specs: Vec<VirtualSiteSpec> = site
            .virtual_sites
            .iter()
            .filter(|vsite| vsite.enabled)
            .map(|vsite| VirtualSiteSpec {
                id: vsite.id.clone(),
                name: vsite.name.clone(),
                enabled: vsite.enabled,
                priority: vsite.priority,
                is_default: vsite.is_default,
                spec: vsite.match_spec.clone(),
            })
            .collect();
        sort_vsites(&mut specs);
        let vsite_total = specs.len().max(1);
        let has_default_vsite = specs.iter().any(|spec| spec.is_default);
        let mut site_location_names: Vec<String> = Vec::new();

        for (rank, spec) in specs.iter().enumerate() {
            let Some(vsite) =
                site.virtual_sites.iter().find(|vsite| vsite.id == spec.id)
            else {
                continue;
            };
            let is_default = vsite.is_default;
            let hosts = host_values(&vsite.match_spec);
            let host = if is_default {
                None
            } else {
                compile_vsite_hosts(&vsite.match_spec)
            };
            let base_weight =
                compile_location_weight(rank, vsite_total, 0, is_default);
            let target = if !vsite.default_pool_id.is_empty()
                && pool_keys.contains(&vsite.default_pool_id)
            {
                Some(vsite.default_pool_id.clone())
            } else {
                default_key
                    .clone()
                    .or_else(|| fallback_key.clone())
                    .or_else(|| pool_keys.first().cloned())
            };
            let site_hosts_for_vsite: Vec<String> = if host.is_some() {
                hosts.clone()
            } else {
                Vec::new()
            };
            if let Some(target) = target {
                let loc_name = format!(
                    "{site_loc_prefix}_vs_{}",
                    location_short_id(&vsite.id)
                );
                locations.insert(
                    loc_name.clone(),
                    LocationConf {
                        upstream: Some(target),
                        host: host.clone(),
                        path: Some("/".to_string()),
                        plugins: Some(site_plugins.clone()),
                        enable_reverse_proxy_headers: Some(
                            enable_reverse_proxy_headers,
                        ),
                        forwarded_headers: site_forwarded_headers(site),
                        weight: Some(base_weight),
                        match_headers: compile_conditions(
                            &vsite.match_spec.match_headers,
                        ),
                        match_query: compile_conditions(
                            &vsite.match_spec.match_query,
                        ),
                        match_cookies: compile_conditions(
                            &vsite.match_spec.match_cookies,
                        ),
                        match_methods: compile_methods(
                            &vsite.match_spec.match_methods,
                        ),
                        match_ip_ranges: (!vsite
                            .match_spec
                            .match_ip_ranges
                            .is_empty())
                        .then(|| vsite.match_spec.match_ip_ranges.clone()),
                        upstream_host: vsite_settings_upstream_host(vsite),
                        site_hosts: Some(site_hosts_for_vsite.clone()),
                        downstream_timeout_secs: Some(
                            site_downstream_timeout_secs,
                        ),
                        ..Default::default()
                    },
                );
                site_location_names.push(loc_name);
            }

            // Static page: vsite overrides the site-level default.
            let static_site = if vsite.static_site.enabled {
                Some(&vsite.static_site)
            } else if site.static_site.enabled {
                Some(&site.static_site)
            } else {
                None
            };
            if let Some(static_site) = static_site {
                let weight =
                    compile_location_weight(rank, vsite_total, 950, is_default);
                compile_static_location(
                    &site_loc_prefix,
                    &vsite.id,
                    static_site,
                    host.as_deref(),
                    &vsite.match_spec,
                    weight,
                    &site_plugins,
                    &mut plugins,
                    &mut locations,
                    &mut site_location_names,
                );
            }

            // Routes of this virtual site, ranked so higher priority always
            // wins and equal-priority ties go to the more specific route.
            let mut routes: Vec<&VsRoute> =
                vsite.routes.iter().filter(|route| route.enabled).collect();
            sort_routes(&mut routes);
            for (route_rank, route) in routes.iter().enumerate() {
                let route_component = route_component_for_rank(route_rank);
                let tunneled = site.upstreams.iter().any(|up| {
                    up.pool_id == route.pool_id && !up.tunnel_id.is_empty()
                });
                let route_target =
                    if pool_keys.contains(&route.pool_id) || tunneled {
                        route.pool_id.clone()
                    } else {
                        match default_key
                            .clone()
                            .or_else(|| pool_keys.first().cloned())
                        {
                            Some(fallback) => fallback,
                            None => continue,
                        }
                    };
                let loc_name = format!(
                    "{site_loc_prefix}_vs_{}_route_{}",
                    location_short_id(&vsite.id),
                    location_short_id(&route.id)
                );
                let mut set_headers: Vec<String> = Vec::new();
                let mut add_headers: Vec<String> = Vec::new();
                for header in &route.set_headers {
                    let name = header.name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    let line = format!("{name}: {}", header.value);
                    if header.mode.eq_ignore_ascii_case("add") {
                        add_headers.push(line);
                    } else {
                        set_headers.push(line);
                    }
                }
                let route_upstream_host = {
                    let own = route.upstream_host.trim();
                    if !own.is_empty() {
                        Some(own.to_string())
                    } else {
                        vsite_settings_upstream_host(vsite)
                    }
                };
                let route_weight = compile_location_weight(
                    rank,
                    vsite_total,
                    route_component,
                    is_default,
                );
                let route_site_hosts = if route_upstream_host.is_none() {
                    Some(site_hosts_for_vsite.clone())
                } else {
                    Some(Vec::new())
                };
                locations.insert(
                    loc_name.clone(),
                    LocationConf {
                        upstream: Some(route_target),
                        host: host.clone(),
                        path: Some(route_location_path(route)),
                        plugins: Some(site_plugins.clone()),
                        enable_reverse_proxy_headers: Some(
                            enable_reverse_proxy_headers,
                        ),
                        forwarded_headers: site_forwarded_headers(site),
                        weight: Some(route_weight),
                        match_headers: compile_conditions(
                            &vsite.match_spec.match_headers,
                        ),
                        match_query: compile_conditions(
                            &vsite.match_spec.match_query,
                        ),
                        match_cookies: compile_conditions(
                            &vsite.match_spec.match_cookies,
                        ),
                        match_methods: compile_methods(
                            &vsite.match_spec.match_methods,
                        ),
                        match_ip_ranges: ip_ranges_for_location(
                            &route.ip_ranges,
                            &vsite.match_spec.match_ip_ranges,
                        ),
                        strip_prefix: (route.match_type == "prefix"
                            && route.strip_prefix)
                            .then_some(true),
                        rewrite_path: (!route.rewrite_path.trim().is_empty())
                            .then(|| route.rewrite_path.trim().to_string()),
                        upstream_host: route_upstream_host,
                        proxy_set_headers: (!set_headers.is_empty())
                            .then_some(set_headers),
                        proxy_add_headers: (!add_headers.is_empty())
                            .then_some(add_headers),
                        site_hosts: route_site_hosts,
                        downstream_timeout_secs: Some(
                            site_downstream_timeout_secs,
                        ),
                        ..Default::default()
                    },
                );
                site_location_names.push(loc_name);
            }

            // Virtual-site certificate (SNI) aggregated over its hosts.
            if let Some(ssl) = vsite.ssl.as_ref().filter(|ssl| ssl.enabled) {
                site_http1 |= ssl.http1_enabled.unwrap_or(true);
                site_http2 |= ssl.http2_enabled.unwrap_or(true);
                site_pq_modes.push(ssl.pq_mode.clone());
                if ssl.mtls_enabled && !ssl.mtls_client_ca.trim().is_empty() {
                    site_mtls_ca_bundle.push_str(ssl.mtls_client_ca.trim());
                    site_mtls_ca_bundle.push('\n');
                }
                let mut domains = hosts.clone();
                if domains.is_empty() {
                    domains = std::iter::once(site.domain.to_string())
                        .chain(
                            site.alternate_domains
                                .iter()
                                .map(|d| d.to_string()),
                        )
                        .filter(|d| !d.is_empty())
                        .collect();
                }
                if !domains.is_empty() {
                    let cert = site_certificate_conf(ssl, domains.join(","));
                    if let Some(cert) = cert {
                        certificates.insert(
                            format!(
                                "{site_id_str}_vs_{}_cert",
                                location_short_id(&vsite.id)
                            ),
                            cert,
                        );
                    }
                }
            }
        }

        // Site-level static page when the site has no virtual sites at all.
        if specs.is_empty() && site.static_site.enabled {
            let plugin_name = format!("{site_loc_prefix}_site_static_mock");
            let status = if site.static_site.status_code == 0 {
                200
            } else {
                site.static_site.status_code
            };
            plugins.insert(
                plugin_name.clone(),
                mock_plugin_conf(
                    status,
                    "text/html; charset=utf-8",
                    &site.static_site.index_html,
                    &[],
                    Some("/"),
                ),
            );
            let mut loc_plugins = site_plugins.clone();
            loc_plugins.push(plugin_name);
            let loc_name = format!("{site_loc_prefix}_site_static");
            locations.insert(
                loc_name.clone(),
                LocationConf {
                    upstream: None,
                    host: None,
                    path: Some("=/".to_string()),
                    plugins: Some(loc_plugins),
                    weight: Some(950),
                    downstream_timeout_secs: Some(site_downstream_timeout_secs),
                    ..Default::default()
                },
            );
            site_location_names.push(loc_name);
        }

        // No default virtual site: unmatched requests follow the site's
        // `unmatched_action` (custom_response / built-in 404 / drop 444).
        if !has_default_vsite {
            let action = site.unmatched_action.as_str();
            let (status, content_type, body, headers) = match action {
                "custom_response" => (
                    site.custom_response.status_code,
                    site.custom_response.content_type.as_str(),
                    site.custom_response.body.as_str(),
                    site.custom_response.headers.as_slice(),
                ),
                "drop" => (444, "text/plain; charset=utf-8", "", &[][..]),
                _ => (404, "text/plain; charset=utf-8", "Not Found", &[][..]),
            };
            let status = if status == 0 { 404 } else { status };
            let plugin_name = format!("{site_loc_prefix}_unmatched_mock");
            // No `path` restriction: every request that reached this
            // catch-all location must get the configured unmatched response,
            // not just requests to `/` (the non-root paths otherwise fall
            // through to an upstream-less 503).
            plugins.insert(
                plugin_name.clone(),
                mock_plugin_conf(status, content_type, body, headers, None),
            );
            let loc_name = format!("{site_loc_prefix}_unmatched");
            locations.insert(
                loc_name.clone(),
                LocationConf {
                    upstream: None,
                    host: None,
                    path: Some("/".to_string()),
                    plugins: Some(vec![plugin_name]),
                    weight: Some(0),
                    downstream_timeout_secs: Some(site_downstream_timeout_secs),
                    ..Default::default()
                },
            );
            site_location_names.push(loc_name);
        }

        // Site default certificate: `site_ssl` row with virtual_site_id NULL.
        if let Some(ssl) = site.ssl_config.as_ref().filter(|ssl| ssl.enabled) {
            let mut domains = {
                let mut list = Vec::new();
                if !site.domain.is_empty() {
                    list.push(site.domain.to_string());
                }
                list.extend(
                    site.alternate_domains
                        .iter()
                        .map(|domain| domain.to_string())
                        .filter(|domain| !domain.is_empty()),
                );
                list
            };
            if domains.is_empty() {
                // A port site without its own domain has no hostnames for
                // this certificate. Never list the virtual sites' hostnames
                // here: each virtual site with its own certificate already
                // owns those names, and registering the fallback certificate
                // under the same names replaces the per-site cert in the SNI
                // table (HashMap order decides the winner), so TLS randomly
                // served the fallback leaf for a virtual site host. Register
                // it under a reserved name and mark it as the default server
                // certificate instead.
                domains.push(DEFAULT_CERT_SNI.to_string());
            }
            if !domains.is_empty() {
                let mut cert = site_certificate_conf(ssl, domains.join(","));
                if let Some(cert) = cert.as_mut() {
                    cert.is_default = Some(true);
                    certificates
                        .insert(format!("{site_id_str}_cert"), cert.clone());
                }
            }
        }

        // Compile locations, plugins, upstreams and certificates for the site
        // once; every enabled listener port gets its own Pingap server pointing at
        // the same shared location names. This is what gives all of a site's
        // ports the same virtual-site/routing/policy behaviour.
        let fallback_protocol = if site.protocol.trim().is_empty() {
            "http".to_string()
        } else {
            site.protocol.trim().to_ascii_lowercase()
        };
        let mut ports: Vec<(
            String,
            u16,
            String,
            pingwaf_agent::cache::SocketOpts,
            bool,
        )> = if !site.ports.is_empty() {
            site.ports
                .iter()
                .map(|port| {
                    let protocol = if port.protocol.trim().is_empty() {
                        "http".to_string()
                    } else {
                        port.protocol.trim().to_ascii_lowercase()
                    };
                    (
                        port.addr.clone(),
                        port.port,
                        protocol,
                        port.socket_opts.clone(),
                        port.enabled,
                    )
                })
                .collect()
        } else {
            // Legacy cache snapshot (or old control plane): one port from the
            // site-level listener fields.
            vec![(
                site.listen_addr.clone(),
                site.listen_port,
                fallback_protocol,
                site.socket_opts.clone(),
                true,
            )]
        };
        // Preserve payload ordering for the primary port but make sure duplicate
        // port numbers on distinct specific addresses still get unique names.
        ports.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut port_seen: HashMap<u16, usize> = HashMap::new();
        for (addr_raw, port, protocol, socket_opts, port_enabled) in ports {
            let ordinal = port_seen
                .entry(port)
                .and_modify(|n| *n += 1)
                .or_insert(0usize);
            let server_name = if *ordinal == 0 {
                format!("site_{}_{}", site_loc_prefix, port)
            } else {
                format!("site_{}_{}_{}", site_loc_prefix, port, ordinal)
            };
            *ordinal += 1;
            if !site.listener_enabled || !port_enabled || port == 0 {
                continue;
            }
            let tls = protocol == "https";
            let addr = listen_addr_string(&addr_raw, port);
            let ipv6_only = all_addrs_ipv6(&addr)
                .then(|| socket_opts.ipv6only.unwrap_or(false));
            let mut conf = PingapServerConf {
                server_header: server_header.clone(),
                ipv6_only,
                addr,
                locations: Some(site_location_names.clone()),
                global_certificates: Some(tls),
                reuse_port: socket_opts.reuseport,
                tcp_fastopen: socket_opts
                    .fastopen
                    .filter(|value| *value >= 0)
                    .map(|value| value as usize),
                tcp_recv_buf: socket_opts
                    .rcvbuf
                    .filter(|value| *value > 0)
                    .map(|value| bytesize::ByteSize::b(value as u64)),
                tcp_snd_buf: socket_opts
                    .sndbuf
                    .filter(|value| *value > 0)
                    .map(|value| bytesize::ByteSize::b(value as u64)),
                ..Default::default()
            };
            if let Some(keepalive) = &socket_opts.so_keepalive {
                conf.tcp_idle = keepalive
                    .idle_secs
                    .filter(|secs| *secs > 0)
                    .map(Duration::from_secs);
                conf.tcp_interval = keepalive
                    .interval_secs
                    .filter(|secs| *secs > 0)
                    .map(Duration::from_secs);
                conf.tcp_probe_count = keepalive
                    .count
                    .filter(|count| *count > 0)
                    .map(|count| count as usize);
            }
            if tls {
                conf.client_ca_pem = (!site_mtls_ca_bundle.is_empty())
                    .then(|| site_mtls_ca_bundle.clone());
                conf.enabled_h2 =
                    (site_http1 || site_http2).then_some(site_http2);
                conf.http1_enabled = (site_http1 || site_http2)
                    .then_some(site_http1 || !site_http2);
                let pq_mode =
                    effective_pq_mode(site_pq_modes.iter().map(String::as_str));
                conf.pq_mode = Some(pq_mode);
            }
            servers.insert(server_name, conf);
        }
    }

    let body_limit = cached.client_max_body_size.unwrap_or(16_000_000);
    for location in locations.values_mut() {
        if location.client_max_body_size.is_none() {
            location.client_max_body_size =
                (body_limit > 0).then(|| bytesize::ByteSize::b(body_limit));
        }
    }
    let has_default = certificates
        .values()
        .any(|cert| cert.is_default == Some(true));
    if !has_default
        && let Some((_, cert)) = certificates
            .iter_mut()
            .min_by(|a, b| a.1.domains.cmp(&b.1.domains))
    {
        cert.is_default = Some(true);
    }
    PingapConfig {
        basic: BasicConf {
            origin_verify_cert: Some(cached.origin_verify_cert.unwrap_or(true)),
            ..Default::default()
        },
        upstreams,
        locations,
        servers,
        certificates,
        plugins,
        ..Default::default()
    }
}
