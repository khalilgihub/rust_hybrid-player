use super::*;

/// A rectangle in DIP (device-independent pixel) client coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DipRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl DipRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        self.width > 0
            && self.height > 0
            && px >= self.x
            && py >= self.y
            && px < self.x.saturating_add(self.width)
            && py < self.y.saturating_add(self.height)
    }
}

/// Configuration for `WM_NCHITTEST` resolution in DIP coordinates.
#[derive(Debug, Clone)]
pub struct HitTestConfig {
    pub maximize_button_rect: Option<DipRect>,
    pub exclusions: Vec<DipRect>,
    pub titlebar_drag_rect: Option<DipRect>,
    pub resize_border_dip: i32,
    pub is_maximized: bool,
    pub is_fullscreen: bool,
    pub is_minimized: bool,
    pub is_resizable: bool,
}

impl Default for HitTestConfig {
    fn default() -> Self {
        Self {
            maximize_button_rect: None,
            exclusions: Vec::new(),
            titlebar_drag_rect: None,
            resize_border_dip: RESIZE_BORDER_DIP,
            is_maximized: false,
            is_fullscreen: false,
            is_minimized: false,
            is_resizable: true,
        }
    }
}

/// Pure hit-test evaluator matching `main.js:1639-1697`.
///
/// Precedence:
/// 1. Outside window -> `None`
/// 2. `maximize_button_rect` -> `HTMAXBUTTON` (enables Windows 11 Snap Layouts flyout)
/// 3. `exclusions` (UI controls) -> `HTCLIENT`
/// 4. If maximized or fullscreen: 8-DIP edges -> `HTCLIENT` (locks resize borders);
///    titlebar drag region -> `HTCAPTION` (when maximized) or `HTCLIENT` (when fullscreen)
/// 5. If windowed & resizable: 8-DIP corners/edges (`HTTOPLEFT`..`HTBOTTOMRIGHT`)
/// 6. `titlebar_drag_rect` -> `HTCAPTION`
/// 7. Fallback -> `HTCLIENT`
pub fn resolve_nc_hit_test(
    local_dip_x: i32,
    local_dip_y: i32,
    window_dip_w: i32,
    window_dip_h: i32,
    cfg: &HitTestConfig,
) -> Option<isize> {
    if cfg.is_minimized || window_dip_w <= 0 || window_dip_h <= 0 {
        return None;
    }

    let is_max_or_fs = cfg.is_maximized || cfg.is_fullscreen;
    if !cfg.is_resizable && !is_max_or_fs {
        return None;
    }

    if local_dip_x < 0
        || local_dip_y < 0
        || local_dip_x > window_dip_w
        || local_dip_y > window_dip_h
    {
        return None;
    }

    // Maximize/Restore button takes priority over generic titlebar-controls exclusions
    // (including in fullscreen when the hover titlebar is visible, so clicking Restore exits
    // fullscreen cleanly). Callers clear `maximize_button_rect` when modals/overlays cover it
    // or when the titlebar is auto-hidden.
    if let Some(max_rect) = cfg.maximize_button_rect {
        if max_rect.contains(local_dip_x, local_dip_y) {
            return Some(HTMAXBUTTON as isize);
        }
    }

    if cfg
        .exclusions
        .iter()
        .any(|rect| rect.contains(local_dip_x, local_dip_y))
    {
        return Some(HTCLIENT as isize);
    }

    let border = cfg.resize_border_dip.max(1);
    let left = local_dip_x <= border;
    let right = local_dip_x >= window_dip_w - border;
    let top = local_dip_y <= border;
    let bottom = local_dip_y >= window_dip_h - border;

    if is_max_or_fs {
        if top || left || bottom || right {
            return Some(HTCLIENT as isize);
        }
        if !cfg.is_fullscreen {
            if let Some(drag_rect) = cfg.titlebar_drag_rect {
                if drag_rect.contains(local_dip_x, local_dip_y) {
                    return Some(HTCAPTION as isize);
                }
            }
        }
        return Some(HTCLIENT as isize);
    }

    if top && left {
        return Some(HTTOPLEFT as isize);
    }
    if top && right {
        return Some(HTTOPRIGHT as isize);
    }
    if bottom && left {
        return Some(HTBOTTOMLEFT as isize);
    }
    if bottom && right {
        return Some(HTBOTTOMRIGHT as isize);
    }
    if top {
        return Some(HTTOP as isize);
    }
    if left {
        return Some(HTLEFT as isize);
    }
    if bottom {
        return Some(HTBOTTOM as isize);
    }
    if right {
        return Some(HTRIGHT as isize);
    }

    if let Some(drag_rect) = cfg.titlebar_drag_rect {
        if drag_rect.contains(local_dip_x, local_dip_y) {
            return Some(HTCAPTION as isize);
        }
    }

    Some(HTCLIENT as isize)
}

/// Unpack signed 16-bit `(x, y)` coordinates from Win32 `LPARAM` (`GET_X_LPARAM` / `GET_Y_LPARAM`).
#[inline]
pub fn unpack_lparam_point(lparam: isize) -> (i32, i32) {
    let raw = lparam as u32;
    let x = (raw & 0xFFFF) as u16 as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

pub(super) fn is_cursor_in_max_button(hwnd: HWND, state: &SubclassState) -> bool {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return false;
    }
    if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
        return false;
    }
    let dpi = dpi_for_window(hwnd);
    let dip_x = physical_to_dip(pt.x, dpi);
    let dip_y = physical_to_dip(pt.y, dpi);
    state
        .hit_test
        .lock()
        .ok()
        .and_then(|ht| ht.maximize_button_rect)
        .is_some_and(|r| r.contains(dip_x, dip_y))
}
