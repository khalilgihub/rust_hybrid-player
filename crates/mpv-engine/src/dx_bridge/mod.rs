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
    MPV_RENDER_PARAM_API_TYPE, MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, MPV_RENDER_PARAM_FLIP_Y,
    MPV_RENDER_PARAM_INVALID, MPV_RENDER_PARAM_NEXT_FRAME_INFO, MPV_RENDER_PARAM_OPENGL_FBO,
    MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, MPV_RENDER_UPDATE_FRAME,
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


mod d3d11_wgl;
mod dx12_interop;
/// Opt-in low-overhead DX12/WGL bridge stall and frame-timing diagnostics.
///
/// Enabled only when `HYBRID_PERF_PROBE` names an app perf log path; writes to `<path>.dx`.
pub(crate) mod perf;
mod recovery;
mod render_loop;

#[cfg(test)]
mod tests;

pub use dx12_interop::clamp_dx_dimensions;

use d3d11_wgl::GlProcs;
use dx12_interop::{cleanup_retired_slot_raw, drain_completed_retired};
use render_loop::has_non_pinned_in_use_slot;
#[cfg(test)]
use render_loop::{has_non_pinned_in_use_indices, target_time_to_us};

#[inline]
fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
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
    fatal_tdr: Arc<AtomicBool>,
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
    fatal_tdr: Arc<AtomicBool>,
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
        let fatal_tdr = Arc::new(AtomicBool::new(false));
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
            fatal_tdr: fatal_tdr.clone(),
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
            fatal_tdr,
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

    /// Returns `true` if D3D11/WGL interop recovery hit the fatal TDR limit and stopped rendering.
    pub fn is_fatal_tdr(&self) -> bool {
        self.fatal_tdr.load(Ordering::Acquire)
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

impl Drop for RenderThreadContext {
    fn drop(&mut self) {
        self.teardown();
    }
}
