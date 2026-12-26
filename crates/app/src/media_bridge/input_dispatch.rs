use super::*;

impl MediaBridge {
    pub fn execute_shortcut_action(&mut self, action_id: &str) {
        match action_id {
            "toggle-play" => self.toggle_play(),
            "stop" => self.stop_playback(),
            "seek-back-5" => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(-step);
            }
            "seek-forward-5" => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(step);
            }
            "volume-up" => self.adjust_volume(5),
            "volume-down" => self.adjust_volume(-5),
            "toggle-mute" => {
                self.toggle_mute();
                self.push_toast(
                    ToastKind::Info,
                    if self.ui.muted { "Muted" } else { "Unmuted" },
                );
            }
            "speed-up" => {
                let speed = (self.ui.speed + 0.25).min(4.0);
                self.set_speed(speed);
                self.push_toast(ToastKind::Info, format!("Speed: {speed}x"));
            }
            "speed-down" => {
                let speed = (self.ui.speed - 0.25).max(0.25);
                self.set_speed(speed);
                self.push_toast(ToastKind::Info, format!("Speed: {speed}x"));
            }
            "frame-forward" => {
                if !self.has_active_media_for_action() {
                    return;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.frame_step();
                }
                self.schedule_paused_frame_capture(Duration::from_millis(40));
                self.push_toast(ToastKind::Info, "Frame →");
            }
            "frame-backward" => {
                if !self.has_active_media_for_action() {
                    return;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.frame_back_step();
                }
                self.schedule_paused_frame_capture(Duration::from_millis(40));
                self.push_toast(ToastKind::Info, "← Frame");
            }
            "toggle-stats" if !self.ui.mini_player => {
                self.ui.stats_overlay.visible = !self.ui.stats_overlay.visible;
            }
            "toggle-subtitles" if !self.ui.mini_player => self.toggle_modal(ModalId::Subtitles),
            "toggle-equalizer" if !self.ui.mini_player => self.toggle_modal(ModalId::Equalizer),
            "cycle-audio" => self.cycle_audio_track(),
            "sub-delay-down" => self.adjust_subtitle_delay(-0.1),
            "sub-delay-up" => self.adjust_subtitle_delay(0.1),
            "next-track" | "next" => self.next_track(),
            "previous-track" | "previous" => self.previous_track(),
            "screenshot" => self.take_single_screenshot(None),
            "screenshot-png" => self.take_single_screenshot(Some(ScreenshotFormat::Png)),
            "delete-latest-screenshot" => self.delete_latest_screenshot(),
            "restore-latest-screenshot" => self.restore_latest_screenshot(),
            "toggle-screenshot-carousel" => self.toggle_carousel(false),
            "toggle-restore-carousel" => self.toggle_carousel(true),
            "toggle-recording" => self.toggle_clip_recording(),
            "unlock-ui" => self.set_locked(false),
            "toggle-lock" if !self.ui.mini_player => self.set_locked(!self.ui.locked),
            "toggle-repeat" => {
                let mode = self.playlist.cycle_repeat();
                self.sync_playlist_to_ui();
                let label = match mode {
                    CoreRepeatMode::None => "Repeat off",
                    CoreRepeatMode::One => "Repeat one",
                    CoreRepeatMode::All => "Repeat all",
                };
                self.push_toast(ToastKind::Info, label);
            }
            "toggle-ab-loop" => self.cycle_ab_loop(),
            "toggle-time-format" => {
                self.ui.time_remaining_mode = !self.ui.time_remaining_mode;
            }
            "toggle-playlist" if !self.ui.mini_player => self.toggle_playlist(),
            "toggle-bg-settings" if self.ui.welcome_active && !self.ui.mini_player => {
                self.toggle_modal(ModalId::BgSettings);
            }
            "toggle-settings" if !self.ui.mini_player => self.toggle_modal(ModalId::Settings),
            "open-network-stream" if !self.ui.mini_player => {
                self.toggle_modal(ModalId::NetworkStream);
                if self.ui.active_modal == Some(ModalId::NetworkStream) {
                    self.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
                }
            }
            "open-file" => self.open_file_dialog(false, false),
            "open-multiple-files" => self.open_file_dialog(true, false),
            "open-folder" => self.open_folder_dialog(),
            "show-shortcuts" if !self.ui.mini_player => {
                let binding_for = |id: &str| {
                    let raw = self
                        .ui
                        .custom_shortcuts
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| ShortcutManager::get_default_binding(id).to_string());
                    format_combo_compact(&raw)
                };
                let play_k = binding_for("toggle-play");
                let fs_k = binding_for("toggle-fullscreen");
                let mute_k = binding_for("toggle-mute");
                let shot_k = binding_for("screenshot");
                self.push_toast(
                    ToastKind::Info,
                    format!(
                        "Shortcuts: {}=Play, {}=Fullscreen, {}=Mute, {}=Screenshot",
                        if play_k.is_empty() {
                            "Space"
                        } else {
                            play_k.as_str()
                        },
                        if fs_k.is_empty() { "F" } else { fs_k.as_str() },
                        if mute_k.is_empty() {
                            "M"
                        } else {
                            mute_k.as_str()
                        },
                        if shot_k.is_empty() {
                            "S"
                        } else {
                            shot_k.as_str()
                        },
                    ),
                );
            }
            "show-about" => {
                self.push_toast(
                    ToastKind::Info,
                    format!(
                        "Hybrid Player v{} — Next-gen media player",
                        env!("CARGO_PKG_VERSION")
                    ),
                );
            }
            "quit" => self.shutdown_for_exit(),
            seek if seek.starts_with("seek-") => {
                if let Ok(pct) = seek.trim_start_matches("seek-").parse::<f64>() {
                    if (0.0..=100.0).contains(&pct) {
                        self.seek_normalized(pct / 100.0);
                    }
                }
            }
            _ => {}
        }
    }


    /// Dispatches a UI pointer/AccessKit interaction with optional normalized slider ratios (`0.0..=1.0`).
    pub fn apply_hit_with_ratio(
        &mut self,
        target: &HitTarget,
        ratio_x: Option<f32>,
        ratio_y: Option<f32>,
    ) {
        if self.ui.bg_accordion_open
            && matches!(
                target,
                HitTarget::BgControlInput(_)
                    | HitTarget::EqBandSlider(_)
                    | HitTarget::SpeedSlider
                    | HitTarget::SubDelaySlider
                    | HitTarget::SubtitleFontSizeSlider
                    | HitTarget::SubtitleBgOpacitySlider
                    | HitTarget::ColorPickerSpectrum
                    | HitTarget::ColorPickerChannel(_)
            )
        {
            self.ui.bg_accordion_open = false;
            self.ui.anim.trigger_bg_accordion_out();
        }
        let rx = ratio_x.unwrap_or(0.5).clamp(0.0, 1.0);
        let ry = ratio_y.unwrap_or(0.5).clamp(0.0, 1.0);
        match target {
            HitTarget::ProgressSeek => self.seek_normalized(rx as f64),
            HitTarget::VolumeSlider => {
                let max_vol = if self.ui.volume_boost_enabled {
                    200.0
                } else {
                    100.0
                };
                self.set_volume_pct((rx * max_vol).round() as u32);
            }
            HitTarget::EqBandSlider(idx) => {
                let db = (((1.0 - ry) as f64) * 24.0 - 12.0).clamp(-12.0, 12.0);
                self.set_eq_band_debounced(*idx, (db * 2.0).round() / 2.0);
            }
            HitTarget::SpeedSlider => {
                let speed = (0.1 + (rx as f64) * 3.9).clamp(0.1, 4.0);
                self.set_speed((speed * 20.0).round() / 20.0);
            }
            HitTarget::SubDelaySlider => {
                let secs = ((rx as f64) * 20.0 - 10.0).clamp(-10.0, 10.0);
                self.set_subtitle_delay((secs * 10.0).round() / 10.0);
            }
            HitTarget::SubtitleFontSizeSlider => {
                let span = (SUBTITLE_FONT_SIZE_MAX - SUBTITLE_FONT_SIZE_MIN) as f32;
                let px = (SUBTITLE_FONT_SIZE_MIN as f32 + rx * span)
                    .round()
                    .clamp(SUBTITLE_FONT_SIZE_MIN as f32, SUBTITLE_FONT_SIZE_MAX as f32)
                    as u32;
                self.set_subtitle_font_size(px);
            }
            HitTarget::SubtitleBgOpacitySlider => {
                let pct = (rx * 100.0).round().clamp(0.0, 100.0) as u32;
                self.set_subtitle_bg_opacity((pct as f64) / 100.0);
            }
            HitTarget::BgControlInput(ctrl_id) => {
                if BG_CONTROLS_CATALOG.iter().any(|c| {
                    c.id == ctrl_id && matches!(c.input_type, BgControlInputType::Range { .. })
                }) {
                    self.set_bg_control_ratio(ctrl_id, rx);
                } else {
                    self.handle_hit_target(target);
                }
            }
            HitTarget::ColorPickerSpectrum => self.apply_color_picker_spectrum(rx, ry),
            HitTarget::ColorPickerChannel(ch) => self.apply_color_picker_channel(*ch, rx),
            other => self.handle_hit_target(other),
        }
    }


    /// Dispatches a UI pointer click on a [`HitTarget`].
    pub fn handle_hit_target(&mut self, target: &HitTarget) {
        if self.ui.bg_accordion_open
            && !matches!(
                target,
                HitTarget::BgAccordionSurface
                    | HitTarget::BgAccordionCard(_)
                    | HitTarget::BgEffectPickerToggle
            )
        {
            self.ui.bg_accordion_open = false;
            self.ui.anim.trigger_bg_accordion_out();
            if matches!(
                target,
                HitTarget::ModalBackdrop | HitTarget::ModalPanelSurface
            ) {
                return;
            }
        }

        match target {
            HitTarget::OpenFile => self.open_file_dialog(false, false),
            HitTarget::OpenLink => {
                self.toggle_modal(ModalId::NetworkStream);
                if self.ui.active_modal == Some(ModalId::NetworkStream) {
                    self.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
                }
            }
            HitTarget::ProgressSeek => self.seek_normalized(0.5),
            HitTarget::TimeRemainingToggle => {
                self.ui.time_remaining_mode = !self.ui.time_remaining_mode;
            }
            HitTarget::ChapterMarker(idx) => {
                if let Some(&ch_secs) = self.ui.chapter_times_secs.get(*idx) {
                    let target = if self.ui.is_live_stream && self.ui.duration_secs > 0.0 {
                        ch_secs.min(self.ui.duration_secs)
                    } else {
                        ch_secs
                    }
                    .max(0.0);
                    self.ui.current_secs = target;
                    self.ui.current_chapter = Some(*idx);
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.seek(target, "absolute+exact");
                    }
                }
            }
            HitTarget::VolumeSlider => {}
            HitTarget::EqBandSlider(_) | HitTarget::SpeedSlider | HitTarget::SubDelaySlider => {}
            HitTarget::PlayPause => self.toggle_play(),
            HitTarget::PrevTrack => self.previous_track(),
            HitTarget::NextTrack => self.next_track(),
            HitTarget::MuteToggle => self.toggle_mute(),
            HitTarget::RecentFile(idx) => {
                if let Some(entry) = self.ui.recent_files.get(*idx).cloned() {
                    self.open_url_or_path(&entry.path);
                }
            }
            HitTarget::PlaylistClose | HitTarget::PlaylistToggle => self.toggle_playlist(),
            HitTarget::PlaylistAddFiles => self.open_file_dialog(true, false),
            HitTarget::PlaylistSearch => {
                self.set_focused_input(Some(FocusedTextField::PlaylistSearch));
            }
            HitTarget::PlaylistShuffle | HitTarget::ShuffleToggle => {
                let enabled = self.playlist.toggle_shuffle();
                self.sync_playlist_to_ui();
                self.push_toast(
                    ToastKind::Info,
                    if enabled { "Shuffle on" } else { "Shuffle off" },
                );
            }
            HitTarget::PlaylistRepeat | HitTarget::RepeatToggle => {
                let mode = self.playlist.cycle_repeat();
                self.sync_playlist_to_ui();
                let label = match mode {
                    CoreRepeatMode::None => "Repeat off",
                    CoreRepeatMode::One => "Repeat one",
                    CoreRepeatMode::All => "Repeat all",
                };
                self.push_toast(ToastKind::Info, label);
            }
            HitTarget::PlaylistClear => {
                let had_items = !self.playlist.items.is_empty();
                self.playlist.clear();
                self.sync_playlist_to_ui();
                if had_items || self.current_file.is_some() {
                    self.stop_playlist_playback();
                }
            }
            HitTarget::PlaylistResizeHandle => {}
            HitTarget::PlaylistDragHandle(idx) | HitTarget::PlaylistRow(idx) => {
                self.play_playlist_index(*idx)
            }
            HitTarget::PlaylistRowRemove(idx) => {
                let was_active = self.playlist.current_index == *idx as isize;
                self.playlist.remove(*idx);
                if was_active {
                    if self.playlist.current_index >= 0 {
                        let next_idx = self.playlist.current_index as usize;
                        self.play_playlist_index(next_idx);
                    } else {
                        self.sync_playlist_to_ui();
                        self.stop_playlist_playback();
                    }
                } else {
                    self.sync_playlist_to_ui();
                }
            }
            HitTarget::AbLoopToggle => self.cycle_ab_loop(),
            HitTarget::LockToggle => self.set_locked(!self.ui.locked),
            HitTarget::UnlockControls => self.set_locked(false),
            HitTarget::YoutubeQualityButton => self.toggle_dropdown(DropdownKind::YoutubeQuality),
            HitTarget::EqualizerButton => self.toggle_modal(ModalId::Equalizer),
            HitTarget::SpeedButton => self.toggle_modal(ModalId::Speed),
            HitTarget::SubtitlesButton => {
                if self.ui.mini_player {
                    self.toggle_dropdown(DropdownKind::MiniPlayerSubtitles);
                } else {
                    self.toggle_modal(ModalId::Subtitles);
                }
            }
            HitTarget::MiniPlayerRewind10 => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(-step);
            }
            HitTarget::MiniPlayerForward10 => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(step);
            }
            HitTarget::MiniPlayerScreenshot => self.take_single_screenshot(None),
            HitTarget::MiniPlayerDeleteScreenshot => self.delete_latest_screenshot(),
            HitTarget::MiniPlayerRestoreScreenshot => self.restore_latest_screenshot(),
            HitTarget::AudioTrackButton => self.toggle_modal(ModalId::Audio),
            HitTarget::SettingsButton => self.toggle_modal(ModalId::Settings),
            HitTarget::BgSettingsToggle => self.toggle_modal(ModalId::BgSettings),
            HitTarget::ModalClose | HitTarget::ModalBackdrop => {
                self.flush_eq_debounce();
                if self.ui.active_modal == Some(ModalId::NetworkConfirmation) {
                    self.confirm_pending_network_stream(false);
                }
                self.ui.close_modals_animated();
                if matches!(
                    self.focused_input,
                    Some(FocusedTextField::NetworkStreamUrl | FocusedTextField::ShortcutSearch)
                ) {
                    self.set_focused_input(None);
                }
            }
            HitTarget::EqPresetSelect => self.toggle_dropdown(DropdownKind::EqPreset),
            HitTarget::EqReset => self.reset_equalizer(),
            HitTarget::SpeedPreset(idx) => self.apply_speed_preset(*idx),
            HitTarget::SubDelayStep(ms) => {
                if *ms == 0 {
                    self.set_subtitle_delay(0.0);
                } else {
                    self.adjust_subtitle_delay((*ms as f64) * 0.001);
                }
            }
            HitTarget::AudioDelayStep(ms) => {
                if *ms == 0 {
                    self.reset_audio_delay();
                } else {
                    self.adjust_audio_delay(*ms as i64);
                }
            }
            HitTarget::SubtitleTrackSelect(id) => {
                if *id < 0 {
                    self.current_sid = None;
                    self.sub_visible = false;
                    for t in &mut self.ui.subtitle_tracks {
                        t.selected = false;
                    }
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.set_sub_visibility(false);
                    }
                } else {
                    self.current_sid = Some(*id);
                    self.sub_visible = true;
                    for t in &mut self.ui.subtitle_tracks {
                        t.selected = t.id == *id;
                    }
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.set_sub(&id.to_string());
                        let _ = mpv.set_sub_visibility(true);
                    }
                }
            }
            HitTarget::SubtitleLoadExternal => {
                let paths =
                    pick_native_paths(FileDialogKind::Subtitle, self.owner_hwnd, self.ui.theme);
                if !paths.is_empty() {
                    self.add_companion_subtitles(&paths);
                }
            }
            HitTarget::SubtitleFontColorPicker => {
                self.toggle_color_picker(ColorPickerTarget::SubtitleFontColor);
            }
            HitTarget::SubtitleBgColorPicker => {
                self.toggle_color_picker(ColorPickerTarget::SubtitleBgColor);
            }
            HitTarget::AudioTrackSelect(id) => {
                self.current_aid = Some(*id);
                for t in &mut self.ui.audio_tracks {
                    t.selected = t.id == *id;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_audio(&id.to_string());
                }
            }
            HitTarget::AudioPresetSubs => self.apply_subs_dubs_preset(SubsDubsMode::Subs),
            HitTarget::AudioPresetDubs => self.apply_subs_dubs_preset(SubsDubsMode::Dubs),
            HitTarget::BgEffectPickerToggle => {
                self.ui.active_dropdown = None;
                self.ui.active_color_picker = None;
                self.ui.bg_accordion_open = !self.ui.bg_accordion_open;
                if self.ui.bg_accordion_open {
                    self.ui.anim.trigger_bg_accordion_in();
                } else {
                    self.ui.anim.trigger_bg_accordion_out();
                }
            }
            HitTarget::BgAccordionCard(kind) => {
                self.set_welcome_background(*kind);
            }
            HitTarget::BgControlInput(ctrl_id) => {
                if ctrl_id == "bgGridmotionAspectRatio" {
                    self.toggle_dropdown(DropdownKind::BgGridmotionAspectRatio);
                } else if BG_CONTROLS_CATALOG
                    .iter()
                    .any(|c| c.id == ctrl_id && matches!(c.input_type, BgControlInputType::Color))
                {
                    self.toggle_color_picker(ColorPickerTarget::BgControl(ctrl_id.clone()));
                } else {
                    self.step_bg_control(ctrl_id);
                }
            }
            HitTarget::BgGridmotionAddImages => {
                let paths = pick_native_paths(
                    FileDialogKind::GridmotionImages,
                    self.owner_hwnd,
                    self.ui.theme,
                );
                if !paths.is_empty() {
                    for p in paths {
                        if self.gridmotion_custom_pictures.len() >= 16 {
                            break;
                        }
                        self.gridmotion_custom_pictures
                            .push(p.to_string_lossy().into_owned());
                    }
                    self.ui.gridmotion_custom_pictures = self.gridmotion_custom_pictures.clone();
                    self.gridmotion_pictures_gen = self.gridmotion_pictures_gen.wrapping_add(1);
                    self.persist_gridmotion_custom_pictures();
                }
            }
            HitTarget::BgGridmotionClearImages => {
                self.gridmotion_custom_pictures.clear();
                self.ui.gridmotion_custom_pictures.clear();
                self.gridmotion_pictures_gen = self.gridmotion_pictures_gen.wrapping_add(1);
                self.persist_gridmotion_custom_pictures();
            }
            HitTarget::BgGridmotionRemoveImage(idx) => {
                if *idx < self.gridmotion_custom_pictures.len() {
                    self.gridmotion_custom_pictures.remove(*idx);
                    self.ui.gridmotion_custom_pictures = self.gridmotion_custom_pictures.clone();
                    self.gridmotion_pictures_gen = self.gridmotion_pictures_gen.wrapping_add(1);
                    self.persist_gridmotion_custom_pictures();
                }
            }
            HitTarget::BgResetCurrent => self.reset_current_bg_effect(),
            HitTarget::ShortcutSearch => {
                self.set_focused_input(Some(FocusedTextField::ShortcutSearch));
            }
            HitTarget::ShortcutRebind(action_id) => {
                self.ui.recording_shortcut_id = Some(action_id.clone());
            }
            HitTarget::ShortcutResetOne(action_id) => self.reset_single_shortcut(action_id),
            HitTarget::ShortcutResetAll => self.reset_all_shortcuts(),
            HitTarget::SettingsThemeSelect => self.toggle_dropdown(DropdownKind::SettingsTheme),
            HitTarget::SettingsAccentPicker => {
                self.toggle_color_picker(ColorPickerTarget::Accent);
            }
            HitTarget::SettingsBrandFontsToggle => {
                let next = !self.ui.font_config.brand_font_enabled;
                self.ui.font_config.brand_font_enabled = next;
                self.ui.gridmotion_cfg.brand_font_enabled = next;
                self.db.preferences.set("brandFontEnabled", &json!(next));
                self.save_db();
            }
            HitTarget::SettingsAutoResumeToggle => {
                let next = !self.ui.auto_resume;
                self.ui.auto_resume = next;
                self.db.preferences.set("autoResume", &json!(next));
                self.save_db();
            }
            HitTarget::SettingsMotionSelect => self.toggle_dropdown(DropdownKind::SettingsMotion),
            HitTarget::SettingsSeekStepSelect => {
                self.toggle_dropdown(DropdownKind::SettingsSeekStep)
            }
            HitTarget::SettingsDoubleClickToggle => {
                let next = !self.ui.double_click_fullscreen;
                self.ui.double_click_fullscreen = next;
                self.db
                    .preferences
                    .set("doubleClickFullscreen", &json!(next));
                self.save_db();
            }
            HitTarget::SettingsUnlockVisToggle => {
                let next = !self.ui.show_unlock_button;
                self.ui.show_unlock_button = next;
                self.db.preferences.set("showUnlockButton", &json!(next));
                self.save_db();
            }
            HitTarget::SettingsScreenshotDirPick => {
                if let Some(dir) =
                    pick_native_paths(FileDialogKind::Folder, self.owner_hwnd, self.ui.theme)
                        .into_iter()
                        .next()
                {
                    let s = dir.to_string_lossy().into_owned();
                    self.ui.screenshot_dir = s.clone();
                    self.db.preferences.set("screenshotDir", &json!(s));
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.set_screenshot_dir(Some(&dir));
                    }
                    self.save_db();
                }
            }
            HitTarget::SettingsScreenshotDirOpen => self.open_recording_folder(),
            HitTarget::SettingsScreenshotDirReset => {
                self.ui.screenshot_dir.clear();
                self.db.preferences.set("screenshotDir", &json!(""));
                let fallback = self.default_screenshot_dir();
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_screenshot_dir(Some(&fallback));
                }
                self.save_db();
            }
            HitTarget::SettingsScreenshotFormatSelect => {
                self.toggle_dropdown(DropdownKind::SettingsScreenshotFormat);
            }
            HitTarget::SettingsAutoOrganizeToggle => {
                let next = !self.ui.auto_organize_screenshots;
                self.ui.auto_organize_screenshots = next;
                self.db
                    .preferences
                    .set("autoOrganizeScreenshots", &json!(next));
                if let Some(mpv) = &self.mpv {
                    mpv.set_auto_organize_screenshots(next);
                }
                self.save_db();
            }
            HitTarget::SettingsMouseScreenshotSelect => {
                self.toggle_dropdown(DropdownKind::SettingsMouseScreenshot);
            }
            HitTarget::SettingsOpenMultiple => {
                self.ui.close_modals_animated();
                self.open_file_dialog(true, true);
            }
            HitTarget::SettingsOpenFolder => {
                self.ui.close_modals_animated();
                self.open_folder_dialog();
            }
            HitTarget::SettingsQuit => self.shutdown_for_exit(),
            HitTarget::CarouselPrev => self.navigate_carousel(-1),
            HitTarget::CarouselNext => self.navigate_carousel(1),
            HitTarget::CarouselConfirm => self.confirm_carousel_action(),
            HitTarget::SinglePreviewOpenFolder => self.open_recording_folder(),
            HitTarget::CarouselClose => {
                self.ui.carousel_mode = CarouselMode::Hidden;
                self.ui.screenshot_badge = None;
            }
            HitTarget::DropdownOption(idx) => self.apply_dropdown_option(*idx),
            HitTarget::DropdownBackdrop => {
                self.ui.active_dropdown = None;
                self.ui.active_color_picker = None;
            }
            HitTarget::ColorPickerSwatch(idx) => self.apply_color_picker_swatch(*idx as usize),
            HitTarget::ColorPickerClose => {
                self.ui.active_color_picker = None;
            }
            HitTarget::RecordingStopClip => self.toggle_clip_recording(),
            HitTarget::RecordingOpenFolder => self.open_recording_folder(),
            HitTarget::YoutubeSignIn => self.start_youtube_sign_in(false),
            HitTarget::YoutubeSwitchAccount => self.start_youtube_sign_in(true),
            HitTarget::YoutubeSignOut => self.sign_out_youtube(),
            HitTarget::YoutubeImportBrowserCookies => self.import_youtube_browser_cookies(),
            HitTarget::YoutubeImportCookiesFile => self.import_youtube_cookies_file(),
            HitTarget::YtdlpCheckUpdate => self.check_ytdlp_update_async(true),
            HitTarget::YtdlpPerformUpdate => self.perform_ytdlp_update_async(),
            HitTarget::ToastDismiss(id) => {
                self.ui.toasts.retain(|t| t.id != *id);
            }
            HitTarget::ToastAction(id, index) => {
                let action = self
                    .ui
                    .toasts
                    .iter()
                    .find(|t| t.id == *id)
                    .and_then(|t| t.actions.get(*index))
                    .map(|action| action.id.clone());
                if let Some(action) = action {
                    self.ui.toasts.retain(|t| t.id != *id);
                    match action.as_str() {
                        "retry-youtube" => {
                            if let Some(url) = self.last_failed_load_url.clone() {
                                self.open_url_or_path(&url);
                            }
                        }
                        "ytdlp-update" => self.perform_ytdlp_update_async(),
                        _ => {}
                    }
                }
            }
            HitTarget::ToastUpdateNow => self.perform_ytdlp_update_async(),
            HitTarget::NetworkStreamInput => {
                self.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
            }
            HitTarget::NetworkConfirmOpen => {
                self.confirm_pending_network_stream(true);
                self.ui.close_modals_animated();
            }
            HitTarget::NetworkConfirmCancel => {
                self.confirm_pending_network_stream(false);
                self.ui.close_modals_animated();
                self.set_focused_input(None);
            }
            HitTarget::NetworkStreamOpen => {
                let raw = self.ui.network_stream_url.clone();
                if let Some(valid_url) = normalize_network_media_url(&raw) {
                    self.ui.close_modals_animated();
                    self.ui.network_stream_url.clear();
                    self.set_focused_input(None);
                    self.push_toast(ToastKind::Info, "Opening stream...");
                    self.open_url_or_path(&valid_url);
                } else {
                    self.push_toast(
                        ToastKind::Error,
                        "Enter a valid HTTP, RTSP, RTMP, or SRT URL",
                    );
                }
            }
            _ => {}
        }
    }


    pub fn set_focused_input(&mut self, field: Option<FocusedTextField>) {
        self.focused_input = field;
        self.ui.text_field_focus(field);
    }


    pub fn append_text_to_focused_input(&mut self, text: &str) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_insert(field, text);
        self.sync_playlist_search_from_ui(field);
    }


    pub fn backspace_focused_input(&mut self) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_backspace(field);
        self.sync_playlist_search_from_ui(field);
    }


    pub fn delete_focused_input(&mut self) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_delete(field);
        self.sync_playlist_search_from_ui(field);
    }


    pub fn move_focused_input_left(&mut self, select: bool) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_move_left(field, select);
    }


    pub fn move_focused_input_right(&mut self, select: bool) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_move_right(field, select);
    }


    pub fn home_focused_input(&mut self, select: bool) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_home(field, select);
    }


    pub fn end_focused_input(&mut self, select: bool) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_end(field, select);
    }


    pub fn select_all_focused_input(&mut self) {
        let Some(field) = self.focused_input else {
            return;
        };
        self.ui.text_field_select_all(field);
    }


    pub fn copy_focused_input(&self) -> bool {
        let Some(field) = self.focused_input else {
            return false;
        };
        let text = self
            .ui
            .text_field_selected_text(field)
            .unwrap_or_else(|| self.ui.text_field_parts(field).0.to_string());
        if text.is_empty() {
            return false;
        }
        hybrid_win32_shell::clipboard::set_clipboard_text(&text)
    }


    pub fn cut_focused_input(&mut self) -> bool {
        let Some(field) = self.focused_input else {
            return false;
        };
        if let Some(sel) = self.ui.text_field_selected_text(field) {
            if hybrid_win32_shell::clipboard::set_clipboard_text(&sel) {
                self.ui.text_field_backspace(field);
                self.sync_playlist_search_from_ui(field);
                return true;
            }
        }
        false
    }


    pub fn paste_focused_input(&mut self) -> bool {
        let Some(field) = self.focused_input else {
            return false;
        };
        if let Some(text) = hybrid_win32_shell::clipboard::get_clipboard_text() {
            let single_line = text.replace(['\r', '\n'], "");
            self.ui.text_field_insert(field, &single_line);
            self.sync_playlist_search_from_ui(field);
            return true;
        }
        false
    }

}
