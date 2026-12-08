use crate::{AdapterHealth, AdapterInfo, BoundConnector};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone)]
pub struct ProbeConfig {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub timeout: Duration,
    pub unstable_rtt_threshold: Duration,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            host: "connectivitycheck.gstatic.com".to_string(),
            port: 80,
            path: "/generate_204".to_string(),
            timeout: Duration::from_secs(4),
            unstable_rtt_threshold: Duration::from_millis(1500),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub health: AdapterHealth,
    pub rtt: Option<Duration>,
    pub detail: String,
}

/// Probe actual egress through a specific network adapter using a small bound HTTP HEAD request.
/// Never trusts link state alone.
pub async fn probe_adapter_health(adapter: &AdapterInfo, cfg: &ProbeConfig) -> ProbeResult {
    if !adapter.is_up || !adapter.has_usable_ip() {
        return ProbeResult {
            health: AdapterHealth::Disconnected,
            rtt: None,
            detail: "Adapter is down or has no assigned IP address.".into(),
        };
    }

    let connector = BoundConnector::for_adapter(adapter).with_timeout(cfg.timeout);
    probe_connector_health(&connector, cfg).await
}

/// Probe actual egress through any `BoundConnector`.
pub async fn probe_connector_health(connector: &BoundConnector, cfg: &ProbeConfig) -> ProbeResult {
    let start = Instant::now();
    let mut stream = match connector.connect_tcp(&cfg.host, cfg.port).await {
        Ok(s) => s,
        Err(e) => {
            return ProbeResult {
                health: AdapterHealth::Restricted,
                rtt: None,
                detail: format!("Egress probe connection failed: {e}"),
            };
        }
    };

    let req = format!(
        "HEAD {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: GravixDownloader/0.1\r\nConnection: close\r\n\r\n",
        cfg.path, cfg.host
    );

    let io_res = tokio::time::timeout(cfg.timeout, async {
        stream.write_all(req.as_bytes()).await?;
        let mut buf = [0u8; 512];
        let n = stream.read(&mut buf).await?;
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&buf[..n]).into_owned())
    })
    .await;

    let rtt = start.elapsed();

    match io_res {
        Ok(Ok(resp)) => {
            let status_code = parse_http_status_line(&resp);
            match status_code {
                Some(code) if (200..=299).contains(&code) => {
                    if rtt >= cfg.unstable_rtt_threshold {
                        ProbeResult {
                            health: AdapterHealth::Unstable,
                            rtt: Some(rtt),
                            detail: format!(
                                "HTTP {code} with high latency ({} ms)",
                                rtt.as_millis()
                            ),
                        }
                    } else {
                        ProbeResult {
                            health: AdapterHealth::InternetAvailable,
                            rtt: Some(rtt),
                            detail: format!("HTTP {code} OK ({} ms)", rtt.as_millis()),
                        }
                    }
                }
                Some(code) if (300..=399).contains(&code) || code == 403 || code == 407 => {
                    ProbeResult {
                        health: AdapterHealth::Restricted,
                        rtt: Some(rtt),
                        detail: format!("Captive portal or restricted egress (HTTP {code})"),
                    }
                }
                Some(code) => ProbeResult {
                    health: AdapterHealth::Unstable,
                    rtt: Some(rtt),
                    detail: format!("Unexpected probe response (HTTP {code})"),
                },
                None => ProbeResult {
                    health: AdapterHealth::Restricted,
                    rtt: Some(rtt),
                    detail: "Non-HTTP or empty probe response".into(),
                },
            }
        }
        Ok(Err(e)) => ProbeResult {
            health: AdapterHealth::Unstable,
            rtt: Some(rtt),
            detail: format!("Probe I/O interrupted: {e}"),
        },
        Err(_) => ProbeResult {
            health: AdapterHealth::Unstable,
            rtt: Some(rtt),
            detail: "Egress probe timed out".into(),
        },
    }
}

fn parse_http_status_line(resp: &str) -> Option<u16> {
    let first_line = resp.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_lines() {
        assert_eq!(
            parse_http_status_line("HTTP/1.1 204 No Content\r\n"),
            Some(204)
        );
        assert_eq!(parse_http_status_line("HTTP/1.0 302 Found\r\n"), Some(302));
        assert_eq!(parse_http_status_line("GARBAGE"), None);
    }
}
