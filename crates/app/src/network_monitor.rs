//! Windows address-change notifications for Electron-equivalent offline/online recovery.

#[cfg(windows)]
use std::sync::mpsc;

#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, NotifyAddrChange, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_DNS_SERVER};
#[cfg(windows)]
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
#[cfg(windows)]
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

/// Returns whether Windows reports a running non-loopback adapter with a unicast address.
#[cfg(windows)]
pub fn has_online_network_adapter() -> bool {
    let mut bytes = 0u32;
    unsafe {
        let _ = GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, None, None, &mut bytes);
    }
    if bytes == 0 {
        return false;
    }
    let mut buffer = vec![0u8; bytes as usize];
    unsafe {
        let first = buffer.as_mut_ptr() as *mut windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH;
        if GetAdaptersAddresses(AF_INET.0 as u32 | AF_INET6.0 as u32, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, None, Some(first), &mut bytes) != 0 {
            return false;
        }
        let mut current: Option<*mut windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH> = Some(first);
        while let Some(adapter) = current {
            let value = &*adapter;
            if value.OperStatus == IfOperStatusUp {
                let mut address = value.FirstUnicastAddress;
                while let Some(unicast) = address.as_ref() {
                    let socket = &unicast.Address;
                    if socket.lpSockaddr.is_null() {
                        break;
                    }
                    let family = (*socket.lpSockaddr).sa_family;
                    let loopback = if family == AF_INET {
                        let addr = &*(socket.lpSockaddr as *const windows::Win32::Networking::WinSock::SOCKADDR_IN);
                        let octets = addr.sin_addr.S_un.S_addr.to_ne_bytes();
                        octets[0] == 127
                    } else if family == AF_INET6 {
                        let addr = &*(socket.lpSockaddr as *const windows::Win32::Networking::WinSock::SOCKADDR_IN6);
                        addr.sin6_addr.u.Byte == [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1]
                    } else {
                        false
                    };
                    if !loopback {
                        return true;
                    }
                    address = unicast.Next;
                }
            }
            current = Some(value.Next);
        }
    }
    false
}

#[cfg(not(windows))]
pub fn has_online_network_adapter() -> bool {
    true
}

/// Starts a blocking address-list listener. Each notification is only a hint: the application
/// checks whether at least one non-loopback address is present before changing playback state.
#[cfg(windows)]
pub fn spawn_network_change_listener() -> mpsc::Receiver<()> {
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
        })
        .ok();
    rx
}

#[cfg(not(windows))]
pub fn spawn_network_change_listener() -> std::sync::mpsc::Receiver<()> {
    std::sync::mpsc::channel().1
}
