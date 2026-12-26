//! VLC-style dark filesystem picker drawn with GDI.
//!
//! The dialog is fully custom-drawn (no shell property handlers, no
//! `SysListView32`) so folders that stall the native Explorer dialog open
//! instantly. Only the three text fields are native `EDIT` children; the
//! toolbar, sidebar, icon grid, filter menu and action buttons are painted
//! and hit-tested here.

use super::{build_file_dialog_filters, FileDialogKind};
use hybrid_shaders::ThemeMode;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, IntersectClipRect, InvalidateRect, MonitorFromWindow, RestoreDC, RoundRect,
    SaveDC, ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL,
    FW_SEMIBOLD, HBRUSH, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, NULL_BRUSH,
    NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Diagnostics::Debug::{
    SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, THREAD_ERROR_MODE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETCUEBANNER, EM_SETMARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_LEFT,
    VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Profile, FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

// ─── Control IDs ────────────────────────────────────────────────────────────

const PICKER_PATH_EDIT: usize = 101;
const PICKER_SEARCH_EDIT: usize = 102;
const PICKER_NAME_EDIT: usize = 103;

// ─── Layout (logical pixels at 96 DPI) ──────────────────────────────────────

const HEADER_H: i32 = 56;
const SIDEBAR_W: i32 = 208;
const BOTTOM_H: i32 = 112;
const TOOLBAR_BTN: i32 = 34;
const SIDEBAR_ROW_H: i32 = 34;
const SIDEBAR_SECTION_H: i32 = 30;
const CELL_W: i32 = 126;
const CELL_H: i32 = 124;
const TILE: i32 = 54;

// Drive types (Win32 `GetDriveTypeW` return values).
const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

// ─── Palette (0xRRGGBB) ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PickerPalette {
    is_light: bool,
    bg: u32,
    panel: u32,
    grid: u32,
    input: u32,
    border: u32,
    border_soft: u32,
    text: u32,
    text_strong: u32,
    dim: u32,
    faint: u32,
    hover: u32,
    select: u32,
    tile: u32,
    accent: u32,
    accent_hover: u32,
    frame_border: u32,
}

impl PickerPalette {
    const fn for_theme(theme: ThemeMode) -> Self {
        match theme {
            ThemeMode::Light => Self {
                is_light: true,
                bg: 0xF5F6FA,
                panel: 0xFFFFFF,
                grid: 0xF8F9FC,
                input: 0xFFFFFF,
                border: 0xD0D4E0,
                border_soft: 0xE2E5EE,
                text: 0x1A1A2E,
                text_strong: 0x0F111A,
                dim: 0x4E4E64,
                faint: 0x6E6E86,
                hover: 0xEAECEF,
                select: 0xDCE3F2,
                tile: 0xEEF0F6,
                accent: 0xE50914,
                accent_hover: 0xCC0812,
                frame_border: 0xD0D4E0,
            },
            ThemeMode::Oled => Self {
                is_light: false,
                bg: 0x000000,
                panel: 0x080808,
                grid: 0x050505,
                input: 0x0E0E10,
                border: 0x26262C,
                border_soft: 0x1C1C22,
                text: 0xE8E8ED,
                text_strong: 0xFFFFFF,
                dim: 0xA8A8B2,
                faint: 0x7A7A82,
                hover: 0x1A1A20,
                select: 0x242830,
                tile: 0x141418,
                accent: 0xE50914,
                accent_hover: 0xF41B25,
                frame_border: 0x222228,
            },
            ThemeMode::Dark => Self {
                is_light: false,
                bg: 0x1A1A1F,
                panel: 0x16161A,
                grid: 0x1D1D23,
                input: 0x111114,
                border: 0x30303A,
                border_soft: 0x26262E,
                text: 0xEDEDF2,
                text_strong: 0xFFFFFF,
                dim: 0x9A9AA7,
                faint: 0x6B6B78,
                hover: 0x25252D,
                select: 0x2C3038,
                tile: 0x24242B,
                accent: 0xE50914,
                accent_hover: 0xF41B25,
                frame_border: 0x2E2E36,
            },
        }
    }
}

const C_WHITE: u32 = 0xFFFFFF;
const C_FOLDER: u32 = 0xD9A436;
const C_VIDEO: u32 = 0x4E89E8;
const C_AUDIO: u32 = 0x9B6CE8;
const C_IMAGE: u32 = 0x38A878;
const C_SUBTITLE: u32 = 0xD9822B;
const C_PLAYLIST: u32 = 0xC99E2C;
const C_DOC: u32 = 0x7E8294;

// Segoe MDL2 Assets glyphs.
const G_HOME: &str = "\u{E80F}";
const G_DESKTOP: &str = "\u{E7F4}";
const G_DOWNLOAD: &str = "\u{E896}";
const G_DOCUMENT: &str = "\u{E8A5}";
const G_PHOTO: &str = "\u{E91B}";
const G_MUSIC: &str = "\u{EC4F}";
const G_MOVIES: &str = "\u{E8B2}";
const G_FOLDER: &str = "\u{E8B7}";
const G_DRIVE: &str = "\u{EDA2}";
const G_SUBTITLES: &str = "\u{ED1E}";
const G_PLAYLIST: &str = "\u{EA37}";
const G_BACK: &str = "\u{E76B}";
const G_FORWARD: &str = "\u{E76C}";
const G_UP: &str = "\u{E70E}";
const G_REFRESH: &str = "\u{E72C}";
const G_SEARCH: &str = "\u{E721}";
const G_CHEVRON_DOWN: &str = "\u{E70D}";
const G_CHECK: &str = "\u{E73E}";

// ─── Small helpers ──────────────────────────────────────────────────────────

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Convert `0xRRGGBB` to a Win32 `COLORREF` (`0x00BBGGRR`).
fn cr(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0x0000FF) << 16) | (rgb & 0x00FF00) | ((rgb >> 16) & 0xFF))
}

fn pt_in(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn lp_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = size as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{size} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn file_glyph(name: &str) -> (&'static str, u32) {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "flv" | "m4v" | "wmv" | "mpg" | "mpeg" | "ts"
        | "m2ts" | "mts" | "vob" | "ogv" | "3gp" => (G_MOVIES, C_VIDEO),
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "alac" => {
            (G_MUSIC, C_AUDIO)
        }
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif" | "svg" | "ico" | "tif"
        | "tiff" => (G_PHOTO, C_IMAGE),
        "srt" | "vtt" | "ass" | "ssa" | "sub" | "idx" | "sup" => (G_SUBTITLES, C_SUBTITLE),
        "m3u" | "m3u8" | "pls" | "mpd" => (G_PLAYLIST, C_PLAYLIST),
        _ => (G_DOCUMENT, C_DOC),
    }
}

unsafe fn known_folder(id: &GUID) -> Option<PathBuf> {
    let pwstr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
    let path = pwstr.to_string().ok();
    CoTaskMemFree(Some(pwstr.0 as *const c_void));
    path.filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

// ─── Sidebar ────────────────────────────────────────────────────────────────

enum SidebarRow {
    Section(&'static str),
    Folder {
        label: String,
        path: PathBuf,
        glyph: &'static str,
    },
}

/// Returns whether `GetVolumeInformationW` should be probed for `drive_type`.
/// Skips network shares (`DRIVE_REMOTE`) and optical drives (`DRIVE_CDROM`) to prevent stalls
/// and empty-tray hardware prompts (`AUD-40`).
const fn should_query_volume_info(drive_type: u32) -> bool {
    drive_type != DRIVE_REMOTE && drive_type != DRIVE_CDROM
}

struct ThreadErrorModeGuard {
    previous: THREAD_ERROR_MODE,
    active: bool,
}

impl ThreadErrorModeGuard {
    unsafe fn suppress_critical_errors() -> Self {
        let mut previous = THREAD_ERROR_MODE(0);
        let ok = SetThreadErrorMode(
            SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
            Some(&mut previous),
        )
        .is_ok();
        Self {
            previous,
            active: ok,
        }
    }
}

impl Drop for ThreadErrorModeGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = SetThreadErrorMode(self.previous, None);
            }
        }
    }
}

unsafe fn drive_sidebar_rows() -> Vec<SidebarRow> {
    let _err_mode_guard = ThreadErrorModeGuard::suppress_critical_errors();
    let mask = GetLogicalDrives();
    let mut rows = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let root_w = wide(&root);
        let drive_type = GetDriveTypeW(PCWSTR(root_w.as_ptr()));
        if drive_type == DRIVE_NO_ROOT_DIR {
            continue;
        }
        let mut volume = vec![0u16; 261];
        let mut fs_name = vec![0u16; 32];
        let volume_ok = should_query_volume_info(drive_type)
            && GetVolumeInformationW(
                PCWSTR(root_w.as_ptr()),
                Some(&mut volume),
                None,
                None,
                None,
                Some(&mut fs_name),
            )
            .is_ok();
        let base = match drive_type {
            DRIVE_FIXED => "Local Disk",
            DRIVE_REMOVABLE => "Removable Disk",
            DRIVE_REMOTE => "Network Drive",
            DRIVE_CDROM => "DVD Drive",
            DRIVE_RAMDISK => "RAM Disk",
            _ => "Drive",
        };
        let label = if volume_ok {
            let end = volume.iter().position(|&c| c == 0).unwrap_or(volume.len());
            let v = String::from_utf16_lossy(&volume[..end]);
            let v = v.trim();
            if v.is_empty() {
                base.to_string()
            } else {
                v.to_string()
            }
        } else {
            base.to_string()
        };
        rows.push(SidebarRow::Folder {
            label: format!("{label} ({letter}:)"),
            path: PathBuf::from(root),
            glyph: G_DRIVE,
        });
    }
    rows
}

unsafe fn build_sidebar() -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    rows.push(SidebarRow::Section("Quick access"));
    for (id, label, glyph) in [
        (FOLDERID_Profile, "Home", G_HOME),
        (FOLDERID_Desktop, "Desktop", G_DESKTOP),
        (FOLDERID_Downloads, "Downloads", G_DOWNLOAD),
        (FOLDERID_Documents, "Documents", G_DOCUMENT),
        (FOLDERID_Pictures, "Pictures", G_PHOTO),
        (FOLDERID_Music, "Music", G_MUSIC),
        (FOLDERID_Videos, "Videos", G_MOVIES),
    ] {
        if let Some(path) = known_folder(&id) {
            if seen.insert(path.clone()) {
                rows.push(SidebarRow::Folder {
                    label: label.to_string(),
                    path,
                    glyph,
                });
            }
        }
    }
    let drives = drive_sidebar_rows();
    if !drives.is_empty() {
        rows.push(SidebarRow::Section("This PC"));
        rows.extend(drives);
    }
    rows
}

// ─── Entries ────────────────────────────────────────────────────────────────

struct Entry {
    name: String,
    search_key: String,
    is_dir: bool,
    full_path: PathBuf,
    size_label: String,
    glyph: &'static str,
    glyph_color: u32,
}

// ─── Fonts / brushes ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Default)]
struct Fonts {
    ui: HFONT,
    small: HFONT,
    bold: HFONT,
    glyph: HFONT,
    glyph_small: HFONT,
    glyph_big: HFONT,
}

unsafe fn make_font(scale: f32, px: f32, weight: i32, family: &str) -> HFONT {
    let face = wide(family);
    let height = -((px * scale).round() as i32).max(8);
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
        PCWSTR(face.as_ptr()),
    )
}

impl Fonts {
    unsafe fn create(scale: f32) -> Self {
        Self {
            ui: make_font(scale, 15.0, FW_NORMAL.0 as i32, "Segoe UI"),
            small: make_font(scale, 12.5, FW_NORMAL.0 as i32, "Segoe UI"),
            bold: make_font(scale, 15.0, FW_SEMIBOLD.0 as i32, "Segoe UI"),
            glyph: make_font(scale, 17.0, FW_NORMAL.0 as i32, "Segoe MDL2 Assets"),
            glyph_small: make_font(scale, 12.5, FW_NORMAL.0 as i32, "Segoe MDL2 Assets"),
            glyph_big: make_font(scale, 31.0, FW_NORMAL.0 as i32, "Segoe MDL2 Assets"),
        }
    }

    unsafe fn destroy(&mut self) {
        for font in [
            self.ui,
            self.small,
            self.bold,
            self.glyph,
            self.glyph_small,
            self.glyph_big,
        ] {
            if !font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
        *self = Self::default();
    }
}

struct Brushes {
    input: HBRUSH,
}

impl Brushes {
    unsafe fn create(palette: PickerPalette) -> Self {
        Self {
            input: CreateSolidBrush(cr(palette.input)),
        }
    }

    unsafe fn destroy(&mut self) {
        if !self.input.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(self.input.0));
        }
        self.input = HBRUSH::default();
    }
}

// ─── State ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Path,
    Search,
    Grid,
    Name,
    Filter,
    Open,
    Cancel,
}

impl Focus {
    fn next(self, back: bool) -> Self {
        const ORDER: [Focus; 7] = [
            Focus::Path,
            Focus::Search,
            Focus::Grid,
            Focus::Name,
            Focus::Filter,
            Focus::Open,
            Focus::Cancel,
        ];
        let pos = ORDER.iter().position(|&f| f == self).unwrap_or(3);
        if back {
            ORDER[(pos + ORDER.len() - 1) % ORDER.len()]
        } else {
            ORDER[(pos + 1) % ORDER.len()]
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hover {
    None,
    Back,
    Forward,
    Up,
    Refresh,
    Grid(usize),
    Scrollbar,
    Sidebar(usize),
    Filter,
    Open,
    Cancel,
    FilterItem(usize),
}

#[derive(Clone, Copy)]
struct ScrollDrag {
    start_y: i32,
    start_scroll: i32,
}

struct PickerState {
    kind: FileDialogKind,
    folder_mode: bool,
    hwnd: HWND,
    path_edit: HWND,
    search_edit: HWND,
    name_edit: HWND,
    current_dir: PathBuf,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    selection: Vec<usize>,
    anchor: Option<usize>,
    focus_entry: Option<usize>,
    focus: Focus,
    search: String,
    filter_names: Vec<String>,
    filter_exts: Vec<Option<Vec<String>>>,
    filter_idx: usize,
    filter_open: bool,
    scroll: i32,
    hover: Hover,
    scroll_drag: Option<ScrollDrag>,
    history: Vec<PathBuf>,
    history_idx: usize,
    sidebar: Vec<SidebarRow>,
    scale: f32,
    client_w: i32,
    client_h: i32,
    result: Vec<PathBuf>,
    fonts: Fonts,
    brushes: Brushes,
    palette: PickerPalette,
    mouse_tracked: bool,
    suppress_search: bool,
    close_requested: bool,
    done: bool,
}

impl Drop for PickerState {
    fn drop(&mut self) {
        unsafe {
            self.fonts.destroy();
            self.brushes.destroy();
        }
    }
}

impl PickerState {
    fn mul(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    fn new(kind: FileDialogKind, scale: f32, start_dir: PathBuf, theme: ThemeMode) -> Box<Self> {
        let filters = build_file_dialog_filters(kind);
        let mut filter_names: Vec<String> = filters
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
        let mut filter_exts: Vec<Option<Vec<String>>> = Vec::new();
        for (_, spec) in &filters {
            if *spec == "*.*" {
                filter_exts.push(None);
            } else {
                let exts: Vec<String> = spec
                    .split(';')
                    .map(|part| {
                        part.trim()
                            .trim_start_matches("*.")
                            .trim_start_matches('*')
                            .to_ascii_lowercase()
                    })
                    .filter(|ext| !ext.is_empty() && ext != "*")
                    .collect();
                filter_exts.push(Some(exts));
            }
        }
        if filter_names.is_empty() {
            filter_names.push("Folders".to_string());
            filter_exts.push(None);
        }
        let sidebar = unsafe { build_sidebar() };
        Box::new(Self {
            kind,
            folder_mode: kind.is_folder(),
            hwnd: HWND::default(),
            path_edit: HWND::default(),
            search_edit: HWND::default(),
            name_edit: HWND::default(),
            current_dir: start_dir.clone(),
            entries: Vec::new(),
            visible: Vec::new(),
            selection: Vec::new(),
            anchor: None,
            focus_entry: None,
            focus: Focus::Grid,
            search: String::new(),
            filter_names,
            filter_exts,
            filter_idx: 0,
            filter_open: false,
            scroll: 0,
            hover: Hover::None,
            scroll_drag: None,
            history: vec![start_dir],
            history_idx: 0,
            sidebar,
            scale,
            client_w: 1000,
            client_h: 660,
            result: Vec::new(),
            fonts: Fonts::default(),
            brushes: Brushes {
                input: HBRUSH::default(),
            },
            palette: PickerPalette::for_theme(theme),
            mouse_tracked: false,
            suppress_search: false,
            close_requested: false,
            done: false,
        })
    }

    unsafe fn ensure_resources(&mut self) {
        if self.fonts.ui.0.is_null() {
            self.fonts = Fonts::create(self.scale);
        }
        if self.brushes.input.0.is_null() {
            self.brushes = Brushes::create(self.palette);
        }
    }

    unsafe fn create_controls(&mut self) -> bool {
        self.path_edit = create_edit(self.hwnd, PICKER_PATH_EDIT, self.fonts.ui, "Enter a path");
        self.search_edit = create_edit(self.hwnd, PICKER_SEARCH_EDIT, self.fonts.ui, "Search");
        self.name_edit = create_edit(self.hwnd, PICKER_NAME_EDIT, self.fonts.ui, "");
        for hwnd in [self.path_edit, self.search_edit, self.name_edit] {
            if hwnd.0.is_null() {
                return false;
            }
            let margins = ((8i32 << 16) | 8i32) as isize;
            let _ = SendMessageW(
                hwnd,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(margins)),
            );
        }
        true
    }

    unsafe fn layout(&mut self, width: i32, height: i32) {
        self.client_w = width.max(1);
        self.client_h = height.max(1);
        let sc = self.scale;
        let m = |v: i32| (v as f32 * sc).round() as i32;

        let btn = m(TOOLBAR_BTN);
        let gap = m(6);
        let pad = m(12);
        let ty = (m(HEADER_H) - btn) / 2;
        let search_w = m(210).min((width / 3).max(m(130)));
        let search_x = width - pad - search_w;
        let path_x = pad + 4 * btn + 3 * gap + m(10);
        let path_w = (search_x - gap - path_x).max(m(60));

        let name_x = m(104);
        let open_w = m(110);
        let open_x = width - pad - open_w;
        let row1_y = height - m(BOTTOM_H) + m(14);
        let row1_h = m(30);
        let edit_w = (open_x - gap - name_x - m(2)).max(m(60));
        let row2_y = row1_y + m(36);
        let row2_h = m(28);
        let _ = (row2_y, row2_h);

        let set = |hwnd: HWND, x: i32, y: i32, w: i32, h: i32| {
            if !hwnd.0.is_null() {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    w.max(1),
                    h.max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        };
        set(
            self.path_edit,
            path_x + m(2),
            ty + m(2),
            path_w - m(4),
            btn - m(4),
        );
        set(
            self.search_edit,
            search_x + m(30),
            ty + m(2),
            search_w - m(32),
            btn - m(4),
        );
        set(
            self.name_edit,
            name_x + m(2),
            row1_y + m(2),
            edit_w - m(4),
            row1_h - m(4),
        );
        self.clamp_scroll();
    }

    unsafe fn invalidate(&self) {
        let _ = InvalidateRect(Some(self.hwnd), None, false);
    }

    unsafe fn show_dir(&mut self, dir: &Path) {
        self.current_dir = dir.to_path_buf();
        picker_set_text(self.path_edit, &dir.to_string_lossy());
        self.suppress_search = true;
        picker_set_text(self.search_edit, "");
        self.suppress_search = false;
        self.search.clear();
        self.selection.clear();
        self.anchor = None;
        self.focus_entry = None;
        self.scroll = 0;
        self.filter_open = false;
        self.load_dir();
        picker_set_text(self.name_edit, "");
        self.invalidate();
    }

    unsafe fn navigate_to(&mut self, dir: &Path, record: bool) {
        if !dir.is_dir() {
            return;
        }
        let dir = dir.to_path_buf();
        if record && self.history.get(self.history_idx) != Some(&dir) {
            self.history.truncate(self.history_idx + 1);
            self.history.push(dir.clone());
            self.history_idx = self.history.len() - 1;
        }
        self.show_dir(&dir);
    }

    unsafe fn go_back(&mut self) {
        if self.history_idx > 0 {
            self.history_idx -= 1;
            let path = self.history[self.history_idx].clone();
            self.show_dir(&path);
        }
    }

    unsafe fn go_forward(&mut self) {
        if self.history_idx + 1 < self.history.len() {
            self.history_idx += 1;
            let path = self.history[self.history_idx].clone();
            self.show_dir(&path);
        }
    }

    unsafe fn go_up(&mut self) {
        if let Some(parent) = self.current_dir.parent() {
            let parent = parent.to_path_buf();
            self.navigate_to(&parent, true);
        }
    }

    unsafe fn refresh(&mut self) {
        let dir = self.current_dir.clone();
        self.show_dir(&dir);
    }

    unsafe fn submit_path(&mut self) {
        let text = picker_get_text(self.path_edit);
        let trimmed = text.trim().trim_matches('"');
        if trimmed.is_empty() {
            return;
        }
        let path = PathBuf::from(trimmed);
        let full = if path.is_absolute() {
            path
        } else {
            self.current_dir.join(path)
        };
        if hybrid_core::media_scanner::is_unc_or_network_path(&full.to_string_lossy()) {
            return;
        }
        if full.is_dir() {
            self.navigate_to(&full, true);
        } else if full.is_file() && !self.folder_mode {
            self.finish(vec![full]);
        }
    }

    unsafe fn load_dir(&mut self) {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

        self.entries.clear();
        // Guard against UNC/SMB paths blocking the UI thread indefinitely.
        if hybrid_core::media_scanner::is_unc_or_network_path(&self.current_dir.to_string_lossy()) {
            self.recompute_visible();
            return;
        }
        const MAX_PICKER_ENTRIES: usize = 10_000;
        let exts = self.filter_exts.get(self.filter_idx).cloned().flatten();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for item in read_dir.flatten().take(MAX_PICKER_ENTRIES) {
                let path = item.path();
                let name = item.file_name().to_string_lossy().into_owned();
                // Prefer WIN32_FIND_DATAW attributes (zero extra syscalls); only follow
                // `fs::metadata` for reparse points/symlinks so NTFS junctions appear as folders.
                let entry_meta = item.metadata().ok();
                let attrs = entry_meta
                    .as_ref()
                    .map(|m| m.file_attributes())
                    .unwrap_or(0);
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                    || item.file_type().map(|t| t.is_symlink()).unwrap_or(false);
                let (is_dir, file_size) = if is_reparse {
                    if let Ok(target_meta) = std::fs::metadata(&path) {
                        (target_meta.is_dir(), target_meta.len())
                    } else {
                        ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0, 0)
                    }
                } else if let Some(ref m) = entry_meta {
                    (
                        m.is_dir() || (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0,
                        m.len(),
                    )
                } else {
                    (item.file_type().map(|t| t.is_dir()).unwrap_or(false), 0)
                };
                if !is_dir {
                    if self.folder_mode {
                        continue;
                    }
                    if let Some(exts) = &exts {
                        let ext = path
                            .extension()
                            .map(|e| e.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if !exts.iter().any(|candidate| candidate == &ext) {
                            continue;
                        }
                    }
                }
                let (glyph, glyph_color, size_label) = if is_dir {
                    (G_FOLDER, C_FOLDER, "Folder".to_string())
                } else {
                    let (glyph, color) = file_glyph(&name);
                    (glyph, color, format_size(file_size))
                };
                let search_key = name.to_lowercase();
                self.entries.push(Entry {
                    name,
                    search_key,
                    is_dir,
                    full_path: path,
                    size_label,
                    glyph,
                    glyph_color,
                });
            }
        }
        self.entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.search_key.cmp(&b.search_key))
        });
        self.recompute_visible();
    }

    fn recompute_visible(&mut self) {
        let needle = self.search.trim().to_lowercase();
        self.visible = if needle.is_empty() {
            (0..self.entries.len()).collect()
        } else {
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.search_key.contains(&needle))
                .map(|(idx, _)| idx)
                .collect()
        };
        self.selection.clear();
        self.anchor = None;
        self.focus_entry = None;
        self.scroll = 0;
    }

    unsafe fn update_name_from_selection(&mut self) {
        if self.selection.len() == 1 {
            if let Some(entry) = self
                .selection
                .first()
                .and_then(|&idx| self.entries.get(idx))
            {
                picker_set_text(self.name_edit, &entry.name);
                return;
            }
        }
        picker_set_text(self.name_edit, "");
    }

    unsafe fn click_entry(&mut self, idx: usize, ctrl: bool, shift: bool) {
        let multi = self.kind.is_multi() && !self.folder_mode;
        let ctrl = ctrl && multi;
        let shift = shift && multi;
        let Some(pos) = self.visible.iter().position(|&i| i == idx) else {
            return;
        };
        if shift {
            let anchor_pos = self
                .anchor
                .and_then(|anchor| self.visible.iter().position(|&i| i == anchor))
                .unwrap_or(pos);
            let (lo, hi) = if anchor_pos <= pos {
                (anchor_pos, pos)
            } else {
                (pos, anchor_pos)
            };
            self.selection = self.visible[lo..=hi].to_vec();
            if self.anchor.is_none() {
                self.anchor = Some(idx);
            }
        } else if ctrl {
            if let Some(pos) = self.selection.iter().position(|&i| i == idx) {
                self.selection.remove(pos);
            } else {
                self.selection.push(idx);
            }
            self.anchor = Some(idx);
        } else {
            self.selection = vec![idx];
            self.anchor = Some(idx);
        }
        self.focus_entry = Some(idx);
        self.update_name_from_selection();
        self.invalidate();
    }

    unsafe fn activate_entry(&mut self, idx: usize, open_file: bool) {
        let Some(entry) = self.entries.get(idx) else {
            return;
        };
        if entry.is_dir {
            let path = entry.full_path.clone();
            self.navigate_to(&path, true);
        } else if open_file {
            let path = entry.full_path.clone();
            self.finish(vec![path]);
        }
    }

    unsafe fn finish(&mut self, paths: Vec<PathBuf>) {
        self.result = paths;
        self.close_requested = true;
    }

    unsafe fn do_open(&mut self) {
        let typed = picker_get_text(self.name_edit);
        let typed = typed.trim();
        let mut results: Vec<PathBuf> = Vec::new();
        if !typed.is_empty() {
            let parts: Vec<&str> = if self.kind.is_multi() {
                typed.split(';').collect()
            } else {
                vec![typed]
            };
            for part in &parts {
                let part = part.trim().trim_matches('"');
                if part.is_empty() {
                    continue;
                }
                let raw = PathBuf::from(part);
                let full = if raw.is_absolute() {
                    raw
                } else {
                    self.current_dir.join(raw)
                };
                if hybrid_core::media_scanner::is_unc_or_network_path(&full.to_string_lossy()) {
                    continue;
                }
                if self.folder_mode {
                    if full.is_dir() {
                        results.push(full);
                    }
                } else if full.is_file() {
                    results.push(full);
                } else if full.is_dir() && parts.len() == 1 {
                    self.navigate_to(&full, true);
                    return;
                }
            }
            if results.is_empty() {
                return;
            }
            self.finish(results);
            return;
        }

        if self.folder_mode {
            if let Some(entry) = self
                .selection
                .first()
                .and_then(|&idx| self.entries.get(idx))
            {
                if entry.is_dir {
                    let path = entry.full_path.clone();
                    self.finish(vec![path]);
                    return;
                }
            }
            let current = self.current_dir.clone();
            self.finish(vec![current]);
            return;
        }

        let files: Vec<PathBuf> = self
            .selection
            .iter()
            .filter_map(|&idx| self.entries.get(idx))
            .filter(|entry| !entry.is_dir)
            .map(|entry| entry.full_path.clone())
            .collect();
        if files.is_empty() {
            if self.selection.len() == 1 {
                let dir = self
                    .entries
                    .get(self.selection[0])
                    .filter(|entry| entry.is_dir)
                    .map(|entry| entry.full_path.clone());
                if let Some(dir) = dir {
                    self.navigate_to(&dir, true);
                }
            }
            return;
        }
        self.finish(files);
    }

    unsafe fn cycle_focus(&mut self, back: bool) {
        let next = self.focus.next(back);
        self.set_focus_kind(next);
    }

    unsafe fn set_focus_kind(&mut self, focus: Focus) {
        self.focus = focus;
        if focus != Focus::Filter {
            self.filter_open = false;
        }
        match focus {
            Focus::Path => {
                let _ = SetFocus(Some(self.path_edit));
            }
            Focus::Search => {
                let _ = SetFocus(Some(self.search_edit));
            }
            Focus::Name => {
                let _ = SetFocus(Some(self.name_edit));
            }
            _ => {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
        self.invalidate();
    }
}

impl PickerState {
    fn path_rect(&self) -> RECT {
        let w = self.client_w;
        let btn = self.mul(TOOLBAR_BTN);
        let gap = self.mul(6);
        let pad = self.mul(12);
        let ty = (self.mul(HEADER_H) - btn) / 2;
        let search_w = self.mul(210).min((w / 3).max(self.mul(130)));
        let search_x = w - pad - search_w;
        let path_x = pad + 4 * btn + 3 * gap + self.mul(10);
        let path_w = (search_x - gap - path_x).max(self.mul(60));
        rect(path_x, ty, path_w, btn)
    }

    fn search_rect(&self) -> RECT {
        let w = self.client_w;
        let btn = self.mul(TOOLBAR_BTN);
        let pad = self.mul(12);
        let ty = (self.mul(HEADER_H) - btn) / 2;
        let search_w = self.mul(210).min((w / 3).max(self.mul(130)));
        rect(w - pad - search_w, ty, search_w, btn)
    }

    fn nav_buttons(&self) -> [(Hover, RECT, &'static str, bool); 4] {
        let btn = self.mul(TOOLBAR_BTN);
        let gap = self.mul(6);
        let pad = self.mul(12);
        let ty = (self.mul(HEADER_H) - btn) / 2;
        [
            (
                Hover::Back,
                rect(pad, ty, btn, btn),
                G_BACK,
                self.history_idx > 0,
            ),
            (
                Hover::Forward,
                rect(pad + btn + gap, ty, btn, btn),
                G_FORWARD,
                self.history_idx + 1 < self.history.len(),
            ),
            (
                Hover::Up,
                rect(pad + 2 * (btn + gap), ty, btn, btn),
                G_UP,
                self.current_dir.parent().is_some(),
            ),
            (
                Hover::Refresh,
                rect(pad + 3 * (btn + gap), ty, btn, btn),
                G_REFRESH,
                true,
            ),
        ]
    }

    fn bottom_top(&self) -> i32 {
        self.client_h - self.mul(BOTTOM_H)
    }

    fn name_rect(&self) -> RECT {
        let gap = self.mul(6);
        let pad = self.mul(12);
        let open_w = self.mul(110);
        let name_x = self.mul(104);
        let row1_y = self.bottom_top() + self.mul(14);
        let edit_w = (self.client_w - pad - open_w - gap - name_x - self.mul(2)).max(self.mul(60));
        rect(name_x, row1_y, edit_w, self.mul(30))
    }

    fn open_rect(&self) -> RECT {
        let pad = self.mul(12);
        let row1_y = self.bottom_top() + self.mul(14);
        rect(
            self.client_w - pad - self.mul(110),
            row1_y,
            self.mul(110),
            self.mul(30),
        )
    }

    fn cancel_rect(&self) -> RECT {
        let pad = self.mul(12);
        let row2_y = self.bottom_top() + self.mul(50);
        rect(
            self.client_w - pad - self.mul(110),
            row2_y,
            self.mul(110),
            self.mul(28),
        )
    }

    fn filter_rect(&self) -> RECT {
        let row2_y = self.bottom_top() + self.mul(50);
        rect(self.mul(112), row2_y, self.mul(260), self.mul(28))
    }

    fn grid_rect(&self) -> RECT {
        let left = self.mul(SIDEBAR_W) + 1;
        rect(
            left,
            self.mul(HEADER_H),
            self.client_w - left,
            self.bottom_top() - self.mul(HEADER_H),
        )
    }

    fn grid_inner(&self) -> RECT {
        let grid = self.grid_rect();
        let pad = self.mul(14);
        let right_pad = self.mul(20);
        RECT {
            left: grid.left + pad,
            top: grid.top + pad,
            right: (grid.right - right_pad).max(grid.left + pad + 1),
            bottom: (grid.bottom - pad).max(grid.top + pad + 1),
        }
    }

    fn cols(&self) -> usize {
        let inner = self.grid_inner();
        let cell_w = self.mul(CELL_W).max(1);
        (((inner.right - inner.left).max(1) / cell_w).max(1)) as usize
    }

    fn cell_rect_pos(&self, pos: usize) -> RECT {
        let inner = self.grid_inner();
        let cols = self.cols().max(1);
        let row = pos / cols;
        let col = pos % cols;
        rect(
            inner.left + col as i32 * self.mul(CELL_W),
            inner.top + row as i32 * self.mul(CELL_H) - self.scroll,
            self.mul(CELL_W),
            self.mul(CELL_H),
        )
    }

    fn cell_at(&self, x: i32, y: i32) -> Option<usize> {
        let inner = self.grid_inner();
        if y < inner.top || y >= inner.bottom || x < inner.left || x >= inner.right {
            return None;
        }
        let cols = self.cols().max(1);
        let cell_w = self.mul(CELL_W).max(1);
        let col = ((x - inner.left) / cell_w) as usize;
        if col >= cols {
            return None;
        }
        let row = ((y - inner.top + self.scroll).max(0) / self.mul(CELL_H).max(1)) as usize;
        let pos = row * cols + col;
        if pos < self.visible.len() {
            Some(pos)
        } else {
            None
        }
    }

    fn scroll_max(&self) -> i32 {
        let inner = self.grid_inner();
        let cols = self.cols().max(1);
        let rows = self.visible.len().div_ceil(cols) as i32;
        (rows * self.mul(CELL_H) - (inner.bottom - inner.top)).max(0)
    }

    fn clamp_scroll(&mut self) {
        let max = self.scroll_max();
        self.scroll = self.scroll.clamp(0, max);
    }

    fn ensure_visible(&mut self, pos: usize) {
        let inner = self.grid_inner();
        let cell = self.cell_rect_pos(pos);
        if cell.top < inner.top {
            self.scroll -= inner.top - cell.top;
        } else if cell.bottom > inner.bottom {
            self.scroll += cell.bottom - inner.bottom;
        }
        self.clamp_scroll();
    }

    fn scrollbar_rect(&self) -> RECT {
        let grid = self.grid_rect();
        let width = self.mul(10);
        RECT {
            left: grid.right - width - self.mul(4),
            top: grid.top + self.mul(10),
            right: grid.right - self.mul(4),
            bottom: grid.bottom - self.mul(10),
        }
    }

    fn thumb_height(&self, track_h: i32, visible_h: i32, max: i32) -> i32 {
        let total = visible_h.saturating_add(max).max(1);
        let height = (track_h as i64 * visible_h as i64 / total as i64) as i32;
        height.max(self.mul(28)).min(track_h)
    }

    fn scrollbar_thumb(&self) -> Option<RECT> {
        let max = self.scroll_max();
        if max <= 0 {
            return None;
        }
        let track = self.scrollbar_rect();
        let track_h = (track.bottom - track.top).max(1);
        let inner = self.grid_inner();
        let visible_h = (inner.bottom - inner.top).max(1);
        let thumb_h = self.thumb_height(track_h, visible_h, max);
        let travel = (track_h - thumb_h).max(1);
        let y = track.top + (self.scroll as i64 * travel as i64 / max as i64) as i32;
        Some(rect(track.left, y, track.right - track.left, thumb_h))
    }

    fn sidebar_row_rects(&self) -> Vec<(usize, RECT)> {
        let mut rows = Vec::new();
        let mut y = self.mul(HEADER_H) + self.mul(10);
        for (idx, row) in self.sidebar.iter().enumerate() {
            let h = match row {
                SidebarRow::Section(_) => self.mul(SIDEBAR_SECTION_H),
                SidebarRow::Folder { .. } => self.mul(SIDEBAR_ROW_H),
            };
            rows.push((idx, rect(0, y, self.mul(SIDEBAR_W), h)));
            y += h;
        }
        rows
    }

    fn sidebar_at(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || x >= self.mul(SIDEBAR_W) || y < self.mul(HEADER_H) || y >= self.bottom_top() {
            return None;
        }
        for (idx, rc) in self.sidebar_row_rects() {
            if pt_in(&rc, x, y) {
                if matches!(self.sidebar.get(idx), Some(SidebarRow::Folder { .. })) {
                    return Some(idx);
                }
                return None;
            }
        }
        None
    }

    fn filter_popup_rect(&self) -> RECT {
        let filter = self.filter_rect();
        let row_h = self.mul(28);
        let popup_h = self.mul(8) + self.filter_names.len() as i32 * row_h;
        let popup_w = (filter.right - filter.left).max(self.mul(200));
        // Open over the icon grid, ending above the filename row. A popup
        // below the filter would be clipped and one anchored to the filter
        // would be covered by the native filename edit.
        let bottom = self.name_rect().top - self.mul(4);
        let top = (bottom - popup_h).max(self.mul(HEADER_H) + self.mul(8));
        rect(filter.left, top, popup_w, bottom - top)
    }

    fn filter_item_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.filter_open {
            return None;
        }
        let popup = self.filter_popup_rect();
        if !pt_in(&popup, x, y) {
            return None;
        }
        let row_h = self.mul(28).max(1);
        let idx = ((y - popup.top - self.mul(4)) / row_h).max(0) as usize;
        if idx < self.filter_names.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> Hover {
        if self.filter_open {
            if let Some(idx) = self.filter_item_at(x, y) {
                return Hover::FilterItem(idx);
            }
            return Hover::None;
        }
        for (hover, rc, _, enabled) in self.nav_buttons() {
            if enabled && pt_in(&rc, x, y) {
                return hover;
            }
        }
        if pt_in(&self.open_rect(), x, y) {
            return Hover::Open;
        }
        if pt_in(&self.cancel_rect(), x, y) {
            return Hover::Cancel;
        }
        if pt_in(&self.filter_rect(), x, y) {
            return Hover::Filter;
        }
        if pt_in(&self.grid_rect(), x, y) {
            if self.scroll_max() > 0 && pt_in(&self.scrollbar_rect(), x, y) {
                return Hover::Scrollbar;
            }
            if let Some(pos) = self.cell_at(x, y) {
                if let Some(&idx) = self.visible.get(pos) {
                    return Hover::Grid(idx);
                }
            }
        }
        if let Some(idx) = self.sidebar_at(x, y) {
            return Hover::Sidebar(idx);
        }
        Hover::None
    }
}

impl PickerState {
    unsafe fn on_mouse_move(&mut self, x: i32, y: i32) {
        if let Some(drag) = self.scroll_drag {
            let max = self.scroll_max();
            if max > 0 {
                let track = self.scrollbar_rect();
                let track_h = (track.bottom - track.top).max(1);
                let inner = self.grid_inner();
                let visible_h = (inner.bottom - inner.top).max(1);
                let thumb_h = self.thumb_height(track_h, visible_h, max);
                let travel = (track_h - thumb_h).max(1);
                let delta = y - drag.start_y;
                self.scroll =
                    (drag.start_scroll + delta.saturating_mul(max) / travel).clamp(0, max);
                self.invalidate();
            }
            return;
        }
        let hover = self.hit_test(x, y);
        if hover != self.hover {
            self.hover = hover;
            self.invalidate();
        }
        if !self.mouse_tracked {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            if TrackMouseEvent(&mut tme).is_ok() {
                self.mouse_tracked = true;
            }
        }
    }

    unsafe fn on_mouse_leave(&mut self) {
        self.mouse_tracked = false;
        if self.hover != Hover::None {
            self.hover = Hover::None;
            self.invalidate();
        }
    }

    unsafe fn on_wheel(&mut self, delta: i32) {
        if self.filter_open || delta == 0 {
            return;
        }
        let lines = delta / 120;
        if lines == 0 {
            return;
        }
        let step = self.mul(CELL_H) * 2;
        let max = self.scroll_max();
        self.scroll = (self.scroll - lines * step).clamp(0, max);
        self.invalidate();
    }

    unsafe fn select_filter(&mut self, idx: usize) {
        if idx >= self.filter_names.len() || idx == self.filter_idx {
            self.filter_open = false;
            self.invalidate();
            return;
        }
        self.filter_idx = idx;
        self.filter_open = false;
        self.load_dir();
        picker_set_text(self.name_edit, "");
        self.invalidate();
    }

    unsafe fn on_click(&mut self, x: i32, y: i32, double: bool) {
        let _ = SetFocus(Some(self.hwnd));
        if self.filter_open {
            if let Some(idx) = self.filter_item_at(x, y) {
                self.select_filter(idx);
            } else {
                self.filter_open = false;
                self.invalidate();
            }
            return;
        }
        match self.hit_test(x, y) {
            Hover::Back => self.go_back(),
            Hover::Forward => self.go_forward(),
            Hover::Up => self.go_up(),
            Hover::Refresh => self.refresh(),
            Hover::Grid(idx) => {
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                self.set_focus_kind(Focus::Grid);
                self.click_entry(idx, ctrl, shift);
                if double {
                    self.activate_entry(idx, true);
                }
            }
            Hover::Sidebar(idx) => {
                let path = match self.sidebar.get(idx) {
                    Some(SidebarRow::Folder { path, .. }) => path.clone(),
                    _ => return,
                };
                self.navigate_to(&path, true);
                self.set_focus_kind(Focus::Grid);
            }
            Hover::Scrollbar => {
                if let Some(thumb) = self.scrollbar_thumb() {
                    if y >= thumb.top && y < thumb.bottom {
                        self.scroll_drag = Some(ScrollDrag {
                            start_y: y,
                            start_scroll: self.scroll,
                        });
                        SetCapture(self.hwnd);
                    } else {
                        let inner = self.grid_inner();
                        let page = (inner.bottom - inner.top).max(1);
                        self.scroll = if y < thumb.top {
                            (self.scroll - page).max(0)
                        } else {
                            (self.scroll + page).min(self.scroll_max())
                        };
                        self.invalidate();
                    }
                }
            }
            Hover::Filter => {
                self.set_focus_kind(Focus::Filter);
                if self.filter_names.len() > 1 {
                    self.filter_open = !self.filter_open;
                    self.invalidate();
                }
            }
            Hover::Open => {
                self.set_focus_kind(Focus::Open);
                self.do_open();
            }
            Hover::Cancel => {
                self.set_focus_kind(Focus::Cancel);
                self.close_requested = true;
            }
            _ => {
                if pt_in(&self.grid_rect(), x, y) && !double {
                    self.selection.clear();
                    self.anchor = None;
                    self.focus_entry = None;
                    picker_set_text(self.name_edit, "");
                    self.set_focus_kind(Focus::Grid);
                }
            }
        }
    }

    unsafe fn move_grid(&mut self, vk: u16) {
        if self.visible.is_empty() {
            return;
        }
        let cols = self.cols().max(1);
        let inner = self.grid_inner();
        let visible_rows = ((inner.bottom - inner.top).max(1) / self.mul(CELL_H).max(1)).max(1);
        let current = self
            .focus_entry
            .and_then(|idx| self.visible.iter().position(|&i| i == idx))
            .unwrap_or(0);
        let last = self.visible.len() - 1;
        let next = if vk == VK_LEFT.0 {
            current.saturating_sub(1)
        } else if vk == VK_RIGHT.0 {
            (current + 1).min(last)
        } else if vk == VK_UP.0 {
            current.saturating_sub(cols)
        } else if vk == VK_DOWN.0 {
            (current + cols).min(last)
        } else if vk == VK_HOME.0 {
            0
        } else if vk == VK_END.0 {
            last
        } else if vk == VK_PRIOR.0 {
            current.saturating_sub(cols * visible_rows as usize)
        } else if vk == VK_NEXT.0 {
            (current + cols * visible_rows as usize).min(last)
        } else {
            return;
        };
        let idx = self.visible[next];
        self.focus_entry = Some(idx);
        self.selection = vec![idx];
        self.anchor = Some(idx);
        self.update_name_from_selection();
        self.ensure_visible(next);
        self.invalidate();
    }

    unsafe fn on_key(&mut self, vk: u16) -> bool {
        if vk == VK_F5.0 {
            self.refresh();
            return true;
        }
        match self.focus {
            Focus::Grid => {
                if vk == VK_RETURN.0 {
                    self.do_open();
                    return true;
                }
                if vk == VK_BACK.0 {
                    self.go_up();
                    return true;
                }
                if [
                    VK_LEFT.0, VK_RIGHT.0, VK_UP.0, VK_DOWN.0, VK_HOME.0, VK_END.0, VK_PRIOR.0,
                    VK_NEXT.0,
                ]
                .contains(&vk)
                {
                    self.move_grid(vk);
                    return true;
                }
            }
            Focus::Filter => {
                if vk == VK_RETURN.0 || vk == 0x20 {
                    if self.filter_names.len() > 1 {
                        self.filter_open = !self.filter_open;
                        self.invalidate();
                    }
                    return true;
                }
            }
            Focus::Open => {
                if vk == VK_RETURN.0 {
                    self.do_open();
                    return true;
                }
            }
            Focus::Cancel if vk == VK_RETURN.0 => {
                self.close_requested = true;
                return true;
            }
            _ => {}
        }
        false
    }
}

unsafe fn fill_rect(hdc: HDC, rc: &RECT, color: u32) {
    let brush = CreateSolidBrush(cr(color));
    FillRect(hdc, rc, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn round_rect(hdc: HDC, rc: &RECT, radius: i32, color: u32) {
    let brush = CreateSolidBrush(cr(color));
    let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
    let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn round_outline(hdc: HDC, rc: &RECT, radius: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), cr(color));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

unsafe fn draw_str(
    hdc: HDC,
    text: &str,
    rc: &RECT,
    color: u32,
    font: HFONT,
    flags: DRAW_TEXT_FORMAT,
) {
    if text.is_empty() || font.0.is_null() {
        return;
    }
    let mut wide_text: Vec<u16> = text.encode_utf16().collect();
    let mut rc = *rc;
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, cr(color));
    SetBkMode(hdc, TRANSPARENT);
    let _ = DrawTextW(hdc, &mut wide_text, &mut rc, flags);
    SelectObject(hdc, old_font);
}

impl PickerState {
    unsafe fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(self.hwnd, &mut ps);
        if !hdc.0.is_null() {
            let mut client = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut client);
            if client.right > 0 && client.bottom > 0 {
                let mem = CreateCompatibleDC(Some(hdc));
                let mut buffered = false;
                if !mem.0.is_null() {
                    let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
                    if !bitmap.0.is_null() {
                        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
                        self.paint_all(mem);
                        let _ = BitBlt(
                            hdc,
                            0,
                            0,
                            client.right,
                            client.bottom,
                            Some(mem),
                            0,
                            0,
                            SRCCOPY,
                        );
                        SelectObject(mem, old);
                        let _ = DeleteObject(HGDIOBJ(bitmap.0));
                        buffered = true;
                    }
                    let _ = DeleteDC(mem);
                }
                if !buffered {
                    self.paint_all(hdc);
                }
            }
        }
        let _ = EndPaint(self.hwnd, &ps);
    }

    unsafe fn paint_all(&self, hdc: HDC) {
        let mut client = RECT::default();
        let _ = GetClientRect(self.hwnd, &mut client);
        fill_rect(hdc, &client, self.palette.bg);
        self.paint_toolbar(hdc);
        self.paint_sidebar(hdc);
        self.paint_grid(hdc);
        self.paint_bottom(hdc);
        if self.filter_open {
            self.paint_filter_popup(hdc);
        }
    }

    unsafe fn paint_toolbar(&self, hdc: HDC) {
        let p = self.palette;
        let header_h = self.mul(HEADER_H);
        fill_rect(hdc, &rect(0, 0, self.client_w, header_h), p.bg);
        fill_rect(hdc, &rect(0, header_h - 1, self.client_w, 1), p.border_soft);
        for (hover, rc, glyph, enabled) in self.nav_buttons() {
            let hot = self.hover == hover;
            if hot && enabled {
                round_rect(hdc, &rc, 8, p.hover);
            }
            let color = if !enabled {
                p.faint
            } else if hot {
                p.text_strong
            } else {
                p.dim
            };
            draw_str(
                hdc,
                glyph,
                &rc,
                color,
                self.fonts.glyph,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        let path = self.path_rect();
        round_rect(hdc, &path, 8, p.input);
        round_outline(
            hdc,
            &path,
            8,
            if self.focus == Focus::Path {
                p.accent
            } else {
                p.border
            },
            1,
        );

        let search = self.search_rect();
        round_rect(hdc, &search, 8, p.input);
        round_outline(
            hdc,
            &search,
            8,
            if self.focus == Focus::Search {
                p.accent
            } else {
                p.border
            },
            1,
        );
        let icon = rect(
            search.left + self.mul(10),
            search.top,
            self.mul(18),
            search.bottom - search.top,
        );
        draw_str(
            hdc,
            G_SEARCH,
            &icon,
            p.dim,
            self.fonts.glyph_small,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    unsafe fn paint_sidebar(&self, hdc: HDC) {
        let p = self.palette;
        let top = self.mul(HEADER_H);
        let height = self.bottom_top() - top;
        let panel = rect(0, top, self.mul(SIDEBAR_W), height);
        fill_rect(hdc, &panel, p.panel);
        fill_rect(
            hdc,
            &rect(self.mul(SIDEBAR_W), top, 1, height),
            p.border_soft,
        );

        let saved = SaveDC(hdc);
        IntersectClipRect(hdc, 0, top, self.mul(SIDEBAR_W), self.bottom_top());
        for (idx, row_rc) in self.sidebar_row_rects() {
            match &self.sidebar[idx] {
                SidebarRow::Section(title) => {
                    let label = rect(
                        row_rc.left + self.mul(18),
                        row_rc.top,
                        row_rc.right - row_rc.left - self.mul(24),
                        row_rc.bottom - row_rc.top,
                    );
                    draw_str(
                        hdc,
                        title,
                        &label,
                        p.faint,
                        self.fonts.small,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                SidebarRow::Folder { label, path, glyph } => {
                    let selected = path.as_path() == self.current_dir.as_path();
                    let hot = self.hover == Hover::Sidebar(idx);
                    let inner = rect(
                        row_rc.left + self.mul(8),
                        row_rc.top + self.mul(2),
                        row_rc.right - row_rc.left - self.mul(16),
                        row_rc.bottom - row_rc.top - self.mul(4),
                    );
                    if selected || hot {
                        round_rect(hdc, &inner, 7, if selected { p.select } else { p.hover });
                    }
                    if selected {
                        fill_rect(
                            hdc,
                            &rect(
                                0,
                                row_rc.top + self.mul(8),
                                self.mul(3),
                                row_rc.bottom - row_rc.top - self.mul(16),
                            ),
                            p.accent,
                        );
                    }
                    let icon = rect(
                        inner.left + self.mul(10),
                        inner.top,
                        self.mul(20),
                        inner.bottom - inner.top,
                    );
                    draw_str(
                        hdc,
                        glyph,
                        &icon,
                        if selected { p.text } else { p.dim },
                        self.fonts.glyph,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    let text = rect(
                        inner.left + self.mul(36),
                        inner.top,
                        inner.right - inner.left - self.mul(42),
                        inner.bottom - inner.top,
                    );
                    draw_str(
                        hdc,
                        label,
                        &text,
                        if selected { p.text } else { p.dim },
                        if selected {
                            self.fonts.bold
                        } else {
                            self.fonts.ui
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }
        }
        let _ = RestoreDC(hdc, saved);
    }

    unsafe fn paint_grid(&self, hdc: HDC) {
        let p = self.palette;
        let grid = self.grid_rect();
        fill_rect(hdc, &grid, p.grid);
        let inner = self.grid_inner();
        if self.visible.is_empty() {
            let message = if self.search.trim().is_empty() {
                "This folder is empty"
            } else {
                "No items match your search"
            };
            draw_str(
                hdc,
                message,
                &inner,
                p.faint,
                self.fonts.ui,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        } else {
            let saved = SaveDC(hdc);
            IntersectClipRect(hdc, inner.left, grid.top, inner.right, grid.bottom);
            let tile = self.mul(TILE);
            for (pos, &entry_idx) in self.visible.iter().enumerate() {
                let cell = self.cell_rect_pos(pos);
                if cell.bottom < grid.top || cell.top > grid.bottom {
                    continue;
                }
                let Some(entry) = self.entries.get(entry_idx) else {
                    continue;
                };
                let selected = self.selection.contains(&entry_idx);
                let hot = self.hover == Hover::Grid(entry_idx);
                let focused = self.focus == Focus::Grid && self.focus_entry == Some(entry_idx);
                let tile_rc = rect(
                    cell.left + (cell.right - cell.left - tile) / 2,
                    cell.top + self.mul(8),
                    tile,
                    tile,
                );
                let bg = if selected {
                    p.select
                } else if hot {
                    p.hover
                } else {
                    p.tile
                };
                round_rect(hdc, &tile_rc, 10, bg);
                draw_str(
                    hdc,
                    entry.glyph,
                    &tile_rc,
                    entry.glyph_color,
                    self.fonts.glyph_big,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                if focused {
                    round_outline(hdc, &tile_rc, 10, p.accent, 1);
                }
                let name_rc = rect(
                    cell.left + self.mul(2),
                    tile_rc.bottom + self.mul(7),
                    cell.right - cell.left - self.mul(4),
                    self.mul(18),
                );
                draw_str(
                    hdc,
                    &entry.name,
                    &name_rc,
                    if selected { p.text_strong } else { p.text },
                    if selected {
                        self.fonts.bold
                    } else {
                        self.fonts.ui
                    },
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let meta_rc = rect(
                    cell.left + self.mul(2),
                    name_rc.bottom + self.mul(1),
                    cell.right - cell.left - self.mul(4),
                    self.mul(15),
                );
                draw_str(
                    hdc,
                    &entry.size_label,
                    &meta_rc,
                    if selected { p.dim } else { p.faint },
                    self.fonts.small,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            let _ = RestoreDC(hdc, saved);
        }

        if self.scroll_max() > 0 {
            let track = self.scrollbar_rect();
            round_rect(hdc, &track, 4, p.border_soft);
            if let Some(thumb) = self.scrollbar_thumb() {
                let color = if self.scroll_drag.is_some() || self.hover == Hover::Scrollbar {
                    p.dim
                } else {
                    p.faint
                };
                round_rect(hdc, &thumb, 4, color);
            }
        }
    }

    unsafe fn paint_bottom(&self, hdc: HDC) {
        let p = self.palette;
        let top = self.bottom_top();
        let height = self.client_h - top;
        fill_rect(hdc, &rect(0, top, self.client_w, height), p.bg);
        fill_rect(hdc, &rect(0, top, self.client_w, 1), p.border_soft);

        let row1 = top + self.mul(14);
        let row2 = top + self.mul(50);
        let label1 = rect(self.mul(16), row1, self.mul(84), self.mul(30));
        draw_str(
            hdc,
            if self.folder_mode {
                "Folder:"
            } else {
                "File name:"
            },
            &label1,
            p.dim,
            self.fonts.ui,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let name_rc = self.name_rect();
        round_outline(
            hdc,
            &name_rc,
            7,
            if self.focus == Focus::Name {
                p.accent
            } else {
                p.border
            },
            1,
        );

        let label2 = rect(self.mul(16), row2, self.mul(94), self.mul(28));
        draw_str(
            hdc,
            "Files of type:",
            &label2,
            p.dim,
            self.fonts.ui,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let filter = self.filter_rect();
        round_rect(hdc, &filter, 7, p.input);
        round_outline(
            hdc,
            &filter,
            7,
            if self.focus == Focus::Filter || self.filter_open {
                p.accent
            } else {
                p.border
            },
            1,
        );
        let current = self
            .filter_names
            .get(self.filter_idx)
            .map(|s| s.as_str())
            .unwrap_or("");
        let filter_text = rect(
            filter.left + self.mul(12),
            filter.top,
            filter.right - filter.left - self.mul(40),
            filter.bottom - filter.top,
        );
        draw_str(
            hdc,
            current,
            &filter_text,
            p.text,
            self.fonts.ui,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        if self.filter_names.len() > 1 {
            let chevron = rect(
                filter.right - self.mul(24),
                filter.top,
                self.mul(16),
                filter.bottom - filter.top,
            );
            draw_str(
                hdc,
                G_CHEVRON_DOWN,
                &chevron,
                p.dim,
                self.fonts.glyph_small,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        let hint_x = filter.right + self.mul(16);
        if self.client_w - hint_x > self.mul(230) {
            let hint = rect(
                hint_x,
                row2,
                self.client_w - hint_x - self.mul(140),
                self.mul(28),
            );
            draw_str(
                hdc,
                "Double-click a folder to open it",
                &hint,
                p.faint,
                self.fonts.small,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        let open = self.open_rect();
        let open_color = if self.hover == Hover::Open {
            p.accent_hover
        } else {
            p.accent
        };
        round_rect(hdc, &open, 8, open_color);
        draw_str(
            hdc,
            if self.folder_mode {
                "Select Folder"
            } else {
                "Open"
            },
            &open,
            C_WHITE,
            self.fonts.bold,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if self.focus == Focus::Open {
            let inner = rect(
                open.left + self.mul(2),
                open.top + self.mul(2),
                open.right - open.left - self.mul(4),
                open.bottom - open.top - self.mul(4),
            );
            round_outline(hdc, &inner, 6, C_WHITE, 1);
        }

        let cancel = self.cancel_rect();
        round_rect(
            hdc,
            &cancel,
            7,
            if self.hover == Hover::Cancel {
                p.hover
            } else {
                p.panel
            },
        );
        round_outline(hdc, &cancel, 7, p.border, 1);
        draw_str(
            hdc,
            "Cancel",
            &cancel,
            p.text,
            self.fonts.ui,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if self.focus == Focus::Cancel {
            let inner = rect(
                cancel.left + self.mul(2),
                cancel.top + self.mul(2),
                cancel.right - cancel.left - self.mul(4),
                cancel.bottom - cancel.top - self.mul(4),
            );
            round_outline(hdc, &inner, 5, p.accent, 1);
        }
    }

    unsafe fn paint_filter_popup(&self, hdc: HDC) {
        let p = self.palette;
        let popup = self.filter_popup_rect();
        round_rect(hdc, &popup, 8, p.panel);
        round_outline(hdc, &popup, 8, p.border, 1);
        let row_h = self.mul(28);
        for (idx, name) in self.filter_names.iter().enumerate() {
            let row = rect(
                popup.left + self.mul(4),
                popup.top + self.mul(4) + idx as i32 * row_h,
                popup.right - popup.left - self.mul(8),
                row_h,
            );
            let hot = self.hover == Hover::FilterItem(idx);
            if hot {
                round_rect(hdc, &row, 6, p.hover);
            }
            let text = rect(
                row.left + self.mul(10),
                row.top,
                row.right - row.left - self.mul(36),
                row.bottom - row.top,
            );
            draw_str(
                hdc,
                name,
                &text,
                if hot { p.text_strong } else { p.text },
                if idx == self.filter_idx {
                    self.fonts.bold
                } else {
                    self.fonts.ui
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            if idx == self.filter_idx {
                let check = rect(
                    row.right - self.mul(24),
                    row.top,
                    self.mul(16),
                    row.bottom - row.top,
                );
                draw_str(
                    hdc,
                    G_CHECK,
                    &check,
                    p.accent,
                    self.fonts.glyph_small,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
        }
    }
}

unsafe fn create_edit(parent: HWND, id: usize, font: HFONT, cue: &str) -> HWND {
    let class = wide("EDIT");
    let style = WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
    let created = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(class.as_ptr()),
        PCWSTR::null(),
        WINDOW_STYLE(style),
        0,
        0,
        10,
        10,
        Some(parent),
        Some(HMENU(id as *mut c_void)),
        Some(HINSTANCE::default()),
        None,
    );
    match created {
        Ok(hwnd) => {
            let _ = SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            if !cue.is_empty() {
                let cue_w = wide(cue);
                let _ = SendMessageW(
                    hwnd,
                    EM_SETCUEBANNER,
                    Some(WPARAM(0)),
                    Some(LPARAM(cue_w.as_ptr() as isize)),
                );
            }
            hwnd
        }
        Err(_) => HWND::default(),
    }
}

unsafe fn picker_get_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let got = GetWindowTextW(hwnd, &mut buf);
    buf.truncate(got.max(0) as usize);
    String::from_utf16_lossy(&buf)
}

unsafe fn picker_set_text(hwnd: HWND, text: &str) {
    if hwnd.0.is_null() {
        return;
    }
    let wide_text = wide(text);
    let _ = SetWindowTextW(hwnd, PCWSTR(wide_text.as_ptr()));
}

fn picker_last_dir() -> &'static std::sync::Mutex<Option<PathBuf>> {
    static LAST_DIR: OnceLock<std::sync::Mutex<Option<PathBuf>>> = OnceLock::new();
    LAST_DIR.get_or_init(|| std::sync::Mutex::new(None))
}

/// Last folder confirmed in any picker, used to seed the next dialog.
pub(super) fn last_dir() -> Option<PathBuf> {
    picker_last_dir()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .filter(|dir| dir.is_dir())
}

/// Remember the folder a selection came from so the next picker reopens
/// there. In folder mode the selected folder itself is the place to return
/// to; for files it is the containing directory.
pub(super) fn remember_selection(paths: &[PathBuf], folder_mode: bool) {
    let Some(first) = paths.first() else {
        return;
    };
    let seed = if folder_mode {
        first.clone()
    } else {
        first
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| first.clone())
    };
    if let Ok(mut guard) = picker_last_dir().lock() {
        *guard = Some(seed);
    }
}

fn picker_initial_dir() -> PathBuf {
    if let Some(last) = picker_last_dir()
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
    {
        if last.is_dir() {
            return last;
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let docs = PathBuf::from(&profile).join("Documents");
        if docs.is_dir() {
            return docs;
        }
        let profile = PathBuf::from(&profile);
        if profile.is_dir() {
            return profile;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

unsafe extern "system" fn picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        picker_wnd_proc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

unsafe fn picker_wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        let cell_ptr = create.lpCreateParams as *const RefCell<PickerState>;
        if cell_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cell_ptr as isize);
        let cell = &*cell_ptr;
        let ok = {
            let mut state = cell.borrow_mut();
            state.hwnd = hwnd;
            state.ensure_resources();
            if !state.create_controls() {
                false
            } else {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                state.layout(client.right, client.bottom);
                let start = state.current_dir.clone();
                state.show_dir(&start);
                true
            }
        };
        return if ok { LRESULT(0) } else { LRESULT(-1) };
    }

    let cell_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PickerState>;
    if cell_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let cell = &*cell_ptr;

    if msg == WM_NCDESTROY {
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.done = true;
            state.hwnd = HWND::default();
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    if msg == WM_CLOSE {
        let _ = DestroyWindow(hwnd);
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.done = true;
        }
        // Never call PostQuitMessage(0) here: if WM_CREATE fails or the user closes the
        // picker, posting WM_QUIT would terminate winit's outer event loop.
        return LRESULT(0);
    }

    if msg == WM_DPICHANGED {
        let new_dpi = (wparam.0 & 0xFFFF) as u32;
        if new_dpi > 0 {
            if let Ok(mut state) = cell.try_borrow_mut() {
                state.scale = new_dpi as f32 / 96.0;
                state.fonts.destroy();
                state.ensure_resources();
                let font_wparam = WPARAM(state.fonts.ui.0 as usize);
                let edits = [state.path_edit, state.search_edit, state.name_edit];
                drop(state);
                for edit in edits {
                    if !edit.0.is_null() {
                        SendMessageW(edit, WM_SETFONT, Some(font_wparam), Some(LPARAM(1)));
                    }
                }
            }
        }
        // Call SetWindowPos strictly outside RefMut so synchronous WM_GETMINMAXINFO / WM_SIZE
        // messages are processed by picker_wnd_proc_inner instead of being dropped.
        if lparam.0 != 0 {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if let Ok(mut state) = cell.try_borrow_mut() {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            state.layout(client.right, client.bottom);
            state.invalidate();
        }
        return LRESULT(0);
    }

    let (res, should_close) = {
        let Ok(mut state) = cell.try_borrow_mut() else {
            // Re-entrant synchronous Win32 message (e.g. EN_CHANGE from SetWindowTextW);
            // skip safely instead of creating aliasing `&mut PickerState` UB.
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let res = match msg {
            WM_SIZE => {
                let width = (lparam.0 & 0xFFFF) as u16 as i32;
                let height = ((lparam.0 >> 16) & 0xFFFF) as u16 as i32;
                state.layout(width, height);
                state.invalidate();
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = state.mul(780);
                info.ptMinTrackSize.y = state.mul(520);
                LRESULT(0)
            }
            WM_PAINT => {
                state.paint();
                LRESULT(0)
            }
            WM_ERASEBKGND => {
                let hdc = HDC(wparam.0 as *mut c_void);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                fill_rect(hdc, &client, state.palette.bg);
                LRESULT(1)
            }
            WM_KILLFOCUS => {
                if state.filter_open {
                    state.filter_open = false;
                    state.invalidate();
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                SetTextColor(hdc, cr(state.palette.text));
                SetBkColor(hdc, cr(state.palette.input));
                LRESULT(state.brushes.input.0 as isize)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                match id {
                    PICKER_PATH_EDIT if code == EN_SETFOCUS => {
                        state.focus = Focus::Path;
                        state.invalidate();
                    }
                    PICKER_SEARCH_EDIT if code == EN_SETFOCUS => {
                        state.focus = Focus::Search;
                        state.invalidate();
                    }
                    PICKER_NAME_EDIT if code == EN_SETFOCUS => {
                        state.focus = Focus::Name;
                        state.invalidate();
                    }
                    PICKER_SEARCH_EDIT if code == EN_CHANGE && !state.suppress_search => {
                        state.search = picker_get_text(state.search_edit);
                        state.recompute_visible();
                        picker_set_text(state.name_edit, "");
                        state.invalidate();
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = lp_xy(lparam);
                state.on_mouse_move(x, y);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.on_mouse_leave();
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = lp_xy(lparam);
                state.on_click(x, y, msg == WM_LBUTTONDBLCLK);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if state.scroll_drag.is_some() {
                    state.scroll_drag = None;
                    let _ = ReleaseCapture();
                    state.invalidate();
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                state.on_wheel(delta);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if state.on_key(wparam.0 as u16) {
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        };
        let close = state.close_requested;
        state.close_requested = false;
        (res, close)
    };

    // DestroyWindow runs strictly AFTER releasing `RefMut<PickerState>` so WM_DESTROY /
    // WM_NCDESTROY never re-enter while a mutable borrow is live.
    if should_close && IsWindow(Some(hwnd)).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
    res
}

fn class_name() -> &'static [u16] {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| wide("HybridVlcFilePickerWnd"))
        .as_slice()
}

fn register_class() {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None)
            .map(|h| HINSTANCE(h.0))
            .unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(picker_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszClassName: PCWSTR(class_name().as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }
}

unsafe fn apply_frame_theme(hwnd: HWND, palette: PickerPalette) {
    let dark: i32 = if palette.is_light { 0 } else { 1 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const i32 as *const c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let border = cr(palette.frame_border).0;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border as *const u32 as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
    let corners = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corners as *const _ as *const c_void,
        std::mem::size_of::<i32>() as u32,
    );
}

/// Runs the picker modally on the calling (UI) thread.
pub(super) fn pick_custom_paths(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
    theme: ThemeMode,
) -> Option<Vec<PathBuf>> {
    unsafe { run_picker(kind, owner_hwnd, theme) }
}

unsafe fn run_picker(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
    theme: ThemeMode,
) -> Option<Vec<PathBuf>> {
    register_class();

    let owner = owner_hwnd
        .filter(|&h| h != 0)
        .map(|h| HWND(h as *mut c_void))
        .filter(|h| IsWindow(Some(*h)).as_bool());
    let dpi = owner
        .map(|h| GetDpiForWindow(h))
        .filter(|&d| d > 0)
        .unwrap_or(96);
    let scale = dpi as f32 / 96.0;
    let m = |v: i32| (v as f32 * scale).round() as i32;

    let start = picker_initial_dir();
    let palette = PickerPalette::for_theme(theme);
    let state_cell = Box::new(RefCell::new(*PickerState::new(kind, scale, start, theme)));
    let cell_ptr: *const RefCell<PickerState> = &*state_cell;

    let mut work = RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN).max(1),
        bottom: GetSystemMetrics(SM_CYSCREEN).max(1),
    };
    if let Some(o) = owner {
        let monitor = MonitorFromWindow(o, MONITOR_DEFAULTTONEAREST);
        if !monitor.0.is_null() {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                work = info.rcWork;
            }
        }
    }
    let work_w = (work.right - work.left).max(1);
    let work_h = (work.bottom - work.top).max(1);
    let win_w = m(1040).min((work_w - m(40)).max(m(640)));
    let win_h = m(680).min((work_h - m(40)).max(m(420)));

    let (mut wx, mut wy) = if let Some(o) = owner {
        let mut owner_rc = RECT::default();
        if GetWindowRect(o, &mut owner_rc).is_ok() {
            (
                owner_rc.left + ((owner_rc.right - owner_rc.left) - win_w) / 2,
                owner_rc.top + ((owner_rc.bottom - owner_rc.top) - win_h) / 2,
            )
        } else {
            (
                work.left + (work_w - win_w) / 2,
                work.top + (work_h - win_h) / 2,
            )
        }
    } else {
        (
            work.left + (work_w - win_w) / 2,
            work.top + (work_h - win_h) / 2,
        )
    };
    let min_x = work.left + m(8);
    let min_y = work.top + m(8);
    let max_x = (work.right - win_w - m(8)).max(min_x);
    let max_y = (work.bottom - win_h - m(8)).max(min_y);
    wx = wx.clamp(min_x, max_x);
    wy = wy.clamp(min_y, max_y);

    if let Some(o) = owner {
        let _ = EnableWindow(o, false);
    }

    let title = wide(kind.title());
    let class = class_name();
    let created = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(class.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN,
        wx,
        wy,
        win_w,
        win_h,
        owner,
        None,
        Some(
            GetModuleHandleW(None)
                .map(|h| HINSTANCE(h.0))
                .unwrap_or_default(),
        ),
        Some(cell_ptr as *const c_void),
    );
    let picker = match created {
        Ok(hwnd) => hwnd,
        Err(_) => {
            if let Some(o) = owner {
                let _ = EnableWindow(o, true);
            }
            return None;
        }
    };
    let name_edit_hwnd = {
        let mut st = state_cell.borrow_mut();
        st.hwnd = picker;
        st.focus = Focus::Name;
        st.name_edit
    };
    // Release RefMut before ShowWindow/SetForegroundWindow/SetFocus so synchronous
    // WM_ERASEBKGND, WM_CTLCOLOREDIT, WM_SIZE, and EN_SETFOCUS callbacks are never dropped.
    apply_frame_theme(picker, palette);
    let _ = ShowWindow(picker, SW_SHOW);
    let _ = SetForegroundWindow(picker);
    if !name_edit_hwnd.0.is_null() {
        let _ = SetFocus(Some(name_edit_hwnd));
    }

    let mut msg = MSG::default();
    let mut external_quit: Option<i32> = None;
    while !state_cell.borrow().done {
        let ret = GetMessageW(&mut msg, None, 0, 0);
        if ret.0 == 0 {
            // Preserve external WM_QUIT for winit's outer event loop instead of swallowing it.
            external_quit = Some(msg.wParam.0 as i32);
            if IsWindow(Some(picker)).as_bool() {
                let _ = DestroyWindow(picker);
            }
            break;
        }
        if ret.0 < 0 {
            break;
        }
        let mut handled = false;
        let mut should_destroy = false;
        if msg.message == WM_KEYDOWN {
            let vk = msg.wParam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let mut st = state_cell.borrow_mut();
                if st.filter_open {
                    st.filter_open = false;
                    st.invalidate();
                } else {
                    should_destroy = true;
                }
                handled = true;
            } else if vk == VK_TAB.0 {
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                state_cell.borrow_mut().cycle_focus(shift);
                handled = true;
            } else if vk == VK_RETURN.0 {
                let mut st = state_cell.borrow_mut();
                if msg.hwnd == st.path_edit {
                    st.submit_path();
                    should_destroy = st.close_requested;
                    st.close_requested = false;
                    handled = true;
                } else if msg.hwnd == st.search_edit {
                    st.set_focus_kind(Focus::Grid);
                    handled = true;
                } else if msg.hwnd == st.name_edit {
                    st.do_open();
                    should_destroy = st.close_requested;
                    st.close_requested = false;
                    handled = true;
                }
            }
        } else if msg.message == WM_MOUSEWHEEL {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let _ = ScreenToClient(picker, &mut pt);
                let mut st = state_cell.borrow_mut();
                if pt_in(&st.grid_rect(), pt.x, pt.y) {
                    let delta = ((msg.wParam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                    st.on_wheel(delta);
                    handled = true;
                }
            }
        }
        if should_destroy && IsWindow(Some(picker)).as_bool() {
            let _ = DestroyWindow(picker);
            continue;
        }
        if handled {
            continue;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    if let Some(code) = external_quit {
        PostQuitMessage(code);
    }

    if let Some(o) = owner {
        let _ = EnableWindow(o, true);
        let _ = SetForegroundWindow(o);
    }

    let state = state_cell.into_inner();
    let result = state.result.clone();
    remember_selection(&result, state.folder_mode);
    Some(result)
}

#[cfg(test)]
mod picker_visual_tests {
    use super::*;

    /// Manual smoke test: opens the picker against a synthetic folder so the
    /// dialog can be inspected without launching the whole player.
    #[test]
    #[ignore = "manual visual smoke test; close the picker window to finish"]
    fn picker_visual_smoke() {
        let dir = std::env::temp_dir().join("hybrid-picker-visual");
        let _ = std::fs::create_dir_all(dir.join("Movies"));
        let _ = std::fs::create_dir_all(dir.join("Music"));
        let _ = std::fs::create_dir_all(dir.join("Photos"));
        let _ = std::fs::create_dir_all(dir.join("Projects"));
        for name in [
            "Big Buck Bunny.mp4",
            "Dolby Vision Test.mkv",
            "Interstellar.mkv",
            "NASA Launch 4K.webm",
            "Podcast Episode 12.mp3",
            "Soundtrack.flac",
            "Wallpaper.jpg",
            "Vacation.png",
            "subtitles.srt",
            "notes.txt",
            "playlist.m3u8",
        ] {
            let _ = std::fs::write(dir.join(name), b"");
        }
        for i in 1..=18 {
            let _ = std::fs::write(dir.join(format!("Episode {i:02}.mp4")), b"");
        }
        if let Ok(mut guard) = picker_last_dir().lock() {
            *guard = Some(dir);
        }
        let result = unsafe { run_picker(FileDialogKind::MediaMulti, None, ThemeMode::Dark) };
        assert!(result.is_some());
    }

    #[test]
    fn cdrom_and_remote_drives_skip_volume_info_probe() {
        assert!(!should_query_volume_info(DRIVE_CDROM));
        assert!(!should_query_volume_info(DRIVE_REMOTE));
        assert!(should_query_volume_info(DRIVE_FIXED));
        assert!(should_query_volume_info(DRIVE_REMOVABLE));
    }

    #[test]
    fn picker_palette_tracks_light_dark_and_oled_themes() {
        let light = PickerPalette::for_theme(ThemeMode::Light);
        let dark = PickerPalette::for_theme(ThemeMode::Dark);
        let oled = PickerPalette::for_theme(ThemeMode::Oled);
        assert!(light.is_light);
        assert!(!dark.is_light && !oled.is_light);
        assert_ne!(light.bg, dark.bg);
        assert_ne!(light.text, dark.text);
        assert_eq!(oled.bg, 0x000000);
    }
}
