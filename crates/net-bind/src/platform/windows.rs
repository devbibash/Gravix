use crate::{AdapterHealth, AdapterInfo, AdapterKind};
use socket2::Socket;
use std::ffi::CStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::io::AsRawSocket;
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    setsockopt, AF_INET, AF_INET6, AF_UNSPEC, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF,
    IP_UNICAST_IF, SOCKADDR_IN, SOCKADDR_IN6, SOCKET,
};

const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_TYPE_WWANPP: u32 = 243;
const IF_TYPE_WWANPP2: u32 = 244;

pub fn list_adapters() -> io::Result<Vec<AdapterInfo>> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 16 * 1024;
    let mut buf: Vec<u8> = vec![0u8; buf_len as usize];

    for _ in 0..3 {
        // SAFETY: `buf` has length `buf_len`, and `GetAdaptersAddresses` writes at most `buf_len` bytes.
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut buf_len,
            )
        };
        if ret == NO_ERROR {
            break;
        } else if ret == ERROR_BUFFER_OVERFLOW {
            buf.resize(buf_len as usize, 0);
        } else {
            return Err(io::Error::from_raw_os_error(ret as i32));
        }
    }

    let mut adapters = Vec::new();
    let mut ptr = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;

    while !ptr.is_null() {
        // SAFETY: `ptr` walks the null-terminated linked list inside `buf`.
        let node = unsafe { &*ptr };

        let os_name = if !node.AdapterName.is_null() {
            unsafe { CStr::from_ptr(node.AdapterName as *const i8) }
                .to_string_lossy()
                .into_owned()
        } else {
            format!("if-{}", unsafe { node.Anonymous1.Anonymous.IfIndex })
        };

        let display_name = if !node.FriendlyName.is_null() {
            unsafe { utf16_ptr_to_string(node.FriendlyName) }
        } else {
            os_name.clone()
        };

        let is_up = node.OperStatus == IfOperStatusUp;
        let is_loopback = node.IfType == IF_TYPE_SOFTWARE_LOOPBACK;
        let kind = match node.IfType {
            IF_TYPE_ETHERNET_CSMACD => AdapterKind::Ethernet,
            IF_TYPE_IEEE80211 => AdapterKind::Wifi,
            IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => AdapterKind::Cellular,
            IF_TYPE_SOFTWARE_LOOPBACK => AdapterKind::Loopback,
            IF_TYPE_TUNNEL => AdapterKind::Virtual,
            _ => AdapterKind::Other,
        };

        let ipv4_index = {
            let idx = unsafe { node.Anonymous1.Anonymous.IfIndex };
            if idx != 0 {
                Some(idx)
            } else {
                None
            }
        };
        let ipv6_index = if node.Ipv6IfIndex != 0 {
            Some(node.Ipv6IfIndex)
        } else {
            None
        };

        let mut ipv4_addrs = Vec::new();
        let mut ipv6_addrs = Vec::new();

        let mut u_ptr = node.FirstUnicastAddress;
        while !u_ptr.is_null() {
            let unicast = unsafe { &*u_ptr };
            let sa = unicast.Address.lpSockaddr;
            if !sa.is_null() {
                let family = unsafe { (*sa).sa_family };
                if family == AF_INET {
                    let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
                    let bytes = unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes();
                    ipv4_addrs.push(Ipv4Addr::from(bytes));
                } else if family == AF_INET6 {
                    let sin6 = unsafe { &*(sa as *const SOCKADDR_IN6) };
                    let bytes = unsafe { sin6.sin6_addr.u.Byte };
                    ipv6_addrs.push(Ipv6Addr::from(bytes));
                }
            }
            u_ptr = unicast.Next;
        }

        let health = if is_up && (!ipv4_addrs.is_empty() || !ipv6_addrs.is_empty()) {
            AdapterHealth::Connected
        } else {
            AdapterHealth::Disconnected
        };

        adapters.push(AdapterInfo {
            id: os_name.clone(),
            os_name,
            display_name,
            kind,
            is_up,
            is_loopback,
            ipv4_addrs,
            ipv6_addrs,
            ipv4_index,
            ipv6_index,
            health,
        });

        ptr = node.Next;
    }

    Ok(adapters)
}

unsafe fn utf16_ptr_to_string(ptr: *const u16) -> String {
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    String::from_utf16_lossy(slice)
}

pub fn bind_socket(
    socket: &Socket,
    is_ipv6: bool,
    local_ip: Option<IpAddr>,
    if_index: Option<u32>,
    _os_name: &str,
) -> io::Result<()> {
    // 1. Set IP_UNICAST_IF / IPV6_UNICAST_IF so Windows routes packets out the chosen adapter
    if let Some(idx) = if_index {
        let raw = socket.as_raw_socket() as SOCKET;
        if is_ipv6 {
            // IPV6_UNICAST_IF expects host byte order
            let val = idx;
            let rc = unsafe {
                setsockopt(
                    raw,
                    IPPROTO_IPV6,
                    IPV6_UNICAST_IF,
                    (&val as *const u32) as *const u8,
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if rc != 0 {
                tracing::warn!(
                    "IPV6_UNICAST_IF failed for interface {}: {}",
                    idx,
                    io::Error::last_os_error()
                );
            }
        } else {
            // IP_UNICAST_IF expects network byte order (big-endian)
            let val = idx.to_be();
            let rc = unsafe {
                setsockopt(
                    raw,
                    IPPROTO_IP,
                    IP_UNICAST_IF,
                    (&val as *const u32) as *const u8,
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if rc != 0 {
                tracing::warn!(
                    "IP_UNICAST_IF failed for interface {}: {}",
                    idx,
                    io::Error::last_os_error()
                );
            }
        }
    }

    // 2. Bind to the adapter's local IP address
    if let Some(ip) = local_ip {
        socket.bind(&SocketAddr::new(ip, 0).into())?;
    }

    Ok(())
}
