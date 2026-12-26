//! Windows address-change notifications for Electron-equivalent offline/online recovery.

#[cfg(windows)]
use std::cell::UnsafeCell;
#[cfg(windows)]
use std::sync::mpsc;

#[cfg(windows)]
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0,
};
#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{
    CancelIPChangeNotify, GetAdaptersAddresses, NotifyAddrChange, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
#[cfg(windows)]
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
#[cfg(windows)]
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
#[cfg(windows)]
use windows::Win32::System::IO::OVERLAPPED;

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
                        let is_loopback = bytes == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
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

/// Cancellable address-change listener handle. Dropping this value signals the Win32 stop
/// event, cancels any pending overlapped `NotifyAddrChange`, and joins the background thread.
pub struct NetworkChangeListener {
    rx: std::sync::mpsc::Receiver<()>,
    #[cfg(windows)]
    stop_event: isize,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NetworkChangeListener {
    pub fn try_recv(&self) -> Result<(), std::sync::mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

#[cfg(windows)]
impl Drop for NetworkChangeListener {
    fn drop(&mut self) {
        if self.stop_event != 0 {
            let h = HANDLE(self.stop_event as *mut std::ffi::c_void);
            unsafe {
                let _ = SetEvent(h);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if self.stop_event != 0 {
            let h = HANDLE(self.stop_event as *mut std::ffi::c_void);
            unsafe {
                let _ = CloseHandle(h);
            }
            self.stop_event = 0;
        }
    }
}

/// Starts a cancellable overlapped address-list listener with an optional wake callback (e.g. `EventLoopProxy`).
/// Each notification is only a hint: the application checks whether at least one routable address
/// is present before changing playback state.
#[cfg(windows)]
pub fn spawn_network_change_listener_with_wake(
    on_wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> NetworkChangeListener {
    let (tx, rx) = mpsc::channel();
    let stop_event_handle = unsafe { CreateEventW(None, true, false, None) }.ok();
    let stop_raw = stop_event_handle.map(|h| h.0 as isize).unwrap_or(0);
    if stop_raw == 0 {
        return NetworkChangeListener {
            rx,
            stop_event: 0,
            thread: None,
        };
    }

    let thread = std::thread::Builder::new()
        .name("hybrid-network-monitor".to_string())
        .spawn(move || {
            let stop_h = HANDLE(stop_raw as *mut std::ffi::c_void);
            let Ok(io_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
                return;
            };
            loop {
                unsafe {
                    let _ = ResetEvent(io_event);
                }
                let overlapped = Box::new(UnsafeCell::new(OVERLAPPED {
                    hEvent: io_event,
                    ..Default::default()
                }));
                let mut notify_handle = HANDLE::default();
                let status = unsafe { NotifyAddrChange(&mut notify_handle, overlapped.get()) };
                if status != 0 && status != ERROR_IO_PENDING.0 {
                    break;
                }
                if status == ERROR_IO_PENDING.0 {
                    let handles = [stop_h, io_event];
                    let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if wait == WAIT_OBJECT_0 || wait.0 != WAIT_OBJECT_0.0 + 1 {
                        // Stop signaled or wait error: cancel pending IP change notification and
                        // wait briefly for the kernel to finish updating `overlapped` before drop.
                        let cancelled = unsafe { CancelIPChangeNotify(overlapped.get()).as_bool() };
                        if cancelled {
                            let _ = unsafe { WaitForSingleObject(io_event, 50) };
                        }
                        break;
                    }
                }
                if tx.send(()).is_err() {
                    break;
                }
                if let Some(ref wake) = on_wake {
                    wake();
                }
            }
            unsafe {
                let _ = CloseHandle(io_event);
            }
        })
        .ok();

    NetworkChangeListener {
        rx,
        stop_event: stop_raw,
        thread,
    }
}

#[cfg(windows)]
pub fn spawn_network_change_listener() -> NetworkChangeListener {
    spawn_network_change_listener_with_wake(None)
}

#[cfg(not(windows))]
pub fn spawn_network_change_listener_with_wake(
    _on_wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> NetworkChangeListener {
    NetworkChangeListener {
        rx: std::sync::mpsc::channel().1,
    }
}

#[cfg(not(windows))]
pub fn spawn_network_change_listener() -> NetworkChangeListener {
    NetworkChangeListener {
        rx: std::sync::mpsc::channel().1,
    }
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

    /// AUD-41: Dropping the network change listener cancels overlapped `NotifyAddrChange`
    /// and joins the background OS thread promptly instead of leaking it until process exit.
    #[test]
    fn network_change_listener_cancels_and_joins_on_drop() {
        let listener = spawn_network_change_listener();
        std::thread::sleep(std::time::Duration::from_millis(25));
        let started = std::time::Instant::now();
        drop(listener);
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "expected listener thread to join promptly on drop, took {elapsed:?}"
        );
    }
}
