//! Event-driven `libmpv` client wrapper using `mpv_set_wakeup_callback` (zero polling).

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::raw::c_void;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rand::RngExt;
use serde_json::Value;
use tokio::sync::{broadcast, oneshot};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows_sys::Win32::Foundation::{CloseHandle as SysCloseHandle, HANDLE as SysHandle};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[inline]
fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct MpvProcessJob {
    handle: SysHandle,
}

unsafe impl Send for MpvProcessJob {}
unsafe impl Sync for MpvProcessJob {}

impl MpvProcessJob {
    fn new() -> Option<Self> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                SysCloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    unsafe fn assign_process(&self, process_handle: SysHandle) -> bool {
        if self.handle.is_null() || process_handle.is_null() {
            return false;
        }
        AssignProcessToJobObject(self.handle, process_handle) != 0
    }

    fn terminate_tree(&self) {
        if !self.handle.is_null() {
            unsafe {
                TerminateJobObject(self.handle, 1);
            }
        }
    }
}

impl Drop for MpvProcessJob {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                SysCloseHandle(self.handle);
            }
        }
    }
}

/// Owns a spawned `mpv.exe` child plus its job object until the client takes ownership.
/// If any setup step fails (pipe clone, event-thread spawn, etc.), Drop kills and waits
/// the child so a failed startup never leaves an orphaned mpv process behind.
struct SubprocessSpawnGuard {
    child: Option<Child>,
    job: Option<MpvProcessJob>,
}

impl SubprocessSpawnGuard {
    fn kill_and_wait(&mut self) {
        if let Some(ref job) = self.job {
            job.terminate_tree();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for SubprocessSpawnGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

struct PendingReplyGuard<'a, T> {
    map: &'a Mutex<HashMap<u64, T>>,
    id: u64,
    active: bool,
}

impl<'a, T> PendingReplyGuard<'a, T> {
    fn new(map: &'a Mutex<HashMap<u64, T>>, id: u64) -> Self {
        Self {
            map,
            id,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl<T> Drop for PendingReplyGuard<'_, T> {
    fn drop(&mut self) {
        if self.active {
            lock_unpoisoned(self.map).remove(&self.id);
        }
    }
}

use crate::config::{
    build_ytdl_raw_options, MpvStartupConfig, ScreenshotFormat, ScreenshotMode, OBSERVED_PROPERTIES,
};
use crate::error::{MpvError, Result};
use crate::ffi::{
    mpv_event_client_message, mpv_event_command, mpv_event_end_file, mpv_event_log_message,
    mpv_event_property, mpv_event_start_file, mpv_handle, mpv_node, mpv_node_to_json, to_cstring,
    MpvApi, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR, MPV_END_FILE_REASON_QUIT,
    MPV_END_FILE_REASON_REDIRECT, MPV_END_FILE_REASON_STOP, MPV_EVENT_CLIENT_MESSAGE,
    MPV_EVENT_COMMAND_REPLY, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
    MPV_EVENT_GET_PROPERTY_REPLY, MPV_EVENT_LOG_MESSAGE, MPV_EVENT_NONE,
    MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SEEK,
    MPV_EVENT_SET_PROPERTY_REPLY, MPV_EVENT_SHUTDOWN, MPV_EVENT_START_FILE,
    MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_FLAG, MPV_FORMAT_NODE, MPV_FORMAT_STRING,
};
use crate::input_conf::TempInputConf;

mod commands;
mod events;
mod properties;
mod screenshots;

#[cfg(test)]
mod workstream_d_tests;

pub use events::{parse_subprocess_ipc_line, EndFileReason, MpvEvent, ParsedIpcLine};
pub use screenshots::{BurstFileEntry, BurstFinalizeResult, BurstFrameInfo};

use screenshots::BurstSession;
#[cfg(test)]
use screenshots::{format_screenshot_filename, ScreenshotTimestamp};

struct WakeupSignal {
    event: isize,
    stopping: AtomicBool,
}

impl WakeupSignal {
    fn new() -> Result<Arc<Self>> {
        let handle =
            unsafe { CreateEventW(None, false, false, None) }.map_err(|e| MpvError::Api {
                code: -1,
                message: format!("CreateEventW failed: {e}"),
            })?;
        Ok(Arc::new(Self {
            event: handle.0 as isize,
            stopping: AtomicBool::new(false),
        }))
    }

    #[inline]
    fn handle(&self) -> HANDLE {
        HANDLE(self.event as *mut c_void)
    }

    #[inline]
    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.handle());
        }
    }
}

impl Drop for WakeupSignal {
    fn drop(&mut self) {
        if self.event != 0 {
            unsafe {
                let _ = CloseHandle(self.handle());
            }
            self.event = 0;
        }
    }
}

unsafe extern "C" fn on_mpv_wakeup(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let sig = &*(ctx as *const WakeupSignal);
    sig.signal();
}

struct HandlePtr(*mut mpv_handle);
unsafe impl Send for HandlePtr {}
unsafe impl Sync for HandlePtr {}

struct MpvClientInner {
    api: Arc<MpvApi>,
    handle: *mut mpv_handle,
    signal: Arc<WakeupSignal>,
    _signal_raw: *const WakeupSignal,
    events_tx: broadcast::Sender<MpvEvent>,
    pending_replies: Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    next_userdata: AtomicU64,
    destroyed: AtomicBool,
}

unsafe impl Send for MpvClientInner {}
unsafe impl Sync for MpvClientInner {}

struct SubprocessIpcInner {
    child: Mutex<Option<Child>>,
    job: Mutex<Option<MpvProcessJob>>,
    pipe_writer: Mutex<Option<fs::File>>,
    events_tx: broadcast::Sender<MpvEvent>,
    pending_sync: Mutex<HashMap<u64, std::sync::mpsc::Sender<Result<Value>>>>,
    pending_async: Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    next_request_id: AtomicU64,
    stopping: AtomicBool,
}

enum MpvClientBackend {
    LibMpv(Arc<MpvClientInner>),
    Subprocess(Arc<SubprocessIpcInner>),
}

/// In-process `libmpv` client (or `--wid` subprocess IPC fallback) driven by wakeup/IPC events.
pub struct MpvClient {
    backend: MpvClientBackend,
    event_thread: Mutex<Option<JoinHandle<()>>>,
    load_mutex: tokio::sync::Mutex<()>,
    current_file: Mutex<Option<String>>,
    screenshot_dir: Mutex<PathBuf>,
    default_screenshot_dir: PathBuf,
    screenshot_format: Mutex<ScreenshotFormat>,
    auto_organize_screenshots: AtomicBool,
    burst_sessions: Mutex<HashMap<String, BurstSession>>,
    _input_conf: Option<TempInputConf>,
    user_agent: String,
}

struct RawMpvHandleGuard {
    api: Arc<MpvApi>,
    handle: *mut mpv_handle,
}

impl RawMpvHandleGuard {
    fn new(api: Arc<MpvApi>, handle: *mut mpv_handle) -> Self {
        Self { api, handle }
    }

    fn as_ptr(&self) -> *mut mpv_handle {
        self.handle
    }

    fn into_raw(mut self) -> *mut mpv_handle {
        let raw = self.handle;
        self.handle = std::ptr::null_mut();
        raw
    }
}

impl Drop for RawMpvHandleGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.destroy)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl MpvClient {
    /// Creates and initializes a `libmpv` instance with the exact startup options
    /// from `mpv-process.js:216-298` (or a headless configuration).
    pub fn new(api: Arc<MpvApi>, config: &MpvStartupConfig) -> Result<Arc<Self>> {
        let input_conf = TempInputConf::create()?;
        let raw_handle = unsafe { (api.create)() };
        if raw_handle.is_null() {
            return Err(MpvError::CreateFailed);
        }
        let handle_guard = RawMpvHandleGuard::new(api.clone(), raw_handle);

        if let Err(err) = fs::create_dir_all(&config.screenshot_dir) {
            // Non-fatal: mpv can still run, screenshots will attempt creation later
            eprintln!(
                "[mpv-engine] failed to create screenshot dir {}: {err}",
                config.screenshot_dir.display()
            );
        }

        for (name, val) in config.build_option_pairs_with_input_conf(Some(input_conf.path())) {
            let c_name = to_cstring(&name)?;
            let c_val = to_cstring(&val)?;
            let code = unsafe {
                (api.set_option_string)(handle_guard.as_ptr(), c_name.as_ptr(), c_val.as_ptr())
            };
            if code < 0 {
                let msg = api.error_message(code);
                return Err(MpvError::Api {
                    code,
                    message: format!("set_option_string({name}={val}): {msg}"),
                });
            }
        }

        let init_code = unsafe { (api.initialize)(handle_guard.as_ptr()) };
        if init_code < 0 {
            let msg = api.error_message(init_code);
            return Err(MpvError::Api {
                code: init_code,
                message: format!("mpv_initialize failed: {msg}"),
            });
        }

        Self::from_initialized_handle(api, handle_guard, config, true, Some(input_conf))
    }

    /// Creates a headless secondary `libmpv` instance (used by `SeekThumbnailer`).
    pub fn new_headless(api: Arc<MpvApi>, screenshot_dir: &Path) -> Result<Arc<Self>> {
        let raw_handle = unsafe { (api.create)() };
        if raw_handle.is_null() {
            return Err(MpvError::CreateFailed);
        }
        let handle_guard = RawMpvHandleGuard::new(api.clone(), raw_handle);

        let _ = fs::create_dir_all(screenshot_dir);

        let opts = [
            ("config", "no"),
            ("force-window", "no"),
            ("mute", "yes"),
            ("pause", "yes"),
            ("audio", "no"),
            ("ao", "null"),
            ("vo", "null"),
            ("hwdec", "no"),
            ("cache", "no"),
            ("demuxer-max-bytes", "8MiB"),
            ("demuxer-max-back-bytes", "4MiB"),
            ("demuxer-readahead-secs", "1"),
            ("sid", "no"),
            ("sub-auto", "no"),
            ("demuxer-mkv-subtitle-preroll", "no"),
            ("osc", "no"),
            ("osd-bar", "no"),
            ("osd-level", "0"),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("msg-level", "all=warn"),
            ("input-default-bindings", "no"),
            ("screenshot-format", "jpg"),
            ("screenshot-jpeg-quality", "85"),
            ("screenshot-directory", &screenshot_dir.to_string_lossy()),
        ];

        for (name, val) in opts {
            let c_name = to_cstring(name)?;
            let c_val = to_cstring(val)?;
            let code = unsafe {
                (api.set_option_string)(handle_guard.as_ptr(), c_name.as_ptr(), c_val.as_ptr())
            };
            if code < 0 {
                let msg = api.error_message(code);
                return Err(MpvError::Api {
                    code,
                    message: format!("headless set_option_string({name}={val}): {msg}"),
                });
            }
        }

        let init_code = unsafe { (api.initialize)(handle_guard.as_ptr()) };
        if init_code < 0 {
            let msg = api.error_message(init_code);
            return Err(MpvError::Api {
                code: init_code,
                message: format!("headless mpv_initialize failed: {msg}"),
            });
        }

        let cfg = MpvStartupConfig {
            screenshot_dir: screenshot_dir.to_path_buf(),
            screenshot_format: ScreenshotFormat::Jpg,
            ..Default::default()
        };
        Self::from_initialized_handle(api, handle_guard, &cfg, false, None)
    }

    fn from_initialized_handle(
        api: Arc<MpvApi>,
        handle_guard: RawMpvHandleGuard,
        config: &MpvStartupConfig,
        observe_defaults: bool,
        input_conf: Option<TempInputConf>,
    ) -> Result<Arc<Self>> {
        let signal = WakeupSignal::new()?;
        let handle = handle_guard.into_raw();
        let signal_raw = Arc::into_raw(signal.clone());
        let (events_tx, _) = broadcast::channel(512);

        let inner = Arc::new(MpvClientInner {
            api: api.clone(),
            handle,
            signal: signal.clone(),
            _signal_raw: signal_raw,
            events_tx,
            pending_replies: Mutex::new(HashMap::new()),
            next_userdata: AtomicU64::new(1),
            destroyed: AtomicBool::new(false),
        });

        unsafe {
            (api.set_wakeup_callback)(handle, Some(on_mpv_wakeup), signal_raw as *mut c_void);
        }

        let thread_inner = inner.clone();
        let handle_wrap = HandlePtr(handle);
        let event_thread = thread::Builder::new()
            .name("mpv-event-loop".to_owned())
            .spawn(move || {
                Self::run_event_loop(thread_inner, handle_wrap);
            })
            .map_err(|e| {
                // The handle, wakeup callback and raw Arc were already installed
                // before the spawn attempt. Unwind all of them on failure.
                unsafe {
                    (api.set_wakeup_callback)(handle, None, std::ptr::null_mut());
                    (api.destroy)(handle);
                    drop(Arc::from_raw(signal_raw));
                }
                MpvError::Api {
                    code: -1,
                    message: format!("failed to spawn mpv event thread: {e}"),
                }
            })?;

        let client = Arc::new(Self {
            backend: MpvClientBackend::LibMpv(inner),
            event_thread: Mutex::new(Some(event_thread)),
            load_mutex: tokio::sync::Mutex::new(()),
            current_file: Mutex::new(None),
            screenshot_dir: Mutex::new(config.screenshot_dir.clone()),
            default_screenshot_dir: config.screenshot_dir.clone(),
            screenshot_format: Mutex::new(config.screenshot_format),
            auto_organize_screenshots: AtomicBool::new(config.auto_organize_screenshots),
            burst_sessions: Mutex::new(HashMap::new()),
            _input_conf: input_conf,
            user_agent: config.user_agent.clone(),
        });

        if observe_defaults {
            if let MpvClientBackend::LibMpv(ref lib) = client.backend {
                let warn = to_cstring("warn")?;
                unsafe {
                    let _ = (lib.api.request_log_messages)(handle, warn.as_ptr());
                }
            }
            for prop in OBSERVED_PROPERTIES {
                client.observe_property(prop)?;
            }
            // Extra telemetry property for Stats for Nerds (`player.js:2092`).
            // (`hwdec-current` is already in `OBSERVED_PROPERTIES`.)
            client.observe_property("video-codec")?;
        }

        // Trigger initial drain in case startup queued events before callback registration.
        signal.signal();

        Ok(client)
    }

    /// Spawns external `mpv.exe --wid=<hwnd>` and attaches via `--input-ipc-server` named pipe
    /// when `libmpv-2.dll` / `DxBridge` is unavailable (`mpv-process.js:414-510`).
    pub fn new_subprocess(
        mpv_exe: &Path,
        wid_hwnd: Option<isize>,
        config: &MpvStartupConfig,
    ) -> Result<Arc<Self>> {
        if let Err(err) = fs::create_dir_all(&config.screenshot_dir) {
            eprintln!(
                "[mpv-engine] failed to create screenshot dir {}: {err}",
                config.screenshot_dir.display()
            );
        }

        let input_conf = TempInputConf::create()?;
        let nonce: u32 = rand::rng().random();
        let pipe_name = format!(r"\\.\pipe\hybrid-mpv-{}-{nonce:08x}", std::process::id());
        let args = config.build_subprocess_args_with_input_conf(
            &pipe_name,
            wid_hwnd,
            Some(input_conf.path()),
        );

        let mut cmd = Command::new(mpv_exe);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);

        let child = cmd.spawn().map_err(|e| {
            MpvError::LibraryLoad(format!("failed to spawn {}: {e}", mpv_exe.display()))
        })?;
        let job = MpvProcessJob::new();
        if let Some(ref j) = job {
            let assigned = unsafe { j.assign_process(child.as_raw_handle() as SysHandle) };
            if !assigned {
                eprintln!(
                    "[mpv-engine] warning: failed to assign mpv.exe (pid {}) to job object",
                    child.id()
                );
            }
        }
        let mut spawn_guard = SubprocessSpawnGuard {
            child: Some(child),
            job,
        };

        let deadline = Instant::now() + Duration::from_secs(5);
        let pipe_file = loop {
            match OpenOptions::new().read(true).write(true).open(&pipe_name) {
                Ok(f) => break f,
                Err(err) => {
                    let child = spawn_guard
                        .child
                        .as_mut()
                        .expect("spawn guard holds child until success");
                    if let Ok(Some(status)) = child.try_wait() {
                        spawn_guard.kill_and_wait();
                        return Err(MpvError::LibraryLoad(format!(
                            "mpv.exe exited early ({status}) before creating IPC pipe"
                        )));
                    }
                    if Instant::now() >= deadline {
                        spawn_guard.kill_and_wait();
                        return Err(MpvError::Timeout(format!(
                            "timed out waiting for mpv IPC pipe {pipe_name}: {err}"
                        )));
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
        };

        let mut pipe_reader = match pipe_file.try_clone() {
            Ok(reader) => reader,
            Err(err) => {
                spawn_guard.kill_and_wait();
                return Err(err.into());
            }
        };
        let (events_tx, _) = broadcast::channel(512);
        let sub_inner = Arc::new(SubprocessIpcInner {
            child: Mutex::new(Some(
                spawn_guard
                    .child
                    .take()
                    .expect("spawn guard holds child until success"),
            )),
            job: Mutex::new(spawn_guard.job.take()),
            pipe_writer: Mutex::new(Some(pipe_file)),
            events_tx,
            pending_sync: Mutex::new(HashMap::new()),
            pending_async: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(1),
            stopping: AtomicBool::new(false),
        });

        let thread_sub = Arc::clone(&sub_inner);
        let event_thread = match thread::Builder::new()
            .name("mpv-ipc-event-loop".to_owned())
            .spawn(move || {
                Self::run_subprocess_ipc_loop(thread_sub, &mut pipe_reader);
            }) {
            Ok(handle) => handle,
            Err(e) => {
                // Restore ownership of the child/job on the guard so they are killed; the
                // already-built Arc will be dropped once this error path returns.
                let child = lock_unpoisoned(&sub_inner.child).take();
                let job = lock_unpoisoned(&sub_inner.job).take();
                spawn_guard.child = child;
                spawn_guard.job = job;
                spawn_guard.kill_and_wait();
                return Err(MpvError::Api {
                    code: -1,
                    message: format!("failed to spawn mpv IPC event thread: {e}"),
                });
            }
        };

        let client = Arc::new(Self {
            backend: MpvClientBackend::Subprocess(sub_inner),
            event_thread: Mutex::new(Some(event_thread)),
            load_mutex: tokio::sync::Mutex::new(()),
            current_file: Mutex::new(None),
            screenshot_dir: Mutex::new(config.screenshot_dir.clone()),
            default_screenshot_dir: config.screenshot_dir.clone(),
            screenshot_format: Mutex::new(config.screenshot_format),
            auto_organize_screenshots: AtomicBool::new(config.auto_organize_screenshots),
            burst_sessions: Mutex::new(HashMap::new()),
            _input_conf: Some(input_conf),
            user_agent: config.user_agent.clone(),
        });

        let _ = client.command(&["request_log_messages", "warn"]);
        for prop in OBSERVED_PROPERTIES {
            let _ = client.observe_property(prop);
        }
        let _ = client.observe_property("video-codec");

        Ok(client)
    }

    pub fn is_subprocess(&self) -> bool {
        matches!(self.backend, MpvClientBackend::Subprocess(_))
    }

    pub fn try_api(&self) -> Option<&Arc<MpvApi>> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => Some(&inner.api),
            MpvClientBackend::Subprocess(_) => None,
        }
    }

    pub fn api(&self) -> &Arc<MpvApi> {
        self.try_api()
            .expect("MpvClient::api() is only valid in libmpv mode")
    }

    /// Raw `mpv_handle*` for creating `mpv_render_context`.
    /// Must only be used while `Arc<MpvClient>` is kept alive.
    pub fn raw_handle(&self) -> *mut mpv_handle {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => inner.handle,
            MpvClientBackend::Subprocess(_) => std::ptr::null_mut(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MpvEvent> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => inner.events_tx.subscribe(),
            MpvClientBackend::Subprocess(sub) => sub.events_tx.subscribe(),
        }
    }

    pub fn current_file(&self) -> Option<String> {
        lock_unpoisoned(&self.current_file).clone()
    }

    pub fn shutdown(&self) {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                if inner.destroyed.swap(true, Ordering::AcqRel) {
                    return;
                }
                inner.signal.stopping.store(true, Ordering::Release);
                unsafe {
                    (inner.api.set_wakeup_callback)(inner.handle, None, std::ptr::null_mut());
                    (inner.api.wakeup)(inner.handle);
                }
                inner.signal.signal();

                let jh = lock_unpoisoned(&self.event_thread).take();
                if let Some(jh) = jh {
                    let _ = jh.join();
                }

                lock_unpoisoned(&inner.pending_replies).clear();
            }
            MpvClientBackend::Subprocess(sub) => {
                if sub.stopping.swap(true, Ordering::AcqRel) {
                    return;
                }
                let _ = self.send_subprocess_ipc(sub, serde_json::json!(["quit"]), u64::MAX);
                drop(lock_unpoisoned(&sub.pipe_writer).take());
                let jh = lock_unpoisoned(&self.event_thread).take();
                if let Some(jh) = jh {
                    let _ = jh.join();
                }
                let job = lock_unpoisoned(&sub.job).take();
                if let Some(job) = job {
                    job.terminate_tree();
                }
                let child = lock_unpoisoned(&sub.child).take();
                if let Some(mut child) = child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                lock_unpoisoned(&sub.pending_sync).clear();
                lock_unpoisoned(&sub.pending_async).clear();
            }
        }
    }
}

impl Drop for MpvClient {
    fn drop(&mut self) {
        self.shutdown();
        if let MpvClientBackend::LibMpv(ref inner) = self.backend {
            if !inner.handle.is_null() {
                unsafe {
                    if let Some(term) = inner.api.terminate_destroy {
                        term(inner.handle);
                    } else {
                        (inner.api.destroy)(inner.handle);
                    }
                }
            }
            if !inner._signal_raw.is_null() {
                unsafe {
                    drop(Arc::from_raw(inner._signal_raw));
                }
            }
        }
    }
}
