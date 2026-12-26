//! Win32 `HWND` subclassing (`SetWindowSubclass`), non-client hit testing,
//! resize/move guards, Aero-zoom, drag-from-maximize, and multi-monitor DPI.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, RedrawWindow,
    ScreenToClient, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RDW_INTERNALPAINT,
    RDW_NOINTERNALPAINT, RDW_VALIDATE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, IsIconic,
    IsZoomed, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos, ShowWindow, GWL_STYLE, HTBOTTOM,
    HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP,
    HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, MINMAXINFO, NCCALCSIZE_PARAMS,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWMAXIMIZED, WINDOWPLACEMENT,
    WM_ACTIVATE, WM_CAPTURECHANGED, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND,
    WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_LBUTTONUP, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_NCPAINT,
    WM_PAINT, WM_SIZE, WM_SIZING, WS_THICKFRAME, WVR_REDRAW,
};

use crate::dwm::{
    apply_native_dwm_window_styles, schedule_native_dwm_window_styles, DwmScheduleGuard, ThemeMode,
    WM_APP_APPLY_DWM_STYLES,
};
use crate::error::{Result, Win32ShellError};
use crate::os_integration::set_high_res_timer;

pub const RESIZE_BORDER_DIP: i32 = 8;
pub const MIN_WINDOW_WIDTH_DIP: i32 = 640;
pub const MIN_WINDOW_HEIGHT_DIP: i32 = 360;
pub const MINI_PLAYER_MIN_WIDTH_DIP: i32 = 300;
pub const MINI_PLAYER_MIN_HEIGHT_DIP: i32 = 170;
pub const MINI_PLAYER_DEFAULT_WIDTH_DIP: i32 = 480;
pub const MINI_PLAYER_DEFAULT_HEIGHT_DIP: i32 = 270;
pub const MINI_PLAYER_MARGIN_DIP: i32 = 24;

// Drag-from-maximize constants matching `ipc-handlers.js:15-18`.
pub const TITLEBAR_DRAG_VERTICAL_OFFSET: i32 = 14;
pub const TITLEBAR_DRAG_MIN_VISIBLE_HEIGHT: i32 = 80;
pub const MIN_RESTORE_WIDTH: i32 = 800;
pub const MIN_RESTORE_HEIGHT: i32 = 500;
pub const DEFAULT_WINDOWED_WIDTH: i32 = 1280;
pub const DEFAULT_WINDOWED_HEIGHT: i32 = 720;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MAXIMIZE: u32 = 0xF030;
const SC_RESTORE: u32 = 0xF120;
const SIZE_MINIMIZED: usize = 1;
const SIZE_MAXIMIZED: usize = 2;

const SUBCLASS_UID: usize = 0x4859_4252; // "HYBR"

mod dpi_resize;
mod hit_test;
mod window_state;

#[cfg(test)]
mod workstream_d_tests;

pub use dpi_resize::{
    bounds_cover_monitor, clamp_bounds_to_work_area, clamp_dragged_bounds,
    compute_drag_from_maximize_start, compute_drag_restore_size, compute_nccalcsize_client_rect,
    dip_to_physical, dpi_for_window, monitor_info_for_point, monitor_info_for_window,
    physical_to_dip, scale_for_dpi, MonitorMetrics, TitlebarDragSession, WindowBounds,
};
pub use hit_test::{resolve_nc_hit_test, unpack_lparam_point, DipRect, HitTestConfig};

use dpi_resize::{
    apply_restored_window_bounds, bounds_fill_work_or_monitor, capture_window_placement,
    clamp_window_to_work_area, compute_default_windowed_bounds, get_normal_window_bounds,
    get_window_bounds, window_covers_monitor,
};
use hit_test::is_cursor_in_max_button;
use window_state::{exit_fullscreen_internal, mark_taskbar_fullscreen, FullscreenExitTarget};

static MODAL_DIALOG_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// Returns `true` while a guarded native modal dialog is open on the UI thread.
pub fn is_modal_dialog_active() -> bool {
    MODAL_DIALOG_DEPTH.load(Ordering::Acquire) > 0
}

/// RAII guard that consumes `WM_PAINT` on the subclassed owner window while a
/// synchronous native modal dialog (such as `IFileOpenDialog`) runs its nested
/// Win32 message loop inside a `winit` event callback.
///
/// While inside any `winit` callback, `EventLoopRunner::should_buffer()` is
/// `true`, which makes `winit`'s `WM_PAINT` handler call
/// `RedrawWindow(hwnd, NULL, 0, RDW_INTERNALPAINT)` on every paint message.
/// That creates an infinite 100% CPU `WM_PAINT` spin loop that starves
/// lower-priority `WM_TIMER` messages inside `IFileOpenDialog` /
/// `SHELLDLL_DefView`, leaving folders like Downloads stuck on "Working on it...".
pub struct ModalDialogPaintGuard {
    owner: Option<HWND>,
}

impl ModalDialogPaintGuard {
    pub fn enter(owner: Option<HWND>) -> Self {
        let prev = MODAL_DIALOG_DEPTH.fetch_add(1, Ordering::AcqRel);
        let owner = owner.filter(|h| !h.0.is_null());
        if prev == 0 {
            if let Some(hwnd) = owner {
                unsafe {
                    let _ =
                        RedrawWindow(Some(hwnd), None, None, RDW_VALIDATE | RDW_NOINTERNALPAINT);
                }
            }
        }
        Self { owner }
    }
}

impl Drop for ModalDialogPaintGuard {
    fn drop(&mut self) {
        let prev = MODAL_DIALOG_DEPTH.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            if let Some(hwnd) = self.owner {
                unsafe {
                    let _ = RedrawWindow(Some(hwnd), None, None, RDW_INTERNALPAINT);
                }
            }
        }
    }
}

/// Events emitted from the Win32 subclass to the application layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShellWindowEvent {
    BoundsAnimating(bool),
    MaximizedChanged(bool),
    FullscreenChanged(bool),
    DpiChanged { dpi: u32, scale_factor: f64 },
    MaxButtonHovered(bool),
    MaxButtonClicked,
    MiniPlayerDoubleClicked,
}

/// Callback invoked for shell window lifecycle events (DPI change, size, close, restore).
pub type ShellEventCallback = Box<dyn FnMut(ShellWindowEvent) + Send>;

/// Shared mutable state accessed by `WM_*` subclass handlers and app code.
pub struct SubclassState {
    pub hwnd: isize,
    pub theme: Mutex<ThemeMode>,
    pub hit_test: Mutex<HitTestConfig>,
    pub is_resizing: AtomicBool,
    pub is_fullscreen: AtomicBool,
    pub updating_fullscreen: AtomicBool,
    pub is_clamping_bounds: AtomicBool,
    pub was_maximized: AtomicBool,
    pub max_button_hovered: AtomicBool,
    pub max_button_pressed: AtomicBool,
    /// Tracks whether the raw `Arc<SubclassState>` registered via `SetWindowSubclass`
    /// is still owned by the subclass proc (reclaimed exactly once by `WM_NCDESTROY` or `Drop`).
    pub subclass_active: AtomicBool,
    pub schedule_guard: Arc<DwmScheduleGuard>,
    pub restore_bounds: Mutex<Option<WindowBounds>>,
    pub drag_session: Mutex<Option<TitlebarDragSession>>,
    pub pre_fullscreen_maximized: AtomicBool,
    pub pre_fullscreen_bounds: Mutex<Option<WindowBounds>>,
    pub pre_fullscreen_wp: Mutex<Option<WINDOWPLACEMENT>>,
    pub is_mini_player: AtomicBool,
    pub pre_mini_fullscreen: AtomicBool,
    pub pre_mini_maximized: AtomicBool,
    pub pre_mini_bounds: Mutex<Option<WindowBounds>>,
    pub last_mini_bounds: Mutex<Option<WindowBounds>>,
    pub on_event: Mutex<Option<ShellEventCallback>>,
}

impl SubclassState {
    pub fn new(hwnd: HWND, theme: ThemeMode) -> Self {
        Self {
            hwnd: hwnd.0 as isize,
            theme: Mutex::new(theme),
            hit_test: Mutex::new(HitTestConfig::default()),
            is_resizing: AtomicBool::new(false),
            is_fullscreen: AtomicBool::new(false),
            updating_fullscreen: AtomicBool::new(false),
            is_clamping_bounds: AtomicBool::new(false),
            was_maximized: AtomicBool::new(false),
            max_button_hovered: AtomicBool::new(false),
            max_button_pressed: AtomicBool::new(false),
            subclass_active: AtomicBool::new(false),
            schedule_guard: Arc::new(DwmScheduleGuard::default()),
            restore_bounds: Mutex::new(None),
            drag_session: Mutex::new(None),
            pre_fullscreen_maximized: AtomicBool::new(false),
            pre_fullscreen_bounds: Mutex::new(None),
            pre_fullscreen_wp: Mutex::new(None),
            is_mini_player: AtomicBool::new(false),
            pre_mini_fullscreen: AtomicBool::new(false),
            pre_mini_maximized: AtomicBool::new(false),
            pre_mini_bounds: Mutex::new(None),
            last_mini_bounds: Mutex::new(None),
            on_event: Mutex::new(None),
        }
    }

    fn emit(&self, ev: ShellWindowEvent) {
        if let Ok(mut cb) = self.on_event.lock() {
            if let Some(f) = cb.as_mut() {
                f(ev);
            }
        }
    }
}

/// Handle owning the installed `SetWindowSubclass` hook and Win32 window operations.
pub struct WindowSubclass {
    hwnd: HWND,
    state: Arc<SubclassState>,
}

impl Drop for WindowSubclass {
    fn drop(&mut self) {
        self.state
            .schedule_guard
            .destroyed
            .store(true, Ordering::Release);
        self.state.schedule_guard.bump_generation();
        set_high_res_timer(false);
        if self.state.subclass_active.swap(false, Ordering::AcqRel) {
            unsafe {
                let removed = RemoveWindowSubclass(self.hwnd, Some(subclass_proc), SUBCLASS_UID);
                if removed.as_bool() {
                    // Subclass was unhooked before WM_NCDESTROY ran; reclaim the raw Arc ref
                    // created by Arc::into_raw in install().
                    drop(Arc::from_raw(Arc::as_ptr(&self.state)));
                }
            }
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        subclass_proc_inner(hwnd, umsg, wparam, lparam, uidsubclass, dwrefdata)
    }))
    .unwrap_or_else(|_| DefSubclassProc(hwnd, umsg, wparam, lparam))
}

unsafe fn subclass_proc_inner(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    if dwrefdata == 0 {
        return DefSubclassProc(hwnd, umsg, wparam, lparam);
    }

    // Borrow Arc without decrementing refcount; WM_NCDESTROY reclaims it.
    let state_ptr = dwrefdata as *const SubclassState;
    let state = &*state_ptr;

    match umsg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let is_fs = state.is_fullscreen.load(Ordering::Acquire);
                let is_max = !is_fs && IsZoomed(hwnd).as_bool();
                if let Some(mon) = monitor_info_for_window(hwnd) {
                    let effective_fs = is_fs
                        && (state.updating_fullscreen.load(Ordering::Acquire)
                            || bounds_cover_monitor(params.rgrc[0], mon.monitor));
                    params.rgrc[0] = compute_nccalcsize_client_rect(
                        params.rgrc[0],
                        mon.work,
                        mon.monitor,
                        is_max,
                        effective_fs,
                    );
                }
                // WVR_REDRAW (0x0300) prevents trailing black resize artifacts.
                LRESULT(WVR_REDRAW as isize)
            } else {
                LRESULT(0)
            }
        }
        WM_NCPAINT => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT if MODAL_DIALOG_DEPTH.load(Ordering::Acquire) > 0 => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCACTIVATE => LRESULT(1),
        WM_ENTERSIZEMOVE => {
            state.is_resizing.store(true, Ordering::Release);
            state
                .schedule_guard
                .is_resizing
                .store(true, Ordering::Release);
            state.emit(ShellWindowEvent::BoundsAnimating(true));
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_SIZING => {
            state.is_resizing.store(true, Ordering::Release);
            state
                .schedule_guard
                .is_resizing
                .store(true, Ordering::Release);
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_EXITSIZEMOVE => {
            state.is_resizing.store(false, Ordering::Release);
            state
                .schedule_guard
                .is_resizing
                .store(false, Ordering::Release);
            let is_mini = state.is_mini_player.load(Ordering::Acquire);
            if !is_mini {
                clamp_window_to_work_area(hwnd, state);
            }
            if !is_mini
                && !state.is_fullscreen.load(Ordering::Acquire)
                && !IsZoomed(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
            {
                if let (Some(b), Some(mon)) =
                    (get_window_bounds(hwnd), monitor_info_for_window(hwnd))
                {
                    if !bounds_fill_work_or_monitor(b, mon) {
                        if let Ok(mut rb) = state.restore_bounds.lock() {
                            *rb = Some(b);
                        }
                    }
                }
            }
            state.emit(ShellWindowEvent::BoundsAnimating(false));
            // CRITICAL: NEVER call SWP_FRAMECHANGED or apply_native_dwm_window_styles here!
            // Recomputing frames tears down the DirectX/DWM backbuffer and causes black flashes.
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCHITTEST => {
            let (screen_x, screen_y) = unpack_lparam_point(lparam.0);
            let mut client_pt = POINT {
                x: screen_x,
                y: screen_y,
            };
            if ScreenToClient(hwnd, &mut client_pt).as_bool() {
                let mut client_rc = RECT::default();
                if GetClientRect(hwnd, &mut client_rc).is_ok() {
                    let dpi = dpi_for_window(hwnd);
                    let local_dip_x = physical_to_dip(client_pt.x, dpi);
                    let local_dip_y = physical_to_dip(client_pt.y, dpi);
                    let win_dip_w = physical_to_dip(client_rc.right - client_rc.left, dpi);
                    let win_dip_h = physical_to_dip(client_rc.bottom - client_rc.top, dpi);

                    let mut cfg = state.hit_test.lock().map(|g| g.clone()).unwrap_or_default();
                    cfg.is_minimized = IsIconic(hwnd).as_bool();
                    cfg.is_fullscreen = state.is_fullscreen.load(Ordering::Acquire);
                    cfg.is_maximized = !cfg.is_fullscreen && IsZoomed(hwnd).as_bool();
                    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                    cfg.is_resizable = (style & (WS_THICKFRAME.0 as isize)) != 0;

                    if let Some(ht) =
                        resolve_nc_hit_test(local_dip_x, local_dip_y, win_dip_w, win_dip_h, &cfg)
                    {
                        if ht != HTMAXBUTTON as isize
                            && state.max_button_hovered.swap(false, Ordering::AcqRel)
                        {
                            state.emit(ShellWindowEvent::MaxButtonHovered(false));
                        }
                        return LRESULT(ht);
                    }
                }
            }
            if state.max_button_hovered.swap(false, Ordering::AcqRel) {
                state.emit(ShellWindowEvent::MaxButtonHovered(false));
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCMOUSEMOVE => {
            let over_max = wparam.0 == HTMAXBUTTON as usize;
            if over_max {
                if !state.max_button_hovered.swap(true, Ordering::AcqRel) {
                    state.emit(ShellWindowEvent::MaxButtonHovered(true));
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            } else if state.max_button_hovered.swap(false, Ordering::AcqRel) {
                state.emit(ShellWindowEvent::MaxButtonHovered(false));
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCMOUSELEAVE => {
            if unsafe { GetAsyncKeyState(0x01) } >= 0 {
                state.max_button_pressed.store(false, Ordering::Release);
            }
            if state.max_button_hovered.swap(false, Ordering::AcqRel) {
                state.emit(ShellWindowEvent::MaxButtonHovered(false));
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCLBUTTONDOWN => {
            if wparam.0 == HTMAXBUTTON as usize {
                state.max_button_pressed.store(true, Ordering::Release);
                return LRESULT(0);
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCLBUTTONUP => {
            if wparam.0 == HTMAXBUTTON as usize
                || (state.max_button_pressed.load(Ordering::Acquire)
                    && is_cursor_in_max_button(hwnd, state))
            {
                if state.max_button_pressed.swap(false, Ordering::AcqRel) {
                    state.emit(ShellWindowEvent::MaxButtonClicked);
                }
                return LRESULT(0);
            }
            state.max_button_pressed.store(false, Ordering::Release);
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            if state.max_button_pressed.swap(false, Ordering::AcqRel)
                && is_cursor_in_max_button(hwnd, state)
            {
                state.emit(ShellWindowEvent::MaxButtonClicked);
                return LRESULT(0);
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCLBUTTONDBLCLK => {
            if wparam.0 == HTMAXBUTTON as usize {
                state.max_button_pressed.store(true, Ordering::Release);
                return LRESULT(0);
            }
            if state.is_mini_player.load(Ordering::Acquire) && wparam.0 == HTCAPTION as usize {
                state.emit(ShellWindowEvent::MiniPlayerDoubleClicked);
                return LRESULT(0);
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            if unsafe { GetAsyncKeyState(0x01) } >= 0 {
                state.max_button_pressed.store(false, Ordering::Release);
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                state.max_button_pressed.store(false, Ordering::Release);
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_SYSCOMMAND => {
            let cmd = (wparam.0 & 0xFFF0) as u32;
            if state.is_mini_player.load(Ordering::Acquire) && cmd == SC_MAXIMIZE {
                return LRESULT(0);
            }
            if state.is_fullscreen.load(Ordering::Acquire) {
                if cmd == SC_RESTORE && !IsIconic(hwnd).as_bool() {
                    exit_fullscreen_internal(hwnd, state, FullscreenExitTarget::Windowed);
                    return LRESULT(0);
                }
                if cmd == SC_MAXIMIZE {
                    exit_fullscreen_internal(hwnd, state, FullscreenExitTarget::Maximized);
                    return LRESULT(0);
                }
            }
            if cmd == SC_MAXIMIZE && !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                let mon = monitor_info_for_window(hwnd);
                let current_valid = get_window_bounds(hwnd)
                    .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)));
                let normal_valid = get_normal_window_bounds(hwnd)
                    .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)));
                if let Ok(mut rb) = state.restore_bounds.lock() {
                    let existing_valid =
                        rb.filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)));
                    *rb = current_valid.or(normal_valid).or(existing_valid);
                }
            }
            if cmd == SC_RESTORE && !IsIconic(hwnd).as_bool() {
                let was_zoomed = IsZoomed(hwnd).as_bool();
                let res = DefSubclassProc(hwnd, umsg, wparam, lparam);
                if !IsIconic(hwnd).as_bool() && !IsZoomed(hwnd).as_bool() {
                    let fills_work = get_window_bounds(hwnd)
                        .zip(monitor_info_for_window(hwnd))
                        .is_some_and(|(b, m)| bounds_fill_work_or_monitor(b, m));
                    if was_zoomed || fills_work {
                        apply_restored_window_bounds(hwnd, state);
                    }
                }
                return res;
            }
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
            state.emit(ShellWindowEvent::DpiChanged {
                dpi: new_dpi,
                scale_factor: scale_for_dpi(new_dpi),
            });
            // Forward to DefSubclassProc so winit's WM_DPICHANGED handler updates
            // Window::scale_factor(), emits ScaleFactorChanged, and applies the suggested rect.
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_APP_APPLY_DWM_STYLES => {
            let expected_gen = wparam.0 as u64;
            if !state.schedule_guard.destroyed.load(Ordering::Acquire)
                && state.schedule_guard.generation.load(Ordering::Acquire) == expected_gen
                && !state.is_fullscreen.load(Ordering::Acquire)
                && !state.is_resizing.load(Ordering::Acquire)
                && !state.updating_fullscreen.load(Ordering::Acquire)
            {
                // Prefer the current theme state so a delayed message can never revert a
                // newer theme set after the message was posted.
                let theme = state
                    .theme
                    .lock()
                    .ok()
                    .map(|t| *t)
                    .unwrap_or_else(|| ThemeMode::from_u8((lparam.0 & 0xFF) as u8));
                let _ = apply_native_dwm_window_styles(hwnd, theme, false, false);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = dpi_for_window(hwnd);
            let (min_w_dip, min_h_dip) = if state.is_mini_player.load(Ordering::Acquire) {
                (MINI_PLAYER_MIN_WIDTH_DIP, MINI_PLAYER_MIN_HEIGHT_DIP)
            } else {
                (MIN_WINDOW_WIDTH_DIP, MIN_WINDOW_HEIGHT_DIP)
            };
            mmi.ptMinTrackSize.x = dip_to_physical(min_w_dip, dpi);
            mmi.ptMinTrackSize.y = dip_to_physical(min_h_dip, dpi);
            if let Some(mon) = monitor_info_for_window(hwnd) {
                let target = if state.is_fullscreen.load(Ordering::Acquire) {
                    mon.monitor
                } else {
                    mon.work
                };
                mmi.ptMaxPosition.x = target.left - mon.monitor.left;
                mmi.ptMaxPosition.y = target.top - mon.monitor.top;
                mmi.ptMaxSize.x = target.right - target.left;
                mmi.ptMaxSize.y = target.bottom - target.top;
            }
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED {
                if let Ok(mut ht) = state.hit_test.lock() {
                    ht.is_minimized = true;
                }
                return DefSubclassProc(hwnd, umsg, wparam, lparam);
            }

            let mut exited_fullscreen = false;
            if !state.updating_fullscreen.load(Ordering::Acquire)
                && state.is_fullscreen.load(Ordering::Acquire)
            {
                let exited = wparam.0 == SIZE_MAXIMIZED || !window_covers_monitor(hwnd);
                if exited {
                    exited_fullscreen = true;
                    state.is_fullscreen.store(false, Ordering::Release);
                    state
                        .schedule_guard
                        .is_fullscreen
                        .store(false, Ordering::Release);
                    state
                        .pre_fullscreen_maximized
                        .store(false, Ordering::Release);
                    if let Ok(mut b) = state.pre_fullscreen_bounds.lock() {
                        *b = None;
                    }
                    if let Ok(mut wp) = state.pre_fullscreen_wp.lock() {
                        *wp = None;
                    }
                    if let Ok(mut ht) = state.hit_test.lock() {
                        ht.is_fullscreen = false;
                        ht.is_minimized = false;
                    }
                    let theme = state.theme.lock().map(|g| *g).unwrap_or_default();
                    mark_taskbar_fullscreen(hwnd, false);
                    let _ = apply_native_dwm_window_styles(hwnd, theme, false, false);
                    schedule_native_dwm_window_styles(
                        hwnd,
                        theme,
                        Arc::clone(&state.schedule_guard),
                        &[50, 150],
                    );
                    state.emit(ShellWindowEvent::FullscreenChanged(false));
                }
            }

            let is_fs = state.is_fullscreen.load(Ordering::Acquire);
            let is_max = !is_fs && IsZoomed(hwnd).as_bool();
            let prev_max = state.was_maximized.swap(is_max, Ordering::AcqRel);
            if let Ok(mut ht) = state.hit_test.lock() {
                ht.is_minimized = false;
                ht.is_fullscreen = is_fs;
                ht.is_maximized = is_max;
            }
            if !state.updating_fullscreen.load(Ordering::Acquire)
                && (prev_max || exited_fullscreen)
                && !is_max
                && !is_fs
            {
                let fills_work = get_window_bounds(hwnd)
                    .zip(monitor_info_for_window(hwnd))
                    .is_some_and(|(b, m)| bounds_fill_work_or_monitor(b, m));
                if fills_work {
                    apply_restored_window_bounds(hwnd, state);
                } else {
                    clamp_window_to_work_area(hwnd, state);
                }
            }
            state.emit(ShellWindowEvent::MaximizedChanged(is_max));
            DefSubclassProc(hwnd, umsg, wparam, lparam)
        }
        WM_NCDESTROY => {
            state
                .schedule_guard
                .destroyed
                .store(true, Ordering::Release);
            state.schedule_guard.bump_generation();
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), uidsubclass);
            let res = DefSubclassProc(hwnd, umsg, wparam, lparam);
            if state.subclass_active.swap(false, Ordering::AcqRel) {
                drop(Arc::from_raw(state_ptr));
            }
            res
        }
        _ => DefSubclassProc(hwnd, umsg, wparam, lparam),
    }
}
