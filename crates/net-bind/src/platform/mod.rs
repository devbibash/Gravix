#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use crate::AdapterInfo;
use socket2::Socket;
use std::io;
use std::net::IpAddr;

/// Enumerate active/configured OS network adapters.
pub fn list_adapters() -> io::Result<Vec<AdapterInfo>> {
    #[cfg(target_os = "windows")]
    {
        windows::list_adapters()
    }
    #[cfg(target_os = "linux")]
    {
        linux::list_adapters()
    }
    #[cfg(target_os = "macos")]
    {
        macos::list_adapters()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Ok(Vec::new())
    }
}

/// Bind an outbound socket to a specific OS network adapter using the
/// platform's native mechanism, handling permission errors gracefully.
pub fn bind_socket(
    socket: &Socket,
    is_ipv6: bool,
    local_ip: Option<IpAddr>,
    if_index: Option<u32>,
    os_name: &str,
) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        windows::bind_socket(socket, is_ipv6, local_ip, if_index, os_name)
    }
    #[cfg(target_os = "linux")]
    {
        linux::bind_socket(socket, is_ipv6, local_ip, if_index, os_name)
    }
    #[cfg(target_os = "macos")]
    {
        macos::bind_socket(socket, is_ipv6, local_ip, if_index, os_name)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = (is_ipv6, if_index, os_name);
        if let Some(ip) = local_ip {
            socket.bind(&std::net::SocketAddr::new(ip, 0).into())?;
        }
        Ok(())
    }
}
