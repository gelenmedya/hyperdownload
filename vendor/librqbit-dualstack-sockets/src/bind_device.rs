#[cfg(test)]
pub(crate) mod tests;

use crate::Error;
use std::{ffi::CString, num::NonZeroU32, str::FromStr};

#[derive(Debug, Clone)]
pub struct BindDevice {
    #[allow(unused)]
    index: NonZeroU32,
    #[allow(unused)]
    name: CString,
    #[cfg(windows)]
    ipv6_index: Option<NonZeroU32>,
    #[cfg(windows)]
    ipv4_addr: Option<std::net::Ipv4Addr>,
    #[cfg(windows)]
    ipv6_addr: Option<std::net::Ipv6Addr>,
}

impl BindDevice {
    #[cfg(not(windows))]
    pub fn new_from_name(name: &str) -> crate::Result<Self> {
        let name = CString::new(name).map_err(|_| Error::BindDeviceInvalid)?;

        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        let index = NonZeroU32::new(index)
            .ok_or_else(|| Error::BindDeviceInvalidError(std::io::Error::last_os_error()))?;
        Ok(Self { index, name })
    }

    #[cfg(windows)]
    pub fn new_from_name(name: &str) -> crate::Result<Self> {
        let query = name.trim();
        if query.is_empty() {
            return Err(Error::BindDeviceInvalid);
        }
        let info = windows_find_adapter(query)?;
        let c_name = CString::new(info.friendly_name.as_bytes()).map_err(|_| Error::BindDeviceInvalid)?;
        Ok(Self {
            index: info.index,
            name: c_name,
            ipv6_index: info.ipv6_index,
            ipv4_addr: info.ipv4_addr,
            ipv6_addr: info.ipv6_addr,
        })
    }

    pub fn index(&self) -> NonZeroU32 {
        self.index
    }

    pub fn name(&self) -> &str {
        // We constructed from a string so this can't fail
        unsafe { std::str::from_utf8_unchecked(self.name.to_bytes()) }
    }

    #[cfg(windows)]
    pub fn ipv4_addr(&self) -> Option<std::net::Ipv4Addr> {
        self.ipv4_addr
    }

    #[cfg(windows)]
    pub fn ipv6_addr(&self) -> Option<std::net::Ipv6Addr> {
        self.ipv6_addr
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn bind_sref(&self, sref: &socket2::Socket, is_v6: bool) -> crate::Result<()> {
        if is_v6 {
            sref.bind_device_by_index_v6(Some(self.index))
                .map_err(Error::BindDeviceSetDeviceError)
        } else {
            sref.bind_device_by_index_v4(Some(self.index))
                .map_err(Error::BindDeviceSetDeviceError)
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios", windows)))]
    pub fn bind_sref(&self, sref: &socket2::Socket, _is_v6: bool) -> crate::Result<()> {
        let name = self.name.as_bytes_with_nul();
        sref.bind_device(Some(name))
            .map_err(Error::BindDeviceSetDeviceError)
    }

    #[cfg(windows)]
    pub fn bind_sref(&self, sref: &socket2::Socket, is_v6: bool) -> crate::Result<()> {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{
            IPPROTO_IP, IPPROTO_IPV6, IP_UNICAST_IF, IPV6_UNICAST_IF, IPV6_V6ONLY, SOCKET,
            SOCKET_ERROR, getsockopt, setsockopt,
        };

        let raw = sref.as_raw_socket() as SOCKET;
        if is_v6 {
            // IPV6_UNICAST_IF takes the interface index in host byte order.
            let v6_idx = self.ipv6_index.unwrap_or(self.index).get();
            let ret = unsafe {
                setsockopt(
                    raw,
                    IPPROTO_IPV6,
                    IPV6_UNICAST_IF,
                    (&v6_idx as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if ret == SOCKET_ERROR {
                return Err(Error::BindDeviceSetDeviceError(
                    std::io::Error::last_os_error(),
                ));
            }
            // Query IPV6_V6ONLY via getsockopt directly because socket2's only_v6() can panic on Windows.
            let mut only_v6: i32 = 1;
            let mut opt_len: i32 = std::mem::size_of::<i32>() as i32;
            let got = unsafe {
                getsockopt(
                    raw,
                    IPPROTO_IPV6,
                    IPV6_V6ONLY,
                    (&mut only_v6 as *mut i32).cast::<u8>(),
                    &mut opt_len,
                )
            };
            if got != SOCKET_ERROR && only_v6 == 0 {
                // Dual-stack socket: also bind IPv4-mapped traffic with IP_UNICAST_IF (network byte order).
                let v4_idx = self.index.get().to_be();
                let ret = unsafe {
                    setsockopt(
                        raw,
                        IPPROTO_IP,
                        IP_UNICAST_IF,
                        (&v4_idx as *const u32).cast::<u8>(),
                        std::mem::size_of::<u32>() as i32,
                    )
                };
                if ret == SOCKET_ERROR {
                    return Err(Error::BindDeviceSetDeviceError(
                        std::io::Error::last_os_error(),
                    ));
                }
            }
        } else {
            // IP_UNICAST_IF takes the interface index in network byte order.
            let v4_idx = self.index.get().to_be();
            let ret = unsafe {
                setsockopt(
                    raw,
                    IPPROTO_IP,
                    IP_UNICAST_IF,
                    (&v4_idx as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if ret == SOCKET_ERROR {
                return Err(Error::BindDeviceSetDeviceError(
                    std::io::Error::last_os_error(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
struct WinAdapterInfo {
    index: NonZeroU32,
    ipv6_index: Option<NonZeroU32>,
    friendly_name: String,
    ipv4_addr: Option<std::net::Ipv4Addr>,
    ipv6_addr: Option<std::net::Ipv6Addr>,
}

#[cfg(windows)]
fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(windows)]
fn windows_find_adapter(query: &str) -> crate::Result<WinAdapterInfo> {
    use std::ffi::CStr;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        buffer.resize(size as usize, 0);
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if ret == NO_ERROR {
            break;
        }
        if ret == ERROR_BUFFER_OVERFLOW && size > 0 {
            continue;
        }
        return Err(Error::BindDeviceInvalidError(
            std::io::Error::from_raw_os_error(ret as i32),
        ));
    }

    let query_lower = query.to_lowercase();
    let mut ptr = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !ptr.is_null() {
        let adapter = unsafe { &*ptr };
        let friendly_name = wide_ptr_to_string(adapter.FriendlyName);
        let adapter_name = if adapter.AdapterName.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(adapter.AdapterName.cast()) }
                .to_string_lossy()
                .into_owned()
        };
        let description = wide_ptr_to_string(adapter.Description);

        let matched = friendly_name.to_lowercase() == query_lower
            || adapter_name.to_lowercase() == query_lower
            || description.to_lowercase() == query_lower;

        if matched {
            if adapter.OperStatus != IfOperStatusUp {
                return Err(Error::BindDeviceInvalidError(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    format!("network interface '{friendly_name}' is not up"),
                )));
            }

            let if_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
            let ipv6_if_index = NonZeroU32::new(adapter.Ipv6IfIndex);
            let index = NonZeroU32::new(if_index).or(ipv6_if_index).ok_or_else(|| {
                Error::BindDeviceInvalidError(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("network interface '{friendly_name}' has no valid index"),
                ))
            })?;

            let mut ipv4_addr: Option<Ipv4Addr> = None;
            let mut ipv6_addr: Option<Ipv6Addr> = None;
            let mut ipv6_link_local: Option<Ipv6Addr> = None;

            let mut ua = adapter.FirstUnicastAddress;
            while !ua.is_null() {
                let addr_entry = unsafe { &*ua };
                let sa = addr_entry.Address.lpSockaddr;
                if !sa.is_null() {
                    let family = unsafe { (*sa).sa_family };
                    if family == AF_INET {
                        let sin = unsafe { &*sa.cast::<SOCKADDR_IN>() };
                        let ip = Ipv4Addr::from(unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes());
                        if !ip.is_unspecified() && ipv4_addr.is_none() {
                            ipv4_addr = Some(ip);
                        }
                    } else if family == AF_INET6 {
                        let sin6 = unsafe { &*sa.cast::<SOCKADDR_IN6>() };
                        let ip = Ipv6Addr::from(unsafe { sin6.sin6_addr.u.Byte });
                        if !ip.is_unspecified() {
                            if (ip.segments()[0] & 0xffc0) == 0xfe80 {
                                if ipv6_link_local.is_none() {
                                    ipv6_link_local = Some(ip);
                                }
                            } else if ipv6_addr.is_none() {
                                ipv6_addr = Some(ip);
                            }
                        }
                    }
                }
                ua = addr_entry.Next;
            }

            return Ok(WinAdapterInfo {
                index,
                ipv6_index: ipv6_if_index,
                friendly_name: if friendly_name.is_empty() {
                    adapter_name
                } else {
                    friendly_name
                },
                ipv4_addr,
                ipv6_addr: ipv6_addr.or(ipv6_link_local),
            });
        }

        ptr = adapter.Next;
    }

    Err(Error::BindDeviceInvalidError(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("network interface '{query}' not found"),
    )))
}

#[cfg(not(windows))]
pub fn list_interfaces() -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
pub fn list_interfaces() -> Vec<String> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        buffer.resize(size as usize, 0);
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if ret == NO_ERROR {
            break;
        }
        if ret == ERROR_BUFFER_OVERFLOW && size > 0 {
            continue;
        }
        return Vec::new();
    }

    let mut names = Vec::new();
    let mut ptr = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !ptr.is_null() {
        let adapter = unsafe { &*ptr };
        if adapter.OperStatus == IfOperStatusUp && adapter.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
            let friendly_name = wide_ptr_to_string(adapter.FriendlyName);
            let trimmed = friendly_name.trim();
            if !trimmed.is_empty() {
                names.push(trimmed.to_owned());
            }
        }
        ptr = adapter.Next;
    }
    names.sort_unstable();
    names.dedup();
    names
}

impl FromStr for BindDevice {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new_from_name(s)
    }
}
