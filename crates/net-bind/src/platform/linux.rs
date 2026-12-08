use crate::{AdapterHealth, AdapterInfo, AdapterKind};
use socket2::Socket;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub fn list_adapters() -> io::Result<Vec<AdapterInfo>> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return Err(io::Error::last_os_error());
    }

    let mut map: BTreeMap<String, AdapterInfo> = BTreeMap::new();
    let mut cur = ifap;

    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() {
            let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .into_owned();
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0 && (flags & libc::IFF_RUNNING) != 0;
            let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
            let idx = unsafe { libc::if_nametoindex(ifa.ifa_name) };
            let if_index = if idx != 0 { Some(idx) } else { None };

            let entry = map.entry(name.clone()).or_insert_with(|| {
                let kind = classify_linux_name(&name, is_loopback);
                AdapterInfo {
                    id: name.clone(),
                    os_name: name.clone(),
                    display_name: name.clone(),
                    kind,
                    is_up,
                    is_loopback,
                    ipv4_addrs: Vec::new(),
                    ipv6_addrs: Vec::new(),
                    ipv4_index: if_index,
                    ipv6_index: if_index,
                    health: AdapterHealth::Disconnected,
                }
            });

            if !ifa.ifa_addr.is_null() {
                let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
                if family == libc::AF_INET {
                    let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if !entry.ipv4_addrs.contains(&ip) {
                        entry.ipv4_addrs.push(ip);
                    }
                } else if family == libc::AF_INET6 {
                    let sin6 = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
                    let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    if !entry.ipv6_addrs.contains(&ip) {
                        entry.ipv6_addrs.push(ip);
                    }
                }
            }
        }
        cur = ifa.ifa_next;
    }

    unsafe { libc::freeifaddrs(ifap) };

    let mut result: Vec<AdapterInfo> = map.into_values().collect();
    for a in &mut result {
        a.health = if a.is_up && a.has_usable_ip() {
            AdapterHealth::Connected
        } else {
            AdapterHealth::Disconnected
        };
    }
    Ok(result)
}

fn classify_linux_name(name: &str, is_loopback: bool) -> AdapterKind {
    if is_loopback {
        AdapterKind::Loopback
    } else if name.starts_with("wl") {
        AdapterKind::Wifi
    } else if name.starts_with("en") || name.starts_with("eth") {
        AdapterKind::Ethernet
    } else if name.starts_with("ww") || name.starts_with("usb") {
        AdapterKind::Cellular
    } else if name.starts_with("docker")
        || name.starts_with("br-")
        || name.starts_with("veth")
        || name.starts_with("tun")
        || name.starts_with("wg")
    {
        AdapterKind::Virtual
    } else {
        AdapterKind::Other
    }
}

pub fn bind_socket(
    socket: &Socket,
    _is_ipv6: bool,
    local_ip: Option<IpAddr>,
    _if_index: Option<u32>,
    os_name: &str,
) -> io::Result<()> {
    // Try SO_BINDTODEVICE first; handle EPERM/EACCES gracefully by falling back to local IP bind.
    if !os_name.is_empty() {
        match socket.bind_device(Some(os_name.as_bytes())) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                tracing::warn!(
                    "SO_BINDTODEVICE on '{}' requires CAP_NET_RAW ({}); falling back to local IP bind",
                    os_name,
                    e
                );
            }
            Err(e) => {
                tracing::warn!(
                    "SO_BINDTODEVICE on '{}' failed ({}); falling back to local IP bind",
                    os_name,
                    e
                );
            }
        }
    }

    if let Some(ip) = local_ip {
        socket.bind(&SocketAddr::new(ip, 0).into())?;
    }

    Ok(())
}
