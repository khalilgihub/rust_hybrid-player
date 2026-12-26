use std::collections::VecDeque;
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::raw::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::System::Diagnostics::Debug::{
    GetThreadContext, SymCleanup, SymFromAddrW, SymGetLineFromAddr64, SymGetModuleInfo64,
    SymInitializeW, SymSetOptions, CONTEXT, CONTEXT_FULL_AMD64, IMAGEHLP_LINE64,
    IMAGEHLP_MODULE64, SYMBOL_INFOW, SYMOPT_DEFERRED_LOADS, SYMOPT_FAIL_CRITICAL_ERRORS,
    SYMOPT_LOAD_LINES, SYMOPT_NO_PROMPTS, SYMOPT_UNDNAME,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription,
    OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

pub fn enabled() -> bool {
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(crate::config::is_perf_probe_enabled)
}

fn file() -> Option<&'static Mutex<File>> {
    static F: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    F.get_or_init(|| {
        let mut path = crate::config::perf_probe_path()?;
        if let Some(existing) = path.extension().filter(|e| !e.is_empty()) {
            let mut ext = existing.to_os_string();
            ext.push(".dx");
            path.set_extension(ext);
        } else {
            path.set_extension("dx");
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn now_wall_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
        .min(u128::from(u64::MAX)) as u64
}

pub fn mono_now_us() -> u64 {
    static ANCHOR: OnceLock<Instant> = OnceLock::new();
    let anchor = ANCHOR.get_or_init(Instant::now);
    anchor.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

pub fn elapsed_us(started: Instant) -> u64 {
    started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

pub fn log(tag: &str, detail: &str) {
    let Some(f) = file() else { return };
    let ms = now_ms();
    if let Ok(mut f) = f.lock() {
        let _ = writeln!(f, "{ms} {tag} {detail}");
    }
}

pub fn phase(tag: &str, started: Instant, threshold_us: u64) {
    if !enabled() {
        return;
    }
    let us = elapsed_us(started);
    if us >= threshold_us {
        log(tag, &format!("{us}us"));
    }
}

static LAST_PUB_MS: AtomicU64 = AtomicU64::new(0);

pub fn note_publish(ok: bool) {
    if !enabled() {
        return;
    }
    let now = now_ms();
    let prev = LAST_PUB_MS.swap(now, Ordering::Relaxed);
    if !ok {
        log("dx.published_none", "");
        return;
    }
    if prev != 0 && now > prev {
        let gap = now - prev;
        if gap >= 80 {
            log("dx.publish.gap", &format!("{gap}ms"));
        }
    }
}

#[derive(Clone, Copy)]
struct CallbackEvent {
    seq: u64,
    wall_us: u64,
    mono_us: u64,
    gap_us: u64,
    signal_us: u64,
    in_flight_us: u64,
}

struct CallbackState {
    recent: VecDeque<CallbackEvent>,
    last_wall_us: u64,
    last_mono_us: u64,
    seq: u64,
    max_gap_us: u64,
    max_signal_us: u64,
}

static CB_RING: OnceLock<Mutex<CallbackState>> = OnceLock::new();
static CB_COUNT: AtomicU64 = AtomicU64::new(0);
static RENDER_IN_FLIGHT_START_MONO_US: AtomicU64 = AtomicU64::new(0);
static RENDER_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_CB_MONO_US: AtomicU64 = AtomicU64::new(0);
static LAST_RENDER_END_MONO_US: AtomicU64 = AtomicU64::new(0);
static WATCHDOG_STOP: AtomicBool = AtomicBool::new(false);
static WATCHDOG_HANDLE: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();

fn cb_state() -> &'static Mutex<CallbackState> {
    CB_RING.get_or_init(|| {
        Mutex::new(CallbackState {
            recent: VecDeque::with_capacity(128),
            last_wall_us: 0,
            last_mono_us: 0,
            seq: 0,
            max_gap_us: 0,
            max_signal_us: 0,
        })
    })
}

pub fn note_callback(wall_us: u64, mono_us: u64, signal_us: u64) {
    if !enabled() {
        return;
    }
    LAST_CB_MONO_US.store(mono_us, Ordering::Relaxed);
    let inflight_start = RENDER_IN_FLIGHT_START_MONO_US.load(Ordering::Relaxed);
    let in_flight_us = if inflight_start != 0 {
        mono_us.saturating_sub(inflight_start)
    } else {
        0
    };
    let seq = CB_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let mut abnormal = None;
    if let Ok(mut st) = cb_state().lock() {
        let gap_us = if st.seq != 0 {
            mono_us.saturating_sub(st.last_mono_us)
        } else {
            0
        };
        st.seq = seq;
        st.last_wall_us = wall_us;
        st.last_mono_us = mono_us;
        st.max_gap_us = st.max_gap_us.max(gap_us);
        st.max_signal_us = st.max_signal_us.max(signal_us);
        let ev = CallbackEvent {
            seq,
            wall_us,
            mono_us,
            gap_us,
            signal_us,
            in_flight_us,
        };
        if st.recent.len() >= 128 {
            st.recent.pop_front();
        }
        st.recent.push_back(ev);
        if gap_us >= 60_000 || signal_us >= 3_000 {
            abnormal = Some(ev);
        }
    }
    if let Some(ev) = abnormal {
        log(
            "dx.update_cb",
            &format!(
                "seq={} wall_us={} mono_us={} gap_us={} signal_us={} in_flight_us={}",
                ev.seq, ev.wall_us, ev.mono_us, ev.gap_us, ev.signal_us, ev.in_flight_us
            ),
        );
    }
}

pub fn mark_render_start() {
    RENDER_GEN.fetch_add(1, Ordering::Relaxed);
    RENDER_IN_FLIGHT_START_MONO_US.store(mono_now_us().max(1), Ordering::Relaxed);
}

pub fn mark_render_end() {
    RENDER_IN_FLIGHT_START_MONO_US.store(0, Ordering::Relaxed);
    LAST_RENDER_END_MONO_US.store(mono_now_us().max(1), Ordering::Relaxed);
}

pub fn cb_count() -> u64 {
    CB_COUNT.load(Ordering::Relaxed)
}

pub fn last_callback_snapshot() -> (u64, u64) {
    let mut mono = 0u64;
    let mut wall = 0u64;
    if let Ok(st) = cb_state().lock() {
        mono = st.last_mono_us;
        wall = st.last_wall_us;
    }
    (mono, wall)
}

#[derive(Clone)]
pub struct RenderSample {
    pub seq: u64,
    pub wake_wall_us: u64,
    pub wake_mono_us: u64,
    pub wait_us: u64,
    pub update_wall_us: u64,
    pub update_us: u64,
    pub update_flags: u64,
    pub slot_wait_us: u64,
    pub info_wall_us: u64,
    pub info_us: u64,
    pub info_flags: u64,
    pub target_time_us: i64,
    pub render_start_wall_us: u64,
    pub render_start_mono_us: u64,
    pub render_us: u64,
    pub unlock_us: u64,
    pub total_us: u64,
    pub end_wall_us: u64,
    pub end_mono_us: u64,
    pub mpv_t0_us: i64,
    pub mpv_t1_us: i64,
    pub target_delta_start_us: i64,
    pub target_delta_end_us: i64,
    pub no_block: bool,
    pub info_rc: i32,
    pub unlock_rc: i32,
    pub render_rc: i32,
    pub cb_count_start: u64,
    pub cb_count_end: u64,
    pub last_cb_mono_us: u64,
    pub last_cb_wall_us: u64,
    pub cb_to_wake_us: u64,
    pub cb_to_start_us: u64,
}

struct RenderState {
    recent: VecDeque<RenderSample>,
    frames: u64,
    slow: u64,
    max_total_us: u64,
    max_render_us: u64,
    max_unlock_us: u64,
    max_update_us: u64,
    max_info_us: u64,
    max_slot_wait_us: u64,
    max_target_delta_start_us: i64,
    max_target_delta_end_us: i64,
}

static RENDER_RING: OnceLock<Mutex<RenderState>> = OnceLock::new();

fn render_state() -> &'static Mutex<RenderState> {
    RENDER_RING.get_or_init(|| {
        Mutex::new(RenderState {
            recent: VecDeque::with_capacity(32),
            frames: 0,
            slow: 0,
            max_total_us: 0,
            max_render_us: 0,
            max_unlock_us: 0,
            max_update_us: 0,
            max_info_us: 0,
            max_slot_wait_us: 0,
            max_target_delta_start_us: i64::MIN,
            max_target_delta_end_us: i64::MIN,
        })
    })
}

pub fn record_render(mut s: RenderSample) {
    if !enabled() {
        return;
    }
    let slow = s.total_us >= 80_000
        || s.render_us >= 80_000
        || s.unlock_us >= 8_000
        || s.update_us >= 5_000
        || s.info_us >= 5_000
        || s.slot_wait_us >= 8_000
        || s.target_delta_end_us >= 50_000
        || s.target_delta_start_us >= 120_000;
    let mut hist_frames: Vec<RenderSample> = Vec::new();
    let mut summary: Option<String> = None;
    {
        if let Ok(mut st) = render_state().lock() {
            st.frames += 1;
            s.seq = st.frames;
            if slow {
                st.slow += 1;
            }
            st.max_total_us = st.max_total_us.max(s.total_us);
            st.max_render_us = st.max_render_us.max(s.render_us);
            st.max_unlock_us = st.max_unlock_us.max(s.unlock_us);
            st.max_update_us = st.max_update_us.max(s.update_us);
            st.max_info_us = st.max_info_us.max(s.info_us);
            st.max_slot_wait_us = st.max_slot_wait_us.max(s.slot_wait_us);
            st.max_target_delta_start_us =
                st.max_target_delta_start_us.max(s.target_delta_start_us);
            st.max_target_delta_end_us = st.max_target_delta_end_us.max(s.target_delta_end_us);
            if st.recent.len() >= 32 {
                st.recent.pop_front();
            }
            st.recent.push_back(s.clone());
            if st.frames % 600 == 0 {
                summary = Some(format!(
                    "frames={} slow={} max_total_us={} max_render_us={} max_unlock_us={} max_update_us={} max_info_us={} max_slot_wait_us={} max_target_delta_start_us={} max_target_delta_end_us={}",
                    st.frames,
                    st.slow,
                    st.max_total_us,
                    st.max_render_us,
                    st.max_unlock_us,
                    st.max_update_us,
                    st.max_info_us,
                    st.max_slot_wait_us,
                    st.max_target_delta_start_us,
                    st.max_target_delta_end_us,
                ));
            }
            if slow {
                hist_frames = st.recent.iter().rev().take(8).cloned().collect();
                hist_frames.reverse();
            }
        }
    }
    if let Some(line) = summary {
        log("dx.render.summary", &line);
    }
    if !slow {
        return;
    }
    let mut hist_cbs: Vec<CallbackEvent> = Vec::new();
    {
        if let Ok(st) = cb_state().lock() {
            hist_cbs = st.recent.iter().rev().take(16).copied().collect();
            hist_cbs.reverse();
        }
    }
    let mpv_elapsed_us = s.mpv_t1_us.saturating_sub(s.mpv_t0_us);
    log(
        "dx.render.split",
        &format!(
            "seq={} total_us={} render_us={} unlock_us={} flags=0x{:x} no_block={} target_time_us={} target_delta_start_us={} target_delta_end_us={} mpv_t0_us={} mpv_t1_us={} mpv_elapsed_us={} info_rc={} unlock_rc={} render_rc={} wait_us={} update_wall_us={} update_us={} update_flags=0x{:x} info_wall_us={} info_us={} info_flags=0x{:x} slot_wait_us={} wake_wall_us={} wake_mono_us={} render_start_wall_us={} render_start_mono_us={} end_wall_us={} end_mono_us={} cb_count_start={} cb_count_end={} last_cb_mono_us={} last_cb_wall_us={} cb_to_wake_us={} cb_to_start_us={}",
            s.seq,
            s.total_us,
            s.render_us,
            s.unlock_us,
            s.info_flags,
            u8::from(s.no_block),
            s.target_time_us,
            s.target_delta_start_us,
            s.target_delta_end_us,
            s.mpv_t0_us,
            s.mpv_t1_us,
            mpv_elapsed_us,
            s.info_rc,
            s.unlock_rc,
            s.render_rc,
            s.wait_us,
            s.update_wall_us,
            s.update_us,
            s.update_flags,
            s.info_wall_us,
            s.info_us,
            s.info_flags,
            s.slot_wait_us,
            s.wake_wall_us,
            s.wake_mono_us,
            s.render_start_wall_us,
            s.render_start_mono_us,
            s.end_wall_us,
            s.end_mono_us,
            s.cb_count_start,
            s.cb_count_end,
            s.last_cb_mono_us,
            s.last_cb_wall_us,
            s.cb_to_wake_us,
            s.cb_to_start_us,
        ),
    );
    for f in &hist_frames {
        log(
            "dx.hist.frame",
            &format!(
                "seq={} wake_wall_us={} wake_mono_us={} wait_us={} update_wall_us={} update_us={} update_flags=0x{:x} slot_wait_us={} info_wall_us={} info_us={} info_flags=0x{:x} target_us={} total_us={} render_us={} unlock_us={} render_start_mono_us={} end_mono_us={} end_wall_us={} target_delta_start_us={} target_delta_end_us={} cb_start={} cb_end={} cb_to_wake_us={} cb_to_start_us={}",
                f.seq,
                f.wake_wall_us,
                f.wake_mono_us,
                f.wait_us,
                f.update_wall_us,
                f.update_us,
                f.update_flags,
                f.slot_wait_us,
                f.info_wall_us,
                f.info_us,
                f.info_flags,
                f.target_time_us,
                f.total_us,
                f.render_us,
                f.unlock_us,
                f.render_start_mono_us,
                f.end_mono_us,
                f.end_wall_us,
                f.target_delta_start_us,
                f.target_delta_end_us,
                f.cb_count_start,
                f.cb_count_end,
                f.cb_to_wake_us,
                f.cb_to_start_us,
            ),
        );
    }
    for c in &hist_cbs {
        log(
            "dx.hist.cb",
            &format!(
                "seq={} wall_us={} mono_us={} gap_us={} signal_us={} in_flight_us={}",
                c.seq, c.wall_us, c.mono_us, c.gap_us, c.signal_us, c.in_flight_us
            ),
        );
    }
}

// ---- Sync-call timing guard (used by client.rs) ----

pub struct SyncCall {
    started: Option<Instant>,
    op: &'static str,
    name: String,
}

impl SyncCall {
    pub fn start(op: &'static str, name: &str) -> Self {
        if enabled() {
            Self {
                started: Some(Instant::now()),
                op,
                name: name.to_owned(),
            }
        } else {
            Self {
                started: None,
                op,
                name: String::new(),
            }
        }
    }
}

impl Drop for SyncCall {
    fn drop(&mut self) {
        let Some(started) = self.started else {
            return;
        };
        let us = elapsed_us(started);
        if us >= 10_000 {
            let thread_name = std::thread::current()
                .name()
                .unwrap_or("<unnamed>")
                .to_owned();
            let tid = unsafe { GetCurrentThreadId() };
            log(
                "mpv.sync.slow",
                &format!(
                    "op={} name={} us={} thread={} tid={}",
                    self.op, self.name, us, thread_name, tid
                ),
            );
        }
    }
}

// ---- Stack-capture watchdog ----

struct ThreadStack {
    tid: u32,
    name: String,
    note: String,
    frames: Vec<u64>,
}

fn sym_search_path() -> Vec<u16> {
    let mut buf = vec![0u16; 4096];
    let len = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    let mut out = Vec::new();
    if len > 0 && len < buf.len() {
        let path = String::from_utf16_lossy(&buf[..len]);
        if let Some(dir) = std::path::Path::new(&path).parent() {
            out = dir.to_string_lossy().encode_utf16().collect();
        }
    }
    out.push(0);
    out
}

fn init_symbols() -> bool {
    unsafe {
        SymSetOptions(
            SYMOPT_DEFERRED_LOADS
                | SYMOPT_UNDNAME
                | SYMOPT_FAIL_CRITICAL_ERRORS
                | SYMOPT_NO_PROMPTS
                | SYMOPT_LOAD_LINES,
        );
        let path = sym_search_path();
        SymInitializeW(GetCurrentProcess(), PCWSTR(path.as_ptr()), true).is_ok()
    }
}

fn format_frame(addr: u64) -> String {
    let process = unsafe { GetCurrentProcess() };
    let mut module = String::from("?");
    let mut offset = addr;
    let mut mi = IMAGEHLP_MODULE64 {
        SizeOfStruct: std::mem::size_of::<IMAGEHLP_MODULE64>() as u32,
        ..Default::default()
    };
    unsafe {
        if SymGetModuleInfo64(process, addr, &mut mi).is_ok() {
            let raw: Vec<u8> = mi
                .ModuleName
                .iter()
                .take_while(|&&b| b != 0)
                .map(|&b| b as u8)
                .collect();
            if !raw.is_empty() {
                module = String::from_utf8_lossy(&raw).into_owned();
            }
            offset = addr.wrapping_sub(mi.BaseOfImage);
        }
    }
    let mut sym = String::new();
    unsafe {
        const MAX_SYM_NAME: usize = 256;
        let size = std::mem::size_of::<SYMBOL_INFOW>();
        let mut buf = vec![0u8; size + MAX_SYM_NAME * 2];
        let info = buf.as_mut_ptr() as *mut SYMBOL_INFOW;
        (*info).SizeOfStruct = size as u32;
        (*info).MaxNameLen = MAX_SYM_NAME as u32;
        let mut disp = 0u64;
        if SymFromAddrW(process, addr, Some(&mut disp), info).is_ok() {
            let len = (*info).NameLen as usize;
            if len > 0 && len <= MAX_SYM_NAME {
                let name_ptr = std::ptr::addr_of!((*info).Name) as *const u16;
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(name_ptr, len));
                sym = if disp != 0 {
                    format!("{name}+{disp:#x}")
                } else {
                    name
                };
            }
        }
    }
    let mut line = String::new();
    unsafe {
        let mut l = IMAGEHLP_LINE64 {
            SizeOfStruct: std::mem::size_of::<IMAGEHLP_LINE64>() as u32,
            ..Default::default()
        };
        let mut disp = 0u32;
        if SymGetLineFromAddr64(process, addr, &mut disp, &mut l).is_ok()
            && !l.FileName.is_null()
        {
            let file = CStr::from_ptr(l.FileName.0 as *const i8).to_string_lossy();
            if let Some(name) = std::path::Path::new(file.as_ref()).file_name() {
                line = format!("{}:{}", name.to_string_lossy(), l.LineNumber);
            }
        }
    }
    if sym.is_empty() {
        format!("{module}+0x{offset:x} at=0x{addr:x} {line}")
    } else {
        format!("{module}+0x{offset:x} {sym} {line}")
    }
}

fn thread_ids() -> Vec<u32> {
    let mut tids = Vec::new();
    let pid = unsafe { GetCurrentProcessId() };
    let self_tid = unsafe { GetCurrentThreadId() };
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let mut te = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            if Thread32First(snap, &mut te).is_ok() {
                loop {
                    if te.th32OwnerProcessID == pid && te.th32ThreadID != self_tid {
                        tids.push(te.th32ThreadID);
                    }
                    te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
                    if Thread32Next(snap, &mut te).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    tids
}

struct CapturedThread {
    tid: u32,
    name: String,
    note: String,
    handle: HANDLE,
    open_ok: bool,
    have_ctx: bool,
    ctx: CONTEXT,
}

fn capture_thread_stacks() -> Vec<ThreadStack> {
    let tids = thread_ids();
    let mut captured: Vec<CapturedThread> = Vec::with_capacity(tids.len());
    for tid in tids {
        let mut name = String::new();
        let mut note_static: &'static str = "";
        let mut handle = HANDLE::default();
        let mut open_ok = false;
        let mut have_ctx = false;
        let mut ctx = CONTEXT::default();
        unsafe {
            match OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_LIMITED_INFORMATION,
                false,
                tid,
            ) {
                Ok(h) => {
                    handle = h;
                    open_ok = true;
                    if let Ok(p) = GetThreadDescription(h) {
                        if !p.is_null() {
                            if let Ok(s) = p.to_string() {
                                name = s;
                            }
                            let _ = LocalFree(Some(HLOCAL(p.0 as *mut c_void)));
                        }
                    }
                    // Never allocate or acquire locks while the target thread is suspended.
                    if SuspendThread(h) == u32::MAX {
                        note_static = "suspend_failed";
                    } else {
                        ctx.ContextFlags = CONTEXT_FULL_AMD64;
                        if GetThreadContext(h, &mut ctx).is_ok() {
                            have_ctx = true;
                        } else {
                            note_static = "context_failed";
                        }
                        let _ = ResumeThread(h);
                    }
                }
                Err(_) => {
                    note_static = "open_failed";
                }
            }
        }
        captured.push(CapturedThread {
            tid,
            name,
            note: note_static.to_owned(),
            handle,
            open_ok,
            have_ctx,
            ctx,
        });
    }
    let mut out = Vec::with_capacity(captured.len());
    for c in captured {
        let mut stack = ThreadStack {
            tid: c.tid,
            name: c.name,
            note: c.note,
            frames: Vec::new(),
        };
        unsafe {
            // Only record the safely-copied Rip from the suspended context; never walk a
            // resumed thread's live mutating stack with StackWalk64.
            if c.open_ok && c.have_ctx && c.ctx.Rip != 0 {
                stack.frames.push(c.ctx.Rip);
            }
            if c.open_ok {
                let _ = CloseHandle(c.handle);
            }
        }
        out.push(stack);
    }
    out
}

fn write_stacks(reason: &str, detail: &str, stacks: &[ThreadStack]) {
    log(
        "dx.stacks",
        &format!("reason={reason} {detail} threads={}", stacks.len()),
    );
    for th in stacks {
        log(
            "dx.stack",
            &format!(
                "tid={} name={} frames={} note={}",
                th.tid,
                if th.name.is_empty() { "-" } else { &th.name },
                th.frames.len(),
                th.note
            ),
        );
        for (idx, &addr) in th.frames.iter().enumerate() {
            log(
                "dx.stack.frame",
                &format!("tid={} idx={} {}", th.tid, idx, format_frame(addr)),
            );
        }
    }
}

fn log_ring_snapshot() {
    let mut hist_frames: Vec<RenderSample> = Vec::new();
    if let Ok(st) = render_state().lock() {
        hist_frames = st.recent.iter().rev().take(3).cloned().collect();
        hist_frames.reverse();
    }
    for f in &hist_frames {
        log(
            "dx.stacks.frame",
            &format!(
                "seq={} wait_us={} update_us={} update_flags=0x{:x} slot_wait_us={} info_us={} info_flags=0x{:x} target_us={} total_us={} render_us={} unlock_us={} render_start_mono_us={} end_mono_us={} target_delta_start_us={} target_delta_end_us={} cb_start={} cb_end={}",
                f.seq, f.wait_us, f.update_us, f.update_flags, f.slot_wait_us, f.info_us,
                f.info_flags, f.target_time_us, f.total_us, f.render_us, f.unlock_us,
                f.render_start_mono_us, f.end_mono_us, f.target_delta_start_us,
                f.target_delta_end_us, f.cb_count_start, f.cb_count_end,
            ),
        );
    }
    let mut cbs: Vec<CallbackEvent> = Vec::new();
    if let Ok(st) = cb_state().lock() {
        cbs = st.recent.iter().rev().take(4).copied().collect();
        cbs.reverse();
    }
    for c in &cbs {
        log(
            "dx.stacks.cb",
            &format!(
                "seq={} wall_us={} mono_us={} gap_us={} signal_us={} in_flight_us={}",
                c.seq, c.wall_us, c.mono_us, c.gap_us, c.signal_us, c.in_flight_us
            ),
        );
    }
}

fn watchdog_main() {
    if !init_symbols() {
        log("dx.stacks.init", "sym_init_failed");
    }
    let selftest = std::env::var_os("HYBRID_PERF_PROBE_STACKS_TEST").is_some();
    let mut selftest_done = false;
    let start_mono = mono_now_us();
    let mut last_dump_mono = 0u64;
    let mut dumps = 0u32;
    let warmup_s: f64 = std::env::var("HYBRID_PERF_PROBE_WARMUP_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10.0);
    let warmup_us: u64 = (warmup_s.clamp(0.0, 600.0) * 1_000_000.0) as u64;
    const MIN_SPACING_US: u64 = 250_000;
    const MAX_DUMPS: u32 = 12;
    while !WATCHDOG_STOP.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(5));
        let now = mono_now_us();
        let uptime = now.saturating_sub(start_mono);
        if uptime < warmup_us {
            continue;
        }
        if selftest && !selftest_done {
            selftest_done = true;
            dumps += 1;
            last_dump_mono = now;
            let stacks = capture_thread_stacks();
            write_stacks("selftest", &format!("uptime_us={uptime}"), &stacks);
            log_ring_snapshot();
            continue;
        }
        if dumps >= MAX_DUMPS {
            break;
        }
        if now.saturating_sub(last_dump_mono) < MIN_SPACING_US {
            continue;
        }
        let inflight_start = RENDER_IN_FLIGHT_START_MONO_US.load(Ordering::Relaxed);
        let last_cb = LAST_CB_MONO_US.load(Ordering::Relaxed);
        let last_render_end = LAST_RENDER_END_MONO_US.load(Ordering::Relaxed);
        let mut trigger: Option<(&'static str, String)> = None;
        if inflight_start != 0 {
            let inflight = now.saturating_sub(inflight_start);
            if inflight >= 100_000 {
                let gen = RENDER_GEN.load(Ordering::Relaxed);
                let cb_gap = if last_cb != 0 {
                    now.saturating_sub(last_cb)
                } else {
                    0
                };
                trigger = Some((
                    "render_inflight",
                    format!(
                        "inflight_us={inflight} gen={gen} cb_gap_us={cb_gap} last_cb_mono_us={last_cb}"
                    ),
                ));
            }
        }
        if trigger.is_none() && last_cb != 0 && last_render_end != 0 {
            let since_render = now.saturating_sub(last_render_end);
            let cb_gap = now.saturating_sub(last_cb);
            if since_render <= 2_000_000 && cb_gap >= 120_000 {
                trigger = Some((
                    "cb_gap",
                    format!(
                        "cb_gap_us={cb_gap} since_render_end_us={since_render} last_cb_mono_us={last_cb} last_render_end_mono_us={last_render_end}"
                    ),
                ));
            }
        }
        if let Some((reason, detail)) = trigger {
            dumps += 1;
            last_dump_mono = now;
            let stacks = capture_thread_stacks();
            write_stacks(reason, &detail, &stacks);
            log_ring_snapshot();
        }
    }
    unsafe {
        let _ = SymCleanup(GetCurrentProcess());
    }
}

pub fn start_watchdog() {
    if !enabled() {
        return;
    }
    let slot = WATCHDOG_HANDLE.get_or_init(|| Mutex::new(None));
    let mut guard = match slot.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    if guard.is_some() {
        return;
    }
    WATCHDOG_STOP.store(false, Ordering::Release);
    if let Ok(h) = std::thread::Builder::new()
        .name("perf-stacks".to_owned())
        .spawn(watchdog_main)
    {
        *guard = Some(h);
    }
}

pub fn stop_watchdog() {
    WATCHDOG_STOP.store(true, Ordering::Release);
    if let Some(slot) = WATCHDOG_HANDLE.get() {
        let mut guard = match slot.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if let Some(h) = guard.take() {
            let _ = h.join();
        }
    }
}
