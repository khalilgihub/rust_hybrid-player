use super::*;

impl WindowSubclass {
    /// Install `SetWindowSubclass` on `hwnd`, apply initial `NULL_BRUSH`, Win32 styles,
    /// and DWM attributes, and schedule deferred style reinforcement `[0, 80, 200, 350]`.
    pub fn install(hwnd: HWND, theme: ThemeMode) -> Result<Self> {
        if hwnd.0.is_null() {
            return Err(Win32ShellError::InvalidHwnd);
        }

        let state = Arc::new(SubclassState::new(hwnd, theme));
        state.subclass_active.store(true, Ordering::Release);
        let raw_ptr = Arc::into_raw(Arc::clone(&state)) as usize;

        let ok = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_UID, raw_ptr) };
        if !ok.as_bool() {
            state.subclass_active.store(false, Ordering::Release);
            // Reclaim leaked Arc on failure
            unsafe {
                let _ = Arc::from_raw(raw_ptr as *const SubclassState);
            }
            return Err(Win32ShellError::Win32 {
                api: "SetWindowSubclass",
                code: 0,
            });
        }

        // Apply styles & DWM immediately and on the Electron-proven schedule [0, 80, 200, 350]
        schedule_native_dwm_window_styles(
            hwnd,
            theme,
            Arc::clone(&state.schedule_guard),
            &[0, 80, 200, 350],
        );

        Ok(Self { hwnd, state })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn set_event_callback<F>(&self, cb: F)
    where
        F: FnMut(ShellWindowEvent) + Send + 'static,
    {
        if let Ok(mut guard) = self.state.on_event.lock() {
            *guard = Some(Box::new(cb));
        }
    }

    pub fn set_theme(&self, theme: ThemeMode) -> Result<()> {
        if let Ok(mut t) = self.state.theme.lock() {
            *t = theme;
        }
        // Invalidate any delayed DWM style refresh scheduled with the previous theme.
        self.state.schedule_guard.bump_generation();
        let is_resizing = self.state.is_resizing.load(Ordering::Acquire);
        let is_fs = self.state.is_fullscreen.load(Ordering::Acquire);
        let _ = apply_native_dwm_window_styles(self.hwnd, theme, is_resizing, is_fs)?;
        Ok(())
    }

    pub fn set_maximize_button_rect(&self, rect: Option<DipRect>) {
        if let Ok(mut ht) = self.state.hit_test.lock() {
            ht.maximize_button_rect = rect;
        }
    }

    pub fn set_hit_test_exclusions(&self, rects: Vec<DipRect>) {
        if let Ok(mut ht) = self.state.hit_test.lock() {
            // Keep up to 128 exclusions (caller sorts high-Z targets first so
            // RecordingStopClip Z=2501 & modals are never starved).
            ht.exclusions = rects.into_iter().take(128).collect();
        }
    }

    pub fn set_titlebar_drag_rect(&self, rect: Option<DipRect>) {
        if let Ok(mut ht) = self.state.hit_test.lock() {
            ht.titlebar_drag_rect = rect;
        }
    }

    pub fn is_resizing(&self) -> bool {
        self.state.is_resizing.load(Ordering::Acquire)
    }

    pub fn is_fullscreen(&self) -> bool {
        self.state.is_fullscreen.load(Ordering::Acquire)
    }

    pub fn is_maximized(&self) -> bool {
        if self.is_fullscreen() {
            return false;
        }
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    /// Native Aero-zoom maximize.
    pub fn maximize(&self) {
        if self.is_fullscreen() {
            return;
        }
        let mon = monitor_info_for_window(self.hwnd);
        let is_normal = unsafe { !IsZoomed(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() };
        let current_valid = if is_normal {
            get_window_bounds(self.hwnd)
                .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
        } else {
            None
        };
        let normal_valid = get_normal_window_bounds(self.hwnd)
            .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)));
        if let Ok(mut rb) = self.state.restore_bounds.lock() {
            let existing_valid =
                rb.filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)));
            *rb = current_valid.or(normal_valid).or(existing_valid);
        }
        set_high_res_timer(true);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
        }
        set_high_res_timer(false);
    }

    /// Native Aero-zoom restore (exits fullscreen to windowed if currently fullscreen).
    pub fn restore(&self) {
        if self.is_fullscreen() {
            let _ = self.exit_fullscreen_to_windowed();
            return;
        }
        let was_iconic = unsafe { IsIconic(self.hwnd).as_bool() };
        let was_zoomed = unsafe { IsZoomed(self.hwnd).as_bool() };
        set_high_res_timer(true);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
        }
        if !was_iconic {
            let now_iconic = unsafe { IsIconic(self.hwnd).as_bool() };
            let now_zoomed = unsafe { IsZoomed(self.hwnd).as_bool() };
            let fills_work = get_window_bounds(self.hwnd)
                .zip(monitor_info_for_window(self.hwnd))
                .is_some_and(|(b, m)| bounds_fill_work_or_monitor(b, m));
            if !now_iconic && !now_zoomed && (was_zoomed || fills_work) {
                apply_restored_window_bounds(self.hwnd, &self.state);
            } else {
                clamp_window_to_work_area(self.hwnd, &self.state);
            }
        }
        set_high_res_timer(false);
    }

    /// Native Aero-zoom minimize.
    pub fn minimize(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }

    /// Toggle maximize/restore (exits fullscreen if currently fullscreen).
    pub fn toggle_maximize(&self) -> bool {
        if self.is_fullscreen() {
            let _ = self.exit_fullscreen_to_windowed();
            return self.is_maximized();
        }
        if self.is_maximized() {
            self.restore();
            false
        } else {
            self.maximize();
            true
        }
    }

    /// Enter or exit borderless fullscreen, preserving pre-fullscreen maximized/normal bounds
    /// and ensuring `WS_CAPTION` / DWM styles are NEVER applied while fullscreen.
    pub fn set_fullscreen(&self, fullscreen: bool) -> Result<bool> {
        let was_fs = self.is_fullscreen();
        if was_fs == fullscreen {
            return Ok(fullscreen);
        }

        if fullscreen {
            let mon = monitor_info_for_window(self.hwnd);
            let was_max = unsafe { IsZoomed(self.hwnd).as_bool() };
            let was_iconic = unsafe { IsIconic(self.hwnd).as_bool() };
            self.state
                .pre_fullscreen_maximized
                .store(was_max, Ordering::Release);

            let valid_wp = capture_window_placement(self.hwnd).filter(|wp| {
                let rc = wp.rcNormalPosition;
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w <= 0 || h <= 0 {
                    return false;
                }
                let b = WindowBounds {
                    x: rc.left,
                    y: rc.top,
                    width: w,
                    height: h,
                };
                mon.is_none_or(|m| !bounds_fill_work_or_monitor(b, m))
            });
            if let Ok(mut pfwp) = self.state.pre_fullscreen_wp.lock() {
                *pfwp = valid_wp;
            }

            let current_normal = if !was_max && !was_iconic {
                get_window_bounds(self.hwnd)
                    .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
            } else {
                None
            };
            let saved_normal = current_normal
                .or_else(|| {
                    get_normal_window_bounds(self.hwnd)
                        .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
                })
                .or_else(|| {
                    self.state
                        .restore_bounds
                        .lock()
                        .ok()
                        .and_then(|g| *g)
                        .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
                });
            if let Ok(mut pfb) = self.state.pre_fullscreen_bounds.lock() {
                *pfb = saved_normal;
            }
            if let Some(valid) = saved_normal {
                if let Ok(mut rb) = self.state.restore_bounds.lock() {
                    *rb = Some(valid);
                }
            }
            self.state
                .updating_fullscreen
                .store(true, Ordering::Release);
            self.state.is_fullscreen.store(true, Ordering::Release);
            self.state.was_maximized.store(false, Ordering::Release);
            self.state
                .schedule_guard
                .is_fullscreen
                .store(true, Ordering::Release);
            // Invalidate any pending delayed DWM style refreshes from a prior fullscreen exit.
            self.state.schedule_guard.bump_generation();
            if let Ok(mut ht) = self.state.hit_test.lock() {
                ht.is_fullscreen = true;
                ht.is_maximized = false;
            }

            if was_max {
                // Clear WS_MAXIMIZE before stretching to the monitor rect so Windows
                // does not clamp/offset a maximized frame on exit/DPI change.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                }
            }

            // Strip WS_CAPTION while keeping WS_THICKFRAME (locked in WM_NCHITTEST),
            // then raise to HWND_TOP across the full monitor rect so Windows hides the taskbar.
            unsafe {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                let borderless =
                    style & !(windows::Win32::UI::WindowsAndMessaging::WS_CAPTION.0 as isize);
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, borderless);
            }
            if let Some(mon) = monitor_info_for_window(self.hwnd) {
                let r = mon.monitor;
                // Keep the fullscreen window 1 px shorter than the monitor rect so DXGI
                // stays on DWM `Composed: Flip` (prevents cross-GPU Optimus corner pulsing
                // on 144 Hz laptops), and explicitly tell Explorer to hide the taskbar via
                // `ITaskbarList2::MarkFullscreenWindow`.
                let h = (r.bottom - r.top).saturating_sub(1).max(1);
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        h,
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                }
                mark_taskbar_fullscreen(self.hwnd, true);
            }
            self.state
                .updating_fullscreen
                .store(false, Ordering::Release);
            self.state.emit(ShellWindowEvent::FullscreenChanged(true));
            self.state.emit(ShellWindowEvent::MaximizedChanged(false));
            Ok(true)
        } else {
            exit_fullscreen_internal(self.hwnd, &self.state, FullscreenExitTarget::PreFullscreen);
            Ok(false)
        }
    }

    /// Exit fullscreen directly into restored windowed bounds (used by Titlebar Restore / `SC_RESTORE`).
    pub fn exit_fullscreen_to_windowed(&self) -> Result<bool> {
        if !self.is_fullscreen() {
            return Ok(false);
        }
        exit_fullscreen_internal(self.hwnd, &self.state, FullscreenExitTarget::Windowed);
        Ok(false)
    }

    pub fn is_mini_player(&self) -> bool {
        self.state.is_mini_player.load(Ordering::Acquire)
    }

    /// Toggles floating always-on-top Picture-in-Picture (Mini Player) window mode,
    /// saving and restoring the previous fullscreen / maximized / windowed bounds.
    pub fn set_mini_player(&self, enabled: bool) -> Result<bool> {
        let was_mini = self.is_mini_player();
        if was_mini == enabled {
            return Ok(enabled);
        }

        if enabled {
            let was_fs = self.is_fullscreen();
            let was_iconic = unsafe { IsIconic(self.hwnd).as_bool() };
            self.state
                .pre_mini_fullscreen
                .store(was_fs, Ordering::Release);

            let (was_max, saved_bounds) = if was_fs {
                // Preserve pre_fullscreen_maximized / pre_fullscreen_bounds / pre_fullscreen_wp
                // instead of calling exit_fullscreen_to_windowed() (which discards maximized state
                // and performs a redundant SetWindowPos).
                let fs_was_max = self.state.pre_fullscreen_maximized.load(Ordering::Acquire);
                let fs_bounds = self
                    .state
                    .pre_fullscreen_bounds
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .or_else(|| get_normal_window_bounds(self.hwnd));

                self.state
                    .updating_fullscreen
                    .store(true, Ordering::Release);
                self.state.is_fullscreen.store(false, Ordering::Release);
                self.state
                    .schedule_guard
                    .is_fullscreen
                    .store(false, Ordering::Release);
                self.state.was_maximized.store(false, Ordering::Release);
                self.state.schedule_guard.bump_generation();
                if let Ok(mut ht) = self.state.hit_test.lock() {
                    ht.is_fullscreen = false;
                    ht.is_maximized = false;
                }
                mark_taskbar_fullscreen(self.hwnd, false);
                let theme = self.state.theme.lock().map(|g| *g).unwrap_or_default();
                let _ = apply_native_dwm_window_styles(self.hwnd, theme, false, false);
                self.state
                    .updating_fullscreen
                    .store(false, Ordering::Release);
                (fs_was_max, fs_bounds)
            } else {
                let zoomed = unsafe { IsZoomed(self.hwnd).as_bool() };
                let bounds = if zoomed || was_iconic {
                    get_normal_window_bounds(self.hwnd)
                } else {
                    get_window_bounds(self.hwnd).or_else(|| get_normal_window_bounds(self.hwnd))
                };
                (zoomed, bounds)
            };

            self.state
                .pre_mini_maximized
                .store(was_max, Ordering::Release);
            if let Ok(mut b) = self.state.pre_mini_bounds.lock() {
                *b = saved_bounds;
            }

            if was_iconic || (!was_fs && was_max) {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                }
            }

            self.state.is_mini_player.store(true, Ordering::Release);

            let dpi = dpi_for_window(self.hwnd);
            let mon = monitor_info_for_window(self.hwnd);
            let desired = self
                .state
                .last_mini_bounds
                .lock()
                .ok()
                .and_then(|g| *g)
                .unwrap_or_else(|| {
                    let w = dip_to_physical(MINI_PLAYER_DEFAULT_WIDTH_DIP, dpi);
                    let h = dip_to_physical(MINI_PLAYER_DEFAULT_HEIGHT_DIP, dpi);
                    let margin = dip_to_physical(MINI_PLAYER_MARGIN_DIP, dpi);
                    if let Some(m) = mon {
                        WindowBounds {
                            x: m.work.right - w - margin,
                            y: m.work.bottom - h - margin,
                            width: w,
                            height: h,
                        }
                    } else {
                        WindowBounds {
                            x: 100,
                            y: 100,
                            width: w,
                            height: h,
                        }
                    }
                });
            let target = mon
                .map(|m| clamp_bounds_to_work_area(desired, m.work))
                .unwrap_or(desired);

            let swp_res = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    target.x,
                    target.y,
                    target.width,
                    target.height,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                )
            };
            if let Err(err) = swp_res {
                self.state.is_mini_player.store(false, Ordering::Release);
                self.state
                    .pre_mini_fullscreen
                    .store(false, Ordering::Release);
                self.state
                    .pre_mini_maximized
                    .store(false, Ordering::Release);
                if let Ok(mut b) = self.state.pre_mini_bounds.lock() {
                    *b = None;
                }
                if !was_fs && was_max {
                    self.maximize();
                }
                if was_fs {
                    self.state.emit(ShellWindowEvent::FullscreenChanged(false));
                    self.state.emit(ShellWindowEvent::MaximizedChanged(false));
                }
                return Err(Win32ShellError::Win32 {
                    api: "SetWindowPos(mini-enter)",
                    code: err.code().0 as u32,
                });
            }
            if was_fs {
                self.state.emit(ShellWindowEvent::FullscreenChanged(false));
                self.state.emit(ShellWindowEvent::MaximizedChanged(false));
            }
            Ok(true)
        } else {
            self.exit_mini_player_internal(false)
        }
    }

    /// Exits Mini Player directly into borderless fullscreen without flashing windowed bounds,
    /// preserving the pre-fullscreen maximized/windowed state.
    pub fn exit_mini_player_to_fullscreen(&self) -> Result<bool> {
        if !self.is_mini_player() {
            return self.set_fullscreen(true);
        }
        self.exit_mini_player_internal(true)
    }

    fn exit_mini_player_internal(&self, force_fullscreen: bool) -> Result<bool> {
        let was_iconic = unsafe { IsIconic(self.hwnd).as_bool() };
        if let Some(cur) = get_window_bounds(self.hwnd) {
            if let Ok(mut last) = self.state.last_mini_bounds.lock() {
                *last = Some(cur);
            }
        }
        self.state.is_mini_player.store(false, Ordering::Release);

        let restore_fs = self.state.pre_mini_fullscreen.swap(false, Ordering::AcqRel);
        let restore_max = self.state.pre_mini_maximized.swap(false, Ordering::AcqRel);
        let restore_bounds = self
            .state
            .pre_mini_bounds
            .lock()
            .ok()
            .and_then(|mut g| g.take());

        if was_iconic {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
        }

        if force_fullscreen || restore_fs {
            let prev_pre_fs_max = self.state.pre_fullscreen_maximized.load(Ordering::Acquire);
            let prev_pre_fs_wp = self.state.pre_fullscreen_wp.lock().ok().and_then(|g| *g);
            let prev_pre_fs_bounds = self
                .state
                .pre_fullscreen_bounds
                .lock()
                .ok()
                .and_then(|g| *g);
            let prev_restore_bounds = self.state.restore_bounds.lock().ok().and_then(|g| *g);
            if !restore_fs {
                // Entered Mini Player from windowed/maximized and explicitly pressed Fullscreen:
                // seed pre-fullscreen state so exiting fullscreen returns to the original state.
                self.state
                    .pre_fullscreen_maximized
                    .store(restore_max, Ordering::Release);
                if let Ok(mut pfwp) = self.state.pre_fullscreen_wp.lock() {
                    *pfwp = None;
                }
                if let Ok(mut pfb) = self.state.pre_fullscreen_bounds.lock() {
                    *pfb = restore_bounds;
                }
                if let Some(valid) = restore_bounds {
                    if let Ok(mut rb) = self.state.restore_bounds.lock() {
                        *rb = Some(valid);
                    }
                }
            }

            // Clear WS_EX_TOPMOST without moving/resizing to windowed bounds first.
            let notop_res = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            if let Err(err) = notop_res {
                self.state.is_mini_player.store(true, Ordering::Release);
                self.state
                    .pre_mini_fullscreen
                    .store(restore_fs, Ordering::Release);
                self.state
                    .pre_mini_maximized
                    .store(restore_max, Ordering::Release);
                if let Ok(mut b) = self.state.pre_mini_bounds.lock() {
                    *b = restore_bounds;
                }
                if !restore_fs {
                    self.state
                        .pre_fullscreen_maximized
                        .store(prev_pre_fs_max, Ordering::Release);
                    if let Ok(mut pfwp) = self.state.pre_fullscreen_wp.lock() {
                        *pfwp = prev_pre_fs_wp;
                    }
                    if let Ok(mut pfb) = self.state.pre_fullscreen_bounds.lock() {
                        *pfb = prev_pre_fs_bounds;
                    }
                    if let Ok(mut rb) = self.state.restore_bounds.lock() {
                        *rb = prev_restore_bounds;
                    }
                }
                return Err(Win32ShellError::Win32 {
                    api: "SetWindowPos(mini-exit-notopmost)",
                    code: err.code().0 as u32,
                });
            }

            self.state
                .updating_fullscreen
                .store(true, Ordering::Release);
            self.state.is_fullscreen.store(true, Ordering::Release);
            self.state.was_maximized.store(false, Ordering::Release);
            self.state
                .schedule_guard
                .is_fullscreen
                .store(true, Ordering::Release);
            self.state.schedule_guard.bump_generation();
            if let Ok(mut ht) = self.state.hit_test.lock() {
                ht.is_fullscreen = true;
                ht.is_maximized = false;
            }
            let prev_style = unsafe {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                let borderless =
                    style & !(windows::Win32::UI::WindowsAndMessaging::WS_CAPTION.0 as isize);
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, borderless);
                style
            };
            let target_mon = restore_bounds
                .and_then(|b| monitor_info_for_point(b.x + b.width / 2, b.y + b.height / 2))
                .or_else(|| monitor_info_for_window(self.hwnd));
            if let Some(mon) = target_mon {
                let r = mon.monitor;
                let h = (r.bottom - r.top).saturating_sub(1).max(1);
                let fs_res = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        h,
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    )
                };
                if let Err(err) = fs_res {
                    unsafe {
                        SetWindowLongPtrW(self.hwnd, GWL_STYLE, prev_style);
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                        );
                    }
                    self.state.is_fullscreen.store(false, Ordering::Release);
                    self.state
                        .schedule_guard
                        .is_fullscreen
                        .store(false, Ordering::Release);
                    if let Ok(mut ht) = self.state.hit_test.lock() {
                        ht.is_fullscreen = false;
                    }
                    self.state
                        .updating_fullscreen
                        .store(false, Ordering::Release);
                    self.state.is_mini_player.store(true, Ordering::Release);
                    self.state
                        .pre_mini_fullscreen
                        .store(restore_fs, Ordering::Release);
                    self.state
                        .pre_mini_maximized
                        .store(restore_max, Ordering::Release);
                    if let Ok(mut b) = self.state.pre_mini_bounds.lock() {
                        *b = restore_bounds;
                    }
                    if !restore_fs {
                        self.state
                            .pre_fullscreen_maximized
                            .store(prev_pre_fs_max, Ordering::Release);
                        if let Ok(mut pfwp) = self.state.pre_fullscreen_wp.lock() {
                            *pfwp = prev_pre_fs_wp;
                        }
                        if let Ok(mut pfb) = self.state.pre_fullscreen_bounds.lock() {
                            *pfb = prev_pre_fs_bounds;
                        }
                        if let Ok(mut rb) = self.state.restore_bounds.lock() {
                            *rb = prev_restore_bounds;
                        }
                    }
                    return Err(Win32ShellError::Win32 {
                        api: "SetWindowPos(mini-exit-fullscreen)",
                        code: err.code().0 as u32,
                    });
                }
                mark_taskbar_fullscreen(self.hwnd, true);
            }
            self.state
                .updating_fullscreen
                .store(false, Ordering::Release);
            self.state.emit(ShellWindowEvent::FullscreenChanged(true));
            self.state.emit(ShellWindowEvent::MaximizedChanged(false));
            return Ok(false);
        }

        let mon = monitor_info_for_window(self.hwnd);
        let fallback = {
            let dpi = dpi_for_window(self.hwnd);
            let w = dip_to_physical(DEFAULT_WINDOWED_WIDTH, dpi);
            let h = dip_to_physical(DEFAULT_WINDOWED_HEIGHT, dpi);
            if let Some(m) = mon {
                WindowBounds {
                    x: m.work.left + ((m.work.right - m.work.left) - w) / 2,
                    y: m.work.top + ((m.work.bottom - m.work.top) - h) / 2,
                    width: w,
                    height: h,
                }
            } else {
                WindowBounds {
                    x: 100,
                    y: 100,
                    width: w,
                    height: h,
                }
            }
        };
        let target_mon = restore_bounds
            .and_then(|b| monitor_info_for_point(b.x + b.width / 2, b.y + b.height / 2))
            .or(mon);
        let target = restore_bounds.unwrap_or(fallback);
        let clamped = target_mon
            .map(|m| clamp_bounds_to_work_area(target, m.work))
            .unwrap_or(target);

        let exit_res = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_NOTOPMOST),
                clamped.x,
                clamped.y,
                clamped.width,
                clamped.height,
                SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            )
        };
        if let Err(err) = exit_res {
            self.state.is_mini_player.store(true, Ordering::Release);
            self.state
                .pre_mini_fullscreen
                .store(restore_fs, Ordering::Release);
            self.state
                .pre_mini_maximized
                .store(restore_max, Ordering::Release);
            if let Ok(mut b) = self.state.pre_mini_bounds.lock() {
                *b = restore_bounds;
            }
            return Err(Win32ShellError::Win32 {
                api: "SetWindowPos(mini-exit)",
                code: err.code().0 as u32,
            });
        }
        if restore_max {
            self.maximize();
        }
        Ok(false)
    }

    /// Begin drag-from-maximize session (`ipc-handlers.js:624-701`).
    pub fn begin_titlebar_drag(&self, screen_x: i32, screen_y: i32) -> Option<WindowBounds> {
        if self.is_fullscreen() || unsafe { IsIconic(self.hwnd).as_bool() } {
            return None;
        }
        if !self.is_maximized() {
            return None;
        }

        let mon = monitor_info_for_point(screen_x, screen_y)
            .or_else(|| monitor_info_for_window(self.hwnd))?;
        set_high_res_timer(true);
        let saved = self.state.restore_bounds.lock().ok().and_then(|g| *g);
        let (bounds, session, _ratio) =
            compute_drag_from_maximize_start(screen_x, screen_y, mon.monitor, mon.work, saved);

        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }

        if let Ok(mut rb) = self.state.restore_bounds.lock() {
            *rb = Some(bounds);
        }
        if let Ok(mut ds) = self.state.drag_session.lock() {
            *ds = Some(session);
        }
        Some(bounds)
    }

    /// Update window position during an active drag-from-maximize session.
    pub fn move_titlebar_drag(&self, screen_x: i32, screen_y: i32) -> bool {
        let session = match self.state.drag_session.lock() {
            Ok(g) => *g,
            Err(_) => return false,
        };
        let Some(session) = session else {
            return false;
        };
        if !session.active {
            return false;
        }
        let Some(mon) = monitor_info_for_point(screen_x, screen_y)
            .or_else(|| monitor_info_for_window(self.hwnd))
        else {
            return false;
        };
        let moved = clamp_dragged_bounds(
            WindowBounds {
                x: screen_x - session.offset_x,
                y: screen_y - session.offset_y,
                width: session.width,
                height: session.height,
            },
            mon.work,
        );
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                moved.x,
                moved.y,
                moved.width,
                moved.height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
        if let Ok(mut rb) = self.state.restore_bounds.lock() {
            *rb = Some(moved);
        }
        true
    }

    /// End an active drag-from-maximize session.
    pub fn end_titlebar_drag(&self) -> bool {
        set_high_res_timer(false);
        if let Ok(mut ds) = self.state.drag_session.lock() {
            let was_active = ds.as_ref().is_some_and(|s| s.active);
            *ds = None;
            return was_active;
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FullscreenExitTarget {
    PreFullscreen,
    Windowed,
    Maximized,
}


pub(super) fn mark_taskbar_fullscreen(hwnd: HWND, fullscreen: bool) {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{ITaskbarList2, TaskbarList};
    unsafe {
        if let Ok(tb) =
            CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
        {
            let _ = tb.HrInit();
            let _ = tb.MarkFullscreenWindow(hwnd, fullscreen);
        }
    }
}

pub(super) fn exit_fullscreen_internal(hwnd: HWND, state: &SubclassState, target: FullscreenExitTarget) {
    mark_taskbar_fullscreen(hwnd, false);
    state.updating_fullscreen.store(true, Ordering::Release);
    state.is_fullscreen.store(false, Ordering::Release);
    state
        .schedule_guard
        .is_fullscreen
        .store(false, Ordering::Release);
    let saved_was_max = state.pre_fullscreen_maximized.swap(false, Ordering::AcqRel);
    let go_maximized = match target {
        FullscreenExitTarget::PreFullscreen => saved_was_max,
        FullscreenExitTarget::Windowed => false,
        FullscreenExitTarget::Maximized => true,
    };
    if let Ok(mut ht) = state.hit_test.lock() {
        ht.is_fullscreen = false;
        ht.is_maximized = go_maximized;
    }

    let theme = state.theme.lock().map(|g| *g).unwrap_or_default();
    let _ = apply_native_dwm_window_styles(hwnd, theme, false, false);

    let mon = monitor_info_for_window(hwnd);
    let saved_wp = state
        .pre_fullscreen_wp
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    let saved_bounds = state
        .pre_fullscreen_bounds
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
        .or_else(|| {
            state
                .restore_bounds
                .lock()
                .ok()
                .and_then(|g| *g)
                .filter(|b| mon.is_none_or(|m| !bounds_fill_work_or_monitor(*b, m)))
        });

    if go_maximized {
        let repaired_bounds =
            saved_bounds.or_else(|| mon.map(|m| compute_default_windowed_bounds(hwnd, m)));
        if let Some(valid) = repaired_bounds {
            if let Ok(mut rb) = state.restore_bounds.lock() {
                *rb = Some(valid);
            }
        }
        state.was_maximized.store(true, Ordering::Release);
        set_high_res_timer(true);
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        if let Some(mut current_wp) = capture_window_placement(hwnd) {
            if let Some(saved_wp) = saved_wp {
                current_wp.rcNormalPosition = saved_wp.rcNormalPosition;
                current_wp.showCmd = SW_SHOWMAXIMIZED.0 as u32;
                unsafe {
                    let _ = SetWindowPlacement(hwnd, &current_wp);
                }
            } else if let Some(bounds) = repaired_bounds {
                let clamped = mon
                    .map(|m| clamp_bounds_to_work_area(bounds, m.work))
                    .unwrap_or(bounds);
                let (dx, dy) = mon
                    .map(|m| (m.work.left - m.monitor.left, m.work.top - m.monitor.top))
                    .unwrap_or((0, 0));
                current_wp.rcNormalPosition = RECT {
                    left: clamped.x - dx,
                    top: clamped.y - dy,
                    right: clamped.x - dx + clamped.width,
                    bottom: clamped.y - dy + clamped.height,
                };
                current_wp.showCmd = SW_SHOWMAXIMIZED.0 as u32;
                unsafe {
                    let _ = SetWindowPlacement(hwnd, &current_wp);
                }
            }
        }
        set_high_res_timer(false);
    } else {
        state.was_maximized.store(false, Ordering::Release);
        let fallback_bounds = mon.map(|m| compute_default_windowed_bounds(hwnd, m));
        if let Some(bounds) = saved_bounds.or(fallback_bounds) {
            let clamped = mon
                .map(|m| clamp_bounds_to_work_area(bounds, m.work))
                .unwrap_or(bounds);
            unsafe {
                if IsZoomed(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    clamped.x,
                    clamped.y,
                    clamped.width,
                    clamped.height,
                    SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
            if let Ok(mut rb) = state.restore_bounds.lock() {
                *rb = Some(clamped);
            }
        } else {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }
        clamp_window_to_work_area(hwnd, state);
    }

    schedule_native_dwm_window_styles(hwnd, theme, Arc::clone(&state.schedule_guard), &[50, 150]);
    state.updating_fullscreen.store(false, Ordering::Release);
    state.emit(ShellWindowEvent::FullscreenChanged(false));
    state.emit(ShellWindowEvent::MaximizedChanged(go_maximized));
}
