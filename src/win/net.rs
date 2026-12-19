//! Synchronous HTTP(S) probes (`/healthz`) that accept PingWAF's self-signed
//! control-plane certificate.
//!
//! Kept dependency-free on purpose: the CLI diagnostics and the tray control
//! center run these checks with short timeouts while the user is waiting, so
//! a plain `TcpStream` (+ `rustls`) is both lighter and easier to bound than a
//! full async client stack.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// Result of probing `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthProbe {
    pub status_code: u16,
    pub status: Option<String>,
    pub database: Option<String>,
    pub body: String,
}

impl HealthProbe {
    /// True when the control plane answered `status=ok` and the database is
    /// reported as `up`.
    pub fn healthy(&self) -> bool {
        self.status_code == 200
            && self.status.as_deref() == Some("ok")
            && self.database.as_deref() == Some("up")
    }
}

/// Runs a `GET /healthz` against `admin_addr` (host:port, with or without a
/// scheme). `tls` selects HTTPS with self-signed certificates accepted.
pub fn probe_health(
    admin_addr: &str,
    tls: bool,
    timeout: Duration,
) -> Result<HealthProbe, String> {
    let (host, port) = split_host_port(admin_addr).ok_or_else(|| {
        format!("地址格式无效: {admin_addr}（应为 host:port）")
    })?;
    let response = http_get(&host, port, tls, "/healthz", timeout)?;
    let status_code = response.status;
    let (status, database) = parse_health_fields(&response.body);
    Ok(HealthProbe {
        status_code,
        status,
        database,
        body: response.body,
    })
}

/// Extracts `(host, port)` from `admin_addr`, defaulting the port from the
/// scheme (443 for https, 80 for http) when it is omitted.
pub fn split_host_port(addr: &str) -> Option<(String, u16)> {
    let trimmed = addr.trim();
    let (scheme, rest) = match trimmed.find("://") {
        Some(idx) => (&trimmed[..idx], &trimmed[idx + 3..]),
        None => ("", trimmed),
    };
    let rest = rest.trim_end_matches('/');
    // Skip an optional path component.
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() {
        return None;
    }
    if let Some((host, port)) = authority.rsplit_once(':')
        && (!host.contains(']') || host.starts_with('['))
        && let Ok(port) = port.parse::<u16>()
    {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        return Some((host.to_string(), port));
    }
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    };
    let host = authority.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| (host.to_string(), default_port))
}

/// Parses the JSON body of `/healthz` into `(status, database)`.
pub fn parse_health_fields(body: &str) -> (Option<String>, Option<String>) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim())
    else {
        return (None, None);
    };
    let field = |name: &str| {
        value.get(name).and_then(|v| v.as_str()).map(str::to_string)
    };
    (field("status"), field("database"))
}

struct HttpResponse {
    status: u16,
    body: String,
}

fn http_get(
    host: &str,
    port: u16,
    tls: bool,
    path: &str,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let addr = resolve(host, port)?;
    let stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("连接 {}:{} 失败: {e}", host, port))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let host_header = if port == 80 || port == 443 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: pingwaf-doctor\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );

    let raw = if tls {
        let mut tls_stream = tls_connect(host, stream)?;
        tls_stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("TLS 写入失败: {e}"))?;
        let _ = tls_stream.flush();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match tls_stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > 1024 * 1024 {
                        break;
                    }
                },
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                },
                Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                    break;
                },
                Err(err) => {
                    return Err(format!("读取健康检查响应失败: {err}"));
                },
            }
        }
        buf
    } else {
        let mut stream = stream;
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("写入失败: {e}"))?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > 1024 * 1024 {
                        break;
                    }
                },
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                },
                Err(err) => {
                    return Err(format!("读取健康检查响应失败: {err}"));
                },
            }
        }
        buf
    };

    parse_http_response(&raw)
}

fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("无法解析主机 {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("主机 {host} 没有可用地址"))
}

fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "响应格式无效（缺少响应头结束标记）".to_string())?;
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("无法解析状态行: {status_line}"))?;
    let chunked = lines.any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked {
        decode_chunked(body).unwrap_or_else(|| body.to_string())
    } else {
        body.to_string()
    };
    Ok(HttpResponse { status, body })
}

fn decode_chunked(input: &str) -> Option<String> {
    // Chunk sizes are byte counts, so they can split a multi-byte UTF-8
    // character; never slice `input` as a `str` at a chunk boundary.
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let rel = bytes[pos..].windows(2).position(|w| w == b"\r\n")?;
        let line_end = pos + rel;
        let size_line = std::str::from_utf8(&bytes[pos..line_end]).ok()?;
        let size =
            usize::from_str_radix(size_line.split(';').next()?.trim(), 16)
                .ok()?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        let end = pos.checked_add(size)?;
        if end > bytes.len() {
            return None;
        }
        out.extend_from_slice(&bytes[pos..end]);
        pos = end;
        if bytes.get(pos..pos + 2) != Some(b"\r\n") {
            return None;
        }
        pos += 2;
    }
    String::from_utf8(out).ok()
}

/// rustls refuses to choose between ring and aws-lc-rs implicitly; use ring
/// (deprecated only because it lacks post-quantum key exchange, which is
/// irrelevant for the loopback health probe).
#[allow(deprecated)]
fn ring_default_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn tls_connect(
    host: &str,
    stream: TcpStream,
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>, String> {
    use rustls::client::danger::{
        HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
    };
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

    #[derive(Debug)]
    struct AcceptSelfSigned(Arc<rustls::crypto::CryptoProvider>);

    impl ServerCertVerifier for AcceptSelfSigned {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    // Same rationale as main.rs: the dependency graph carries both ring and
    // aws-lc-rs, so install ring explicitly before this TLS client runs
    // (no-op when a provider is already installed).
    let _ = ring_default_provider().install_default();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(ring_default_provider()));
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 配置失败: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptSelfSigned(provider)))
        .with_no_client_auth();
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|e| format!("TLS 服务器名无效 {host}: {e}"))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), server_name)
        .map_err(|e| format!("TLS 初始化失败: {e}"))?;
    Ok(rustls::StreamOwned::new(conn, stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_hosts_and_ports_with_or_without_scheme() {
        assert_eq!(
            split_host_port("127.0.0.1:9080"),
            Some(("127.0.0.1".into(), 9080))
        );
        assert_eq!(
            split_host_port("https://127.0.0.1:9080/"),
            Some(("127.0.0.1".into(), 9080))
        );
        assert_eq!(
            split_host_port("https://waf.example.com/"),
            Some(("waf.example.com".into(), 443))
        );
        assert_eq!(
            split_host_port("http://waf.example.com"),
            Some(("waf.example.com".into(), 80))
        );
        assert!(split_host_port("   ").is_none());
    }

    #[test]
    fn parses_health_json() {
        let (status, database) =
            parse_health_fields(r#"{"status":"ok","database":"up"}"#);
        assert_eq!(status.as_deref(), Some("ok"));
        assert_eq!(database.as_deref(), Some("up"));
        assert_eq!(parse_health_fields("not json"), (None, None));
    }

    #[test]
    fn health_requires_ok_and_database_up() {
        let probe = HealthProbe {
            status_code: 200,
            status: Some("ok".into()),
            database: Some("up".into()),
            body: String::new(),
        };
        assert!(probe.healthy());
        let degraded = HealthProbe {
            status_code: 503,
            status: Some("degraded".into()),
            database: Some("down".into()),
            body: String::new(),
        };
        assert!(!degraded.healthy());
        let wrong_code = HealthProbe {
            status_code: 500,
            ..probe
        };
        assert!(!wrong_code.healthy());
    }

    #[test]
    fn parses_plain_and_chunked_responses() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 30\r\n\r\n{\"status\":\"ok\",\"database\":\"up\"}";
        let resp = parse_http_response(raw).expect("response");
        assert_eq!(resp.status, 200);
        assert_eq!(
            parse_health_fields(&resp.body),
            (Some("ok".into()), Some("up".into()))
        );

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"sta\r\n1a\r\ntus\":\"ok\",\"database\":\"up\"}\r\n0\r\n\r\n";
        let resp = parse_http_response(chunked).expect("chunked");
        assert_eq!(resp.body, "{\"status\":\"ok\",\"database\":\"up\"}");
    }

    #[test]
    fn rejects_garbage_responses() {
        assert!(parse_http_response(b"garbage").is_err());
        assert!(parse_http_response(b"HTTP/1.1 abc\r\n\r\n").is_err());
    }

    #[test]
    fn decode_chunked_never_panics_on_multibyte_boundaries() {
        // Chunk size 1 ends inside the 3-byte UTF-8 character `中`: the
        // trailing bytes are not a CRLF, so decoding declines cleanly.
        assert_eq!(decode_chunked("1\r\n中\r\n0\r\n\r\n"), None);
        assert_eq!(
            decode_chunked("3\r\n中\r\n3\r\n文\r\n0\r\n\r\n").as_deref(),
            Some("中文")
        );
        assert_eq!(decode_chunked("4\r\nabc"), None);
    }
}
