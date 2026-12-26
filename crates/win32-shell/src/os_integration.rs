//! OS integration for Windows:
//! - High-resolution multimedia timer (`timeBeginPeriod(1)` / `timeEndPeriod(1)`)
//! - Single-instance `CreateMutexW` + named-pipe forwarding of CLI args
//! - `SetCurrentProcessExplicitAppUserModelID("com.hybridplayer.app")`
//! - HKCU `AppUserModelId` registry keys & Start Menu `.lnk` creation
//! - PID-scoped temp file cleanup on startup/exit
//! - Windows Recycle Bin / Shell trash helper (`SHFileOperationW`) for screenshot undo

use std::ffi::c_void;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_IO_PENDING,
    ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, HWND, PROPERTYKEY, STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAG_OVERLAPPED, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetExitCodeProcess, OpenProcess,
    OpenProcessToken, ResetEvent, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    IShellLinkW, SHChangeNotify, SHFileOperationW, SetCurrentProcessExplicitAppUserModelID,
    ShellLink, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
    SHCNE_ASSOCCHANGED, SHCNF_FLUSH, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, SetForegroundWindow, ShowWindowAsync, SW_RESTORE,
};

use crate::error::{Result, Win32ShellError};

pub const APP_ID: &str = "com.hybridplayer.app";
pub const APP_NAME: &str = "Hybrid Player";
pub const DEFAULT_SINGLE_INSTANCE_MUTEX: &str = "Local\\com.hybridplayer.app.single-instance";
pub const DEFAULT_SINGLE_INSTANCE_PIPE: &str = "\\\\.\\pipe\\hybrid-player-single-instance";

/// Appends the current Windows session ID and sanitized username to `pipe_name`.
fn scope_pipe_name_for_session(pipe_name: &str) -> String {
    let mut session_id: u32 = 0;
    unsafe {
        extern "system" {
            fn ProcessIdToSessionId(dwprocessid: u32, psessionid: *mut u32) -> i32;
        }
        let pid = windows_sys::Win32::System::Threading::GetCurrentProcessId();
        let _ = ProcessIdToSessionId(pid, &mut session_id);
    }
    let user_part: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    if user_part.is_empty() {
        format!("{pipe_name}-s{session_id}")
    } else {
        format!("{pipe_name}-s{session_id}-{user_part}")
    }
}

/// Resolves a per-session, per-user pipe name when given `DEFAULT_SINGLE_INSTANCE_PIPE`,
/// matching the `Local\` session-local scope of `DEFAULT_SINGLE_INSTANCE_MUTEX`.
pub fn scope_single_instance_pipe_name(pipe_name: &str) -> String {
    if pipe_name != DEFAULT_SINGLE_INSTANCE_PIPE {
        return pipe_name.to_string();
    }
    scope_pipe_name_for_session(pipe_name)
}

/// Sets or clears Win32 display/system sleep inhibition via `SetThreadExecutionState`.
pub fn set_display_sleep_inhibited(inhibit: bool) -> bool {
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    let flags = if inhibit {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe { SetThreadExecutionState(flags) != 0 }
}

/// Stateful RAII helper that inhibits Windows display sleep/screensaver only while active.
///
/// Uses a kernel power request (`PowerCreateRequest` / `PowerSetRequest`) rather than the
/// thread-affine `SetThreadExecutionState`, so the inhibitor can be moved, toggled, or dropped
/// from any thread without leaving stale execution-state flags on the creating thread.
#[derive(Debug, Default)]
pub struct DisplaySleepInhibitor {
    request: Option<isize>,
}

impl DisplaySleepInhibitor {
    pub fn new() -> Self {
        Self { request: None }
    }

    pub fn set_inhibited(&mut self, inhibit: bool) {
        if inhibit {
            if self.request.is_none() {
                self.request = acquire_display_sleep_request();
            }
        } else {
            release_display_sleep_request(self.request.take());
        }
    }

    pub fn is_inhibited(&self) -> bool {
        self.request.is_some()
    }
}

impl Drop for DisplaySleepInhibitor {
    fn drop(&mut self) {
        release_display_sleep_request(self.request.take());
    }
}

fn acquire_display_sleep_request() -> Option<isize> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Power::{
        PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
        PowerSetRequest,
    };
    use windows_sys::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };

    let mut reason: Vec<u16> = "Hybrid Player playback"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let context = REASON_CONTEXT {
        Version: 0,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: reason.as_mut_ptr(),
        },
    };
    unsafe {
        let handle = PowerCreateRequest(&context);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let display_ok = PowerSetRequest(handle, PowerRequestDisplayRequired) != 0;
        let system_ok = PowerSetRequest(handle, PowerRequestSystemRequired) != 0;
        if !display_ok || !system_ok {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(handle as isize)
    }
}

fn release_display_sleep_request(request: Option<isize>) {
    use windows_sys::Win32::System::Power::{
        PowerClearRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
    };

    let Some(request) = request else {
        return;
    };
    let handle = request as windows_sys::Win32::Foundation::HANDLE;
    unsafe {
        // Closing the request handle also releases any outstanding requests; the explicit
        // clears keep the intent obvious and are harmless if the process is exiting.
        let _ = PowerClearRequest(handle, PowerRequestDisplayRequired);
        let _ = PowerClearRequest(handle, PowerRequestSystemRequired);
        let _ = windows_sys::Win32::Foundation::CloseHandle(handle);
    }
}

// ─── High-Resolution Timer (timeBeginPeriod(1)) ──────────────────────────────

#[derive(Debug, Default)]
struct HighResTimerState {
    /// Number of active holders (RAII guards plus the imperative toggle).
    holders: usize,
    /// Whether the imperative `set_high_res_timer(true)` hold is active.
    toggle_active: bool,
}

/// One lock protects both the holder count and the Win32 timer calls, so
/// `timeBeginPeriod` / `timeEndPeriod` can never be reordered across threads.
static HIGH_RES_TIMER: Mutex<HighResTimerState> = Mutex::new(HighResTimerState {
    holders: 0,
    toggle_active: false,
});

fn high_res_lock() -> std::sync::MutexGuard<'static, HighResTimerState> {
    HIGH_RES_TIMER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn high_res_acquire_locked(state: &mut HighResTimerState) {
    if state.holders == 0 {
        unsafe {
            timeBeginPeriod(1);
        }
    }
    state.holders += 1;
}

fn high_res_release_locked(state: &mut HighResTimerState) {
    if state.holders == 0 {
        return;
    }
    state.holders -= 1;
    if state.holders == 0 {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

/// RAII guard calling `timeBeginPeriod(1)` on creation and `timeEndPeriod(1)` on drop.
#[derive(Debug)]
pub struct HighResTimerGuard {
    _private: (),
}

impl HighResTimerGuard {
    pub fn acquire() -> Self {
        high_res_acquire_locked(&mut high_res_lock());
        Self { _private: () }
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        high_res_release_locked(&mut high_res_lock());
    }
}

/// Imperative toggle matching `setHighResTimer(active)` in `ipc-handlers.js:462-473`.
pub fn set_high_res_timer(active: bool) {
    let mut state = high_res_lock();
    if active {
        if !state.toggle_active {
            state.toggle_active = true;
            high_res_acquire_locked(&mut state);
        }
    } else if state.toggle_active {
        state.toggle_active = false;
        high_res_release_locked(&mut state);
    }
}

// ─── Single-Instance Mutex + Named Pipe CLI Forwarding ───────────────────────

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Encode CLI arguments into a length-prefixed binary packet:
/// `[u32 count][u32 len_0][utf8_0]...`
pub fn encode_pipe_args(args: &[String]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&(args.len() as u32).to_le_bytes());
    for arg in args {
        let bytes = arg.as_bytes();
        buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(bytes);
    }
    buf
}

/// Decode CLI arguments from a length-prefixed pipe payload.
pub fn decode_pipe_args(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if count > 4096 {
        return None;
    }
    let mut offset = 4usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if offset + 4 > bytes.len() {
            return None;
        }
        let len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().ok()?) as usize;
        offset += 4;
        if offset + len > bytes.len() {
            return None;
        }
        let s = std::str::from_utf8(&bytes[offset..offset + len]).ok()?;
        out.push(s.to_string());
        offset += len;
    }
    Some(out)
}

struct PipeSecurityAttributes {
    sd: PSECURITY_DESCRIPTOR,
    sa: SECURITY_ATTRIBUTES,
}

impl Drop for PipeSecurityAttributes {
    fn drop(&mut self) {
        if !self.sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.sd.0)));
            }
        }
    }
}

/// Reads the `TokenUser` SID buffer for `token` into an aligned allocation.
unsafe fn token_user_buffer(token: HANDLE) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
    if needed == 0 {
        return None;
    }
    let mut buf: Vec<u64> = vec![0; (needed as usize).div_ceil(8).max(1)];
    GetTokenInformation(
        token,
        TokenUser,
        Some(buf.as_mut_ptr() as *mut c_void),
        needed,
        &mut needed,
    )
    .ok()?;
    Some(buf)
}

fn current_process_user_token_buffer() -> Option<Vec<u64>> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let buf = token_user_buffer(token);
        let _ = CloseHandle(token);
        buf
    }
}

fn current_user_sid_string() -> Option<String> {
    let buf = current_process_user_token_buffer()?;
    unsafe {
        let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        let mut sid_string = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut sid_string).ok()?;
        let result = sid_string.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid_string.0 as *mut c_void)));
        result
    }
}

/// Builds an explicit DACL that grants full control only to the current user and SYSTEM
/// (`D:P` = protected DACL, no inherited ACEs).
fn build_pipe_security_attributes() -> Option<PipeSecurityAttributes> {
    let sid = current_user_sid_string().unwrap_or_else(|| "OW".to_string());
    let sddl = format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .ok()?;
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    Some(PipeSecurityAttributes { sd, sa })
}

const PIPE_TOKEN_LEN: usize = 32;

fn generate_pipe_token() -> [u8; PIPE_TOKEN_LEN] {
    let mut token = [0u8; PIPE_TOKEN_LEN];
    let mut filled_by_os = false;
    unsafe {
        let mut first = windows_sys::core::GUID::from_u128(0);
        let mut second = windows_sys::core::GUID::from_u128(0);
        if windows_sys::Win32::System::Com::CoCreateGuid(&mut first) == 0
            && windows_sys::Win32::System::Com::CoCreateGuid(&mut second) == 0
        {
            let b1 = std::slice::from_raw_parts(&first as *const _ as *const u8, 16);
            let b2 = std::slice::from_raw_parts(&second as *const _ as *const u8, 16);
            token[..16].copy_from_slice(b1);
            token[16..].copy_from_slice(b2);
            filled_by_os = true;
        }
    }
    if !filled_by_os {
        // Extremely unlikely fallback: mix time, pid, and stack address.
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id() as u128;
        let stack_marker = &token as *const _ as usize as u128;
        let mut state = nanos ^ (pid << 64) ^ stack_marker.rotate_left(17);
        for chunk in token.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            chunk.copy_from_slice(&(state as u64).to_le_bytes()[..chunk.len()]);
        }
    }
    token
}

fn single_instance_token_path(pipe_name: &str) -> Option<PathBuf> {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in pipe_name.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("TEMP").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    Some(
        base.join("hybrid-player")
            .join(format!("single-instance-{hash:016x}.token")),
    )
}

fn write_pipe_token_file(path: &Path, token: &[u8; PIPE_TOKEN_LEN]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, token)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

fn read_pipe_token_file(path: &Path) -> Option<[u8; PIPE_TOKEN_LEN]> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() != PIPE_TOKEN_LEN {
        return None;
    }
    let mut token = [0u8; PIPE_TOKEN_LEN];
    token.copy_from_slice(&bytes);
    Some(token)
}

fn tokens_equal_constant_time(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encode_authenticated_pipe_packet(token: &[u8; PIPE_TOKEN_LEN], args: &[String]) -> Vec<u8> {
    let args_packet = encode_pipe_args(args);
    let mut packet = Vec::with_capacity(PIPE_TOKEN_LEN + args_packet.len());
    packet.extend_from_slice(token);
    packet.extend_from_slice(&args_packet);
    packet
}

fn decode_authenticated_pipe_packet(
    payload: &[u8],
    expected_token: &[u8; PIPE_TOKEN_LEN],
) -> Option<Vec<String>> {
    if payload.len() < PIPE_TOKEN_LEN {
        return None;
    }
    if !tokens_equal_constant_time(&payload[..PIPE_TOKEN_LEN], expected_token) {
        return None;
    }
    decode_pipe_args(&payload[PIPE_TOKEN_LEN..]).and_then(sanitize_forwarded_args)
}

fn is_allowed_forwarded_arg(arg: &str) -> bool {
    if arg.is_empty() || arg.len() > 4096 || arg.chars().any(|c| c.is_control()) {
        return false;
    }
    if arg == "--focus" || arg == "--focus-only" {
        return true;
    }
    // Reject arbitrary flag injection; forwarded inputs are only URLs or file paths.
    if arg.starts_with('-') {
        return false;
    }
    let lower = arg.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
        || !lower.contains("://")
}

fn sanitize_forwarded_args(args: Vec<String>) -> Option<Vec<String>> {
    if args.is_empty() || args.len() > 32 {
        return None;
    }
    if args.iter().all(|a| is_allowed_forwarded_arg(a)) {
        Some(args)
    } else {
        None
    }
}

enum OverlappedWait {
    Completed(u32),
    EofOrError,
    TimedOutOrStopped,
}

/// Waits for an overlapped pipe operation to complete while remaining responsive to `stop`
/// and an optional overall deadline (preventing local DoS from stalled pipe clients).
fn wait_overlapped_operation(
    pipe: HANDLE,
    ov: &mut OVERLAPPED,
    stop: &AtomicBool,
    deadline: Option<std::time::Instant>,
) -> OverlappedWait {
    loop {
        let wait = unsafe { WaitForSingleObject(ov.hEvent, 50) };
        if wait == WAIT_OBJECT_0 {
            let mut bytes = 0u32;
            return match unsafe {
                GetOverlappedResult(pipe, ov as *const OVERLAPPED, &mut bytes, false)
            } {
                Ok(()) => OverlappedWait::Completed(bytes),
                Err(_) => OverlappedWait::EofOrError,
            };
        }
        let timed_out = deadline.is_some_and(|d| std::time::Instant::now() >= d);
        if stop.load(Ordering::Acquire) || timed_out {
            unsafe {
                let _ = CancelIoEx(pipe, Some(ov as *const OVERLAPPED));
                let mut bytes = 0u32;
                let _ = GetOverlappedResult(pipe, ov as *const OVERLAPPED, &mut bytes, true);
            }
            return OverlappedWait::TimedOutOrStopped;
        }
    }
}

/// Role returned by [`SingleInstance::acquire`].
pub enum SingleInstanceOutcome {
    /// This process acquired the mutex and now owns the named-pipe server.
    Primary(SingleInstanceServer),
    /// Another instance already holds the mutex; args were forwarded over the pipe.
    SecondaryForwarded,
}

/// Owns the single-instance Win32 mutex and background named-pipe listener.
pub struct SingleInstanceServer {
    mutex_handle: isize,
    pipe_name: String,
    token: [u8; PIPE_TOKEN_LEN],
    token_path: PathBuf,
    stop: Arc<AtomicBool>,
    listener_thread: Mutex<Option<JoinHandle<()>>>,
}

impl SingleInstanceServer {
    /// Acquire the named mutex; if already owned, forward `args_to_forward` to `pipe_name`
    /// and return `SingleInstanceOutcome::SecondaryForwarded`.
    pub fn acquire(
        mutex_name: &str,
        pipe_name: &str,
        args_to_forward: &[String],
    ) -> Result<SingleInstanceOutcome> {
        Self::acquire_with_scoper(
            mutex_name,
            pipe_name,
            args_to_forward,
            scope_single_instance_pipe_name,
        )
    }

    fn acquire_with_scoper(
        mutex_name: &str,
        pipe_name: &str,
        args_to_forward: &[String],
        scope_pipe: fn(&str) -> String,
    ) -> Result<SingleInstanceOutcome> {
        let wide_mutex = to_wide_null(mutex_name);
        let handle =
            unsafe { CreateMutexW(None, false, PCWSTR(wide_mutex.as_ptr())) }.map_err(|e| {
                Win32ShellError::HResult {
                    api: "CreateMutexW",
                    hr: e.code().0,
                    message: e.message(),
                }
            })?;

        let last_err = unsafe { GetLastError() };
        let effective_pipe = scope_pipe(pipe_name);
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            send_args_over_pipe(&effective_pipe, args_to_forward)?;
            return Ok(SingleInstanceOutcome::SecondaryForwarded);
        }

        let token = generate_pipe_token();
        let token_path = single_instance_token_path(&effective_pipe).ok_or_else(|| {
            Win32ShellError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "failed to resolve single-instance token path",
            ))
        })?;
        if let Err(err) = write_pipe_token_file(&token_path, &token) {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(Win32ShellError::Io(err));
        }

        Ok(SingleInstanceOutcome::Primary(Self {
            mutex_handle: handle.0 as isize,
            pipe_name: effective_pipe,
            token,
            token_path,
            stop: Arc::new(AtomicBool::new(false)),
            listener_thread: Mutex::new(None),
        }))
    }

    /// Start the background named-pipe server thread. When args arrive, invokes `on_args`
    /// and optionally restores/focuses `focus_hwnd`.
    pub fn start_listener<F>(&self, focus_hwnd: Option<HWND>, mut on_args: F)
    where
        F: FnMut(Vec<String>) + Send + 'static,
    {
        let pipe_name = self.pipe_name.clone();
        let expected_token = self.token;
        let stop = Arc::clone(&self.stop);
        let raw_hwnd = focus_hwnd.map(|h| h.0 as isize).unwrap_or(0);

        let handle = std::thread::spawn(move || {
            let wide_pipe = to_wide_null(&pipe_name);
            let Some(security) = build_pipe_security_attributes() else {
                eprintln!(
                    "[hybrid-shell] single-instance pipe disabled: failed to build security descriptor"
                );
                return;
            };
            let Ok(io_event) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
                return;
            };
            while !stop.load(Ordering::Acquire) {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(wide_pipe.as_ptr()),
                        PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED,
                        PIPE_TYPE_BYTE
                            | PIPE_READMODE_BYTE
                            | PIPE_WAIT
                            | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        4096,
                        4096,
                        0,
                        Some(&security.sa as *const SECURITY_ATTRIBUTES),
                    )
                };
                if pipe.is_invalid() {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }

                // Close the race where shutdown sets `stop` after the loop condition
                // was checked but before this pipe existed.
                if stop.load(Ordering::Acquire) {
                    unsafe {
                        let _ = CloseHandle(pipe);
                    }
                    break;
                }

                unsafe {
                    let _ = ResetEvent(io_event);
                }
                let mut connect_ov = OVERLAPPED {
                    hEvent: io_event,
                    ..Default::default()
                };
                let connected = match unsafe { ConnectNamedPipe(pipe, Some(&mut connect_ov)) } {
                    Ok(()) => true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                        matches!(
                            wait_overlapped_operation(pipe, &mut connect_ov, &stop, None),
                            OverlappedWait::Completed(_)
                        )
                    }
                    Err(_) => false,
                };

                if stop.load(Ordering::Acquire) {
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe);
                        let _ = CloseHandle(pipe);
                    }
                    break;
                }

                if connected {
                    let mut payload = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let read_deadline = std::time::Instant::now() + Duration::from_secs(5);
                    loop {
                        if stop.load(Ordering::Acquire)
                            || std::time::Instant::now() >= read_deadline
                        {
                            payload.clear();
                            break;
                        }
                        unsafe {
                            let _ = ResetEvent(io_event);
                        }
                        let mut read_ov = OVERLAPPED {
                            hEvent: io_event,
                            ..Default::default()
                        };
                        let mut read_bytes = 0u32;
                        let bytes = match unsafe {
                            ReadFile(
                                pipe,
                                Some(&mut chunk),
                                Some(&mut read_bytes),
                                Some(&mut read_ov),
                            )
                        } {
                            Ok(()) => read_bytes,
                            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                                match wait_overlapped_operation(
                                    pipe,
                                    &mut read_ov,
                                    &stop,
                                    Some(read_deadline),
                                ) {
                                    OverlappedWait::Completed(n) => n,
                                    OverlappedWait::EofOrError => break,
                                    OverlappedWait::TimedOutOrStopped => {
                                        payload.clear();
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        };
                        if bytes == 0 {
                            break;
                        }
                        payload.extend_from_slice(&chunk[..bytes as usize]);
                        if payload.len() > 256 * 1024 {
                            break;
                        }
                    }

                    if !payload.is_empty() && !stop.load(Ordering::Acquire) {
                        if let Some(args) =
                            decode_authenticated_pipe_packet(&payload, &expected_token)
                        {
                            if raw_hwnd != 0 {
                                let hwnd = HWND(raw_hwnd as *mut c_void);
                                unsafe {
                                    // Use ShowWindowAsync so the background pipe thread never
                                    // performs a synchronous cross-thread SendMessage that could
                                    // deadlock with SingleInstanceServer::drop() -> handle.join().
                                    if IsIconic(hwnd).as_bool() {
                                        let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                                    }
                                    let _ = SetForegroundWindow(hwnd);
                                }
                            }
                            on_args(args);
                        }
                    }
                }

                unsafe {
                    let _ = DisconnectNamedPipe(pipe);
                    let _ = CloseHandle(pipe);
                }
            }
            unsafe {
                let _ = CloseHandle(io_event);
            }
        });

        if let Ok(mut guard) = self.listener_thread.lock() {
            *guard = Some(handle);
        }
    }
}

impl Drop for SingleInstanceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The listener uses overlapped I/O and polls `stop` while waiting, so it
        // wakes and cancels any pending connect/read within ~50 ms without needing
        // a self-connect poke (which could block when the only pipe instance is busy).
        if let Ok(mut guard) = self.listener_thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
        let _ = fs::remove_file(&self.token_path);
        if self.mutex_handle != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.mutex_handle as *mut c_void));
            }
            self.mutex_handle = 0;
        }
    }
}

/// Connect to an existing instance's named pipe and forward CLI arguments.
///
/// The primary instance holds the mutex from the very start of `acquire()` but
/// only starts its pipe listener after window/GPU initialization (seconds
/// later). A secondary instance — e.g. a YouTube link opened from the browser
/// — can hit that window, so wait long enough for the pipe to come up instead
/// of failing with ERROR_FILE_NOT_FOUND and exiting.
pub fn send_args_over_pipe(pipe_name: &str, args: &[String]) -> Result<()> {
    let effective = scope_single_instance_pipe_name(pipe_name);
    send_args_over_pipe_with_retries(&effective, args, 60, 100)
}

fn send_args_over_pipe_with_retries(
    pipe_name: &str,
    args: &[String],
    attempts: usize,
    retry_delay_ms: u64,
) -> Result<()> {
    let wide_pipe = to_wide_null(pipe_name);
    let token_path = single_instance_token_path(pipe_name).ok_or_else(|| {
        Win32ShellError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "failed to resolve single-instance token path",
        ))
    })?;
    let mut last_err = None;
    for attempt in 0..attempts {
        // The primary writes the per-session secret immediately after creating the
        // mutex, so a racing secondary may need to retry until the file exists.
        let Some(token) = read_pipe_token_file(&token_path) else {
            if attempt + 1 < attempts {
                if retry_delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(retry_delay_ms));
                }
                continue;
            }
            return Err(Win32ShellError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "single-instance authentication token was not available",
            )));
        };
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide_pipe.as_ptr()),
                FILE_GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        match handle {
            Ok(h) => {
                let packet = encode_authenticated_pipe_packet(&token, args);
                let mut written = 0u32;
                let write_res = unsafe { WriteFile(h, Some(&packet), Some(&mut written), None) };
                unsafe {
                    let _ = FlushFileBuffers(h);
                    let _ = CloseHandle(h);
                }
                write_res.map_err(|e| Win32ShellError::HResult {
                    api: "WriteFile",
                    hr: e.code().0,
                    message: e.message(),
                })?;
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                if attempt + 1 < attempts && retry_delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(retry_delay_ms));
                }
            }
        }
    }

    Err(match last_err {
        Some(e) => Win32ShellError::HResult {
            api: "CreateFileW(pipe)",
            hr: e.code().0,
            message: e.message(),
        },
        None => Win32ShellError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "failed to connect to single-instance pipe",
        )),
    })
}

// ─── AppUserModelId, HKCU Registry, and Start Menu .lnk ──────────────────────

/// Set the process-wide Windows AppUserModelId (`com.hybridplayer.app`).
pub fn set_current_process_app_user_model_id(app_id: &str) -> Result<()> {
    let wide = to_wide_null(app_id);
    unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr())) }.map_err(|e| {
        Win32ShellError::HResult {
            api: "SetCurrentProcessExplicitAppUserModelID",
            hr: e.code().0,
            message: e.message(),
        }
    })
}

fn set_hkcu_reg_sz(hkey: HKEY, name: &str, value: &str) -> Result<()> {
    let wide_name = to_wide_null(name);
    let wide_val = to_wide_null(value);
    let byte_len = (wide_val.len() * std::mem::size_of::<u16>()) as u32;
    let bytes =
        unsafe { std::slice::from_raw_parts(wide_val.as_ptr() as *const u8, byte_len as usize) };
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            Some(0),
            REG_SZ,
            Some(bytes),
        )
    };
    if status.is_err() {
        return Err(Win32ShellError::Win32 {
            api: "RegSetValueExW",
            code: status.0,
        });
    }
    Ok(())
}

/// Register HKCU `Software\Classes\AppUserModelId\<app_id>` metadata (`DisplayName`,
/// `IconUri`, `SmallLogo`, `Square44x44Logo`, `Square150x150Logo`) so Windows 11
/// SMTC displays "Hybrid Player" and the official logo instead of "Unknown app".
pub fn register_hkcu_app_user_model_id(
    app_id: &str,
    display_name: &str,
    icon_png_path: &Path,
) -> Result<()> {
    let subkey = format!("Software\\Classes\\AppUserModelId\\{app_id}");
    let wide_subkey = to_wide_null(&subkey);
    let mut hkey = HKEY::default();

    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide_subkey.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(Win32ShellError::Win32 {
            api: "RegCreateKeyExW",
            code: status.0,
        });
    }

    let icon_str = icon_png_path.to_string_lossy().to_string();
    let res = (|| {
        set_hkcu_reg_sz(hkey, "DisplayName", display_name)?;
        set_hkcu_reg_sz(hkey, "IconUri", &icon_str)?;
        set_hkcu_reg_sz(hkey, "SmallLogo", &icon_str)?;
        set_hkcu_reg_sz(hkey, "Square44x44Logo", &icon_str)?;
        set_hkcu_reg_sz(hkey, "Square150x150Logo", &icon_str)?;
        Ok(())
    })();

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

struct ComApartmentGuard(bool);

impl ComApartmentGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Create or update a Start Menu `.lnk` shortcut and stamp `System.AppUserModel.ID`
/// via COM `IShellLinkW` + `IPropertyStore` + `IPersistFile` (zero PowerShell).
pub fn create_start_menu_shortcut(
    shortcut_path: &Path,
    target_exe: &Path,
    icon_ico_path: &Path,
    description: &str,
    app_id: &str,
) -> Result<()> {
    let _com = ComApartmentGuard::enter();

    if let Some(parent) = shortcut_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let shell_link: IShellLinkW = unsafe {
        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
    }
    .map_err(|e| Win32ShellError::HResult {
        api: "CoCreateInstance(ShellLink)",
        hr: e.code().0,
        message: e.message(),
    })?;

    let target_wide = to_wide_null(&target_exe.to_string_lossy());
    let icon_wide = to_wide_null(&icon_ico_path.to_string_lossy());
    let desc_wide = to_wide_null(description);
    let link_wide = to_wide_null(&shortcut_path.to_string_lossy());
    let app_id_wide = to_wide_null(app_id);

    unsafe {
        shell_link
            .SetPath(PCWSTR(target_wide.as_ptr()))
            .map_err(|e| Win32ShellError::HResult {
                api: "IShellLinkW::SetPath",
                hr: e.code().0,
                message: e.message(),
            })?;
        shell_link
            .SetIconLocation(PCWSTR(icon_wide.as_ptr()), 0)
            .map_err(|e| Win32ShellError::HResult {
                api: "IShellLinkW::SetIconLocation",
                hr: e.code().0,
                message: e.message(),
            })?;
        shell_link
            .SetDescription(PCWSTR(desc_wide.as_ptr()))
            .map_err(|e| Win32ShellError::HResult {
                api: "IShellLinkW::SetDescription",
                hr: e.code().0,
                message: e.message(),
            })?;

        // PKEY_AppUserModel_ID = {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 5
        let pkey = PROPERTYKEY {
            fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
            pid: 5,
        };
        // Obtain the interface first so a cast failure cannot leak the
        // CoTaskMemAlloc buffer below.
        let store: IPropertyStore = shell_link.cast().map_err(|e| Win32ShellError::HResult {
            api: "IShellLinkW::cast(IPropertyStore)",
            hr: e.code().0,
            message: e.message(),
        })?;

        let byte_len = app_id_wide.len() * std::mem::size_of::<u16>();
        let mem = CoTaskMemAlloc(byte_len) as *mut u16;
        if mem.is_null() {
            return Err(Win32ShellError::Win32 {
                api: "CoTaskMemAlloc",
                code: 0,
            });
        }
        std::ptr::copy_nonoverlapping(app_id_wide.as_ptr(), mem, app_id_wide.len());

        let mut propvar = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        pwszVal: PWSTR(mem),
                    },
                }),
            },
        };

        let set_res = store.SetValue(&pkey, &propvar);
        let _ = PropVariantClear(&mut propvar);
        set_res.map_err(|e| Win32ShellError::HResult {
            api: "IPropertyStore::SetValue",
            hr: e.code().0,
            message: e.message(),
        })?;
        store.Commit().map_err(|e| Win32ShellError::HResult {
            api: "IPropertyStore::Commit",
            hr: e.code().0,
            message: e.message(),
        })?;

        let persist: IPersistFile = shell_link.cast().map_err(|e| Win32ShellError::HResult {
            api: "IShellLinkW::cast(IPersistFile)",
            hr: e.code().0,
            message: e.message(),
        })?;
        persist
            .Save(PCWSTR(link_wide.as_ptr()), true)
            .map_err(|e| Win32ShellError::HResult {
                api: "IPersistFile::Save",
                hr: e.code().0,
                message: e.message(),
            })?;

        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSH, None, None);
    }

    Ok(())
}

/// Default Start Menu Programs shortcut path (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Hybrid Player\Hybrid Player.lnk`).
pub fn default_start_menu_shortcut_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join(APP_NAME)
            .join(format!("{APP_NAME}.lnk")),
    )
}

/// Full Windows shell integration setup (`SetCurrentProcessExplicitAppUserModelID`,
/// HKCU registry keys, and optional Start Menu `.lnk`).
pub fn setup_windows_shell_integration(
    icon_ico_path: Option<&Path>,
    icon_png_path: Option<&Path>,
    create_shortcut: bool,
) -> Result<()> {
    let _ = set_current_process_app_user_model_id(APP_ID);

    if let Some(png_or_ico) = icon_png_path
        .filter(|p| p.exists())
        .or_else(|| icon_ico_path.filter(|p| p.exists()))
    {
        let _ = register_hkcu_app_user_model_id(APP_ID, APP_NAME, png_or_ico);
    }

    if create_shortcut {
        if let (Some(shortcut), Some(ico), Ok(exe)) = (
            default_start_menu_shortcut_path(),
            icon_ico_path.filter(|p| p.exists()),
            std::env::current_exe(),
        ) {
            let _ = create_start_menu_shortcut(&shortcut, &exe, ico, APP_NAME, APP_ID);
        }
    }

    Ok(())
}

// ─── Recycle Bin / Shell Trash Helper ────────────────────────────────────────

/// Move a file to the Windows Recycle Bin using `SHFileOperationW`
/// (`FO_DELETE`, `FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT`).
pub fn trash_file(path: &Path) -> Result<()> {
    // Reject UNC / network paths before touching the filesystem: SHFileOperationW
    // permanently deletes UNC files even when FOF_ALLOWUNDO is set.
    let raw_str = path.to_string_lossy();
    let normalized = if let Some(rest) = raw_str.strip_prefix(r"\\?\") {
        if rest.to_ascii_uppercase().starts_with("UNC\\")
            || rest.starts_with(r"\\")
            || rest.starts_with("//")
        {
            return Err(Win32ShellError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to trash UNC path",
            )));
        }
        rest
    } else if raw_str.starts_with(r"\\") || raw_str.starts_with("//") {
        return Err(Win32ShellError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to trash UNC path",
        )));
    } else {
        raw_str.as_ref()
    };

    if !path.exists() {
        return Err(Win32ShellError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("file not found: {}", path.display()),
        )));
    }

    // SHFileOperationW requires double-null-terminated string.
    let mut wide: Vec<u16> = normalized.encode_utf16().collect();
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: Default::default(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };

    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(Win32ShellError::Win32 {
            api: "SHFileOperationW(FO_DELETE)",
            code: code as u32,
        });
    }
    Ok(())
}

// ─── PID-Scoped Temp Cleanup ─────────────────────────────────────────────────

/// Check whether a Windows process with `pid` is currently alive.
pub fn is_process_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    match handle {
        Ok(h) => {
            let mut exit_code = 0u32;
            let alive = unsafe { GetExitCodeProcess(h, &mut exit_code).is_ok() }
                && exit_code == STILL_ACTIVE.0 as u32;
            unsafe {
                let _ = CloseHandle(h);
            }
            alive
        }
        Err(_) => false,
    }
}

fn parse_pid_prefix(rest: &str) -> Option<u32> {
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let after = &rest[digits.len()..];
    if after.is_empty() || after.starts_with('-') || after.starts_with('_') {
        digits.parse::<u32>().ok().filter(|&p| p > 0)
    } else {
        None
    }
}

fn is_symlink_or_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return true;
    };
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn parse_cookie_temp_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("hybrid-")?;
    let (_, after_cookies) = rest.split_once("-cookies-")?;
    parse_pid_prefix(after_cookies)
}

/// Clean up orphaned or own-PID temporary directories (`hybrid-player-thumbs-*`,
/// `hybrid-player-input-*`, `hybrid_screenshot_undo*`, `hybrid-player-paused-frames*`,
/// `hybrid-*-cookies-*`), matching `main.js:2374-2444`.
pub fn cleanup_temp_files(temp_dir: &Path, current_pid: u32, is_shutting_down: bool) {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let full_path = entry.path();

        // Never follow symlinks or NTFS junctions in %TEMP%.
        if is_symlink_or_reparse_point(&full_path) {
            continue;
        }

        let should_clean_pid = |owner_pid: u32| -> bool {
            (is_shutting_down && owner_pid == current_pid)
                || (owner_pid != current_pid && !is_process_running(owner_pid))
        };

        if let Some(rest) = name
            .strip_prefix("hybrid-player-thumbs-")
            .or_else(|| name.strip_prefix("hybrid-player-input-"))
        {
            // Only remove strict PID-owned directories. Non-PID entries are never
            // touched so user/backup directories that happen to share the prefix
            // (e.g. `hybrid-player-thumbs-backup`) cannot be recursively deleted.
            if let Some(owner_pid) = parse_pid_prefix(rest) {
                if should_clean_pid(owner_pid) {
                    let _ = fs::remove_dir_all(&full_path);
                }
            }
        } else if let Some(owner_pid) = parse_cookie_temp_pid(&name) {
            // Orphaned Chromium CDP cookie extraction copies (`hybrid-{browser}-cookies-{pid}*`).
            if should_clean_pid(owner_pid) {
                let _ = fs::remove_dir_all(&full_path);
            }
        } else if name.starts_with("hybrid_screenshot_undo") {
            let pid_opt = name
                .strip_prefix("hybrid_screenshot_undo_")
                .or_else(|| name.strip_prefix("hybrid_screenshot_undo-"))
                .and_then(parse_pid_prefix);
            if let Some(owner_pid) = pid_opt {
                if should_clean_pid(owner_pid) {
                    let meta = match fs::symlink_metadata(&full_path) {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    if meta.is_dir() {
                        if let Ok(children) = fs::read_dir(&full_path) {
                            for child in children.flatten() {
                                let child_path = child.path();
                                if is_symlink_or_reparse_point(&child_path) {
                                    continue;
                                }
                                if trash_file(&child_path).is_err() {
                                    let _ = fs::remove_file(&child_path);
                                }
                            }
                        }
                        let _ = fs::remove_dir(&full_path);
                    } else if trash_file(&full_path).is_err() {
                        let _ = fs::remove_file(&full_path);
                    }
                }
            }
        } else if let Some(rest) = name.strip_prefix("hybrid-undo-") {
            if let Some(owner_pid) = parse_pid_prefix(rest) {
                if should_clean_pid(owner_pid) {
                    let meta = match fs::symlink_metadata(&full_path) {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    if meta.is_dir() {
                        let _ = fs::remove_dir_all(&full_path);
                    } else if trash_file(&full_path).is_err() {
                        let _ = fs::remove_file(&full_path);
                    }
                }
            }
        } else if name.starts_with("hybrid-player-paused-frames") {
            let pid_opt = name
                .strip_prefix("hybrid-player-paused-frames-")
                .or_else(|| name.strip_prefix("hybrid-player-paused-frames_"))
                .and_then(parse_pid_prefix);
            if let Some(owner_pid) = pid_opt {
                if should_clean_pid(owner_pid) {
                    if full_path.is_dir() {
                        let _ = fs::remove_dir_all(&full_path);
                    } else {
                        let _ = fs::remove_file(&full_path);
                    }
                }
            } else if full_path.is_dir() {
                if let Ok(children) = fs::read_dir(&full_path) {
                    for child in children.flatten() {
                        let child_name = child.file_name().to_string_lossy().to_string();
                        let child_path = child.path();
                        if let Some(child_pid) =
                            child_name.strip_prefix("pid-").and_then(parse_pid_prefix)
                        {
                            if should_clean_pid(child_pid) {
                                let _ = fs::remove_file(&child_path);
                            }
                        } else if !is_shutting_down {
                            if let Ok(meta) = fs::metadata(&child_path) {
                                if let Ok(modified) = meta.modified() {
                                    if SystemTime::now()
                                        .duration_since(modified)
                                        .unwrap_or_default()
                                        > Duration::from_secs(60)
                                    {
                                        let _ = fs::remove_file(&child_path);
                                    }
                                }
                            }
                        }
                    }
                }
                let _ = fs::remove_dir(&full_path);
            } else if !is_shutting_down {
                if let Ok(meta) = fs::metadata(&full_path) {
                    if let Ok(modified) = meta.modified() {
                        if SystemTime::now()
                            .duration_since(modified)
                            .unwrap_or_default()
                            > Duration::from_secs(60)
                        {
                            let _ = fs::remove_file(&full_path);
                        }
                    }
                }
            }
        }
    }
}

/// Queries whether the OS requests reduced animations (`SPI_GETCLIENTAREAANIMATION`).
pub fn query_os_reduced_motion() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
        };
        let mut animation_enabled: i32 = 1;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                &mut animation_enabled as *mut _ as *mut std::ffi::c_void,
                0,
            )
        };
        if ok != 0 {
            animation_enabled == 0
        } else {
            false
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_acquire_preserves_already_exists_with_default_pipe() {
        // Verify default pipe delegates to session/user scoping while custom pipes remain untouched.
        assert_eq!(
            scope_single_instance_pipe_name(DEFAULT_SINGLE_INSTANCE_PIPE),
            scope_pipe_name_for_session(DEFAULT_SINGLE_INSTANCE_PIPE)
        );
        let custom = r"\\.\pipe\hybrid-player-custom-test";
        assert_eq!(scope_single_instance_pipe_name(custom), custom);

        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mutex_name = format!(
            "Local\\com.hybridplayer.test.default-pipe.{}.{nonce}",
            std::process::id()
        );
        let isolated_base_pipe = format!(
            r"\\.\pipe\hybrid-player-test-scoped-{}-{nonce}",
            std::process::id()
        );
        // Exercise `scope_pipe_name_for_session` (which calls `ProcessIdToSessionId` + `env::var`)
        // on an isolated per-test pipe so we verify `GetLastError()` from `CreateMutexW` is
        // captured BEFORE Win32 scoping calls, without colliding with any live desktop app pipe.
        let primary = match SingleInstanceServer::acquire_with_scoper(
            &mutex_name,
            &isolated_base_pipe,
            &[],
            scope_pipe_name_for_session,
        )
        .expect("primary acquire")
        {
            SingleInstanceOutcome::Primary(server) => server,
            SingleInstanceOutcome::SecondaryForwarded => {
                panic!("expected primary acquisition for unique test mutex")
            }
        };

        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rx_clone = Arc::clone(&received);
        primary.start_listener(None, move |args| {
            if let Ok(mut g) = rx_clone.lock() {
                *g = args;
            }
        });

        let payload = vec!["--focus".to_string(), "clip.mp4".to_string()];
        let secondary = SingleInstanceServer::acquire_with_scoper(
            &mutex_name,
            &isolated_base_pipe,
            &payload,
            scope_pipe_name_for_session,
        )
        .expect("secondary acquire must detect ERROR_ALREADY_EXISTS and forward");
        assert!(
            matches!(secondary, SingleInstanceOutcome::SecondaryForwarded),
            "second acquire must not treat mutex as primary when pipe scoping runs"
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if received.lock().map(|g| !g.is_empty()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*received.lock().unwrap(), payload);
        drop(primary);
    }
}
