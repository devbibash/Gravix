pub mod health;
pub mod monitor;
pub mod platform;

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use thiserror::Error;
use tokio::net::{lookup_host, TcpStream};

pub use health::{probe_adapter_health, ProbeConfig, ProbeResult};
pub use monitor::{AdapterEvent, AdapterMonitor};
pub use platform::list_adapters;

pub const DEFAULT_ADAPTER_ID: &str = "default";

#[derive(Debug, Error)]
pub enum NetBindError {
    #[error("DNS resolution failed for {host}:{port}: {source}")]
    Dns {
        host: String,
        port: u16,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to bind socket to adapter {adapter}: {source}")]
    Bind {
        adapter: String,
        #[source]
        source: std::io::Error,
    },

    #[error("TCP connection failed: {0}")]
    Connect(#[from] std::io::Error),

    #[error("connection timed out after {0:?}")]
    Timeout(Duration),

    #[error("no reachable address resolved for {host}:{port}")]
    NoAddress { host: String, port: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterHealth {
    Connected,
    InternetAvailable,
    Restricted,
    Unstable,
    Disconnected,
}

impl AdapterHealth {
    /// Returns true if this adapter is eligible for automatic scheduling.
    pub fn is_schedulable(self) -> bool {
        matches!(self, Self::InternetAvailable | Self::Unstable)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::InternetAvailable => "Internet available",
            Self::Restricted => "Restricted",
            Self::Unstable => "Unstable",
            Self::Disconnected => "Disconnected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    Ethernet,
    Wifi,
    Cellular,
    Loopback,
    Virtual,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub id: String,
    pub os_name: String,
    pub display_name: String,
    pub kind: AdapterKind,
    pub is_up: bool,
    pub is_loopback: bool,
    pub ipv4_addrs: Vec<Ipv4Addr>,
    pub ipv6_addrs: Vec<Ipv6Addr>,
    pub ipv4_index: Option<u32>,
    pub ipv6_index: Option<u32>,
    pub health: AdapterHealth,
}

impl AdapterInfo {
    pub fn preferred_ipv4(&self) -> Option<Ipv4Addr> {
        self.ipv4_addrs
            .iter()
            .copied()
            .find(|ip| !ip.is_link_local())
            .or_else(|| self.ipv4_addrs.first().copied())
    }

    pub fn preferred_ipv6(&self) -> Option<Ipv6Addr> {
        self.ipv6_addrs
            .iter()
            .copied()
            .find(|ip| !is_ipv6_link_local(*ip))
            .or_else(|| self.ipv6_addrs.first().copied())
    }

    pub fn has_usable_ip(&self) -> bool {
        !self.ipv4_addrs.is_empty() || !self.ipv6_addrs.is_empty()
    }
}

pub(crate) fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BindTarget {
    /// Use the operating system's default routing table.
    Default,
    /// Bind outbound sockets to a specific network adapter.
    Adapter {
        id: String,
        os_name: String,
        local_ipv4: Option<Ipv4Addr>,
        local_ipv6: Option<Ipv6Addr>,
        ipv4_index: Option<u32>,
        ipv6_index: Option<u32>,
    },
}

#[derive(Debug, Clone)]
pub struct BoundConnector {
    pub adapter_id: String,
    pub target: BindTarget,
    pub connect_timeout: Duration,
}

impl Default for BoundConnector {
    fn default() -> Self {
        Self {
            adapter_id: DEFAULT_ADAPTER_ID.to_string(),
            target: BindTarget::Default,
            connect_timeout: Duration::from_secs(15),
        }
    }
}

impl BoundConnector {
    pub fn default_system() -> Self {
        Self::default()
    }

    pub fn for_adapter(adapter: &AdapterInfo) -> Self {
        Self {
            adapter_id: adapter.id.clone(),
            target: BindTarget::Adapter {
                id: adapter.id.clone(),
                os_name: adapter.os_name.clone(),
                local_ipv4: adapter.preferred_ipv4(),
                local_ipv6: adapter.preferred_ipv6(),
                ipv4_index: adapter.ipv4_index,
                ipv6_index: adapter.ipv6_index,
            },
            connect_timeout: Duration::from_secs(15),
        }
    }

    pub fn for_local_ip(adapter_id: impl Into<String>, ip: IpAddr) -> Self {
        let id = adapter_id.into();
        let (local_ipv4, local_ipv6) = match ip {
            IpAddr::V4(v4) => (Some(v4), None),
            IpAddr::V6(v6) => (None, Some(v6)),
        };
        Self {
            adapter_id: id.clone(),
            target: BindTarget::Adapter {
                id: id.clone(),
                os_name: id,
                local_ipv4,
                local_ipv6,
                ipv4_index: None,
                ipv6_index: None,
            },
            connect_timeout: Duration::from_secs(15),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub async fn connect_tcp(&self, host: &str, port: u16) -> Result<TcpStream, NetBindError> {
        let addrs: Vec<SocketAddr> = lookup_host((host, port))
            .await
            .map_err(|source| NetBindError::Dns {
                host: host.to_string(),
                port,
                source,
            })?
            .collect();

        if addrs.is_empty() {
            return Err(NetBindError::NoAddress {
                host: host.to_string(),
                port,
            });
        }

        let mut last_err = None;
        for addr in addrs {
            match self.connect_single_addr(addr).await {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Err(e) => last_err = Some(e),
            }
        }

        Err(last_err.unwrap_or_else(|| NetBindError::NoAddress {
            host: host.to_string(),
            port,
        }))
    }

    async fn connect_single_addr(&self, remote: SocketAddr) -> Result<TcpStream, NetBindError> {
        match &self.target {
            BindTarget::Default => {
                match tokio::time::timeout(self.connect_timeout, TcpStream::connect(remote)).await {
                    Ok(Ok(stream)) => Ok(stream),
                    Ok(Err(e)) => Err(NetBindError::Connect(e)),
                    Err(_) => Err(NetBindError::Timeout(self.connect_timeout)),
                }
            }
            BindTarget::Adapter {
                id,
                os_name,
                local_ipv4,
                local_ipv6,
                ipv4_index,
                ipv6_index,
            } => {
                let (domain, local_ip, if_index, is_v6) = match remote {
                    SocketAddr::V4(_) => {
                        let Some(ip) = *local_ipv4 else {
                            return Err(NetBindError::Bind {
                                adapter: id.clone(),
                                source: std::io::Error::new(
                                    std::io::ErrorKind::AddrNotAvailable,
                                    "adapter has no IPv4 address for IPv4 destination",
                                ),
                            });
                        };
                        (Domain::IPV4, IpAddr::V4(ip), *ipv4_index, false)
                    }
                    SocketAddr::V6(_) => {
                        let Some(ip) = *local_ipv6 else {
                            return Err(NetBindError::Bind {
                                adapter: id.clone(),
                                source: std::io::Error::new(
                                    std::io::ErrorKind::AddrNotAvailable,
                                    "adapter has no IPv6 address for IPv6 destination",
                                ),
                            });
                        };
                        (Domain::IPV6, IpAddr::V6(ip), *ipv6_index, true)
                    }
                };

                let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
                socket.set_nonblocking(true)?;

                platform::bind_socket(&socket, is_v6, Some(local_ip), if_index, os_name).map_err(
                    |source| NetBindError::Bind {
                        adapter: id.clone(),
                        source,
                    },
                )?;

                let tokio_socket = match remote {
                    SocketAddr::V4(_) => tokio::net::TcpSocket::from_std_stream(socket.into()),
                    SocketAddr::V6(_) => tokio::net::TcpSocket::from_std_stream(socket.into()),
                };

                match tokio::time::timeout(self.connect_timeout, tokio_socket.connect(remote)).await
                {
                    Ok(Ok(stream)) => Ok(stream),
                    Ok(Err(e)) => Err(NetBindError::Connect(e)),
                    Err(_) => Err(NetBindError::Timeout(self.connect_timeout)),
                }
            }
        }
    }
}
