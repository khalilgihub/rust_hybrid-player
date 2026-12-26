use super::*;

/// Compute DPI scale factor from a Win32 DPI value (`96` -> `1.0`).
#[inline]
pub fn scale_for_dpi(dpi: u32) -> f64 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f64 / 96.0
    }
}

/// Convert physical pixels to DIPs using Win32 DPI.
#[inline]
pub fn physical_to_dip(px: i32, dpi: u32) -> i32 {
    (px as f64 / scale_for_dpi(dpi)).round() as i32
}

/// Convert DIPs to physical pixels using Win32 DPI.
#[inline]
pub fn dip_to_physical(dip: i32, dpi: u32) -> i32 {
    (dip as f64 * scale_for_dpi(dpi)).round() as i32
}

/// Query the DPI of a window, falling back to `96` if invalid.
pub fn dpi_for_window(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        96
    } else {
        dpi
    }
}

/// Monitor work area and full bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorMetrics {
    pub monitor: RECT,
    pub work: RECT,
}

/// Query `MONITORINFO` for the monitor nearest to `hwnd`.
pub fn monitor_info_for_window(hwnd: HWND) -> Option<MonitorMetrics> {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        Some(MonitorMetrics {
            monitor: mi.rcMonitor,
            work: mi.rcWork,
        })
    } else {
        None
    }
}

/// Query `MONITORINFO` for the monitor nearest to a physical screen point.
pub fn monitor_info_for_point(x: i32, y: i32) -> Option<MonitorMetrics> {
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        Some(MonitorMetrics {
            monitor: mi.rcMonitor,
            work: mi.rcWork,
        })
    } else {
        None
    }
}

/// Compute the client rect for `WM_NCCALCSIZE` (`wParam != 0`) so frameless
/// windows retain zero non-client borders when normal and stay strictly within
/// `monitor_work` when maximized (eliminating Windows' 8px maximized overhang).
pub fn compute_nccalcsize_client_rect(
    proposed: RECT,
    monitor_work: RECT,
    monitor_full: RECT,
    is_maximized: bool,
    is_fullscreen: bool,
) -> RECT {
    if is_fullscreen {
        // Preserve the intentional -1px height optimization used to keep DXGI on
        // DWM Composed:Flip so WM_NCCALCSIZE never reports a client rect taller than the window.
        if proposed.left == monitor_full.left
            && proposed.top == monitor_full.top
            && proposed.right == monitor_full.right
            && proposed.bottom == monitor_full.bottom.saturating_sub(1)
        {
            return proposed;
        }
        return monitor_full;
    }
    if is_maximized {
        return monitor_work;
    }
    proposed
}

/// Logical/physical bounds helper for drag-from-maximize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Active titlebar drag-from-maximize session (`ipc-handlers.js:589-741`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitlebarDragSession {
    pub active: bool,
    pub width: i32,
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
}

/// Compute restored window size during drag-from-maximize.
pub fn compute_drag_restore_size(
    saved_restore: Option<WindowBounds>,
    work_area: RECT,
) -> (i32, i32) {
    let wa_w = (work_area.right - work_area.left).max(1);
    let wa_h = (work_area.bottom - work_area.top).max(1);
    if let Some(src) = saved_restore {
        if src.width > 0 && src.height > 0 {
            return (
                src.width.clamp(MIN_RESTORE_WIDTH.min(wa_w), wa_w),
                src.height.clamp(MIN_RESTORE_HEIGHT.min(wa_h), wa_h),
            );
        }
    }
    let w = ((wa_w as f64) * 0.72).round() as i32;
    let h = ((wa_h as f64) * 0.72).round() as i32;
    (
        w.clamp(MIN_RESTORE_WIDTH.min(wa_w), wa_w),
        h.clamp(MIN_RESTORE_HEIGHT.min(wa_h), wa_h),
    )
}

/// Clamp dragged window bounds to the target monitor work area (`ipc-handlers.js:605-622`).
pub fn clamp_dragged_bounds(desired: WindowBounds, work_area: RECT) -> WindowBounds {
    let wa_w = (work_area.right - work_area.left).max(1);
    let wa_h = (work_area.bottom - work_area.top).max(1);
    let width = desired.width.clamp(MIN_RESTORE_WIDTH.min(wa_w), wa_w);
    let height = desired.height.clamp(MIN_RESTORE_HEIGHT.min(wa_h), wa_h);
    let max_x = work_area.left + wa_w - 40;
    let min_x = work_area.left - width + 40;
    let max_y = work_area.top + wa_h - height.min(TITLEBAR_DRAG_MIN_VISIBLE_HEIGHT);
    let x = desired.x.clamp(min_x, max_x);
    let y = desired.y.clamp(work_area.top, max_y);
    WindowBounds {
        x,
        y,
        width,
        height,
    }
}

/// Compute initial drag-from-maximize bounds and cursor anchor offset.
pub fn compute_drag_from_maximize_start(
    pointer_x: i32,
    pointer_y: i32,
    display_bounds: RECT,
    work_area: RECT,
    saved_restore: Option<WindowBounds>,
) -> (WindowBounds, TitlebarDragSession, f64) {
    let disp_w = (display_bounds.right - display_bounds.left).max(1);
    let cursor_ratio_x = ((pointer_x - display_bounds.left) as f64 / disp_w as f64).clamp(0.0, 1.0);
    let (restore_w, restore_h) = compute_drag_restore_size(saved_restore, work_area);

    let desired = WindowBounds {
        x: (pointer_x as f64 - (restore_w as f64) * cursor_ratio_x).round() as i32,
        y: pointer_y - TITLEBAR_DRAG_VERTICAL_OFFSET,
        width: restore_w,
        height: restore_h,
    };
    let clamped = clamp_dragged_bounds(desired, work_area);
    let offset_x = (pointer_x - clamped.x).clamp(0, (clamped.width - 1).max(0));
    let offset_y = (pointer_y - clamped.y).clamp(0, (clamped.height - 1).max(0));

    let session = TitlebarDragSession {
        active: true,
        width: clamped.width,
        height: clamped.height,
        offset_x,
        offset_y,
    };
    (clamped, session, cursor_ratio_x)
}

/// Clamp non-maximized, non-fullscreen window bounds into the monitor work area (`main.js:1262-1305`).
pub fn clamp_bounds_to_work_area(bounds: WindowBounds, work: RECT) -> WindowBounds {
    let area_w = (work.right - work.left).max(1);
    let area_h = (work.bottom - work.top).max(1);
    let target_w = bounds.width.min(area_w);
    let target_h = bounds.height.min(area_h);
    let max_x = work.left + (area_w - target_w).max(0);
    let max_y = work.top + (area_h - target_h).max(0);
    let clamped_x = bounds.x.clamp(work.left, max_x);
    let clamped_y = bounds.y.clamp(work.top, max_y);
    WindowBounds {
        x: clamped_x,
        y: clamped_y,
        width: target_w,
        height: target_h,
    }
}

pub(super) fn clamp_window_to_work_area(hwnd: HWND, state: &SubclassState) {
    if state.is_fullscreen.load(Ordering::Acquire) {
        return;
    }
    if unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() } {
        return;
    }
    if state.is_clamping_bounds.swap(true, Ordering::AcqRel) {
        return;
    }
    if let (Some(bounds), Some(mon)) = (get_window_bounds(hwnd), monitor_info_for_window(hwnd)) {
        let clamped = clamp_bounds_to_work_area(bounds, mon.work);
        if clamped != bounds {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    clamped.x,
                    clamped.y,
                    clamped.width,
                    clamped.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }
    state.is_clamping_bounds.store(false, Ordering::Release);
}

pub(super) fn get_window_bounds(hwnd: HWND) -> Option<WindowBounds> {
    if unsafe { IsIconic(hwnd).as_bool() } {
        return None;
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
        Some(WindowBounds {
            x: rc.left,
            y: rc.top,
            width: rc.right - rc.left,
            height: rc.bottom - rc.top,
        })
    } else {
        None
    }
}

pub(super) fn get_normal_window_bounds(hwnd: HWND) -> Option<WindowBounds> {
    let wp = capture_window_placement(hwnd)?;
    let rc = wp.rcNormalPosition;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w > 0 && h > 0 {
        return Some(WindowBounds {
            x: rc.left,
            y: rc.top,
            width: w,
            height: h,
        });
    }
    None
}

pub(super) fn capture_window_placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok() {
        Some(wp)
    } else {
        None
    }
}

pub(super) fn bounds_fill_work_or_monitor(bounds: WindowBounds, mon: MonitorMetrics) -> bool {
    if bounds.width <= 0 || bounds.height <= 0 {
        return true;
    }
    let wa_w = (mon.work.right - mon.work.left).max(1);
    let wa_h = (mon.work.bottom - mon.work.top).max(1);
    let rc = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x + bounds.width,
        bottom: bounds.y + bounds.height,
    };
    bounds_cover_monitor(rc, mon.monitor) || (bounds.width >= wa_w - 4 && bounds.height >= wa_h - 4)
}

pub(super) fn compute_default_windowed_bounds(hwnd: HWND, mon: MonitorMetrics) -> WindowBounds {
    let dpi = dpi_for_window(hwnd);
    let wa_w = (mon.work.right - mon.work.left).max(1);
    let wa_h = (mon.work.bottom - mon.work.top).max(1);
    let dip_w = dip_to_physical(DEFAULT_WINDOWED_WIDTH, dpi);
    let dip_h = dip_to_physical(DEFAULT_WINDOWED_HEIGHT, dpi);
    let (rw, rh) = if dip_w <= wa_w - 40 && dip_h <= wa_h - 40 {
        (dip_w, dip_h)
    } else {
        compute_drag_restore_size(None, mon.work)
    };
    WindowBounds {
        x: mon.work.left + (wa_w - rw) / 2,
        y: mon.work.top + (wa_h - rh) / 2,
        width: rw,
        height: rh,
    }
}

pub(super) fn apply_restored_window_bounds(hwnd: HWND, state: &SubclassState) {
    if state.is_fullscreen.load(Ordering::Acquire) {
        return;
    }
    if unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() } {
        return;
    }
    if state.is_clamping_bounds.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(mon) = monitor_info_for_window(hwnd) {
        let cur_valid = get_window_bounds(hwnd).filter(|b| !bounds_fill_work_or_monitor(*b, mon));
        let stored_valid = state
            .restore_bounds
            .lock()
            .ok()
            .and_then(|g| *g)
            .filter(|b| !bounds_fill_work_or_monitor(*b, mon));
        let target = cur_valid
            .or(stored_valid)
            .unwrap_or_else(|| compute_default_windowed_bounds(hwnd, mon));
        let clamped = clamp_bounds_to_work_area(target, mon.work);
        if get_window_bounds(hwnd) != Some(clamped) {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    clamped.x,
                    clamped.y,
                    clamped.width,
                    clamped.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
        if let Ok(mut rb) = state.restore_bounds.lock() {
            *rb = Some(clamped);
        }
    }
    state.is_clamping_bounds.store(false, Ordering::Release);
}

/// Returns `true` when `bounds` matches `monitor` within a 2px tolerance.
#[inline]
pub fn bounds_cover_monitor(bounds: RECT, monitor: RECT) -> bool {
    (bounds.left - monitor.left).abs() <= 2
        && (bounds.top - monitor.top).abs() <= 2
        && (bounds.right - monitor.right).abs() <= 2
        && (bounds.bottom - monitor.bottom).abs() <= 2
}

pub(super) fn window_covers_monitor(hwnd: HWND) -> bool {
    let mut win_rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut win_rc) }.is_err() {
        return false;
    }
    let Some(mon) = monitor_info_for_window(hwnd) else {
        return false;
    };
    bounds_cover_monitor(win_rc, mon.monitor)
}
