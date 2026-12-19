//! `WGL_NV_DX_interop2` hidden WGL 3.3 Core context + exact LUID-matched D3D11/DX12
//! triple-buffered zero-copy frame bridge.
//!
//! Synchronizes D3D11 -> DX12 (`wgpu`) via a shared `ID3D11Fence` / `ID3D12Fence`
//! NT handle (`ID3D11DeviceContext4::Signal` -> `ID3D12CommandQueue::Wait`), never
//! `IDXGIKeyedMutex`.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_ALL, HANDLE, HMODULE, HWND, LPARAM, LRESULT, LUID, WPARAM,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4,
    ID3D11Fence, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FENCE_FLAG_SHARED, D3D11_RESOURCE_MISC_SHARED,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIResource1,
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};
use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC, HDC};
use windows::Win32::Graphics::OpenGL::{
    wglCreateContext, wglDeleteContext, wglGetCurrentContext, wglGetProcAddress, wglMakeCurrent,
    ChoosePixelFormat, SetPixelFormat, HGLRC, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_MAIN_PLANE,
    PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryA};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW,
    WS_POPUP,
};

use crate::client::MpvClient;
use crate::error::{MpvError, Result};
use crate::ffi::{
    mpv_opengl_fbo, mpv_opengl_init_params, mpv_render_context, mpv_render_frame_info,
    mpv_render_param, MPV_RENDER_API_TYPE_OPENGL, MPV_RENDER_PARAM_ADVANCED_CONTROL,
    MPV_RENDER_PARAM_API_TYPE, MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
    MPV_RENDER_PARAM_FLIP_Y, MPV_RENDER_PARAM_INVALID, MPV_RENDER_PARAM_NEXT_FRAME_INFO,
    MPV_RENDER_PARAM_OPENGL_FBO, MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
    MPV_RENDER_UPDATE_FRAME,
};

pub const NUM_BUFFERS: usize = 3;
const MAX_RECOVERY_ATTEMPTS: u32 = 10;

// ── OpenGL / WGL constants ──────────────────────────────────
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA8: c_int = 0x8058;
const GL_RGB10_A2: c_int = 0x8059;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_CLAMP_TO_EDGE: c_int = 0x812F;
const GL_LINEAR: c_int = 0x2601;
const GL_VENDOR: u32 = 0x1F00;
const GL_RENDERER: u32 = 0x1F01;

const WGL_CONTEXT_MAJOR_VERSION_ARB: c_int = 0x2091;
const WGL_CONTEXT_MINOR_VERSION_ARB: c_int = 0x2092;
const WGL_CONTEXT_PROFILE_MASK_ARB: c_int = 0x9126;
const WGL_CONTEXT_CORE_PROFILE_BIT_ARB: c_int = 0x00000001;
const WGL_ACCESS_READ_WRITE_NV: u32 = 0x00000001;

// TEMP playback-stall probes (remove after diagnosis). Enabled when HYBRID_PERF_PROBE
// names an app perf log path; this writes to `<path>.dx`.
pub(crate) mod perf {
    use std::collections::VecDeque;
    use std::ffi::CStr;
    use std::fs::{File, OpenOptions};
    use std::os::raw::c_void;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::System::Diagnostics::Debug::{
        AddrModeFlat, GetThreadContext, StackWalk64, SymCleanup, SymFromAddrW,
        SymFunctionTableAccess64, SymGetLineFromAddr64, SymGetModuleBase64, SymGetModuleInfo64,
        SymInitializeW, SymSetOptions, CONTEXT, CONTEXT_FULL_AMD64, IMAGEHLP_LINE64,
        IMAGEHLP_MODULE64, STACKFRAME64, SYMBOL_INFOW, SYMOPT_DEFERRED_LOADS,
        SYMOPT_FAIL_CRITICAL_ERRORS, SYMOPT_LOAD_LINES, SYMOPT_NO_PROMPTS, SYMOPT_UNDNAME,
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

    const IMAGE_FILE_MACHINE_AMD64: u32 = 0x8664;

    pub fn enabled() -> bool {
        static EN: OnceLock<bool> = OnceLock::new();
        *EN.get_or_init(|| {
            std::env::var_os("HYBRID_PERF_PROBE").is_some_and(|v| !v.is_empty())
        })
    }

    fn file() -> Option<&'static Mutex<File>> {
        static F: OnceLock<Option<Mutex<File>>> = OnceLock::new();
        F.get_or_init(|| {
            let raw = std::env::var_os("HYBRID_PERF_PROBE")?;
            let mut path = std::path::PathBuf::from(raw);
            if path.as_os_str().is_empty() {
                return None;
            }
            let mut ext = path
                .extension()
                .map(|e| e.to_os_string())
                .unwrap_or_default();
            ext.push(".dx");
            path.set_extension(ext);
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
        RENDER_IN_FLIGHT_START_MONO_US
            .store(mono_now_us().max(1), Ordering::Relaxed);
    }

    pub fn mark_render_end() {
        RENDER_IN_FLIGHT_START_MONO_US.store(0, Ordering::Relaxed);
        LAST_RENDER_END_MONO_US.store(mono_now_us().max(1), Ordering::Relaxed);
    }

    pub fn cb_count() -> u64 {
        CB_COUNT.load(Ordering::Relaxed)
    }

    pub fn last_callback_snapshot() -> (u64, u64) {
        let count = CB_COUNT.load(Ordering::Relaxed);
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
                st.max_target_delta_end_us =
                    st.max_target_delta_end_us.max(s.target_delta_end_us);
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
        let mut mi = IMAGEHLP_MODULE64::default();
        mi.SizeOfStruct = std::mem::size_of::<IMAGEHLP_MODULE64>() as u32;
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
            let mut l = IMAGEHLP_LINE64::default();
            l.SizeOfStruct = std::mem::size_of::<IMAGEHLP_LINE64>() as u32;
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
                let mut te = THREADENTRY32::default();
                te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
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

    unsafe extern "system" fn sym_function_table_access(
        hprocess: HANDLE,
        addrbase: u64,
    ) -> *mut c_void {
        unsafe { SymFunctionTableAccess64(hprocess, addrbase) }
    }

    unsafe extern "system" fn sym_get_module_base(hprocess: HANDLE, address: u64) -> u64 {
        unsafe { SymGetModuleBase64(hprocess, address) }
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
        let process = unsafe { GetCurrentProcess() };
        let tids = thread_ids();
        let mut captured: Vec<CapturedThread> = Vec::with_capacity(tids.len());
        for tid in tids {
            let mut name = String::new();
            let mut note = String::new();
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
                        if SuspendThread(h) == u32::MAX {
                            note = "suspend_failed".to_owned();
                        } else {
                            ctx.ContextFlags = CONTEXT_FULL_AMD64;
                            if GetThreadContext(h, &mut ctx).is_ok() {
                                have_ctx = true;
                            } else {
                                note = "context_failed".to_owned();
                            }
                            let _ = ResumeThread(h);
                        }
                    }
                    Err(_) => {
                        note = "open_failed".to_owned();
                    }
                }
            }
            captured.push(CapturedThread {
                tid,
                name,
                note,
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
                if c.open_ok && c.have_ctx {
                    let mut ctx = c.ctx;
                    stack.frames.push(ctx.Rip);
                    let mut frame = STACKFRAME64::default();
                    frame.AddrPC.Offset = ctx.Rip;
                    frame.AddrPC.Mode = AddrModeFlat;
                    frame.AddrFrame.Offset = ctx.Rbp;
                    frame.AddrFrame.Mode = AddrModeFlat;
                    frame.AddrStack.Offset = ctx.Rsp;
                    frame.AddrStack.Mode = AddrModeFlat;
                    for _ in 0..24 {
                        let ok = StackWalk64(
                            IMAGE_FILE_MACHINE_AMD64,
                            process,
                            c.handle,
                            &mut frame,
                            (&mut ctx as *mut CONTEXT).cast(),
                            None,
                            Some(sym_function_table_access),
                            Some(sym_get_module_base),
                            None,
                        )
                        .as_bool();
                        if !ok {
                            break;
                        }
                        let pc = frame.AddrPC.Offset;
                        if pc == 0 {
                            break;
                        }
                        if stack.frames.last().copied() == Some(pc) {
                            if frame.AddrReturn.Offset == 0 {
                                break;
                            }
                            continue;
                        }
                        stack.frames.push(pc);
                        if frame.AddrReturn.Offset == 0 {
                            break;
                        }
                        if stack.frames.len() >= 28 {
                            break;
                        }
                    }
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
}

type FnWglCreateContextAttribsArb =
    unsafe extern "system" fn(hdc: HDC, share: HGLRC, attrib_list: *const c_int) -> HGLRC;
type FnWglDxOpenDeviceNv = unsafe extern "system" fn(dx_device: *mut c_void) -> HANDLE;
type FnWglDxCloseDeviceNv = unsafe extern "system" fn(h_device: HANDLE) -> i32;
type FnWglDxRegisterObjectNv = unsafe extern "system" fn(
    h_device: HANDLE,
    dx_object: *mut c_void,
    name: u32,
    type_: u32,
    access: u32,
) -> HANDLE;
type FnWglDxUnregisterObjectNv =
    unsafe extern "system" fn(h_device: HANDLE, h_object: HANDLE) -> i32;
type FnWglDxLockObjectsNv =
    unsafe extern "system" fn(h_device: HANDLE, count: i32, objects: *mut HANDLE) -> i32;
type FnWglDxUnlockObjectsNv =
    unsafe extern "system" fn(h_device: HANDLE, count: i32, objects: *mut HANDLE) -> i32;

type FnGlGenFramebuffers = unsafe extern "system" fn(n: i32, framebuffers: *mut u32);
type FnGlBindFramebuffer = unsafe extern "system" fn(target: u32, framebuffer: u32);
type FnGlFramebufferTexture2D = unsafe extern "system" fn(
    target: u32,
    attachment: u32,
    textarget: u32,
    texture: u32,
    level: i32,
);
type FnGlCheckFramebufferStatus = unsafe extern "system" fn(target: u32) -> u32;
type FnGlDeleteFramebuffers = unsafe extern "system" fn(n: i32, framebuffers: *const u32);

type FnGlGenTextures = unsafe extern "system" fn(n: i32, textures: *mut u32);
type FnGlDeleteTextures = unsafe extern "system" fn(n: i32, textures: *const u32);
type FnGlBindTexture = unsafe extern "system" fn(target: u32, texture: u32);
type FnGlTexParameteri = unsafe extern "system" fn(target: u32, pname: u32, param: c_int);
type FnGlGetString = unsafe extern "system" fn(name: u32) -> *const u8;

struct GlProcs {
    wgl_dx_open_device: FnWglDxOpenDeviceNv,
    wgl_dx_close_device: FnWglDxCloseDeviceNv,
    wgl_dx_register_object: FnWglDxRegisterObjectNv,
    wgl_dx_unregister_object: FnWglDxUnregisterObjectNv,
    wgl_dx_lock_objects: FnWglDxLockObjectsNv,
    wgl_dx_unlock_objects: FnWglDxUnlockObjectsNv,

    gl_gen_framebuffers: FnGlGenFramebuffers,
    gl_bind_framebuffer: FnGlBindFramebuffer,
    gl_framebuffer_texture_2d: FnGlFramebufferTexture2D,
    gl_check_framebuffer_status: FnGlCheckFramebufferStatus,
    gl_delete_framebuffers: FnGlDeleteFramebuffers,

    gl_gen_textures: FnGlGenTextures,
    gl_delete_textures: FnGlDeleteTextures,
    gl_bind_texture: FnGlBindTexture,
    gl_tex_parameteri: FnGlTexParameteri,
    gl_get_string: FnGlGetString,
}

#[inline]
fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cached_opengl32_module() -> Option<HMODULE> {
    static OPENGL32: OnceLock<isize> = OnceLock::new();
    let raw = *OPENGL32.get_or_init(|| unsafe {
        LoadLibraryA(PCSTR(c"opengl32.dll".as_ptr() as *const u8))
            .map(|h| h.0 as isize)
            .unwrap_or(0)
    });
    if raw == 0 {
        None
    } else {
        Some(HMODULE(raw as *mut c_void))
    }
}

unsafe fn get_wgl_proc(name: &CStr) -> *mut c_void {
    let p = wglGetProcAddress(PCSTR(name.as_ptr() as *const u8));
    let ptr = p.map(|f| f as *mut c_void).unwrap_or(std::ptr::null_mut());
    let addr = ptr as usize;
    if ptr.is_null() || addr == 1 || addr == 2 || addr == 3 || addr == usize::MAX {
        if let Some(h_gl) = cached_opengl32_module() {
            if let Some(f) = GetProcAddress(h_gl, PCSTR(name.as_ptr() as *const u8)) {
                return f as *mut c_void;
            }
        }
        return std::ptr::null_mut();
    }
    ptr
}

unsafe extern "C" fn mpv_get_gl_proc_address(
    _ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    get_wgl_proc(CStr::from_ptr(name))
}

unsafe fn load_proc<T>(name: &'static [u8]) -> Result<T> {
    let cstr = CStr::from_bytes_with_nul(name)
        .map_err(|_| MpvError::Wgl("invalid proc name".to_owned()))?;
    let p = get_wgl_proc(cstr);
    if p.is_null() {
        return Err(MpvError::Wgl(format!(
            "missing OpenGL/WGL procedure: {}",
            cstr.to_string_lossy()
        )));
    }
    Ok(std::mem::transmute_copy(&p))
}

impl GlProcs {
    unsafe fn load() -> Result<Self> {
        Ok(Self {
            wgl_dx_open_device: load_proc(b"wglDXOpenDeviceNV\0")?,
            wgl_dx_close_device: load_proc(b"wglDXCloseDeviceNV\0")?,
            wgl_dx_register_object: load_proc(b"wglDXRegisterObjectNV\0")?,
            wgl_dx_unregister_object: load_proc(b"wglDXUnregisterObjectNV\0")?,
            wgl_dx_lock_objects: load_proc(b"wglDXLockObjectsNV\0")?,
            wgl_dx_unlock_objects: load_proc(b"wglDXUnlockObjectsNV\0")?,
            gl_gen_framebuffers: load_proc(b"glGenFramebuffers\0")?,
            gl_bind_framebuffer: load_proc(b"glBindFramebuffer\0")?,
            gl_framebuffer_texture_2d: load_proc(b"glFramebufferTexture2D\0")?,
            gl_check_framebuffer_status: load_proc(b"glCheckFramebufferStatus\0")?,
            gl_delete_framebuffers: load_proc(b"glDeleteFramebuffers\0")?,
            gl_gen_textures: load_proc(b"glGenTextures\0")?,
            gl_delete_textures: load_proc(b"glDeleteTextures\0")?,
            gl_bind_texture: load_proc(b"glBindTexture\0")?,
            gl_tex_parameteri: load_proc(b"glTexParameteri\0")?,
            gl_get_string: load_proc(b"glGetString\0")?,
        })
    }
}

/// Public snapshot of an imported `wgpu::Texture` ready for sampling in Pass 0.
#[derive(Clone)]
pub struct ImportedVideoFrame {
    pub texture: Arc<wgpu::Texture>,
    pub view: Arc<wgpu::TextureView>,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub buffer_index: usize,
    pub fence_value: u64,
    pub fence_epoch: u64,
}

#[derive(Default)]
struct BufferSlot {
    d3d_render_texture: Option<ID3D11Texture2D>,
    d3d_shared_texture: Option<ID3D11Texture2D>,
    nt_handle: isize,
    gl_texture: u32,
    gl_fbo: u32,
    gl_registered_obj: isize,
    wgpu_texture: Option<Arc<wgpu::Texture>>,
    wgpu_view: Option<Arc<wgpu::TextureView>>,
    /// Fence value signaled by `wgpu` when it finished reading this slot.
    wgpu_done_fence: u64,
    in_use: bool,
}

struct RetiredSlot {
    d3d_shared_texture: Option<ID3D11Texture2D>,
    nt_handle: isize,
    wgpu_texture: Option<Arc<wgpu::Texture>>,
    wgpu_view: Option<Arc<wgpu::TextureView>>,
    generation: u64,
    index: usize,
    wgpu_done_fence: u64,
    consume_fence: Option<ID3D12Fence>,
}

impl Drop for RetiredSlot {
    fn drop(&mut self) {
        cleanup_retired_slot_raw(self);
    }
}

struct BridgeWakeEvent(isize);
unsafe impl Send for BridgeWakeEvent {}
unsafe impl Sync for BridgeWakeEvent {}

impl BridgeWakeEvent {
    fn new() -> Result<Arc<Self>> {
        let h = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| MpvError::D3dInterop(format!("CreateEventW for DxBridge failed: {e}")))?;
        Ok(Arc::new(Self(h.0 as isize)))
    }

    #[inline]
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }

    #[inline]
    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.handle());
        }
    }
}

impl Drop for BridgeWakeEvent {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(self.handle());
            }
            self.0 = 0;
        }
    }
}

unsafe extern "C" fn on_mpv_render_update(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    if perf::enabled() {
        let wall_us = perf::now_wall_us();
        let mono_us = perf::mono_now_us();
        let started = Instant::now();
        let ev = &*(ctx as *const BridgeWakeEvent);
        ev.signal();
        let signal_us = perf::elapsed_us(started);
        perf::note_callback(wall_us, mono_us, signal_us);
    } else {
        let ev = &*(ctx as *const BridgeWakeEvent);
        ev.signal();
    }
}

struct SharedState {
    slots: [BufferSlot; NUM_BUFFERS],
    retired: VecDeque<RetiredSlot>,
    latest_frame: Option<ImportedVideoFrame>,
    /// Retained VRAM frame kept alive across seeks/switches until replaced or cleared.
    retained_frame: Option<ImportedVideoFrame>,
    generation: u64,
    current_width: u32,
    current_height: u32,
    gl_internal_format: c_int,
    buffers_allocated: bool,
    /// Shared fence signaled exclusively by D3D11 and waited on by DX12 (`wgpu`).
    d3d12_produce_fence: Option<ID3D12Fence>,
    /// Shared fence signaled exclusively by DX12 (`wgpu`) and waited on by D3D11.
    d3d12_consume_fence: Option<ID3D12Fence>,
    produce_fence_value: u64,
    consume_fence_value: u64,
    fence_epoch: u64,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            slots: [
                BufferSlot::default(),
                BufferSlot::default(),
                BufferSlot::default(),
            ],
            retired: VecDeque::new(),
            latest_frame: None,
            retained_frame: None,
            generation: 1,
            current_width: 0,
            current_height: 0,
            gl_internal_format: GL_RGBA8,
            buffers_allocated: false,
            d3d12_produce_fence: None,
            d3d12_consume_fence: None,
            produce_fence_value: 0,
            consume_fence_value: 0,
            fence_epoch: 0,
        }
    }
}

/// Optional callback invoked on the render thread when a new video frame is signaled.
pub type FrameReadyCallback = Arc<dyn Fn(&ImportedVideoFrame) + Send + Sync>;

/// Offscreen `WGL_NV_DX_interop2` + D3D11/DX12 zero-copy bridge for `libmpv`.
pub struct DxBridge {
    _mpv_client: Arc<MpvClient>,
    wgpu_device: Arc<wgpu::Device>,
    wgpu_queue: Arc<wgpu::Queue>,
    adapter_info: wgpu::AdapterInfo,
    wake_event: Arc<BridgeWakeEvent>,
    running: Arc<AtomicBool>,
    needs_recreate: Arc<AtomicBool>,
    pending_resize: Arc<AtomicU64>,
    flip_y: Arc<AtomicBool>,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    render_thread: Mutex<Option<JoinHandle<()>>>,
    canary_stop: Arc<AtomicBool>,
    canary_thread: Mutex<Option<JoinHandle<()>>>,
}

struct RenderThreadContext {
    mpv_client: Arc<MpvClient>,
    wgpu_device: Arc<wgpu::Device>,
    d3d12_device: ID3D12Device,
    adapter_info: wgpu::AdapterInfo,
    wake_event: Arc<BridgeWakeEvent>,
    wake_raw: *const BridgeWakeEvent,
    running: Arc<AtomicBool>,
    needs_recreate: Arc<AtomicBool>,
    pending_resize: Arc<AtomicU64>,
    flip_y: Arc<AtomicBool>,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    on_frame: Option<FrameReadyCallback>,

    // Thread-local Win32 / WGL / D3D11 handles (never accessed off render thread)
    hwnd: HWND,
    hdc: HDC,
    hglrc: HGLRC,
    procs: Option<GlProcs>,

    d3d11_device: Option<ID3D11Device5>,
    d3d11_context: Option<ID3D11DeviceContext4>,
    d3d11_produce_fence: Option<ID3D11Fence>,
    d3d11_consume_fence: Option<ID3D11Fence>,
    gl_hdevice: isize,
    mpv_gl_ctx: *mut mpv_render_context,
    use_10bit: bool,
}

unsafe impl Send for RenderThreadContext {}

impl DxBridge {
    /// Creates and starts the offscreen `WGL_NV_DX_interop2` + D3D11/DX12 bridge.
    ///
    /// `wgpu_device` MUST be backed by the `wgpu_hal::api::Dx12` backend.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mpv_client: Arc<MpvClient>,
        wgpu_device: Arc<wgpu::Device>,
        wgpu_queue: Arc<wgpu::Queue>,
        adapter: &wgpu::Adapter,
        initial_width: u32,
        initial_height: u32,
        flip_y: bool,
        on_frame: Option<FrameReadyCallback>,
    ) -> Result<Self> {
        if mpv_client.is_subprocess() {
            return Err(MpvError::D3dInterop(
                "DxBridge is unused when running mpv in external --wid subprocess mode".to_owned(),
            ));
        }
        let adapter_info = adapter.get_info();
        perf::log(
            "dx.init",
            &format!(
                "adapter={:?} backend={:?} type={:?}",
                adapter_info.name, adapter_info.backend, adapter_info.device_type
            ),
        );
        let d3d12_device = unsafe {
            wgpu_device
                .as_hal::<wgpu_hal::api::Dx12>()
                .map(|hal_dev| hal_dev.raw_device().clone())
        }
        .ok_or_else(|| {
            MpvError::D3dInterop("wgpu::Device is not backed by wgpu_hal::api::Dx12".to_owned())
        })?;

        let wake_event = BridgeWakeEvent::new()?;
        let wake_raw = Arc::into_raw(wake_event.clone());
        let running = Arc::new(AtomicBool::new(true));
        let needs_recreate = Arc::new(AtomicBool::new(false));
        let w = initial_width.max(1);
        let h = initial_height.max(1);
        let pending_resize = Arc::new(AtomicU64::new(((w as u64) << 32) | (h as u64)));
        let flip_y_atom = Arc::new(AtomicBool::new(flip_y));
        let shared = Arc::new((Mutex::new(SharedState::default()), Condvar::new()));

        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);

        let mut ctx = RenderThreadContext {
            mpv_client: mpv_client.clone(),
            wgpu_device: wgpu_device.clone(),
            d3d12_device,
            adapter_info: adapter_info.clone(),
            wake_event: wake_event.clone(),
            wake_raw,
            running: running.clone(),
            needs_recreate: needs_recreate.clone(),
            pending_resize: pending_resize.clone(),
            flip_y: flip_y_atom.clone(),
            shared: shared.clone(),
            on_frame,
            hwnd: HWND::default(),
            hdc: HDC::default(),
            hglrc: HGLRC::default(),
            procs: None,
            d3d11_device: None,
            d3d11_context: None,
            d3d11_produce_fence: None,
            d3d11_consume_fence: None,
            gl_hdevice: 0,
            mpv_gl_ctx: std::ptr::null_mut(),
            use_10bit: true,
        };

        let handle = match thread::Builder::new()
            .name("mpv-dx-interop".to_owned())
            .spawn(move || {
                match ctx.initialize(w, h) {
                    Ok(()) => {
                        let _ = init_tx.send(Ok(()));
                        ctx.render_loop();
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                    }
                }
                ctx.teardown();
            }) {
            Ok(h) => h,
            Err(e) => {
                // Reclaim raw Arc leaked for the render thread since the thread never started.
                unsafe {
                    drop(Arc::from_raw(wake_raw));
                }
                return Err(MpvError::Wgl(format!(
                    "failed to spawn dx_bridge render thread: {e}"
                )));
            }
        };

        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                running.store(false, Ordering::Release);
                wake_event.signal();
                let _ = handle.join();
                return Err(e);
            }
            Err(_) => {
                running.store(false, Ordering::Release);
                wake_event.signal();
                let _ = handle.join();
                return Err(MpvError::Wgl(
                    "render thread terminated during init".to_owned(),
                ));
            }
        }

        perf::start_watchdog();
        let canary_stop = Arc::new(AtomicBool::new(true));
        let canary_thread = if perf::enabled() {
            canary_stop.store(false, Ordering::Release);
            let stop = canary_stop.clone();
            let client = mpv_client.clone();
            match thread::Builder::new()
                .name("perf-canary".to_owned())
                .spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(150));
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let _ = client.get_property_json("time-pos");
                    }
                }) {
                Ok(h) => Some(h),
                Err(_) => {
                    canary_stop.store(true, Ordering::Release);
                    None
                }
            }
        } else {
            None
        };

        Ok(Self {
            _mpv_client: mpv_client,
            wgpu_device,
            wgpu_queue,
            adapter_info,
            wake_event,
            running,
            needs_recreate,
            pending_resize,
            flip_y: flip_y_atom,
            shared,
            render_thread: Mutex::new(Some(handle)),
            canary_stop,
            canary_thread: Mutex::new(canary_thread),
        })
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    pub fn is_10bit(&self) -> bool {
        let (lock, _) = &*self.shared;
        lock_unpoisoned(lock).gl_internal_format == GL_RGB10_A2
    }

    pub fn set_flip_y(&self, flip: bool) {
        self.flip_y.store(flip, Ordering::Release);
        self.wake_event.signal();
    }

    /// Flags the render thread to rebuild the D3D11/WGL interop device and surfaces.
    pub fn request_recreate(&self) {
        self.needs_recreate.store(true, Ordering::Release);
        self.wake_event.signal();
    }

    /// Requests an asynchronous texture reallocation on the render thread.
    pub fn resize(&self, width: u32, height: u32) {
        let max_dim = self.wgpu_device.limits().max_texture_dimension_2d;
        let Some((clamped_w, clamped_h)) = clamp_dx_dimensions(width, height, max_dim) else {
            return;
        };
        let packed = ((clamped_w as u64) << 32) | (clamped_h as u64);
        self.pending_resize.store(packed, Ordering::Release);
        self.wake_event.signal();
    }

    /// Clears the retained frame (e.g., when stopping playback to return to Welcome screen
    /// or switching to audio-only playback).
    pub fn clear_retained_frame(&self) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock_unpoisoned(lock);
        st.latest_frame = None;
        st.retained_frame = None;
        for slot in &mut st.slots {
            slot.in_use = false;
        }
        drain_completed_retired(&mut st);
        cvar.notify_all();
    }

    /// Acquires the newest rendered frame (or falls back to the VRAM retained frame
    /// across seeks/switches) and stages `ID3D12CommandQueue::Wait` on `wgpu::Queue`
    /// before the caller's `queue.submit(...)`!
    ///
    /// Returns `(frame, is_new_frame)`. Call [`Self::finish_frame_use`] after
    /// `wgpu::Queue::submit` so the fence signal is recorded and the slot is released
    /// once the GPU finishes reading it.
    pub fn acquire_frame_for_submit(&self) -> Option<(ImportedVideoFrame, bool)> {
        let (lock, cvar) = &*self.shared;
        let mut st = lock_unpoisoned(lock);

        let (frame, is_new) = if let Some(new_frame) = st.latest_frame.take() {
            // Release any previously retained slot if it differs from the new frame
            if let Some(prev) = st.retained_frame.take() {
                if prev.generation == st.generation && prev.buffer_index != new_frame.buffer_index {
                    st.slots[prev.buffer_index].in_use = false;
                }
            }
            st.retained_frame = Some(new_frame.clone());
            // Always wake waiters (`allocate_buffers`, `recover_device`, render loop) when
            // `latest_frame` is promoted into `retained_frame`, even if `prev` was `None` or
            // referenced the same slot index.
            cvar.notify_all();
            drain_completed_retired(&mut st);
            (new_frame, true)
        } else {
            let retained = st.retained_frame.clone()?;
            drain_completed_retired(&mut st);
            (retained, false)
        };

        if let Some(d3d12_fence) = st.d3d12_produce_fence.clone() {
            if is_new && frame.fence_value > 0 && frame.fence_epoch == st.fence_epoch {
                unsafe {
                    if let Some(hal_queue) = self.wgpu_queue.as_hal::<wgpu_hal::api::Dx12>() {
                        hal_queue.add_wait_fence(d3d12_fence, frame.fence_value);
                    }
                }
            }
        }

        Some((frame, is_new))
    }

    /// Stages a post-submit `ID3D12CommandQueue::Signal` on `wgpu::Queue` (call BEFORE
    /// `queue.submit`) OR call this right before `queue.submit` so `wgpu` signals the
    /// consume fence when done sampling `frame`.
    pub fn stage_wgpu_done_signal(&self, frame: &ImportedVideoFrame) {
        let (lock, _cvar) = &*self.shared;
        let mut st = lock_unpoisoned(lock);
        if let Some(d3d12_fence) = st.d3d12_consume_fence.clone() {
            st.consume_fence_value = st.consume_fence_value.saturating_add(1);
            let done_val = st.consume_fence_value;
            if frame.generation == st.generation && frame.buffer_index < NUM_BUFFERS {
                st.slots[frame.buffer_index].wgpu_done_fence = done_val;
            } else {
                for r in &mut st.retired {
                    if r.generation == frame.generation && r.index == frame.buffer_index {
                        r.wgpu_done_fence = done_val;
                        r.consume_fence = Some(d3d12_fence.clone());
                    }
                }
            }
            unsafe {
                if let Some(hal_queue) = self.wgpu_queue.as_hal::<wgpu_hal::api::Dx12>() {
                    hal_queue.add_signal_fence(d3d12_fence, done_val);
                }
            }
        }
    }

    /// Releases a buffer slot explicitly (e.g. if a consumer chose not to retain it).
    pub fn release_buffer(&self, index: usize, generation: u64) {
        if index >= NUM_BUFFERS {
            return;
        }
        let (lock, cvar) = &*self.shared;
        let mut st = lock_unpoisoned(lock);
        if generation != st.generation {
            st.retired
                .retain(|r| !(r.index == index && r.generation == generation));
            return;
        }
        st.slots[index].in_use = false;
        cvar.notify_all();
        self.wake_event.signal();
    }

    pub fn current_dimensions(&self) -> (u32, u32) {
        let (lock, _) = &*self.shared;
        let st = lock_unpoisoned(lock);
        (st.current_width, st.current_height)
    }

    pub fn device(&self) -> &Arc<wgpu::Device> {
        &self.wgpu_device
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
}

impl Drop for DxBridge {
    fn drop(&mut self) {
        perf::stop_watchdog();
        self.canary_stop.store(true, Ordering::Release);
        let ch = lock_unpoisoned(&self.canary_thread).take();
        if let Some(ch) = ch {
            let _ = ch.join();
        }
        self.running.store(false, Ordering::Release);
        self.wake_event.signal();
        {
            let (_, cvar) = &*self.shared;
            cvar.notify_all();
        }
        let jh = lock_unpoisoned(&self.render_thread).take();
        if let Some(jh) = jh {
            let _ = jh.join();
        }
    }
}

impl RenderThreadContext {
    fn initialize(&mut self, initial_w: u32, initial_h: u32) -> Result<()> {
        self.init_gl()?;
        self.init_d3d11()?;
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }
        let alloc_ok = self.allocate_buffers(initial_w, initial_h);
        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
        }
        if !alloc_ok {
            return Err(MpvError::D3dInterop(
                "initial allocate_buffers failed".to_owned(),
            ));
        }
        self.init_mpv_render()?;
        Ok(())
    }

    fn init_gl(&mut self) -> Result<()> {
        unsafe {
            let h_inst = GetModuleHandleW(PCWSTR::null())
                .map_err(|e| MpvError::Wgl(format!("GetModuleHandleW: {e}")))?;

            let class_name: Vec<u16> = "HybridDxBridgeGLDummy\0".encode_utf16().collect();
            let title: Vec<u16> = "Dummy\0".encode_utf16().collect();

            unsafe extern "system" fn dummy_wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }

            let wc = WNDCLASSW {
                lpfnWndProc: Some(dummy_wnd_proc),
                hInstance: h_inst.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(h_inst.into()),
                None,
            )
            .map_err(|e| MpvError::Wgl(format!("CreateWindowExW failed: {e}")))?;

            let hdc = GetDC(Some(hwnd));
            if hdc.is_invalid() {
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl("GetDC failed".to_owned()));
            }

            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                cDepthBits: 24,
                cStencilBits: 8,
                iLayerType: PFD_MAIN_PLANE.0 as u8,
                ..Default::default()
            };

            let fmt = ChoosePixelFormat(hdc, &pfd);
            if fmt == 0 || SetPixelFormat(hdc, fmt, &pfd).is_err() {
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl(
                    "ChoosePixelFormat/SetPixelFormat failed".to_owned(),
                ));
            }

            let temp_ctx = wglCreateContext(hdc).map_err(|e| {
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                MpvError::Wgl(format!("wglCreateContext failed: {e}"))
            })?;

            if wglMakeCurrent(hdc, temp_ctx).is_err() {
                let _ = wglDeleteContext(temp_ctx);
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl("wglMakeCurrent(temp) failed".to_owned()));
            }

            let mut final_ctx = temp_ctx;
            let create_attribs_ptr = get_wgl_proc(c"wglCreateContextAttribsARB");
            if !create_attribs_ptr.is_null() {
                let wgl_create_attribs: FnWglCreateContextAttribsArb =
                    std::mem::transmute_copy(&create_attribs_ptr);
                let attribs = [
                    WGL_CONTEXT_MAJOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_MINOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_PROFILE_MASK_ARB,
                    WGL_CONTEXT_CORE_PROFILE_BIT_ARB,
                    0,
                ];
                let core_ctx = wgl_create_attribs(hdc, HGLRC::default(), attribs.as_ptr());
                if !core_ctx.is_invalid() {
                    let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                    let _ = wglDeleteContext(temp_ctx);
                    final_ctx = core_ctx;
                    let _ = wglMakeCurrent(hdc, final_ctx);
                }
            }

            let procs = GlProcs::load().inspect_err(|_| {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                let _ = wglDeleteContext(final_ctx);
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
            })?;

            let vendor_ptr = (procs.gl_get_string)(GL_VENDOR);
            let renderer_ptr = (procs.gl_get_string)(GL_RENDERER);
            let vendor = if vendor_ptr.is_null() {
                "unknown".into()
            } else {
                CStr::from_ptr(vendor_ptr as *const c_char).to_string_lossy()
            };
            let renderer = if renderer_ptr.is_null() {
                "unknown".into()
            } else {
                CStr::from_ptr(renderer_ptr as *const c_char).to_string_lossy()
            };
            eprintln!("[mpv-dx-bridge] OpenGL Vendor: {vendor}, Renderer: {renderer}");

            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());

            self.hwnd = hwnd;
            self.hdc = hdc;
            self.hglrc = final_ctx;
            self.procs = Some(procs);
            Ok(())
        }
    }

    fn init_d3d11(&mut self) -> Result<()> {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
            let target_luid: LUID = self.d3d12_device.GetAdapterLuid();

            let procs = self
                .procs
                .as_ref()
                .ok_or_else(|| MpvError::Wgl("GL procs not loaded".to_owned()))?;
            let gl_vendor_ptr = (procs.gl_get_string)(GL_VENDOR);
            let gl_vendor = if gl_vendor_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(gl_vendor_ptr as *const c_char)
                    .to_string_lossy()
                    .into_owned()
            };

            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| MpvError::D3dInterop(format!("CreateDXGIFactory1 failed: {e}")))?;

            let mut exact_luid_adapters: Vec<IDXGIAdapter1> = Vec::new();
            let mut vendor_matched: Vec<IDXGIAdapter1> = Vec::new();
            let mut fallback: Vec<IDXGIAdapter1> = Vec::new();

            let mut idx = 0u32;
            loop {
                match factory.EnumAdapters1(idx) {
                    Ok(adapter) => {
                        if let Ok(desc) = adapter.GetDesc1() {
                            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                                idx += 1;
                                continue;
                            }
                            if desc.AdapterLuid.LowPart == target_luid.LowPart
                                && desc.AdapterLuid.HighPart == target_luid.HighPart
                            {
                                exact_luid_adapters.push(adapter);
                            } else if (desc.VendorId == self.adapter_info.vendor
                                && desc.DeviceId == self.adapter_info.device)
                                || is_gl_vendor_match(&gl_vendor, desc.VendorId)
                            {
                                vendor_matched.push(adapter);
                            } else {
                                fallback.push(adapter);
                            }
                        }
                        idx += 1;
                    }
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(_) => break,
                }
            }

            let feature_levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];

            let mut opened = false;
            let try_adapter = |this: &mut Self,
                               adapter: Option<&IDXGIAdapter>,
                               drv_type: D3D_DRIVER_TYPE|
             -> bool {
                let mut dev: Option<ID3D11Device> = None;
                let mut ctx: Option<ID3D11DeviceContext> = None;
                let mut fl = D3D_FEATURE_LEVEL::default();

                let mut hr = D3D11CreateDevice(
                    adapter,
                    drv_type,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    Some(&mut fl),
                    Some(&mut ctx),
                );
                if hr.is_err() {
                    hr = D3D11CreateDevice(
                        adapter,
                        drv_type,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&feature_levels[1..]),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        Some(&mut fl),
                        Some(&mut ctx),
                    );
                }
                if hr.is_err() {
                    return false;
                }
                let (Some(dev), Some(ctx)) = (dev, ctx) else {
                    return false;
                };
                let Ok(dev5) = dev.cast::<ID3D11Device5>() else {
                    return false;
                };
                let Ok(ctx4) = ctx.cast::<ID3D11DeviceContext4>() else {
                    return false;
                };

                let Some(procs) = this.procs.as_ref() else {
                    return false;
                };
                let h_gl_dev = (procs.wgl_dx_open_device)(dev.as_raw());
                if h_gl_dev.is_invalid() {
                    return false;
                }

                // Create two independent shared fences (no IDXGIKeyedMutex):
                // 1) produce_fence: D3D11 signals -> DX12 waits
                // 2) consume_fence: DX12 signals -> D3D11 waits
                let create_shared_fence_pair = || -> Option<(ID3D11Fence, ID3D12Fence)> {
                    let mut fence_opt: Option<ID3D11Fence> = None;
                    let fence: ID3D11Fence = dev5
                        .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence_opt)
                        .ok()
                        .and(fence_opt)?;
                    let fence_nt_handle =
                        fence.CreateSharedHandle(None, GENERIC_ALL.0, None).ok()?;
                    let mut d3d12_fence_opt: Option<ID3D12Fence> = None;
                    let d3d12_fence_res = this
                        .d3d12_device
                        .OpenSharedHandle(fence_nt_handle, &mut d3d12_fence_opt);
                    let _ = CloseHandle(fence_nt_handle);
                    let d3d12_fence = d3d12_fence_res.ok().and(d3d12_fence_opt)?;
                    Some((fence, d3d12_fence))
                };

                let Some((produce_d3d11, produce_d3d12)) = create_shared_fence_pair() else {
                    let _ = (procs.wgl_dx_close_device)(h_gl_dev);
                    return false;
                };
                let Some((consume_d3d11, consume_d3d12)) = create_shared_fence_pair() else {
                    let _ = (procs.wgl_dx_close_device)(h_gl_dev);
                    return false;
                };

                {
                    let (lock, _) = &*this.shared;
                    let mut st = lock_unpoisoned(lock);
                    st.d3d12_produce_fence = Some(produce_d3d12);
                    st.d3d12_consume_fence = Some(consume_d3d12);
                    st.produce_fence_value = 0;
                    st.consume_fence_value = 0;
                    st.fence_epoch = st.fence_epoch.saturating_add(1);
                }

                this.d3d11_device = Some(dev5);
                this.d3d11_context = Some(ctx4);
                this.d3d11_produce_fence = Some(produce_d3d11);
                this.d3d11_consume_fence = Some(consume_d3d11);
                this.gl_hdevice = h_gl_dev.0 as isize;
                true
            };

            for a in exact_luid_adapters
                .iter()
                .chain(vendor_matched.iter())
                .chain(fallback.iter())
            {
                if let Ok(base_adapter) = a.cast::<IDXGIAdapter>() {
                    if try_adapter(self, Some(&base_adapter), D3D_DRIVER_TYPE_UNKNOWN) {
                        opened = true;
                        break;
                    }
                }
            }

            if !opened {
                opened = try_adapter(self, None, D3D_DRIVER_TYPE_HARDWARE);
            }

            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());

            if !opened || self.gl_hdevice == 0 {
                return Err(MpvError::D3dInterop(
                    "failed to create LUID-matched D3D11 device or open WGL_NV_DX_interop2 device"
                        .to_owned(),
                ));
            }
            Ok(())
        }
    }

    fn allocate_buffers(&mut self, width: u32, height: u32) -> bool {
        let target_w = width.max(1);
        let target_h = height.max(1);

        // Wait briefly for any non-pinned in-flight buffers before retiring/reallocating.
        // The retained VRAM frame and any unconsumed `latest_frame` stay `in_use = true`
        // across playback/pause and are safely deferred into `st.retired` by
        // `cleanup_slot(..., defer_if_in_use = true)`, so waiting on them would stall
        // startup/resize for 500ms.
        {
            let (lock, cvar) = &*self.shared;
            let guard = lock_unpoisoned(lock);
            let _ = cvar.wait_timeout_while(guard, Duration::from_millis(500), |st| {
                has_non_pinned_in_use_slot(st)
            });
        }

        let Some(d3d_dev) = self.d3d11_device.clone() else {
            return false;
        };
        if self.gl_hdevice == 0 {
            return false;
        }
        let gl_hdev = HANDLE(self.gl_hdevice as *mut c_void);

        let (old_gen, d3d12_dev) = {
            let (lock, _) = &*self.shared;
            let mut st = lock_unpoisoned(lock);
            let old_gen = st.generation;
            let consume_fence = st.d3d12_consume_fence.clone();
            for i in 0..NUM_BUFFERS {
                let mut slot = std::mem::take(&mut st.slots[i]);
                Self::cleanup_slot(
                    &mut slot,
                    i,
                    old_gen,
                    true,
                    consume_fence.as_ref(),
                    &mut st.retired,
                    self.procs.as_ref(),
                    gl_hdev,
                    self.hdc,
                    self.hglrc,
                );
            }
            st.latest_frame = None;
            drain_completed_retired(&mut st);
            st.buffers_allocated = false;
            st.generation = st.generation.wrapping_add(1);
            (old_gen, self.d3d12_device.clone())
        };
        let _ = old_gen;

        let (dxgi_format, wgpu_format, gl_internal_format, new_slots) = if self.use_10bit {
            if let Some(slots) = self.try_allocate_slots(
                target_w,
                target_h,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                wgpu::TextureFormat::Rgb10a2Unorm,
                &d3d_dev,
                &d3d12_dev,
                gl_hdev,
            ) {
                (
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    wgpu::TextureFormat::Rgb10a2Unorm,
                    GL_RGB10_A2,
                    slots,
                )
            } else {
                eprintln!("[mpv-dx-bridge] 10-bit R10G10B10A2 allocation unavailable; falling back to 8-bit RGBA8");
                self.use_10bit = false;
                let Some(slots) = self.try_allocate_slots(
                    target_w,
                    target_h,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    wgpu::TextureFormat::Rgba8Unorm,
                    &d3d_dev,
                    &d3d12_dev,
                    gl_hdev,
                ) else {
                    return false;
                };
                (
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    wgpu::TextureFormat::Rgba8Unorm,
                    GL_RGBA8,
                    slots,
                )
            }
        } else {
            let Some(slots) = self.try_allocate_slots(
                target_w,
                target_h,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                wgpu::TextureFormat::Rgba8Unorm,
                &d3d_dev,
                &d3d12_dev,
                gl_hdev,
            ) else {
                return false;
            };
            (
                DXGI_FORMAT_R8G8B8A8_UNORM,
                wgpu::TextureFormat::Rgba8Unorm,
                GL_RGBA8,
                slots,
            )
        };
        let _ = (dxgi_format, wgpu_format);

        let (lock, _) = &*self.shared;
        let mut st = lock_unpoisoned(lock);
        st.slots = new_slots;
        st.current_width = target_w;
        st.current_height = target_h;
        st.gl_internal_format = gl_internal_format;
        st.buffers_allocated = true;
        self.needs_recreate.store(false, Ordering::Release);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn try_allocate_slots(
        &self,
        target_w: u32,
        target_h: u32,
        dxgi_format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        wgpu_format: wgpu::TextureFormat,
        d3d_dev: &ID3D11Device5,
        d3d12_dev: &ID3D12Device,
        gl_hdev: HANDLE,
    ) -> Option<[BufferSlot; NUM_BUFFERS]> {
        let mut new_slots: [BufferSlot; NUM_BUFFERS] = [
            BufferSlot::default(),
            BufferSlot::default(),
            BufferSlot::default(),
        ];

        let cleanup_partial = |slots: &mut [BufferSlot; NUM_BUFFERS],
                               procs: Option<&GlProcs>,
                               gl_hdev: HANDLE,
                               hdc: HDC,
                               hglrc: HGLRC| {
            let mut dummy_retired = VecDeque::new();
            for (i, slot) in slots.iter_mut().enumerate() {
                Self::cleanup_slot(
                    slot,
                    i,
                    0,
                    false,
                    None,
                    &mut dummy_retired,
                    procs,
                    gl_hdev,
                    hdc,
                    hglrc,
                );
            }
        };

        let mut ok = true;
        for slot_out in &mut new_slots {
            let render_desc = D3D11_TEXTURE2D_DESC {
                Width: target_w,
                Height: target_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: dxgi_format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };

            let mut render_tex: Option<ID3D11Texture2D> = None;
            if let Err(e) =
                unsafe { d3d_dev.CreateTexture2D(&render_desc, None, Some(&mut render_tex)) }
            {
                eprintln!("[mpv-dx-bridge] CreateTexture2D(render) failed: {e}");
                ok = false;
                break;
            }
            let Some(render_tex) = render_tex else {
                ok = false;
                break;
            };

            let mut shared_desc = render_desc;
            shared_desc.MiscFlags =
                (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;

            let mut shared_tex: Option<ID3D11Texture2D> = None;
            if let Err(e) =
                unsafe { d3d_dev.CreateTexture2D(&shared_desc, None, Some(&mut shared_tex)) }
            {
                eprintln!("[mpv-dx-bridge] CreateTexture2D(shared) failed: {e}");
                ok = false;
                break;
            }
            let Some(shared_tex) = shared_tex else {
                ok = false;
                break;
            };

            let Ok(dxgi_res) = shared_tex.cast::<IDXGIResource1>() else {
                eprintln!("[mpv-dx-bridge] shared_tex.cast::<IDXGIResource1>() failed");
                ok = false;
                break;
            };
            let nt_handle = match unsafe {
                dxgi_res.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    None,
                )
            } {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("[mpv-dx-bridge] CreateSharedHandle(shared_tex) failed: {e}");
                    ok = false;
                    break;
                }
            };

            let mut d3d12_res_opt: Option<ID3D12Resource> = None;
            let d3d12_res: ID3D12Resource =
                match unsafe { d3d12_dev.OpenSharedHandle(nt_handle, &mut d3d12_res_opt) } {
                    Ok(()) => match d3d12_res_opt {
                        Some(r) => r,
                        None => {
                            unsafe {
                                let _ = CloseHandle(nt_handle);
                            }
                            eprintln!("[mpv-dx-bridge] OpenSharedHandle returned None");
                            ok = false;
                            break;
                        }
                    },
                    Err(e) => {
                        unsafe {
                            let _ = CloseHandle(nt_handle);
                        }
                        eprintln!("[mpv-dx-bridge] d3d12 OpenSharedHandle(tex) failed: {e}");
                        ok = false;
                        break;
                    }
                };

            let hal_tex = unsafe {
                wgpu_hal::dx12::Device::texture_from_raw(
                    d3d12_res,
                    wgpu_format,
                    wgpu::TextureDimension::D2,
                    wgpu::Extent3d {
                        width: target_w,
                        height: target_h,
                        depth_or_array_layers: 1,
                    },
                    1,
                    1,
                )
            };
            let wgpu_tex = Arc::new(unsafe {
                self.wgpu_device
                    .create_texture_from_hal::<wgpu_hal::api::Dx12>(
                        hal_tex,
                        &wgpu::TextureDescriptor {
                            label: Some("mpv_dx12_shared_frame"),
                            size: wgpu::Extent3d {
                                width: target_w,
                                height: target_h,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu_format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        },
                        wgpu::TextureUses::UNINITIALIZED,
                    )
            });
            let wgpu_view = Arc::new(wgpu_tex.create_view(&wgpu::TextureViewDescriptor::default()));

            let Some(procs) = self.procs.as_ref() else {
                unsafe {
                    let _ = CloseHandle(nt_handle);
                }
                ok = false;
                break;
            };

            let mut gl_tex = 0u32;
            let mut gl_fbo = 0u32;
            let reg_obj: HANDLE;
            let slot_ok = unsafe {
                (procs.gl_gen_textures)(1, &mut gl_tex);
                (procs.gl_bind_texture)(GL_TEXTURE_2D, gl_tex);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                (procs.gl_bind_texture)(GL_TEXTURE_2D, 0);

                reg_obj = (procs.wgl_dx_register_object)(
                    gl_hdev,
                    render_tex.as_raw(),
                    gl_tex,
                    GL_TEXTURE_2D,
                    WGL_ACCESS_READ_WRITE_NV,
                );
                if reg_obj.is_invalid() {
                    eprintln!("[mpv-dx-bridge] wglDXRegisterObjectNV returned invalid handle");
                    (procs.gl_delete_textures)(1, &gl_tex);
                    let _ = CloseHandle(nt_handle);
                    false
                } else {
                    let mut reg_arr = [reg_obj];
                    let locked = (procs.wgl_dx_lock_objects)(gl_hdev, 1, reg_arr.as_mut_ptr()) != 0;
                    if !locked {
                        eprintln!("[mpv-dx-bridge] wglDXLockObjectsNV failed during FBO attach");
                        let _ = (procs.wgl_dx_unregister_object)(gl_hdev, reg_obj);
                        (procs.gl_delete_textures)(1, &gl_tex);
                        let _ = CloseHandle(nt_handle);
                        false
                    } else {
                        (procs.gl_gen_framebuffers)(1, &mut gl_fbo);
                        (procs.gl_bind_framebuffer)(GL_FRAMEBUFFER, gl_fbo);
                        (procs.gl_framebuffer_texture_2d)(
                            GL_FRAMEBUFFER,
                            GL_COLOR_ATTACHMENT0,
                            GL_TEXTURE_2D,
                            gl_tex,
                            0,
                        );
                        let status = (procs.gl_check_framebuffer_status)(GL_FRAMEBUFFER);
                        (procs.gl_bind_framebuffer)(GL_FRAMEBUFFER, 0);
                        let _ = (procs.wgl_dx_unlock_objects)(gl_hdev, 1, reg_arr.as_mut_ptr());
                        if status != GL_FRAMEBUFFER_COMPLETE {
                            eprintln!(
                                "[mpv-dx-bridge] glCheckFramebufferStatus failed: 0x{status:x}"
                            );
                            let _ = (procs.wgl_dx_unregister_object)(gl_hdev, reg_obj);
                            (procs.gl_delete_framebuffers)(1, &gl_fbo);
                            (procs.gl_delete_textures)(1, &gl_tex);
                            let _ = CloseHandle(nt_handle);
                            false
                        } else {
                            true
                        }
                    }
                }
            };
            if !slot_ok {
                ok = false;
                break;
            }

            *slot_out = BufferSlot {
                d3d_render_texture: Some(render_tex),
                d3d_shared_texture: Some(shared_tex),
                nt_handle: nt_handle.0 as isize,
                gl_texture: gl_tex,
                gl_fbo,
                gl_registered_obj: reg_obj.0 as isize,
                wgpu_texture: Some(wgpu_tex),
                wgpu_view: Some(wgpu_view),
                wgpu_done_fence: 0,
                in_use: false,
            };
        }

        if !ok {
            cleanup_partial(
                &mut new_slots,
                self.procs.as_ref(),
                gl_hdev,
                self.hdc,
                self.hglrc,
            );
            return None;
        }
        Some(new_slots)
    }

    #[allow(clippy::too_many_arguments)]
    fn cleanup_slot(
        slot: &mut BufferSlot,
        index: usize,
        generation: u64,
        defer_if_in_use: bool,
        consume_fence: Option<&ID3D12Fence>,
        retired: &mut VecDeque<RetiredSlot>,
        procs: Option<&GlProcs>,
        gl_hdev: HANDLE,
        hdc: HDC,
        hglrc: HGLRC,
    ) {
        if let Some(procs) = procs {
            if slot.gl_registered_obj != 0 && !gl_hdev.is_invalid() {
                unsafe {
                    let _ = (procs.wgl_dx_unregister_object)(
                        gl_hdev,
                        HANDLE(slot.gl_registered_obj as *mut c_void),
                    );
                }
                slot.gl_registered_obj = 0;
            }
            unsafe {
                let mut cur =
                    !hdc.is_invalid() && !hglrc.is_invalid() && wglGetCurrentContext() == hglrc;
                if !cur && !hdc.is_invalid() && !hglrc.is_invalid() {
                    cur = wglMakeCurrent(hdc, hglrc).is_ok();
                }
                if cur {
                    if slot.gl_fbo != 0 {
                        (procs.gl_delete_framebuffers)(1, &slot.gl_fbo);
                        slot.gl_fbo = 0;
                    }
                    if slot.gl_texture != 0 {
                        (procs.gl_delete_textures)(1, &slot.gl_texture);
                        slot.gl_texture = 0;
                    }
                }
            }
        }
        slot.d3d_render_texture = None;

        if defer_if_in_use
            && slot.in_use
            && (slot.nt_handle != 0
                || slot.d3d_shared_texture.is_some()
                || slot.wgpu_texture.is_some())
        {
            retired.push_back(RetiredSlot {
                d3d_shared_texture: slot.d3d_shared_texture.take(),
                nt_handle: std::mem::take(&mut slot.nt_handle),
                wgpu_texture: slot.wgpu_texture.take(),
                wgpu_view: slot.wgpu_view.take(),
                generation,
                index,
                wgpu_done_fence: slot.wgpu_done_fence,
                consume_fence: consume_fence.cloned(),
            });
        } else {
            slot.wgpu_view = None;
            slot.wgpu_texture = None;
            if slot.nt_handle != 0 {
                unsafe {
                    let _ = CloseHandle(HANDLE(slot.nt_handle as *mut c_void));
                }
                slot.nt_handle = 0;
            }
            slot.d3d_shared_texture = None;
        }
        slot.in_use = false;
    }

    fn cleanup_retired_slot(rb: &mut RetiredSlot) {
        cleanup_retired_slot_raw(rb);
    }

    fn cleanup_d3d11(&mut self, force_all_retired: bool) {
        let gl_hdev = HANDLE(self.gl_hdevice as *mut c_void);
        {
            let (lock, _) = &*self.shared;
            let mut st = lock_unpoisoned(lock);
            let gen = st.generation;
            let consume_fence = st.d3d12_consume_fence.clone();
            for i in 0..NUM_BUFFERS {
                let mut slot = std::mem::take(&mut st.slots[i]);
                Self::cleanup_slot(
                    &mut slot,
                    i,
                    gen,
                    !force_all_retired,
                    consume_fence.as_ref(),
                    &mut st.retired,
                    self.procs.as_ref(),
                    gl_hdev,
                    self.hdc,
                    self.hglrc,
                );
            }
            if force_all_retired {
                while let Some(mut rb) = st.retired.pop_front() {
                    Self::cleanup_retired_slot(&mut rb);
                }
            } else {
                drain_completed_retired(&mut st);
            }
            st.buffers_allocated = false;
            st.d3d12_produce_fence = None;
            st.d3d12_consume_fence = None;
        }

        if self.gl_hdevice != 0 {
            if let Some(procs) = self.procs.as_ref() {
                unsafe {
                    let _ = (procs.wgl_dx_close_device)(gl_hdev);
                }
            }
            self.gl_hdevice = 0;
        }
        self.d3d11_produce_fence = None;
        self.d3d11_consume_fence = None;
        self.d3d11_context = None;
        self.d3d11_device = None;
    }

    fn recover_device(&mut self) -> bool {
        let (target_w, target_h) = {
            let (lock, cvar) = &*self.shared;
            let guard = lock_unpoisoned(lock);
            let guard = match cvar.wait_timeout_while(guard, Duration::from_millis(500), |st| {
                has_non_pinned_in_use_slot(st)
            }) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
            (
                if guard.current_width > 0 {
                    guard.current_width
                } else {
                    1280
                },
                if guard.current_height > 0 {
                    guard.current_height
                } else {
                    720
                },
            )
        };

        self.cleanup_d3d11(false);

        if self.init_d3d11().is_err() {
            return false;
        }
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }
        self.allocate_buffers(target_w, target_h)
    }

    fn init_mpv_render(&mut self) -> Result<()> {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);

            let mut gl_init = mpv_opengl_init_params {
                get_proc_address: Some(mpv_get_gl_proc_address),
                get_proc_address_ctx: std::ptr::null_mut(),
            };
            let mut advanced_control: c_int = 1;
            let api_type = MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void;

            let mut params = [
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_API_TYPE,
                    data: api_type,
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                    data: (&mut gl_init as *mut mpv_opengl_init_params).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_ADVANCED_CONTROL,
                    data: (&mut advanced_control as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];

            let api = self.mpv_client.api();
            let mut ctx: *mut mpv_render_context = std::ptr::null_mut();
            let mut err = (api.render_context_create)(
                &mut ctx,
                self.mpv_client.raw_handle(),
                params.as_mut_ptr(),
            );
            let advanced_control_accepted = err >= 0;
            if err < 0 {
                let mut fallback = [
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_API_TYPE,
                        data: api_type,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                        data: (&mut gl_init as *mut mpv_opengl_init_params).cast(),
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_INVALID,
                        data: std::ptr::null_mut(),
                    },
                ];
                err = (api.render_context_create)(
                    &mut ctx,
                    self.mpv_client.raw_handle(),
                    fallback.as_mut_ptr(),
                );
            }

            if err < 0 || ctx.is_null() {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                return Err(MpvError::Api {
                    code: err,
                    message: format!(
                        "mpv_render_context_create failed: {}",
                        api.error_message(err)
                    ),
                });
            }

            (api.render_context_set_update_callback)(
                ctx,
                Some(on_mpv_render_update),
                self.wake_raw as *mut c_void,
            );
            perf::log(
                "dx.render_ctx",
                &format!("advanced_control_created={advanced_control_accepted}"),
            );
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            self.mpv_gl_ctx = ctx;
            Ok(())
        }
    }

    fn render_loop(&mut self) {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }

        let mut consecutive_recover_failures: u32 = 0;
        let mut pending_frame = false;

        while self.running.load(Ordering::Acquire) {
            let has_retired = {
                let (lock, _) = &*self.shared;
                !lock_unpoisoned(lock).retired.is_empty()
            };
            let timeout = if self.needs_recreate.load(Ordering::Relaxed) || has_retired {
                16
            } else if pending_frame {
                8
            } else {
                INFINITE
            };
            let wait_started = Instant::now();
            unsafe {
                let _ = WaitForSingleObject(self.wake_event.handle(), timeout);
            }
            let wait_us = perf::elapsed_us(wait_started);
            let wake_wall_us = perf::now_wall_us();
            let wake_mono_us = perf::mono_now_us();
            perf::phase("dx.wait", wait_started, 100_000);
            if !self.running.load(Ordering::Acquire) {
                break;
            }

            let mut update_wall_us = 0u64;
            let mut update_us = 0u64;
            let mut update_flags = 0u64;
            let mut slot_wait_us = 0u64;
            let mut info_wall_us = 0u64;
            let mut info_us = 0u64;

            // 1. Check DXGI_ERROR_DEVICE_REMOVED / TDR or explicit recreate request
            let device_removed = match &self.d3d11_device {
                Some(dev) => unsafe { dev.GetDeviceRemovedReason() }.is_err(),
                None => true,
            };
            let recreate_requested = self.needs_recreate.load(Ordering::Acquire);
            if device_removed || recreate_requested {
                if device_removed {
                    eprintln!(
                        "[mpv-dx-bridge] D3D11 device removed/missing; attempting recovery ({}/{MAX_RECOVERY_ATTEMPTS})",
                        consecutive_recover_failures + 1
                    );
                } else {
                    eprintln!(
                        "[mpv-dx-bridge] Recreate requested; rebuilding D3D11/WGL interop ({}/{MAX_RECOVERY_ATTEMPTS})",
                        consecutive_recover_failures + 1
                    );
                }
                let recover_started = Instant::now();
                let recovered = self.recover_device();
                perf::phase("dx.recover", recover_started, 50_000);
                if !recovered {
                    consecutive_recover_failures += 1;
                    if consecutive_recover_failures >= MAX_RECOVERY_ATTEMPTS {
                        eprintln!(
                            "[mpv-dx-bridge] Exceeded max recovery attempts ({MAX_RECOVERY_ATTEMPTS}); stopping render loop."
                        );
                        self.running.store(false, Ordering::Release);
                        break;
                    }
                    self.needs_recreate.store(true, Ordering::Release);
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                consecutive_recover_failures = 0;
                self.needs_recreate.store(false, Ordering::Release);
            }

            // 2. Process atomic resize requests
            let packed = self.pending_resize.swap(0, Ordering::AcqRel);
            if packed != 0 {
                let req_w = (packed >> 32) as u32;
                let req_h = (packed & 0xFFFF_FFFF) as u32;
                let needs_alloc = {
                    let (lock, _) = &*self.shared;
                    let st = lock_unpoisoned(lock);
                    req_w > 0
                        && req_h > 0
                        && (req_w != st.current_width
                            || req_h != st.current_height
                            || !st.buffers_allocated)
                };
                if needs_alloc {
                    let alloc_started = Instant::now();
                    let allocated_ok = self.allocate_buffers(req_w, req_h);
                    perf::phase("dx.allocate", alloc_started, 50_000);
                    if allocated_ok {
                        // Force an immediate re-render of the current frame (even while paused)
                        // into the newly allocated generation so stale old-generation retained
                        // frames are replaced and retired slots drain promptly.
                        pending_frame = true;
                    } else {
                        self.needs_recreate.store(true, Ordering::Release);
                    }
                }
            }

            {
                let (lock, _) = &*self.shared;
                let mut st = lock_unpoisoned(lock);
                drain_completed_retired(&mut st);
            }

            if self.mpv_gl_ctx.is_null() {
                continue;
            }

            let update_started = Instant::now();
            update_wall_us = perf::now_wall_us();
            update_flags =
                unsafe { (self.mpv_client.api().render_context_update)(self.mpv_gl_ctx) };
            update_us = perf::elapsed_us(update_started);
            if (update_flags & MPV_RENDER_UPDATE_FRAME) != 0 {
                pending_frame = true;
            }
            if !pending_frame {
                continue;
            }

            let (allocated, mut buf_idx) = {
                let (lock, _) = &*self.shared;
                let st = lock_unpoisoned(lock);
                if !st.buffers_allocated {
                    (false, None)
                } else {
                    let completed = self
                        .d3d11_consume_fence
                        .as_ref()
                        .map(|f| unsafe { f.GetCompletedValue() })
                        .unwrap_or(u64::MAX);
                    let idx = (0..NUM_BUFFERS).find(|&i| {
                        !st.slots[i].in_use
                            && st.slots[i].gl_registered_obj != 0
                            && completed >= st.slots[i].wgpu_done_fence
                    });
                    (true, idx)
                }
            };
            if !allocated {
                continue;
            }

            if buf_idx.is_none() {
                let slot_wait_started = Instant::now();
                let (lock, cvar) = &*self.shared;
                let guard = lock_unpoisoned(lock);
                let (guard, _) =
                    match cvar.wait_timeout_while(guard, Duration::from_millis(12), |st| {
                        let completed = self
                            .d3d11_consume_fence
                            .as_ref()
                            .map(|f| unsafe { f.GetCompletedValue() })
                            .unwrap_or(u64::MAX);
                        !(0..NUM_BUFFERS).any(|i| {
                            !st.slots[i].in_use
                                && st.slots[i].gl_registered_obj != 0
                                && completed >= st.slots[i].wgpu_done_fence
                        })
                    }) {
                        Ok(v) => v,
                        Err(e) => e.into_inner(),
                    };
                slot_wait_us = perf::elapsed_us(slot_wait_started);
                let completed = self
                    .d3d11_consume_fence
                    .as_ref()
                    .map(|f| unsafe { f.GetCompletedValue() })
                    .unwrap_or(u64::MAX);
                buf_idx = (0..NUM_BUFFERS).find(|&i| {
                    !guard.slots[i].in_use
                        && guard.slots[i].gl_registered_obj != 0
                        && completed >= guard.slots[i].wgpu_done_fence
                });
                // Never fall back to a slot whose wgpu_done_fence has not yet completed:
                // issuing ctx4.Wait(consume_fence, pending) on D3D11 before DX12 submits
                // causes a GPU queue AB-BA deadlock against DX12's Wait(produce_fence).
            }

            let Some(idx) = buf_idx else {
                perf::log("dx.no_slot", "after_wait=true");
                continue;
            };
            pending_frame = false;

            let (
                reg_obj,
                gl_fbo,
                width,
                height,
                gl_internal_format,
                generation,
                render_tex,
                shared_tex,
            ) = {
                let (lock, _) = &*self.shared;
                let st = lock_unpoisoned(lock);
                let s = &st.slots[idx];
                (
                    HANDLE(s.gl_registered_obj as *mut c_void),
                    s.gl_fbo,
                    st.current_width,
                    st.current_height,
                    st.gl_internal_format,
                    st.generation,
                    s.d3d_render_texture.clone(),
                    s.d3d_shared_texture.clone(),
                )
            };

            if reg_obj.is_invalid() {
                continue;
            }

            let Some(procs) = self.procs.as_ref() else {
                continue;
            };

            let mut reg_arr = [reg_obj];
            let lock_started = Instant::now();
            let locked = unsafe {
                (procs.wgl_dx_lock_objects)(
                    HANDLE(self.gl_hdevice as *mut c_void),
                    1,
                    reg_arr.as_mut_ptr(),
                )
            };
            perf::phase("dx.gl_lock", lock_started, 8_000);
            if locked == 0 {
                if self
                    .d3d11_device
                    .as_ref()
                    .map(|dev| unsafe { dev.GetDeviceRemovedReason() }.is_err())
                    .unwrap_or(true)
                {
                    self.needs_recreate.store(true, Ordering::Release);
                    self.wake_event.signal();
                }
                continue;
            }

            let mut fbo = mpv_opengl_fbo {
                fbo: gl_fbo as c_int,
                w: width as c_int,
                h: height as c_int,
                internal_format: gl_internal_format,
            };
            let mut flip: c_int = if self.flip_y.load(Ordering::Acquire) {
                1
            } else {
                0
            };
            let probe_enabled = perf::enabled();
            let no_block = false;
            // Keep target-time blocking enabled by default so frames present on
            // mpv's exact cadence (prevents uneven 24 fps -> 144 Hz fullscreen pacing).
            // The historical `NtSetTimerResolution` stalls are handled by
            // `MPV_HRT=never` in `ffi.rs`.
            let mut block_time: c_int = 1;
            let mut render_params = [
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_OPENGL_FBO,
                    data: (&mut fbo as *mut mpv_opengl_fbo).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_FLIP_Y,
                    data: (&mut flip as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                    data: (&mut block_time as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];

            let mut frame_info = mpv_render_frame_info::default();
            let mut info_rc = 0;
            let mut mpv_t0_us = 0i64;
            if probe_enabled {
                info_wall_us = perf::now_wall_us();
                let info_started = Instant::now();
                let api = self.mpv_client.api();
                let info_param = mpv_render_param {
                    type_: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&mut frame_info as *mut mpv_render_frame_info).cast(),
                };
                info_rc = unsafe {
                    (api.render_context_get_info)(self.mpv_gl_ctx, info_param)
                };
                info_us = perf::elapsed_us(info_started);
                mpv_t0_us = unsafe { (api.get_time_us)(self.mpv_client.raw_handle()) };
            }

            let render_start_wall_us = perf::now_wall_us();
            let render_start_mono_us = perf::mono_now_us();
            let cb_count_start = perf::cb_count();
            let (last_cb_mono_us, last_cb_wall_us) = perf::last_callback_snapshot();
            if probe_enabled {
                perf::mark_render_start();
            }
            let render_started = Instant::now();
            let render_rc = unsafe {
                (self.mpv_client.api().render_context_render)(
                    self.mpv_gl_ctx,
                    render_params.as_mut_ptr(),
                )
            };
            let render_call_done = Instant::now();
            if probe_enabled {
                perf::mark_render_end();
            }
            let cb_count_end = perf::cb_count();
            let unlock_started = Instant::now();
            let unlock_rc = unsafe {
                (procs.wgl_dx_unlock_objects)(
                    HANDLE(self.gl_hdevice as *mut c_void),
                    1,
                    reg_arr.as_mut_ptr(),
                )
            };
            let unlock_us = unlock_started
                .elapsed()
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let total_us = render_started
                .elapsed()
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let render_us = render_call_done
                .duration_since(render_started)
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let end_mono_us = perf::mono_now_us();
            let end_wall_us = perf::now_wall_us();
            perf::phase("dx.render", render_started, 80_000);
            if probe_enabled {
                let mpv_t1_us =
                    unsafe { (self.mpv_client.api().get_time_us)(self.mpv_client.raw_handle()) };
                let target_time_us = target_time_to_us(frame_info.target_time, mpv_t0_us);
                let target_delta_start_us = target_time_us - mpv_t0_us;
                let target_delta_end_us = target_time_us - mpv_t1_us;
                let cb_to_wake_us = if last_cb_mono_us != 0 {
                    wake_mono_us.saturating_sub(last_cb_mono_us)
                } else {
                    0
                };
                let cb_to_start_us = if last_cb_mono_us != 0 {
                    render_start_mono_us.saturating_sub(last_cb_mono_us)
                } else {
                    0
                };
                perf::record_render(perf::RenderSample {
                    seq: 0,
                    wake_wall_us,
                    wake_mono_us,
                    wait_us,
                    update_wall_us,
                    update_us,
                    update_flags,
                    slot_wait_us,
                    info_wall_us,
                    info_us,
                    info_flags: frame_info.flags,
                    target_time_us,
                    render_start_wall_us,
                    render_start_mono_us,
                    render_us,
                    unlock_us,
                    total_us,
                    end_wall_us,
                    end_mono_us,
                    mpv_t0_us,
                    mpv_t1_us,
                    target_delta_start_us,
                    target_delta_end_us,
                    no_block,
                    info_rc,
                    unlock_rc,
                    render_rc,
                    cb_count_start,
                    cb_count_end,
                    last_cb_mono_us,
                    last_cb_wall_us,
                    cb_to_wake_us,
                    cb_to_start_us,
                });
            }
            if render_rc < 0 {
                eprintln!(
                    "[mpv-dx-bridge] mpv_render_context_render failed (rc={render_rc}, fmt=0x{gl_internal_format:x}): {}",
                    self.mpv_client.api().error_message(render_rc)
                );
                if self.use_10bit && gl_internal_format == GL_RGB10_A2 {
                    self.use_10bit = false;
                    let realloc_started = Instant::now();
                    let _ = self.allocate_buffers(width, height);
                    perf::phase("dx.realloc", realloc_started, 50_000);
                    pending_frame = true;
                    self.wake_event.signal();
                }
                continue;
            }

            let copy_started = Instant::now();
            let mut signaled_val = 0u64;
            let mut signal_failed = false;
            if let (Some(ctx4), Some(produce_fence), Some(dst), Some(src)) = (
                &self.d3d11_context,
                &self.d3d11_produce_fence,
                &shared_tex,
                &render_tex,
            ) {
                unsafe {
                    // Slot selection above already verified consume_fence.GetCompletedValue() >= wgpu_done,
                    // so DX12 has finished reading this slot and D3D11 never stalls behind an unsubmitted DX12 fence.
                    ctx4.CopyResource(dst, src);
                    let next_val = {
                        let (lock, _) = &*self.shared;
                        lock_unpoisoned(lock).produce_fence_value.saturating_add(1)
                    };
                    match ctx4.Signal(produce_fence, next_val) {
                        Ok(()) => {
                            {
                                let (lock, _) = &*self.shared;
                                let mut st = lock_unpoisoned(lock);
                                st.produce_fence_value = next_val;
                            }
                            signaled_val = next_val;
                            // Flush outside `self.shared` so a driver/WDDM stall cannot block the UI thread.
                            ctx4.Flush();
                        }
                        Err(e) => {
                            eprintln!(
                                "[mpv-dx-bridge] ID3D11DeviceContext4::Signal failed ({e}); aborting frame and recovering device"
                            );
                            signal_failed = true;
                        }
                    }
                }
            }
            perf::phase("dx.copy", copy_started, 10_000);
            if signal_failed {
                let recover_started = Instant::now();
                let _ = self.recover_device();
                perf::phase("dx.recover", recover_started, 50_000);
                continue;
            }

            let published = {
                let (lock, _) = &*self.shared;
                let mut st = lock_unpoisoned(lock);
                if st.generation == generation
                    && st.slots[idx].wgpu_texture.is_some()
                    && st.slots[idx].wgpu_view.is_some()
                {
                    st.slots[idx].in_use = true;
                    let frame = ImportedVideoFrame {
                        texture: st.slots[idx].wgpu_texture.clone().unwrap(),
                        view: st.slots[idx].wgpu_view.clone().unwrap(),
                        width,
                        height,
                        generation,
                        buffer_index: idx,
                        fence_value: signaled_val,
                        fence_epoch: st.fence_epoch,
                    };
                    // Release an older unconsumed `latest_frame` slot if different from retained
                    if let Some(prev_unconsumed) = st.latest_frame.replace(frame.clone()) {
                        let keep_retained = st
                            .retained_frame
                            .as_ref()
                            .map(|r| {
                                r.generation == prev_unconsumed.generation
                                    && r.buffer_index == prev_unconsumed.buffer_index
                            })
                            .unwrap_or(false);
                        if !keep_retained && prev_unconsumed.generation == st.generation {
                            st.slots[prev_unconsumed.buffer_index].in_use = false;
                        }
                    }
                    Some(frame)
                } else {
                    None
                }
            };

            perf::note_publish(published.is_some());
            if let (Some(cb), Some(frame)) = (&self.on_frame, &published) {
                cb(frame);
            }
        }

        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
        }
    }

    fn teardown(&mut self) {
        unsafe {
            if !self.mpv_gl_ctx.is_null() {
                (self.mpv_client.api().render_context_set_update_callback)(
                    self.mpv_gl_ctx,
                    None,
                    std::ptr::null_mut(),
                );
            }
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
            if !self.mpv_gl_ctx.is_null() {
                (self.mpv_client.api().render_context_free)(self.mpv_gl_ctx);
                self.mpv_gl_ctx = std::ptr::null_mut();
            }
        }

        self.cleanup_d3d11(true);

        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            if !self.hglrc.is_invalid() {
                let _ = wglDeleteContext(self.hglrc);
                self.hglrc = HGLRC::default();
            }
            if !self.hdc.is_invalid() && !self.hwnd.is_invalid() {
                let _ = ReleaseDC(Some(self.hwnd), self.hdc);
                self.hdc = HDC::default();
            }
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if !self.wake_raw.is_null() {
                drop(Arc::from_raw(self.wake_raw));
                self.wake_raw = std::ptr::null();
            }
        }
    }
}

impl Drop for RenderThreadContext {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn cleanup_retired_slot_raw(rb: &mut RetiredSlot) {
    rb.wgpu_view = None;
    rb.wgpu_texture = None;
    if rb.nt_handle != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(rb.nt_handle as *mut c_void));
        }
        rb.nt_handle = 0;
    }
    rb.d3d_shared_texture = None;
    rb.consume_fence = None;
}

fn has_non_pinned_in_use_slot(st: &SharedState) -> bool {
    let retained_idx = st
        .retained_frame
        .as_ref()
        .filter(|f| f.generation == st.generation)
        .map(|f| f.buffer_index);
    let latest_idx = st
        .latest_frame
        .as_ref()
        .filter(|f| f.generation == st.generation)
        .map(|f| f.buffer_index);
    let in_use: [bool; NUM_BUFFERS] = std::array::from_fn(|i| st.slots[i].in_use);
    has_non_pinned_in_use_indices(&in_use, retained_idx, latest_idx)
}

fn has_non_pinned_in_use_indices(
    in_use: &[bool],
    retained_idx: Option<usize>,
    latest_idx: Option<usize>,
) -> bool {
    in_use
        .iter()
        .enumerate()
        .any(|(i, &used)| used && Some(i) != retained_idx && Some(i) != latest_idx)
}

fn target_time_to_us(target_time: i64, mpv_t0_us: i64) -> i64 {
    if target_time <= 0 {
        return 0;
    }
    let as_us_from_ns = target_time / 1000;
    if mpv_t0_us <= 0 {
        return as_us_from_ns;
    }
    // Geometric midpoint between 1x (microseconds) and 1000x (nanoseconds) is sqrt(1000) ~= 31.6.
    if target_time > mpv_t0_us.saturating_mul(32) {
        as_us_from_ns
    } else {
        target_time
    }
}

fn drain_completed_retired(st: &mut SharedState) {
    if st.retired.is_empty() {
        return;
    }
    let fallback_completed = st
        .d3d12_consume_fence
        .as_ref()
        .map(|f| unsafe { f.GetCompletedValue() })
        .unwrap_or(u64::MAX);
    let retained_ref = st
        .retained_frame
        .as_ref()
        .map(|f| (f.generation, f.buffer_index));
    let latest_ref = st
        .latest_frame
        .as_ref()
        .map(|f| (f.generation, f.buffer_index));

    let mut remaining = VecDeque::with_capacity(st.retired.len());
    while let Some(mut slot) = st.retired.pop_front() {
        let slot_id = (slot.generation, slot.index);
        let pinned = retained_ref == Some(slot_id) || latest_ref == Some(slot_id);
        let completed = slot
            .consume_fence
            .as_ref()
            .map(|f| unsafe { f.GetCompletedValue() })
            .unwrap_or(fallback_completed);
        if !pinned && completed >= slot.wgpu_done_fence {
            cleanup_retired_slot_raw(&mut slot);
        } else {
            remaining.push_back(slot);
        }
    }
    st.retired = remaining;
}

fn is_gl_vendor_match(gl_vendor: &str, dxgi_vendor_id: u32) -> bool {
    let v = gl_vendor.to_ascii_lowercase();
    if v.contains("intel") && dxgi_vendor_id == 0x8086 {
        return true;
    }
    if v.contains("nvidia") && dxgi_vendor_id == 0x10DE {
        return true;
    }
    if (v.contains("amd") || v.contains("ati") || v.contains("advanced micro devices"))
        && (dxgi_vendor_id == 0x1002 || dxgi_vendor_id == 0x1022)
    {
        return true;
    }
    false
}

/// Clamps requested `DxBridge` texture dimensions to `[1, min(max_dim, 16384)]` while preserving aspect ratio.
pub fn clamp_dx_dimensions(width: u32, height: u32, max_dim: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let cap = max_dim.clamp(1, 16384);
    if width <= cap && height <= cap {
        return Some((width, height));
    }
    let scale = (cap as f64 / width as f64).min(cap as f64 / height as f64);
    Some((
        ((width as f64 * scale).round() as u32).clamp(1, cap),
        ((height as f64 * scale).round() as u32).clamp(1, cap),
    ))
}

#[cfg(test)]
mod tests {
    use super::{clamp_dx_dimensions, has_non_pinned_in_use_indices, target_time_to_us};

    #[test]
    fn clamp_dx_dimensions_enforces_limit_and_aspect_ratio() {
        assert_eq!(clamp_dx_dimensions(0, 1080, 16384), None);
        assert_eq!(clamp_dx_dimensions(3840, 2160, 16384), Some((3840, 2160)));
        assert_eq!(
            clamp_dx_dimensions(32768, 16384, 16384),
            Some((16384, 8192))
        );
        assert_eq!(clamp_dx_dimensions(16384, 8192, 8192), Some((8192, 4096)));
    }

    #[test]
    fn target_time_to_us_handles_ns_and_us_timebases() {
        assert_eq!(target_time_to_us(0, 8_869_427), 0);
        assert_eq!(target_time_to_us(-5, 8_869_427), 0);
        // Nanoseconds (libmpv v0.41 observed)
        assert_eq!(target_time_to_us(8_910_997_000, 8_869_427), 8_910_997);
        // Microseconds (if a future libmpv ever changes units)
        assert_eq!(target_time_to_us(8_910_997, 8_869_427), 8_910_997);
        // Small mpv_t0_us with target_time >= 2x in microseconds (would misclassify under |diff|)
        assert_eq!(target_time_to_us(2_000, 1_000), 2_000);
        assert_eq!(target_time_to_us(2_000_000, 1_000), 2_000);
        // Fallback when mpv_t0_us is unavailable
        assert_eq!(target_time_to_us(8_910_997_000, 0), 8_910_997);
    }

    #[test]
    fn has_non_pinned_in_use_indices_excludes_retained_and_latest() {
        assert!(!has_non_pinned_in_use_indices(&[false, false, false], None, None));
        assert!(!has_non_pinned_in_use_indices(&[true, false, false], Some(0), None));
        assert!(!has_non_pinned_in_use_indices(&[false, true, false], None, Some(1)));
        assert!(!has_non_pinned_in_use_indices(&[true, true, false], Some(0), Some(1)));
        assert!(has_non_pinned_in_use_indices(&[true, true, true], Some(0), Some(1)));
        assert!(has_non_pinned_in_use_indices(&[true, false, false], None, Some(1)));
    }
}
