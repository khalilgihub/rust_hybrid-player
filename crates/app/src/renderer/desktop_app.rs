use super::*;

impl DesktopApp {
    fn cancel_active_playlist_drag(&mut self) {
        self.playlist_resize_drag = None;
        self.playlist_row_drag = None;
        self.bridge.ui.playlist.resizing = false;
        self.bridge.ui.playlist.clear_drag();
    }

    pub(super) fn begin_playlist_drag_if_hit(&mut self, region: &HitRegion) -> bool {
        if region.target == HitTarget::PlaylistResizeHandle {
            let cur_w = self
                .bridge
                .ui
                .playlist
                .effective_width(self.bridge.ui.viewport_w);
            self.playlist_resize_drag = Some((self.cursor_dip.0, cur_w));
            self.bridge.ui.playlist.resizing = true;
            return true;
        }
        if let HitTarget::PlaylistDragHandle(orig_idx) | HitTarget::PlaylistRow(orig_idx) =
            &region.target
        {
            let grab_offset_y = (self.cursor_dip.1 - region.rect.y).clamp(0.0, 39.0);
            self.playlist_row_drag = Some(PlaylistRowDragState {
                orig_idx: *orig_idx,
                start_x: self.cursor_dip.0,
                start_y: self.cursor_dip.1,
                grab_offset_y,
                from_handle: matches!(region.target, HitTarget::PlaylistDragHandle(_)),
                active: false,
            });
            return true;
        }
        false
    }

    pub(super) fn update_playlist_drag_at_cursor(&mut self) -> bool {
        if let Some((start_x, start_w)) = self.playlist_resize_drag {
            let next_w = start_w + (start_x - self.cursor_dip.0);
            self.bridge
                .ui
                .playlist
                .clamp_width(next_w, self.bridge.ui.viewport_w);
            return true;
        }
        if let Some(mut drag) = self.playlist_row_drag {
            let dy = self.cursor_dip.1 - drag.start_y;
            let dx = self.cursor_dip.0 - drag.start_x;
            let threshold = if drag.from_handle { 2.0 } else { 5.0 };
            if !drag.active && dy.hypot(dx) >= threshold {
                drag.active = true;
                let filtered = self.bridge.ui.playlist.filtered_items();
                let init_pos = filtered
                    .iter()
                    .position(|(orig, _)| *orig == drag.orig_idx)
                    .unwrap_or(0);
                self.bridge.ui.playlist.drag_orig_idx = Some(drag.orig_idx);
                self.bridge.ui.playlist.drag_target_vis_pos = Some(init_pos);
                self.bridge.ui.playlist.drag_grab_offset_y = drag.grab_offset_y;
                self.bridge.ui.playlist.drag_pointer_y = self.cursor_dip.1;
                self.playlist_row_drag = Some(drag);
            }
            if drag.active {
                let list_y = 138.0;
                let list_h = (self.bridge.ui.viewport_h - list_y - 36.0).max(40.0);
                self.bridge.ui.playlist.drag_pointer_y = self.cursor_dip.1;

                let total = self.bridge.ui.playlist.filtered_items().len();
                let max_scroll = ((total as f32) * PLAYLIST_ITEM_HEIGHT - list_h).max(0.0);
                if max_scroll > 0.0 {
                    if self.cursor_dip.1 < list_y + 28.0 {
                        self.bridge.ui.playlist.scroll_top_px =
                            (self.bridge.ui.playlist.scroll_top_px - 8.0).clamp(0.0, max_scroll);
                    } else if self.cursor_dip.1 > list_y + list_h - 28.0 {
                        self.bridge.ui.playlist.scroll_top_px =
                            (self.bridge.ui.playlist.scroll_top_px + 8.0).clamp(0.0, max_scroll);
                    }
                }

                let pointer_content_y = (self.cursor_dip.1 - list_y)
                    + self.bridge.ui.playlist.scroll_top_px
                    + (PLAYLIST_ITEM_HEIGHT * 0.5 - drag.grab_offset_y);
                let target_pos =
                    (pointer_content_y / PLAYLIST_ITEM_HEIGHT).floor().max(0.0) as usize;
                self.bridge.ui.playlist.set_drag_target_pos(target_pos);
                return true;
            }
        }
        false
    }

    pub(super) fn finish_playlist_drag(&mut self) -> bool {
        if !self.bridge.ui.playlist.open {
            if self.playlist_resize_drag.is_some() || self.playlist_row_drag.is_some() {
                self.cancel_active_playlist_drag();
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                }
                return true;
            }
            return false;
        }
        if self.playlist_resize_drag.take().is_some() {
            self.bridge.ui.playlist.resizing = false;
            self.bridge.persist_playlist_width();
            self.ui_dirty = true;
            if let Some(st) = &self.state {
                st.window.set_cursor(CursorIcon::Default);
                st.window.request_redraw();
            }
            return true;
        }
        if let Some(drag) = self.playlist_row_drag.take() {
            if drag.active {
                if let Some((from_orig, to_orig)) =
                    self.bridge.ui.playlist.resolve_drag_destination()
                {
                    let len = self.bridge.ui.playlist.items.len();
                    let mut old_offsets = self.bridge.ui.playlist.row_offsets_y.clone();
                    old_offsets.resize(len, 0.0);
                    if from_orig < len && to_orig < len && from_orig != to_orig {
                        let moved_off = old_offsets.remove(from_orig);
                        old_offsets.insert(to_orig, moved_off);
                    }
                    self.bridge.reorder_playlist_item(from_orig, to_orig);
                    self.bridge.ui.playlist.row_offsets_y = old_offsets;
                }
                self.bridge.ui.playlist.clear_drag();
                self.pending_video_click = None;
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                    st.window.request_redraw();
                }
                return true;
            }
        }
        false
    }

    pub(super) fn current_input_context(&self) -> InputContext {
        let (x, y) = self.cursor_dip;
        let hover_target = self
            .state
            .as_ref()
            .and_then(|s| s.last_frame_output.as_ref())
            .and_then(|f| self.ui_engine.hit_test(f, x, y))
            .map(|r| r.target.clone());
        let hovering_controls = hover_target.as_ref().is_some_and(|t| {
            !matches!(
                t,
                HitTarget::ModalBackdrop
                    | HitTarget::DropdownBackdrop
                    | HitTarget::SinglePreviewOpenFolder
                    | HitTarget::CarouselPrev
                    | HitTarget::CarouselNext
                    | HitTarget::CarouselConfirm
                    | HitTarget::CarouselClose
                    | HitTarget::RecordingOpenFolder
            )
        });
        let in_wheel_exclusion_zone = hover_target.is_some();

        let is_fs = self
            .state
            .as_ref()
            .is_some_and(|s| s.subclass.is_fullscreen());

        InputContext {
            has_active_media: !self.bridge.ui.welcome_active || self.bridge.current_file.is_some(),
            is_playing: self.bridge.ui.playing,
            is_fullscreen: is_fs,
            mini_player: self.bridge.ui.mini_player,
            prevent_exit_fullscreen: self.bridge.prevent_exit_fullscreen,
            is_locked: self.bridge.ui.locked,
            modal_open: self.bridge.ui.active_modal.is_some(),
            bg_accordion_open: self.bridge.ui.bg_accordion_open,
            dropdown_open: self.bridge.ui.active_dropdown.is_some()
                || self.bridge.ui.active_color_picker.is_some(),
            playlist_open: self.bridge.ui.playlist.open,
            text_input_focused: self.bridge.focused_input.is_some(),
            recording_shortcut: self.bridge.ui.recording_shortcut_id.is_some(),
            carousel_open: matches!(
                self.bridge.ui.carousel_mode,
                CarouselMode::DeleteCarousel | CarouselMode::RestoreCarousel
            ),
            carousel_restore_mode: self.bridge.ui.carousel_mode == CarouselMode::RestoreCarousel,
            hovering_controls,
            dragging_slider: self.active_slider_drag.is_some(),
            in_wheel_exclusion_zone,
            mouse_button_down: self.mouse_down,
            interactive_control_focused: self
                .bridge
                .ui
                .focused_target
                .as_ref()
                .is_some_and(is_interactive_control_for_space),
        }
    }

    fn clear_mini_player_overlays(&mut self, entering: bool) {
        self.bridge.ui.active_dropdown = None;
        self.bridge.ui.dropdown_scroll_y = 0.0;
        self.last_mini_drag_press = None;
        self.pending_video_click = None;
        if entering {
            self.cancel_active_playlist_drag();
            if self.bridge.ui.playlist.open {
                self.bridge.toggle_playlist();
            }
            self.bridge.ui.active_color_picker = None;
            self.bridge.ui.bg_accordion_open = false;
            self.bridge.ui.carousel_mode = CarouselMode::Hidden;
            if self.bridge.ui.active_modal.is_some() {
                self.bridge.ui.close_modals();
            }
            self.bridge.focused_input = None;
        }
    }

    pub(super) fn set_mini_player(&mut self, enabled: bool) {
        if enabled && self.bridge.ui.welcome_active {
            return;
        }
        if let Some(st) = &self.state {
            match st.subclass.set_mini_player(enabled) {
                Ok(actual) => {
                    self.bridge.ui.mini_player = actual;
                    self.clear_mini_player_overlays(actual);
                }
                Err(err) => {
                    eprintln!("[hybrid-app] set_mini_player({enabled}) failed: {err}");
                    self.bridge.ui.mini_player = st.subclass.is_mini_player();
                }
            }
        } else {
            self.bridge.ui.mini_player = enabled;
            self.clear_mini_player_overlays(enabled);
        }
        self.sync_window_maximize_state();
        self.ui_dirty = true;
    }

    pub(super) fn exit_mini_player_to_fullscreen(&mut self) {
        if let Some(st) = &self.state {
            match st.subclass.exit_mini_player_to_fullscreen() {
                Ok(_) => {
                    let is_mini = st.subclass.is_mini_player();
                    self.bridge.ui.mini_player = is_mini;
                    if !is_mini {
                        self.clear_mini_player_overlays(false);
                    }
                }
                Err(err) => {
                    eprintln!("[hybrid-app] exit_mini_player_to_fullscreen failed: {err}");
                    self.bridge.ui.mini_player = st.subclass.is_mini_player();
                }
            }
        } else {
            self.bridge.ui.mini_player = false;
            self.clear_mini_player_overlays(false);
        }
        self.sync_window_maximize_state();
        self.ui_dirty = true;
    }

    pub(super) fn dispatch_input_actions(&mut self, actions: Vec<InputAction>, event_loop: &ActiveEventLoop) {
        for action in actions {
            match action {
                InputAction::ShortcutAction(id) => match id.as_str() {
                    "toggle-mini-player" => {
                        self.set_mini_player(!self.bridge.ui.mini_player);
                    }
                    "toggle-fullscreen" => {
                        if self.bridge.ui.mini_player {
                            self.exit_mini_player_to_fullscreen();
                        } else {
                            if let Some(st) = &self.state {
                                let next = !st.subclass.is_fullscreen();
                                let _ = st.subclass.set_fullscreen(next);
                            }
                            self.sync_window_maximize_state();
                            self.ui_dirty = true;
                        }
                    }
                    "exit-fullscreen" => {
                        if self.bridge.ui.mini_player {
                            self.set_mini_player(false);
                        } else {
                            if let Some(st) = &self.state {
                                let _ = st.subclass.set_fullscreen(false);
                            }
                            self.sync_window_maximize_state();
                            self.ui_dirty = true;
                        }
                    }
                    "quit" => {
                        self.bridge.shutdown_for_exit();
                        event_loop.exit();
                    }
                    other => self.bridge.execute_shortcut_action(other),
                },
                InputAction::TakeSingleScreenshot => self.bridge.take_single_screenshot(None),
                InputAction::TakePngScreenshot => {
                    self.bridge
                        .take_single_screenshot(Some(hybrid_mpv_engine::ScreenshotFormat::Png));
                }
                InputAction::StartBurstCapture => self.bridge.start_burst_capture(),
                InputAction::StopBurstCapture => self.bridge.stop_burst_capture(),
                InputAction::BurstTickCapture => self.bridge.burst_tick_frame(),
                InputAction::CarouselNavigate(dir) => self.bridge.navigate_carousel(dir),
                InputAction::CarouselClose => {
                    self.bridge.ui.carousel_mode = CarouselMode::Hidden;
                }
                InputAction::CarouselConfirmAction => self.bridge.confirm_carousel_action(),
                InputAction::DismissModalOrPopover => {
                    if self.bridge.ui.active_dropdown.is_some() {
                        self.bridge.ui.active_dropdown = None;
                    } else if self.bridge.ui.active_color_picker.is_some() {
                        self.bridge.ui.active_color_picker = None;
                    } else if self.bridge.ui.bg_accordion_open {
                        self.bridge.ui.bg_accordion_open = false;
                        self.bridge.ui.anim.trigger_bg_accordion_out();
                    } else if self.bridge.ui.active_modal.is_some() {
                        self.bridge.ui.close_modals_animated();
                    }
                    self.bridge.focused_input = None;
                }
                InputAction::TogglePlaylistDrawer => {
                    self.cancel_active_playlist_drag();
                    self.bridge.toggle_playlist();
                }
                InputAction::ExitMiniPlayer => self.set_mini_player(false),
                InputAction::ExitFullscreen => {
                    if self.bridge.ui.mini_player {
                        self.set_mini_player(false);
                    } else if let Some(st) = &self.state {
                        if st.subclass.is_fullscreen() {
                            log_fullscreen_event(
                                "exit",
                                "reason=escape_or_shortcut",
                                &self.bridge.user_data_dir,
                            );
                            let _ = st.subclass.set_fullscreen(false);
                        }
                    }
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                }
                InputAction::AdjustVolumeDelta(step) => self.bridge.adjust_volume(step),
            }
            // Cancel any active playlist drag if an action (e.g. P, L, M, Esc) closed the sidebar.
            if !self.bridge.ui.playlist.open
                && (self.playlist_resize_drag.is_some() || self.playlist_row_drag.is_some())
            {
                self.cancel_active_playlist_drag();
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                }
            }
        }
    }

    pub(super) fn handle_hit_action(
        &mut self,
        target: &HitTarget,
        rect: Option<RectPx>,
        pointer_dip: Option<(f32, f32)>,
        event_loop: &ActiveEventLoop,
    ) {
        match target {
            HitTarget::TitlebarMinimize => {
                if let Some(st) = &self.state {
                    st.subclass.minimize();
                }
            }
            HitTarget::TitlebarMaximize => {
                if let Some(st) = &self.state {
                    if st.subclass.is_fullscreen() {
                        let _ = st.subclass.exit_fullscreen_to_windowed();
                    } else {
                        st.subclass.toggle_maximize();
                    }
                }
                self.sync_window_maximize_state();
                self.ui_dirty = true;
            }
            HitTarget::TitlebarClose => {
                self.bridge.shutdown_for_exit();
                event_loop.exit();
            }
            HitTarget::MiniPlayerToggle => {
                self.set_mini_player(!self.bridge.ui.mini_player);
            }
            HitTarget::MiniPlayerRewind10 => {
                let step = self.bridge.ui.seek_step_secs as f64;
                self.bridge.seek_relative(-step);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerForward10 => {
                let step = self.bridge.ui.seek_step_secs as f64;
                self.bridge.seek_relative(step);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerScreenshot => {
                self.bridge.take_single_screenshot(None);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerDeleteScreenshot => {
                self.bridge.delete_latest_screenshot();
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerRestoreScreenshot => {
                self.bridge.restore_latest_screenshot();
                self.ui_dirty = true;
            }
            HitTarget::SubtitlesButton if self.bridge.ui.mini_player => {
                self.bridge
                    .toggle_dropdown(DropdownKind::MiniPlayerSubtitles);
                self.ui_dirty = true;
            }
            HitTarget::FullscreenToggle => {
                if self.bridge.ui.mini_player {
                    log_fullscreen_event(
                        "toggle",
                        "target_fullscreen=true (from_mini_player)",
                        &self.bridge.user_data_dir,
                    );
                    self.exit_mini_player_to_fullscreen();
                } else {
                    if let Some(st) = &self.state {
                        let next = !st.subclass.is_fullscreen();
                        log_fullscreen_event(
                            "toggle",
                            &format!("target_fullscreen={next}"),
                            &self.bridge.user_data_dir,
                        );
                        let _ = st.subclass.set_fullscreen(next);
                    }
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                }
            }
            other => {
                if let (Some(r), Some((px, py))) = (rect, pointer_dip) {
                    let rx = if r.width > 0.0 {
                        ((px - r.x) / r.width).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let ry = if r.height > 0.0 {
                        ((py - r.y) / r.height).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    self.bridge.apply_hit_with_ratio(other, Some(rx), Some(ry));
                } else {
                    self.bridge.handle_hit_target(other);
                }
                if matches!(
                    other,
                    HitTarget::ShortcutResetOne(_) | HitTarget::ShortcutResetAll
                ) {
                    self.input
                        .shortcuts
                        .apply_custom_shortcuts(&self.bridge.ui.custom_shortcuts);
                } else if matches!(
                    other,
                    HitTarget::SettingsMouseScreenshotSelect | HitTarget::DropdownOption(_)
                ) {
                    self.input
                        .shortcuts
                        .set_screenshot_mouse_button(self.bridge.ui.screenshot_mouse_button);
                }
                if self.bridge.quit_requested {
                    event_loop.exit();
                }
            }
        }
    }

    pub(super) fn sync_window_maximize_state(&mut self) {
        if let Some(st) = &self.state {
            self.bridge.ui.mini_player = st.subclass.is_mini_player();
            self.bridge.ui.window_maximize_state = if st.subclass.is_fullscreen() {
                WindowMaximizeState::Fullscreen
            } else if st.subclass.is_maximized() {
                WindowMaximizeState::Maximized
            } else {
                WindowMaximizeState::Restored
            };
        }
    }

    pub(super) fn render_frame(&mut self) {
        perf_probe::note_ui_frame();
        let rf_started = Instant::now();
        self.sync_window_maximize_state();
        if self.bridge.ui.mini_player && self.bridge.ui.welcome_active {
            self.set_mini_player(false);
        }
        let Some(st) = &mut self.state else {
            return;
        };

        let dpr = st.window.scale_factor() as f32;
        let size = st.window.inner_size();
        self.bridge.ui.viewport_w = (size.width as f32 / dpr).max(240.0);
        self.bridge.ui.viewport_h = (size.height as f32 / dpr).max(140.0);
        self.bridge.ui.dpr = dpr;

        if self.bridge.ui.theme != self.last_shell_theme {
            let _ = st.subclass.set_theme(to_shell_theme(self.bridge.ui.theme));
            self.last_shell_theme = self.bridge.ui.theme;
        }
        if self.bridge.ui.window_title != self.last_window_title {
            st.window.set_title(&self.bridge.ui.window_title);
            self.last_window_title = self.bridge.ui.window_title.clone();
        }

        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.1);
        self.last_tick = now;
        let elapsed = now.duration_since(self.started_at).as_secs_f64();

        let _ = self.bridge.ui.step_animations(dt);

        let custom_pics_dirty = self.last_gridmotion_gen != self.bridge.gridmotion_pictures_gen;
        if custom_pics_dirty {
            self.last_gridmotion_gen = self.bridge.gridmotion_pictures_gen;
        }
        st.gpu_bridge.sync_welcome_effects(
            &st.device,
            &st.queue,
            &self.bridge.ui,
            &self.bridge.gridmotion_custom_pictures,
            custom_pics_dirty,
        );
        st.gpu_bridge
            .compositor
            .graph
            .effects
            .set_quality(self.bridge.ui.welcome_quality);

        self.bridge.ui.focused_text_field = self.bridge.focused_input;
        let frame = self.ui_engine.build_frame(&self.bridge.ui);
        if self.bridge.ui.active_modal.is_some() && self.bridge.ui.focused_target.is_none() {
            if let Some(first) = collect_modal_focusables(&frame).into_iter().next() {
                self.bridge.ui.focused_target = Some(first);
            }
        }
        sync_hit_test_regions(&st.subclass, &frame);

        let a11y_dpr = dpr as f64;
        st.accesskit
            .update_if_active(|| scale_a11y_tree_for_window(&frame.a11y_tree, a11y_dpr));

        if !self.bridge.ui.paused_frame_visible {
            if let Some(key) = st
                .uploaded_image_sources
                .keys()
                .find(|key| key.starts_with("paused-frame:"))
                .cloned()
            {
                st.uploaded_image_sources.remove(&key);
                st.gpu_bridge.remove_image(&key);
            }
        }

        let cur_file_prefix = format!("{}|", self.bridge.current_file.as_deref().unwrap_or(""));
        let keep_latest_hover = self.bridge.ui.hover_thumb_has_frame
            && self.bridge.ui.hover_thumb_norm.is_some()
            && st
                .uploaded_image_sources
                .get("hover-thumb:latest")
                .is_some_and(|prev| prev.starts_with(&cur_file_prefix));
        if !keep_latest_hover
            && st
                .uploaded_image_sources
                .remove("hover-thumb:latest")
                .is_some()
        {
            st.gpu_bridge.remove_image("hover-thumb:latest");
        }

        let upload_and_track = |gpu_bridge: &mut UiGpuBridge,
                                uploaded_sources: &mut HashMap<String, String>,
                                device: &wgpu::Device,
                                queue: &wgpu::Queue,
                                key: &str,
                                src_id: String,
                                w: u32,
                                h: u32,
                                rgba: &[u8]| {
            let evicted = gpu_bridge.set_image_rgba(device, queue, key, w, h, rgba);
            for k in evicted {
                uploaded_sources.remove(&k);
            }
            uploaded_sources.insert(key.to_string(), src_id);
        };

        for slot in &frame.image_slots {
            if let Some(generation_str) = slot.key.strip_prefix("paused-frame:") {
                let source_id = format!("paused-frame:{generation_str}");
                let needs_upload = !st.gpu_bridge.has_image(&slot.key)
                    || st
                        .uploaded_image_sources
                        .get(&slot.key)
                        .is_none_or(|previous| previous != &source_id);
                if needs_upload {
                    if let Some((width, height, rgba)) = self.bridge.paused_frame_data.as_ref() {
                        upload_and_track(
                            &mut st.gpu_bridge,
                            &mut st.uploaded_image_sources,
                            &st.device,
                            &st.queue,
                            &slot.key,
                            source_id,
                            *width,
                            *height,
                            rgba,
                        );
                    }
                }
            } else if let Some(norm_str) = slot.key.strip_prefix("hover-thumb:") {
                if let Ok(norm) = norm_str.parse::<f32>() {
                    let src_id = format!(
                        "{}|{}",
                        self.bridge.current_file.as_deref().unwrap_or(""),
                        norm_str
                    );
                    let needs_upload = !st.gpu_bridge.has_image(&slot.key)
                        || st
                            .uploaded_image_sources
                            .get(&slot.key)
                            .is_none_or(|prev| prev != &src_id);
                    let needs_latest = !st.gpu_bridge.has_image("hover-thumb:latest")
                        || st
                            .uploaded_image_sources
                            .get("hover-thumb:latest")
                            .is_none_or(|prev| prev != &src_id);
                    if needs_upload || needs_latest {
                        let thumb_norm = self.bridge.ui.hover_thumb_norm.unwrap_or(norm);
                        if let Some((w, h, rgba)) = self.bridge.get_seek_thumbnail_rgba(thumb_norm)
                        {
                            if needs_upload {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    &slot.key,
                                    src_id.clone(),
                                    *w,
                                    *h,
                                    rgba,
                                );
                            }
                            if needs_latest {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    "hover-thumb:latest",
                                    src_id,
                                    *w,
                                    *h,
                                    rgba,
                                );
                            }
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("screenshot-deleted:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .deleted_screenshot_stack
                        .get(idx)
                        .map(|r| r.staged_path.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_screenshot_rgba(&slot.key, idx, true)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        } else {
                            st.gpu_bridge.remove_image(&slot.key);
                            st.uploaded_image_sources.remove(&slot.key);
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("screenshot:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .session_screenshots
                        .get(idx)
                        .map(|s| s.file_path.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_screenshot_rgba(&slot.key, idx, false)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        } else {
                            st.gpu_bridge.remove_image(&slot.key);
                            st.uploaded_image_sources.remove(&slot.key);
                        }
                    }
                }
            } else if let Some(rest) = slot.key.strip_prefix("carousel:") {
                if let Some((idx_str, _)) = rest.split_once(':') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        let restore_mode =
                            self.bridge.ui.carousel_mode == CarouselMode::RestoreCarousel;
                        let path_id = if restore_mode {
                            self.bridge
                                .deleted_screenshot_stack
                                .get(idx)
                                .map(|r| r.staged_path.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        } else {
                            self.bridge
                                .session_screenshots
                                .get(idx)
                                .map(|s| s.file_path.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        };
                        let needs_upload = !path_id.is_empty()
                            && (!st.gpu_bridge.has_image(&slot.key)
                                || st
                                    .uploaded_image_sources
                                    .get(&slot.key)
                                    .is_none_or(|prev| prev != &path_id));
                        if needs_upload {
                            if let Some((w, h, rgba)) = self
                                .bridge
                                .resolve_or_request_screenshot_rgba(&slot.key, idx, restore_mode)
                            {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    &slot.key,
                                    path_id,
                                    w,
                                    h,
                                    &rgba,
                                );
                            } else {
                                st.gpu_bridge.remove_image(&slot.key);
                                st.uploaded_image_sources.remove(&slot.key);
                            }
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("bg-thumb:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .gridmotion_custom_pictures
                        .get(idx)
                        .cloned()
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_gridmotion_thumb_rgba(&slot.key, idx)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        }
                    }
                }
            }
        }

        let surf_started = Instant::now();
        let surface_tex = match st.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => tex,
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
                drop(tex);
                st.surface.configure(&st.device, &st.surface_config);
                self.ui_dirty = true;
                st.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                let cur_size = st.window.inner_size();
                if cur_size.width > 0 && cur_size.height > 0 {
                    st.surface_config.width = cur_size.width;
                    st.surface_config.height = cur_size.height;
                    st.surface.configure(&st.device, &st.surface_config);
                    st.gpu_bridge
                        .resize(&st.device, cur_size.width, cur_size.height);
                    if let Some(dx) = &st.dx_bridge {
                        dx.request_recreate();
                    }
                    self.ui_dirty = true;
                    st.window.request_redraw();
                }
                return;
            }
            _ => return,
        };
        perf_probe::phase("ui.surface", surf_started, 10_000);
        let encode_started = Instant::now();
        let target_view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        if let Some(dx) = &st.dx_bridge {
            let is_10bit_surface = matches!(
                st.surface_config.format,
                wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
            );
            let effective_10bit = is_10bit_surface && dx.is_10bit();
            if effective_10bit != st.last_dx_10bit {
                if let Some(mpv) = &self.bridge.mpv {
                    sync_mpv_hdr_options(mpv, st.hdr_negotiation, effective_10bit);
                }
                st.last_dx_10bit = effective_10bit;
            }
        }

        if let (Some(dx), Some((vw, vh))) = (&st.dx_bridge, self.bridge.video_dimensions) {
            let max_dim = st.device.limits().max_texture_dimension_2d.clamp(1, 16384);
            let (tw, th) =
                hybrid_mpv_engine::clamp_dx_dimensions(vw, vh, max_dim).unwrap_or((1, 1));
            if st.last_dx_video_dims != Some((tw, th)) {
                dx.resize(tw, th);
                st.last_dx_video_dims = Some((tw, th));
            }
        } else if self.bridge.video_dimensions.is_none() {
            st.last_dx_video_dims = None;
        }

        let acquire_started = Instant::now();
        let acquired_video = if !self.bridge.ui.welcome_active
            && !self.bridge.ui.is_audio_only
            && self.bridge.video_dimensions.is_some()
        {
            st.dx_bridge
                .as_ref()
                .and_then(|dx| dx.acquire_frame_for_submit())
        } else {
            if let Some(dx) = &st.dx_bridge {
                dx.clear_retained_frame();
            }
            None
        };
        perf_probe::phase("ui.acquire", acquire_started, 5_000);

        let main_w = hybrid_ui::layout::compute_main_viewport_width(&self.bridge.ui);
        let vp_w_norm = (main_w / self.bridge.ui.viewport_w.max(1.0)).clamp(0.01, 1.0);
        let scene_source = if let Some((ref video_frame, _)) = acquired_video {
            SceneSource::VideoViewport {
                texture_view: &video_frame.view,
                transform: VideoFrameTransform {
                    video_width: video_frame.width.max(1),
                    video_height: video_frame.height.max(1),
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
                viewport_norm: [0.0, 0.0, vp_w_norm, 1.0],
            }
        } else if self.bridge.ui.welcome_active {
            SceneSource::Welcome(self.bridge.ui.welcome_background)
        } else {
            SceneSource::ClearOnly
        };

        let mut encoder = st
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hybrid-main-encoder"),
            });

        st.gpu_bridge.encode_frame(
            &st.device,
            &st.queue,
            &mut encoder,
            &target_view,
            &self.bridge.ui,
            &frame,
            scene_source,
            dpr,
            elapsed,
            dt,
        );

        if let (Some(dx), Some((ref video_frame, _))) =
            (st.dx_bridge.as_ref(), acquired_video.as_ref())
        {
            dx.stage_wgpu_done_signal(video_frame);
        }

        perf_probe::phase("ui.encode", encode_started, 15_000);
        let submit_started = Instant::now();
        st.queue.submit(Some(encoder.finish()));
        perf_probe::phase("ui.submit", submit_started, 8_000);
        let present_started = Instant::now();
        st.queue.present(surface_tex);
        perf_probe::phase("ui.present", present_started, 8_000);
        perf_probe::phase("ui.frame", rf_started, 25_000);
        st.last_frame_output = Some(frame);
        self.ui_dirty = false;
    }

    pub(super) fn process_drop_batch(&mut self) {
        let paths = std::mem::take(&mut self.pending_drop_paths);
        if paths.is_empty() {
            return;
        }
        let has_media = !self.bridge.ui.welcome_active || self.bridge.current_file.is_some();
        match classify_dropped_files(&paths, has_media) {
            DroppedFilesPlan::LoadSubtitlesOnly(subs) => {
                self.bridge.add_companion_subtitles(&subs);
            }
            DroppedFilesPlan::SubtitlesWithoutMedia => {
                self.bridge.push_toast(
                    ToastKind::Info,
                    "Open a video first before loading subtitles",
                );
            }
            DroppedFilesPlan::OpenMedia {
                media_files,
                companion_subtitles,
                replace_playlist,
            } => {
                if !companion_subtitles.is_empty() {
                    self.pending_companion_subtitles.extend(companion_subtitles);
                    self.companion_subtitle_flush_at =
                        Some(Instant::now() + Duration::from_millis(300));
                }
                self.bridge.open_files(&media_files, replace_playlist, true);
            }
            DroppedFilesPlan::Empty => {}
        }
        self.ui_dirty = true;
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }
}

pub(super) fn load_app_window_icon() -> Option<winit::window::Icon> {
    let bytes = include_bytes!("../../../../assets/icons/icon.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

pub(super) fn is_network_media_arg(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
}

pub(super) fn dropdown_meta(kind: DropdownKind, ui: &UiState) -> (HitTarget, usize) {
    match kind {
        DropdownKind::SettingsTheme => (HitTarget::SettingsThemeSelect, 3),
        DropdownKind::SettingsMotion => (HitTarget::SettingsMotionSelect, 3),
        DropdownKind::SettingsSeekStep => (HitTarget::SettingsSeekStepSelect, 3),
        DropdownKind::SettingsScreenshotFormat => (HitTarget::SettingsScreenshotFormatSelect, 3),
        DropdownKind::SettingsMouseScreenshot => (HitTarget::SettingsMouseScreenshotSelect, 4),
        DropdownKind::EqPreset => (HitTarget::EqPresetSelect, 10),
        DropdownKind::YoutubeQuality => {
            let enabled_count = ui
                .youtube_quality_options
                .iter()
                .filter(|q| {
                    !q.eq_ignore_ascii_case("loading...") && !q.eq_ignore_ascii_case("loading")
                })
                .count()
                .max(2);
            (HitTarget::YoutubeQualityButton, enabled_count)
        }
        DropdownKind::MiniPlayerSubtitles => {
            (HitTarget::SubtitlesButton, ui.subtitle_tracks.len() + 1)
        }
        DropdownKind::BgGridmotionAspectRatio => (
            HitTarget::BgControlInput("bgGridmotionAspectRatio".to_string()),
            5,
        ),
    }
}

pub(super) fn dropdown_total_items(kind: DropdownKind, ui: &UiState) -> usize {
    match kind {
        DropdownKind::YoutubeQuality => ui.youtube_quality_options.len().max(2),
        DropdownKind::MiniPlayerSubtitles => ui.subtitle_tracks.len() + 1,
        _ => dropdown_meta(kind, ui).1,
    }
}

pub(super) fn clamp_dropdown_scroll_to_focus(ui: &mut UiState, kind: DropdownKind, focused_idx: usize) {
    let total = dropdown_total_items(kind, ui);
    let row_h = 30.0_f32;
    let full_h = 12.0 + (total as f32) * row_h;
    let menu_h = full_h.min(240.0).min((ui.viewport_h - 48.0).max(96.0));
    let max_scroll = (full_h - menu_h).max(0.0);
    if max_scroll <= 0.5 {
        ui.dropdown_scroll_y = 0.0;
        return;
    }
    let visible_h = (menu_h - 12.0).max(row_h);
    let top = (focused_idx as f32) * row_h;
    let bottom = top + row_h;
    if top < ui.dropdown_scroll_y {
        ui.dropdown_scroll_y = top.clamp(0.0, max_scroll);
    } else if bottom > ui.dropdown_scroll_y + visible_h {
        ui.dropdown_scroll_y = (bottom - visible_h).clamp(0.0, max_scroll);
    }
}

pub(super) fn log_fullscreen_event(event: &str, details: &str, user_data_dir: &std::path::Path) {
    if std::env::var("HYBRID_FS_DEBUG")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let line = format!("[{ts}ms] [FULLSCREEN-LOG] {event} | {details}\n");
        eprint!("{line}");
        let log_path = user_data_dir.join("fullscreen-debug.log");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    }
}

pub(super) fn show_startup_error_dialog(title: &str, message: &str) {
    eprintln!("[hybrid-app] {title}: {message}");
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let msg_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(msg_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
