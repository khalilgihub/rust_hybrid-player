use super::*;

impl MediaBridge {
    pub fn open_file_dialog(&mut self, multi: bool, replace_playlist: bool) {
        let kind = if multi {
            FileDialogKind::MediaMulti
        } else {
            FileDialogKind::MediaSingle
        };
        let paths = pick_native_paths(kind, self.owner_hwnd, self.ui.theme);
        if !paths.is_empty() {
            self.ui.close_modals_animated();
            self.open_files(&paths, replace_playlist, true);
        }
    }


    pub fn open_folder_dialog(&mut self) {
        let paths = pick_native_paths(FileDialogKind::Folder, self.owner_hwnd, self.ui.theme);
        if !paths.is_empty() {
            self.open_files(&paths, true, true);
        }
    }

}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDialogKind {
    MediaSingle,
    MediaMulti,
    Folder,
    Subtitle,
    GridmotionImages,
    CookiesTxt,
}

impl FileDialogKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::MediaSingle => "Open Media File",
            Self::MediaMulti => "Open Multiple Media Files",
            Self::Folder => "Open Folder",
            Self::Subtitle => "Load Subtitle File",
            Self::GridmotionImages => "Select Background Images",
            Self::CookiesTxt => "Import cookies.txt",
        }
    }

    pub fn is_folder(self) -> bool {
        matches!(self, Self::Folder)
    }

    pub fn is_multi(self) -> bool {
        matches!(self, Self::MediaMulti | Self::GridmotionImages)
    }
}

/// Returns Win32 `COMDLG_FILTERSPEC` `(name, semicolon-separated pattern)` pairs matching
/// Electron `main.js:58-63, 111-118`, `ipc-handlers.js:1089-1091`, and `settings.js:229`.
pub fn build_file_dialog_filters(kind: FileDialogKind) -> Vec<(&'static str, &'static str)> {
    match kind {
        FileDialogKind::MediaSingle | FileDialogKind::MediaMulti => vec![
            (
                "Media Files",
                "*.mp4;*.mkv;*.avi;*.mov;*.webm;*.flv;*.m4v;*.wmv;*.mpg;*.mpeg;*.ts;*.m2ts;*.mts;*.vob;*.ogv;*.3gp;*.mp3;*.flac;*.wav;*.aac;*.ogg;*.m4a;*.wma;*.opus;*.aiff;*.alac;*.m3u;*.m3u8;*.pls;*.mpd",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::Folder => Vec::new(),
        FileDialogKind::Subtitle => vec![
            (
                "Subtitle Files",
                "*.srt;*.vtt;*.ass;*.ssa;*.sub;*.idx;*.sup",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::GridmotionImages => vec![
            (
                "Image Files",
                "*.png;*.jpg;*.jpeg;*.webp;*.gif;*.bmp;*.avif;*.svg;*.ico;*.tif;*.tiff",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::CookiesTxt => vec![("cookies.txt", "*.txt")],
    }
}

#[cfg(windows)]
pub(super) fn pick_native_paths(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
    theme: ThemeMode,
) -> Vec<PathBuf> {
    // NOTE: this must run on the thread that owns `owner_hwnd` (the winit UI
    // thread) and pump messages modally while open. Running a modal dialog
    // on a spawned thread while the UI thread blocks in `join()` (not
    // pumping) deadlocks — the dialog never appears and the main window is
    // ghosted as "(Not Responding)".
    //
    // VLC on Windows uses the native Explorer file dialog. Prefer it here
    // too: it gives users the familiar sidebar, breadcrumb bar, live search,
    // thumbnails, and shell namespace (This PC, drives, network). The custom
    // GDI picker is only a fallback for the rare case where the shell dialog
    // cannot be created (for example COM/shell failures).
    let owner = owner_hwnd
        .filter(|&h| h != 0)
        .map(|h| windows::Win32::Foundation::HWND(h as *mut std::ffi::c_void));
    let _paint_guard = hybrid_win32_shell::ModalDialogPaintGuard::enter(owner);
    match pick_native_paths_shell(kind, owner_hwnd) {
        Some(paths) => paths,
        None => pick_custom_paths(kind, owner_hwnd, theme).unwrap_or_default(),
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct PickerDialogPlacement {
    title: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// The shell persists dialog placement, and a saved maximized state makes the
/// picker cover the whole screen. VLC opens a normal centered window, so watch
/// for our dialog while `Show` pumps its modal loop and restore that size.
#[cfg(windows)]
fn spawn_picker_dialog_placer(
    placement: PickerDialogPlacement,
) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, IsWindow, IsZoomed, SetWindowPos, ShowWindowAsync,
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
    };

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_thread = std::sync::Arc::clone(&stop);
    let _ = std::thread::Builder::new()
        .name("hybrid-picker-place".to_string())
        .spawn(move || {
            let class: Vec<u16> = "#32770\0".encode_utf16().collect();
            let title: Vec<u16> = placement.title.encode_utf16().chain(Some(0)).collect();
            let pid = unsafe { GetCurrentProcessId() };

            let mut target = None;
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if stop_thread.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(hwnd) =
                    unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr())) }
                {
                    let mut window_pid = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
                    }
                    if window_pid == pid {
                        target = Some(hwnd);
                        break;
                    }
                }
            }
            let Some(hwnd) = target else {
                return;
            };

            let apply = || unsafe {
                // Use async cross-thread window positioning so the watcher thread can never
                // deadlock against the UI thread's modal shell dialog loop.
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    placement.x,
                    placement.y,
                    placement.width,
                    placement.height,
                    SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            };

            std::thread::sleep(std::time::Duration::from_millis(400));
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            apply();

            // The shell may re-apply a saved maximized state while its content
            // initializes; check once more after it has settled.
            std::thread::sleep(std::time::Duration::from_millis(700));
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() && IsZoomed(hwnd).as_bool() {
                    apply();
                }
            }
        });
    stop
}

#[cfg(windows)]
unsafe fn picker_dialog_placement(
    owner: Option<windows::Win32::Foundation::HWND>,
    title: &str,
) -> PickerDialogPlacement {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let dpi = owner.map(|h| GetDpiForWindow(h)).unwrap_or(96).max(96);
    let scale = dpi as f32 / 96.0;
    let mut width = (1000.0 * scale).round() as i32;
    let mut height = (680.0 * scale).round() as i32;

    let mut work = RECT::default();
    let mut have_work = false;
    if let Some(owner) = owner {
        let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            work = info.rcWork;
            have_work = true;
        }
    }
    if !have_work {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }

    let margin = (24.0 * scale).round() as i32;
    let work_w = (work.right - work.left).max(0);
    let work_h = (work.bottom - work.top).max(0);
    let max_w = (work_w - margin * 2).max(1);
    let max_h = (work_h - margin * 2).max(1);
    let min_w = 320.min(max_w);
    let min_h = 240.min(max_h);
    width = width.clamp(min_w, max_w.max(min_w));
    height = height.clamp(min_h, max_h.max(min_h));

    let mut center_x = (work.left + work.right) / 2;
    let mut center_y = (work.top + work.bottom) / 2;
    if let Some(owner) = owner {
        let mut owner_rect = RECT::default();
        if GetWindowRect(owner, &mut owner_rect).is_ok() {
            center_x = (owner_rect.left + owner_rect.right) / 2;
            center_y = (owner_rect.top + owner_rect.bottom) / 2;
        }
    }

    let min_x = work.left + margin;
    let max_x = (work.right - width - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - height - margin).max(min_y);

    PickerDialogPlacement {
        title: title.to_string(),
        x: (center_x - width / 2).clamp(min_x, max_x),
        y: (center_y - height / 2).clamp(min_y, max_y),
        width,
        height,
    }
}

#[cfg(windows)]
pub(super) fn pick_native_paths_shell(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
) -> Option<Vec<PathBuf>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, S_FALSE};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_ALLOWMULTISELECT, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let needs_uninit = init_hr.is_ok() || init_hr == S_FALSE;

        // HRESULT_FROM_WIN32(ERROR_CANCELLED): the user closed the dialog.
        // That is a normal outcome, not a reason to open the fallback picker.
        const HRESULT_CANCELLED: i32 = 0x8007_04C7u32 as i32;

        let mut out = Vec::new();
        if let Ok(dialog) =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_ALL)
        {
            if let Ok(mut opts) = dialog.GetOptions() {
                // Keep CWD stable so browsed directories are never locked by the process.
                // Do not force FOS_FORCEFILESYSTEM during view enumeration; selected items
                // are resolved on demand via SIGDN_FILESYSPATH.
                opts |= FOS_NOCHANGEDIR;
                if kind.is_folder() {
                    opts |= FOS_PICKFOLDERS;
                }
                if kind.is_multi() && !kind.is_folder() {
                    opts |= FOS_ALLOWMULTISELECT;
                }
                let _ = dialog.SetOptions(opts);
            }
            let title_wide: Vec<u16> = kind.title().encode_utf16().chain(Some(0)).collect();
            let _ = dialog.SetTitle(PCWSTR(title_wide.as_ptr()));

            // Reopen where the previous picker left off, like VLC does.
            if let Some(dir) = picker::last_dir() {
                let dir_wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_wide.as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
            }

            // Keep wide backing strings alive across SetFileTypes and Show!
            let filter_pairs = build_file_dialog_filters(kind);
            let wide_filters: Vec<(Vec<u16>, Vec<u16>)> = filter_pairs
                .iter()
                .map(|(name, spec)| {
                    (
                        name.encode_utf16().chain(Some(0)).collect(),
                        spec.encode_utf16().chain(Some(0)).collect(),
                    )
                })
                .collect();
            let specs: Vec<COMDLG_FILTERSPEC> = wide_filters
                .iter()
                .map(|(name_w, spec_w)| COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name_w.as_ptr()),
                    pszSpec: PCWSTR(spec_w.as_ptr()),
                })
                .collect();
            if !specs.is_empty() {
                let _ = dialog.SetFileTypes(&specs);
                let _ = dialog.SetFileTypeIndex(1);
            }

            let owner = owner_hwnd
                .filter(|&h| h != 0)
                .map(|h| HWND(h as *mut std::ffi::c_void));

            // The shell persists dialog placement; if it was maximized, put it
            // back to a VLC-like windowed size while the dialog is open.
            let placement = picker_dialog_placement(owner, kind.title());
            let stop_placer = spawn_picker_dialog_placer(placement);
            let show_result = dialog.Show(owner);
            stop_placer.store(true, std::sync::atomic::Ordering::Relaxed);

            match show_result {
                Ok(()) => {
                    if let Ok(results) = dialog.GetResults() {
                        if let Ok(count) = results.GetCount() {
                            for idx in 0..count {
                                if let Ok(item) = results.GetItemAt(idx) {
                                    if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                                        if !pwstr.is_null() {
                                            if let Ok(s) = pwstr.to_string() {
                                                if !s.is_empty() {
                                                    out.push(PathBuf::from(s));
                                                }
                                            }
                                            CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) if err.code().0 == HRESULT_CANCELLED => {}
                Err(_) => {
                    if needs_uninit {
                        CoUninitialize();
                    }
                    return None;
                }
            }
        } else {
            if needs_uninit {
                CoUninitialize();
            }
            return None;
        }

        picker::remember_selection(&out, kind.is_folder());
        if needs_uninit {
            CoUninitialize();
        }
        Some(out)
    }
}

#[cfg(windows)]
fn pick_custom_paths(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
    theme: ThemeMode,
) -> Option<Vec<PathBuf>> {
    picker::pick_custom_paths(kind, owner_hwnd, theme)
}

#[cfg(not(windows))]
pub(super) fn pick_native_paths(
    _kind: FileDialogKind,
    _owner_hwnd: Option<isize>,
    _theme: ThemeMode,
) -> Vec<PathBuf> {
    Vec::new()
}
