use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::header::{ACCEPT, HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinSet;
use url::{Host, Url};
use vellum_core::MAX_WEBHOOK_BYTES;
use vellum_store::{PollJob, validate_poll_url_syntax};

use crate::config::ServerConfig;
use crate::state::AppState;

const POLL_TICK_SECS: u64 = 15;
const POLL_BATCH_LIMIT: usize = 8;
const POLL_MAX_CONCURRENCY: usize = 4;
const POLL_CONNECT_TIMEOUT_SECS: u64 = 10;
const POLL_REQUEST_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Clone, Copy)]
pub struct PollPolicy {
    pub allow_private: bool,
    pub allow_loopback: bool,
}

impl PollPolicy {
    pub fn from_config(cfg: &ServerConfig) -> Self {
        Self {
            allow_private: cfg.allow_private_poll_urls,
            allow_loopback: cfg.allow_loopback_poll_urls,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PollOutcome {
    pub name: String,
    pub ok: bool,
    pub polled_at: DateTime<Utc>,
    pub next_poll_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Validates poll URL syntax and static host/IP policy before persisting.
pub fn validate_poll_url_static(raw: &str, policy: PollPolicy) -> Result<String, String> {
    let normalized = validate_poll_url_syntax(raw).map_err(|e| e.to_string())?;
    let parsed = Url::parse(&normalized).map_err(|e| format!("invalid poll_url: {e}"))?;
    match parsed.host() {
        Some(Host::Ipv4(ip)) => check_ip_allowed(IpAddr::V4(ip), policy)?,
        Some(Host::Ipv6(ip)) => check_ip_allowed(IpAddr::V6(ip), policy)?,
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if !policy.allow_loopback && (lower == "localhost" || lower.ends_with(".localhost")) {
                return Err("poll_url host 'localhost' is blocked by SSRF policy".into());
            }
        }
        None => return Err("poll_url must include a host".into()),
    }
    Ok(normalized)
}

/// Classifies an IP address against Vellum's SSRF policy.
///
/// Link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`), unspecified, multicast,
/// broadcast, reserved, and documentation ranges are always blocked. Loopback is always
/// blocked in production. Private LAN / CGNAT / ULA ranges are blocked by default unless
/// `VELLUM_ALLOW_PRIVATE_POLL_URLS=true`.
pub fn check_ip_allowed(ip: IpAddr, policy: PollPolicy) -> Result<(), String> {
    match ip {
        IpAddr::V4(v4) => check_ipv4_allowed(v4, policy),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return check_ipv4_allowed(mapped, policy);
            }
            check_ipv6_allowed(v6, policy)
        }
    }
}

fn check_ipv4_allowed(ip: Ipv4Addr, policy: PollPolicy) -> Result<(), String> {
    let octets = ip.octets();
    if ip.is_loopback() {
        return if policy.allow_loopback {
            Ok(())
        } else {
            Err(format!("poll target IP {ip} is loopback (blocked)"))
        };
    }
    // Always block unspecified (0.0.0.0/8), link-local/cloud metadata (169.254.0.0/16),
    // multicast (224.0.0.0/4), broadcast/reserved (240.0.0.0/4), IETF protocol (192.0.0.0/24),
    // benchmarking (198.18.0.0/15), and documentation ranges.
    let always_blocked = octets[0] == 0
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || octets[0] >= 240
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19));
    if always_blocked {
        return Err(format!("poll target IP {ip} is in a blocked range"));
    }

    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    if ip.is_private() || is_cgnat {
        return if policy.allow_private {
            Ok(())
        } else {
            Err(format!(
                "poll target IP {ip} is private (set VELLUM_ALLOW_PRIVATE_POLL_URLS=true to allow LAN polling)"
            ))
        };
    }

    Ok(())
}

fn check_ipv6_allowed(ip: Ipv6Addr, policy: PollPolicy) -> Result<(), String> {
    let segs = ip.segments();
    if ip.is_loopback() {
        return if policy.allow_loopback {
            Ok(())
        } else {
            Err(format!("poll target IP {ip} is loopback (blocked)"))
        };
    }
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    let is_site_local = (segs[0] & 0xffc0) == 0xfec0;
    let is_ula = (segs[0] & 0xfe00) == 0xfc00;
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    let is_teredo = segs[0] == 0x2001 && segs[1] == 0x0000;
    let is_6to4 = segs[0] == 0x2002;
    let is_global_unicast = (segs[0] & 0xe000) == 0x2000;

    if ip.is_unspecified()
        || ip.is_multicast()
        || is_link_local
        || is_site_local
        || is_doc
        || is_teredo
        || is_6to4
    {
        return Err(format!("poll target IP {ip} is in a blocked range"));
    }
    if is_ula {
        return if policy.allow_private {
            Ok(())
        } else {
            Err(format!(
                "poll target IP {ip} is private ULA (set VELLUM_ALLOW_PRIVATE_POLL_URLS=true to allow LAN polling)"
            ))
        };
    }
    if !is_global_unicast {
        return Err(format!("poll target IP {ip} is not globally routable"));
    }
    Ok(())
}

/// Spawns the background loop that polls all due named data sources.
pub fn spawn_source_poller(state: Arc<AppState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            run_due_polls(&state).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(POLL_TICK_SECS)) => {}
                _ = state.poller_notify.notified() => {}
            }
        }
    })
}

async fn run_due_polls(state: &Arc<AppState>) {
    let jobs = match state.with_store(|s| s.list_due_poll_sources(Utc::now(), POLL_BATCH_LIMIT)) {
        Ok(jobs) => jobs,
        Err(err) => {
            tracing::warn!(error = %err, "failed to list due polled sources");
            return;
        }
    };
    if jobs.is_empty() {
        return;
    }

    let mut set = JoinSet::new();
    for job in jobs {
        while set.len() >= POLL_MAX_CONCURRENCY {
            let _ = set.join_next().await;
        }
        let st = Arc::clone(state);
        set.spawn(async move {
            let _ = execute_poll_job(&st, job).await;
        });
    }
    while set.join_next().await.is_some() {}
}

/// Immediately executes one poll cycle for a configured polled source.
pub async fn poll_source_now(state: &Arc<AppState>, name: &str) -> Result<PollOutcome, String> {
    let job = state
        .with_store(|s| s.get_poll_job(name))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("source '{name}' does not have polling configured"))?;
    Ok(execute_poll_job(state, job).await)
}

async fn execute_poll_job(state: &Arc<AppState>, job: PollJob) -> PollOutcome {
    let policy = PollPolicy::from_config(&state.config);
    let now = Utc::now();
    let next_poll_at = now + ChronoDuration::seconds(i64::from(job.interval_secs));

    match fetch_json(&job, policy).await {
        Ok(value) => {
            match state.with_store(|s| s.record_poll_success(&job.name, &value, now, next_poll_at))
            {
                Ok(true) => {
                    tracing::info!(source = %job.name, "polled source updated");
                    PollOutcome {
                        name: job.name,
                        ok: true,
                        polled_at: now,
                        next_poll_at,
                        error: None,
                    }
                }
                Ok(false) => PollOutcome {
                    name: job.name,
                    ok: false,
                    polled_at: now,
                    next_poll_at,
                    error: Some("source was removed or polling disabled during fetch".into()),
                },
                Err(err) => {
                    let msg = err.to_string();
                    let _ = state
                        .with_store(|s| s.record_poll_error(&job.name, &msg, now, next_poll_at));
                    tracing::warn!(source = %job.name, error = %msg, "failed to store polled payload");
                    PollOutcome {
                        name: job.name,
                        ok: false,
                        polled_at: now,
                        next_poll_at,
                        error: Some(msg),
                    }
                }
            }
        }
        Err(err) => {
            let _ = state.with_store(|s| s.record_poll_error(&job.name, &err, now, next_poll_at));
            tracing::warn!(source = %job.name, error = %err, "source poll failed");
            PollOutcome {
                name: job.name,
                ok: false,
                polled_at: now,
                next_poll_at,
                error: Some(err),
            }
        }
    }
}

async fn fetch_json(job: &PollJob, policy: PollPolicy) -> Result<Value, String> {
    let normalized = validate_poll_url_static(&job.url, policy)?;
    let parsed = Url::parse(&normalized).map_err(|e| format!("invalid poll_url: {e}"))?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "poll_url missing port".to_owned())?;

    let mut client_builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(POLL_CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(POLL_REQUEST_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("vellum-poller/0.1");

    // Resolve DNS ourselves, validate every returned IP, and pin validated SocketAddrs
    // into reqwest so DNS rebinding cannot pivot between validation and connect.
    if let Some(Host::Domain(domain)) = parsed.host() {
        let resolved: Vec<SocketAddr> = tokio::net::lookup_host((domain, port))
            .await
            .map_err(|e| format!("DNS resolution failed for '{domain}': {e}"))?
            .collect();
        if resolved.is_empty() {
            return Err(format!("DNS returned no addresses for '{domain}'"));
        }
        for addr in &resolved {
            check_ip_allowed(addr.ip(), policy)?;
        }
        client_builder = client_builder.resolve_to_addrs(domain, &resolved);
    }

    let client = client_builder
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;

    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    for (k, v) in &job.headers {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| format!("invalid poll header name '{k}': {e}"))?;
        let val = HeaderValue::from_str(v)
            .map_err(|e| format!("invalid poll header value for '{k}': {e}"))?;
        headers.insert(name, val);
    }

    let mut resp = client
        .get(parsed)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("HTTP request failed: {e}"))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(format!("HTTP {status} redirect blocked by SSRF policy"));
    }
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_WEBHOOK_BYTES as u64)
    {
        return Err(format!(
            "polled response exceeds {MAX_WEBHOOK_BYTES} byte limit"
        ));
    }

    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("failed reading response body: {e}"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_WEBHOOK_BYTES {
            return Err(format!(
                "polled response exceeds {MAX_WEBHOOK_BYTES} byte limit"
            ));
        }
        body.extend_from_slice(&chunk);
    }

    serde_json::from_slice::<Value>(&body).map_err(|e| format!("response is not valid JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn ssrf_policy_blocks_metadata_loopback_and_private_by_default() {
        let strict = PollPolicy {
            allow_private: false,
            allow_loopback: false,
        };
        let private_ok = PollPolicy {
            allow_private: true,
            allow_loopback: false,
        };

        // Public IPv4 & IPv6 allowed under both policies.
        assert!(check_ip_allowed(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), strict).is_ok());
        assert!(
            check_ip_allowed(
                IpAddr::V6("2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap()),
                strict
            )
            .is_ok()
        );

        // Cloud metadata & loopback & IPv4-mapped IPv6 always blocked even with allow_private=true.
        for ip in [
            "127.0.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            let addr: IpAddr = ip.parse().unwrap();
            assert!(
                check_ip_allowed(addr, strict).is_err(),
                "{ip} should fail strict"
            );
            assert!(
                check_ip_allowed(addr, private_ok).is_err(),
                "{ip} should fail private_ok"
            );
        }

        // RFC1918, CGNAT/Tailscale, and IPv6 ULA blocked by default, allowed when opted in.
        for ip in [
            "10.0.0.5",
            "172.16.10.2",
            "192.168.20.109",
            "100.64.0.10",
            "::ffff:192.168.1.10",
            "fd7a:115c:a1e0::1",
        ] {
            let addr: IpAddr = ip.parse().unwrap();
            assert!(
                check_ip_allowed(addr, strict).is_err(),
                "{ip} should fail strict"
            );
            assert!(
                check_ip_allowed(addr, private_ok).is_ok(),
                "{ip} should pass private_ok"
            );
        }
    }

    #[test]
    fn static_url_validation_rejects_bad_schemes_userinfo_localhost_and_metadata() {
        let strict = PollPolicy {
            allow_private: false,
            allow_loopback: false,
        };
        assert!(
            validate_poll_url_static(
                "https://api.open-meteo.com/v1/forecast?latitude=45.5&longitude=-73.5",
                strict
            )
            .is_ok()
        );
        assert!(validate_poll_url_static("file:///etc/passwd", strict).is_err());
        assert!(
            validate_poll_url_static("https://user:pass@api.example.com/data", strict).is_err()
        );
        assert!(validate_poll_url_static("http://localhost:8080/api", strict).is_err());
        assert!(
            validate_poll_url_static("http://169.254.169.254/latest/meta-data/", strict).is_err()
        );
        assert!(validate_poll_url_static("http://192.168.20.109:8123/api/states", strict).is_err());
        assert!(
            validate_poll_url_static(
                "http://192.168.20.109:8123/api/states",
                PollPolicy {
                    allow_private: true,
                    allow_loopback: false,
                }
            )
            .is_ok()
        );
    }
}
