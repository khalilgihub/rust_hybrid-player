//! Windows address-change notifications for Electron-equivalent offline/online recovery.

#[cfg(windows)]
use std::sync::mpsc;

#[cfg(windows)]
use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, NotifyAddrChange, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
#[cfg(windows)]
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
#[cfg(windows)]
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};

/// Returns whether Windows reports a running non-loopback adapter with a unicast address.
#[cfg(windows)]
pub fn has_online_network_adapter() -> bool {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let family = AF_UNSPEC.0 as u32;
    let mut bytes = 15 * 1024u32;
    let mut buffer: Vec<u64> = Vec::new();
    let mut succeeded = false;

    // Query both IPv4 and IPv6 via AF_UNSPEC (0) into an 8-byte aligned buffer,
    // retrying if the adapter table grows between sizing and fetch.
    for _ in 0..4 {
        let words = (bytes as usize).div_ceil(std::mem::size_of::<u64>()).max(1);
        buffer.resize(words, 0u64);
        let first = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        debug_assert_eq!(
            (first as usize) % std::mem::align_of::<IP_ADAPTER_ADDRESSES_LH>(),
            0
        );
        let status = unsafe { GetAdaptersAddresses(family, flags, None, Some(first), &mut bytes) };
        if status == 0 {
            succeeded = true;
            break;
        }
        if status != ERROR_BUFFER_OVERFLOW.0 || bytes == 0 {
            return false;
        }
    }
    if !succeeded {
        return false;
    }

    unsafe {
        let mut current: *const IP_ADAPTER_ADDRESSES_LH =
            buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !current.is_null() {
            let value = &*current;
            if value.OperStatus == IfOperStatusUp {
                let mut address = value.FirstUnicastAddress;
                while !address.is_null() {
                    let unicast = &*address;
                    let socket = &unicast.Address;
                    if socket.lpSockaddr.is_null() {
                        break;
                    }
                    let family = (*socket.lpSockaddr).sa_family;
                    let is_routable = if family == AF_INET {
                        let addr = &*(socket.lpSockaddr
                            as *const windows::Win32::Networking::WinSock::SOCKADDR_IN);
                        let octets = addr.sin_addr.S_un.S_addr.to_ne_bytes();
                        // Exclude loopback (127.0.0.0/8), unspecified (0.0.0.0/8), and APIPA link-local (169.254.0.0/16)
                        octets[0] != 127
                            && octets[0] != 0
                            && !(octets[0] == 169 && octets[1] == 254)
                    } else if family == AF_INET6 {
                        let addr = &*(socket.lpSockaddr
                            as *const windows::Win32::Networking::WinSock::SOCKADDR_IN6);
                        let bytes = addr.sin6_addr.u.Byte;
                        let is_loopback =
                            bytes == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
                        let is_unspecified = bytes == [0; 16];
                        // Exclude fe80::/10 link-local addresses
                        let is_link_local = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80;
                        !is_loopback && !is_unspecified && !is_link_local
                    } else {
                        false
                    };
                    if is_routable {
                        return true;
                    }
                    address = unicast.Next;
                }
            }
            current = value.Next;
        }
    }
    false
}

#[cfg(not(windows))]
pub fn has_online_network_adapter() -> bool {
    true
}

/// Starts a blocking address-list listener with an optional wake callback (e.g. `EventLoopProxy`).
/// Each notification is only a hint: the application checks whether at least one routable address
/// is present before changing playback state.
#[cfg(windows)]
pub fn spawn_network_change_listener_with_wake(
    on_wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("hybrid-network-monitor".to_string())
        .spawn(move || loop {
            let status = unsafe { NotifyAddrChange(std::ptr::null_mut(), std::ptr::null_mut()) };
            if status != 0 {
                break;
            }
            if tx.send(()).is_err() {
                break;
            }
            if let Some(ref wake) = on_wake {
                wake();
            }
        })
        .ok();
    rx
}

#[cfg(windows)]
pub fn spawn_network_change_listener() -> mpsc::Receiver<()> {
    spawn_network_change_listener_with_wake(None)
}

#[cfg(not(windows))]
pub fn spawn_network_change_listener_with_wake(
    _on_wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> std::sync::mpsc::Receiver<()> {
    std::sync::mpsc::channel().1
}

#[cfg(not(windows))]
pub fn spawn_network_change_listener() -> std::sync::mpsc::Receiver<()> {
    std::sync::mpsc::channel().1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression for the hard crash (access violation, no panic log) caused by
    /// wrapping the adapter list's terminating null as `Some(null)` and
    /// dereferencing it. The traversal must now terminate safely on a null
    /// `Next` pointer. This exercises the real Win32 adapter-list walk.
    #[test]
    fn online_adapter_scan_terminates_without_null_deref() {
        // Must not crash, and must return a plain bool for any adapter topology
        // (online, offline, or loopback-only machines).
        let _online = has_online_network_adapter();
    }
}
