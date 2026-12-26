use super::*;

impl MediaBridge {
    pub(super) fn apply_demuxer_cache_for_source(mpv: &MpvClient, path: &str) {
        let is_network = normalize_network_media_url(path).is_some()
            || path.starts_with("http://")
            || path.starts_with("https://");
        let (max_bytes, max_back_bytes) = if is_network {
            ("150MiB", "50MiB")
        } else {
            ("48MiB", "16MiB")
        };
        let _ = mpv.set_property_string("demuxer-max-bytes", max_bytes);
        let _ = mpv.set_property_string("demuxer-max-back-bytes", max_back_bytes);
    }


    fn spawn_mpv_load_file(&self, mpv: Arc<MpvClient>, path: String, start_secs: Option<f64>) {
        let seq = self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let latest = Arc::clone(&self.latest_mpv_load_seq);
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            if latest.load(Ordering::Acquire) != seq {
                return;
            }
            Self::apply_demuxer_cache_for_source(&mpv, &path);
            if let Err(err) = mpv.load_file_at(&path, start_secs).await {
                if latest.load(Ordering::Acquire) == seq {
                    let _ = tx.send(BridgeAsyncMsg::Toast {
                        kind: ToastKind::Error,
                        message: format!("Failed to load media: {err}"),
                    });
                }
            }
        });
    }


    pub(super) fn flush_pending_pot_mpv_load(&mut self) {
        self.pot_wait_deadline = None;
        let Some((sess_id, path)) = self.pending_pot_mpv_load.take() else {
            return;
        };
        if sess_id != self.playback_session_id
            || self.current_file.as_deref() != Some(path.as_str())
        {
            return;
        }
        if let Some(mpv) = self.mpv.as_ref().map(Arc::clone) {
            self.spawn_mpv_load_file(mpv, path, None);
        }
    }


    pub fn begin_loading(&mut self) {
        self.loading_pending = true;
        self.loading_started_at = Some(Instant::now());
        self.loading_failsafe_at = Some(Instant::now() + Duration::from_secs(8));
        self.loading_complete_at = None;
        self.ui.loading_visible = true;
        let is_net = self.current_file.as_ref().is_some_and(|p| {
            let l = p.trim().to_ascii_lowercase();
            l.starts_with("http://")
                || l.starts_with("https://")
                || l.starts_with("rtsp://")
                || l.starts_with("rtmp://")
                || l.starts_with("rtmps://")
                || l.starts_with("srt://")
                || l.starts_with("ytdl://")
        }) || self.is_youtube;
        self.ui.network_loading_visible = is_net;
        self.ui.video_curtain_visible = true;
    }


    pub fn finish_loading(&mut self, failsafe: bool) {
        self.loading_failsafe_at = None;
        if failsafe {
            self.loading_pending = false;
            self.loading_started_at = None;
            self.loading_complete_at = None;
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
            return;
        }
        if !self.loading_pending {
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
            return;
        }
        let elapsed = self
            .loading_started_at
            .map_or(Duration::ZERO, |s| s.elapsed());
        let min_visible = Duration::from_millis(180);
        if elapsed < min_visible {
            self.loading_complete_at = Some(Instant::now() + (min_visible - elapsed));
        } else {
            self.loading_pending = false;
            self.loading_started_at = None;
            self.loading_complete_at = None;
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
        }
    }


    pub fn hide_paused_frame(&mut self) {
        self.ui.paused_frame_visible = false;
        self.paused_frame_capture_at = None;
    }


    pub fn schedule_paused_frame_capture(&mut self, delay: Duration) {
        if self.current_file.is_some() && !self.ui.playing {
            self.paused_frame_capture_at = Some(Instant::now() + delay);
        }
    }


    pub fn capture_paused_frame_async(&mut self) {
        if self.paused_frame_capture_in_flight || self.current_file.is_none() || self.ui.playing {
            return;
        }
        let Some(mpv) = self.mpv.as_ref().map(Arc::clone) else {
            return;
        };
        self.paused_frame_capture_in_flight = true;
        self.paused_frame_capture_at = None;
        let session_id = self.playback_session_id;
        let tx = self.async_tx.clone();
        let path = std::env::temp_dir().join(format!(
            "hybrid-player-paused-frames-{}-{session_id}-{}.jpg",
            std::process::id(),
            now_millis()
        ));
        self.rt.spawn(async move {
            let result = mpv
                .capture_paused_frame(&path)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BridgeAsyncMsg::PausedFrameCaptured { session_id, result });
        });
    }


    pub fn handle_network_connectivity(&mut self, online: bool) {
        let is_network = self
            .current_file
            .as_deref()
            .is_some_and(|path| normalize_network_media_url(path).is_some());
        if !is_network {
            return;
        }
        if online {
            self.finish_loading(true);
            self.push_toast(ToastKind::Info, "Network reconnected. Resuming...");
            if std::mem::take(&mut self.paused_by_offline) && !self.ui.playing {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.play();
                }
                self.ui.playing = true;
            }
        } else {
            self.begin_loading();
            self.push_toast(ToastKind::Info, "Network disconnected. Playback paused.");
            if self.ui.playing {
                self.paused_by_offline = true;
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.pause();
                }
                self.ui.playing = false;
            }
        }
    }


    pub fn push_toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        self.ui.push_toast(ToastItem::new(id, kind, message));
    }


    /// Push a toast with an explicit lifetime matching the oracle's
    /// `window.HybridToast.show(message, ttlMs)` calls.
    pub fn push_toast_with_ttl(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        ttl_secs: f32,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        let mut toast = ToastItem::new(id, kind, message);
        toast.remaining_secs = ttl_secs.max(0.0);
        self.ui.push_toast(toast);
    }


    pub fn push_error_toast_with_actions(
        &mut self,
        message: impl Into<String>,
        actions: Vec<ToastAction>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        let toast = ToastItem::new(id, ToastKind::Error, message).with_actions(actions);
        self.ui.push_toast(toast);
    }


    /// Opens files or folders (`scan_media_folder` expansion), updates playlist, and starts playback.
    pub fn open_files(&mut self, inputs: &[PathBuf], replace_playlist: bool, play_first: bool) {
        self.ui.close_modals_animated();
        let mut resolved_items: Vec<(String, bool)> = Vec::new();
        let mut had_invalid_input = false;
        for path in inputs {
            let raw = path.to_string_lossy().into_owned();
            if is_unc_or_network_path(&raw) {
                self.push_toast(
                    ToastKind::Error,
                    format!("Rejected network/UNC path: {raw}"),
                );
                continue;
            }
            if path.is_dir() {
                match scan_folder_for_media(path) {
                    Ok(stats) => {
                        for f in stats.files {
                            resolved_items.push((f.to_string_lossy().into_owned(), false));
                        }
                    }
                    Err(err) => {
                        self.push_toast(ToastKind::Error, format!("Folder scan failed: {err}"));
                    }
                }
            } else if path.exists() {
                if let Ok(meta) = std::fs::metadata(path) {
                    if meta.len() == 0 {
                        had_invalid_input = true;
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                        self.push_toast(
                            ToastKind::Error,
                            format!("Cannot open empty file: {name}"),
                        );
                        continue;
                    }
                }
                resolved_items.push((raw, false));
            } else {
                had_invalid_input = true;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("media")
                    .to_string();
                self.push_toast(ToastKind::Error, format!("File not found: {name}"));
            }
        }

        if resolved_items.is_empty() {
            if had_invalid_input {
                return;
            }
            if !inputs.is_empty() {
                self.push_toast(ToastKind::Error, "No media files found in folder");
            }
            return;
        }

        self.yt_auto_retry_used = false;
        self.yt_use_fallback_extractor = false;
        self.yt_retry_deadline = None;
        self.refresh_mpv_ytdl_options();
        if replace_playlist {
            self.active_youtube_playlist_url = None;
            self.youtube_playlist_request_id = self.youtube_playlist_request_id.wrapping_add(1);
            self.playlist.clear();
        }
        let was_empty = self.playlist.items.is_empty();
        let had_selection = self.playlist.current_index >= 0;
        let previous_count = self.playlist.items.len();
        let added_count = resolved_items.len();
        let _first_added = self.playlist.add_paths(resolved_items);
        self.sync_playlist_to_ui();

        if replace_playlist {
            if play_first && !self.playlist.items.is_empty() {
                self.play_playlist_index(0);
            }
            if !self.playlist.items.is_empty() {
                self.push_toast(
                    ToastKind::Info,
                    format!("Loaded {} file(s)", self.playlist.items.len()),
                );
            }
        } else if (play_first || (!had_selection && was_empty))
            && previous_count < self.playlist.items.len()
        {
            self.play_playlist_index(previous_count);
        }
        if !replace_playlist && added_count > 0 {
            self.push_toast(ToastKind::Info, format!("Added {added_count} file(s)"));
        }
    }


    /// Opens a single HTTP/HTTPS/RTSP/RTMP/SRT/YouTube stream URL or media path.
    /// Avoids blocking DNS on the UI thread by classifying fast lexically and offloading
    /// hostname resolution to Tokio `spawn_blocking` when needed.
    pub fn open_url_or_path(&mut self, raw: &str) {
        use hybrid_core::network::{
            classify_network_url_blocking, classify_network_url_fast, NetworkUrlClassification,
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        match classify_network_url_fast(trimmed) {
            NetworkUrlClassification::Private => {
                if !self.confirm_private_network_stream() {
                    return;
                }
                self.open_url_or_path_confirmed(trimmed);
            }
            NetworkUrlClassification::NotNetworkOrPublic => {
                self.open_url_or_path_confirmed(trimmed);
            }
            NetworkUrlClassification::NeedsDnsLookup | NetworkUrlClassification::Unresolved => {
                // Well-known YouTube URLs are public and open synchronously without DNS blocking.
                if normalize_youtube_url(trimmed).is_some()
                    || extract_youtube_playlist_id(trimmed).is_some()
                {
                    self.open_url_or_path_confirmed(trimmed);
                    return;
                }
                let url_owned = trimmed.to_string();
                let tx = self.async_tx.clone();
                self.rt.spawn_blocking(move || {
                    let classification = classify_network_url_blocking(&url_owned);
                    let _ = tx.send(BridgeAsyncMsg::NetworkUrlClassified {
                        url: url_owned,
                        classification,
                    });
                });
            }
        }
    }


    /// Native confirmation matching Electron's `window.confirm(...)`
    /// (`app.js:1671-1674`).
    pub(super) fn confirm_private_network_stream(&self) -> bool {
        #[cfg(windows)]
        {
            confirm_private_stream_message_box(self.owner_hwnd)
        }
        #[cfg(not(windows))]
        {
            let _ = self.owner_hwnd;
            false
        }
    }


    /// Retained for the legacy private-stream modal handlers and tests; production
    /// confirmation now uses the native dialog above inside `open_url_or_path`.
    pub fn confirm_pending_network_stream(&mut self, confirmed: bool) {
        let Some(url) = self.pending_network_confirmation.take() else {
            return;
        };
        if confirmed {
            self.open_url_or_path_confirmed(&url);
        }
    }


    pub(super) fn open_url_or_path_confirmed(&mut self, raw: &str) {
        self.open_url_or_path_confirmed_internal(raw, false);
    }


    fn open_url_or_path_confirmed_internal(&mut self, raw: &str, is_auto_retry: bool) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        let normalized_url = normalize_network_media_url(trimmed);
        if let Some(open_target) = normalized_url {
            let is_youtube_target = extract_youtube_id(&open_target).is_some()
                || extract_youtube_playlist_id(&open_target).is_some()
                || normalize_youtube_url(&open_target).is_some();
            let pot_before = self.ui.youtube_pot_active;
            if is_youtube_target {
                self.drain_pot_status_nonblocking();
            }
            let pot_changed = self.ui.youtube_pot_active != pot_before;
            if !is_auto_retry {
                self.yt_auto_retry_used = false;
                self.yt_use_fallback_extractor = false;
                self.refresh_mpv_ytdl_options();
            } else if pot_changed {
                self.refresh_mpv_ytdl_options();
            }
            self.yt_retry_deadline = None;
            self.active_youtube_playlist_url = None;
            self.youtube_playlist_request_id = self.youtube_playlist_request_id.wrapping_add(1);
            let playlist_id_opt = extract_youtube_playlist_id(&open_target);
            let video_id_opt = extract_youtube_id(&open_target);
            let is_standalone_playlist = playlist_id_opt.is_some() && video_id_opt.is_none();
            if is_standalone_playlist {
                self.cancel_clip_recording(true);
                self.save_current_resume_position();
                self.clear_playback_ui_state("Hybrid Player");
                self.playback_session_id = self.playback_session_id.saturating_add(1);
                self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel);
                self.pending_resume_seek = None;
                self.youtube_probe_deadline = None;
                self.pending_pot_mpv_load = None;
                self.pot_wait_deadline = None;
                self.current_file = None;
                self.current_title = None;
                self.current_uploader = None;
                self.video_dimensions = None;
                self.video_fps = None;
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.clear_ab_loop();
                    let _ = mpv.stop();
                }
                self.playlist.clear();
                self.sync_playlist_to_ui();
                self.is_youtube = true;
                self.ui.is_youtube = true;
                self.ui.is_audio_only = false;
                self.ui.playing = false;
                self.ui.welcome_active = false;
                self.ui.video_curtain_visible = true;
                self.begin_loading();
                let started = self.fetch_youtube_playlist_async(open_target.clone());
                if !started {
                    let item = PlaylistItem::from_path(&open_target, true);
                    self.playlist.add_item(item);
                    self.sync_playlist_to_ui();
                    self.play_playlist_index(0);
                }
            } else {
                if playlist_id_opt.is_some() {
                    self.fetch_youtube_playlist_async(open_target.clone());
                }
                self.playlist.clear();
                let item = PlaylistItem::from_path(&open_target, true);
                self.playlist.add_item(item);
                self.sync_playlist_to_ui();
                self.play_playlist_index(0);
            }
        } else if lower.starts_with("file://") {
            if let Some(decoded) = crate::cli::decode_file_url_to_path(trimmed) {
                self.open_files(&[decoded], true, true);
            } else {
                self.push_toast(ToastKind::Error, "Unsupported or invalid file:// URL");
            }
        } else if lower.contains("://") {
            self.push_toast(
                ToastKind::Error,
                "Enter a valid HTTP, RTSP, RTMP, or SRT URL",
            );
        } else {
            self.open_files(&[PathBuf::from(trimmed)], true, true);
        }
    }


    pub(super) fn formatted_window_title(&self) -> String {
        match (
            self.current_title.as_deref(),
            self.current_uploader.as_deref(),
        ) {
            (Some(title), Some(uploader)) if self.is_youtube && !uploader.trim().is_empty() => {
                format!("{title} — {uploader} — Hybrid Player")
            }
            (Some(title), _) if !title.trim().is_empty() => {
                format!("{title} — Hybrid Player")
            }
            _ => "Hybrid Player".to_string(),
        }
    }


    pub(super) fn load_media_item(&mut self, item: &PlaylistItem) {
        self.save_current_resume_position();
        self.flush_subtitle_delay_persist();
        self.cancel_clip_recording(true);
        self.reset_screenshot_session();
        self.playback_session_id = self.playback_session_id.saturating_add(1);
        self.pending_resume_seek = None;
        self.current_file = Some(item.path.clone());
        self.current_title = Some(item.title.clone());
        self.current_uploader = None;
        self.last_smtc_timeline_at = None;
        self.last_smtc_timeline_pos_ms = -1;
        self.last_smtc_timeline_dur_ms = -1;
        self.video_dimensions = None;
        self.video_fps = None;
        self.ui.video_aspect_ratio = 16.0 / 9.0;
        self.paused_frame_capture_in_flight = false;
        self.paused_frame_data = None;
        self.hide_paused_frame();
        self.ui.welcome_active = false;
        // `loadfile` starts playback immediately. mpv does not emit a `pause` event when
        // pause was already false, so the UI must be seeded here or it stays stuck in
        // the paused state (frozen paused-frame overlay + audio still playing) — most
        // visibly when opening a file from the Welcome screen's Recently Played list.
        self.apply_pause_ui_state(false);
        if self.ui.active_modal == Some(ModalId::BgSettings)
            || self.ui.closing_modal == Some(ModalId::BgSettings)
        {
            self.ui.close_modals();
        }
        if self.ui.bg_accordion_open || self.ui.anim.bg_accordion_closing {
            self.ui.bg_accordion_open = false;
            self.ui.anim.bg_accordion_closing = false;
            self.ui.anim.bg_accordion_t = 1.0;
        }
        let vid_id = extract_youtube_id(&item.path);
        self.is_youtube = vid_id.is_some()
            || extract_youtube_playlist_id(&item.path).is_some()
            || normalize_youtube_url(&item.path).is_some();
        self.ui.is_youtube = self.is_youtube;
        self.begin_loading();
        self.ui.is_audio_only = false;
        self.ui.video_curtain_visible = true;
        self.ui.is_live_stream = false;
        self.video_dimensions = None;
        self.video_fps = None;
        if !self.yt_retry_in_progress {
            let was_fallback = self.yt_use_fallback_extractor;
            self.yt_auto_retry_used = false;
            self.yt_use_fallback_extractor = false;
            if was_fallback {
                self.refresh_mpv_ytdl_options();
            }
        }
        self.yt_retry_deadline = None;
        self.ui.current_secs = 0.0;
        self.ui.duration_secs = 0.0;
        self.ui.buffered_secs = 0.0;
        self.ui.chapter_positions_norm.clear();
        self.ui.chapter_times_secs.clear();
        self.ui.chapter_titles.clear();
        self.ui.current_chapter = None;
        self.ui.hover_thumb_has_frame = false;
        self.ui.hover_thumb_loading = false;
        self.sub_visible = true;
        self.ui.window_title = format!("{} — Hybrid Player", item.title);
        self.ui.ab_loop = AbLoopState::Off;
        self.ui.audio_delay_secs = 0.0;
        self.vo_dropped_frames = 0;
        self.decoder_dropped_frames = 0;
        self.ui.stats_overlay.codec.clear();
        self.ui.stats_overlay.resolution.clear();
        self.ui.stats_overlay.fps.clear();
        self.ui.stats_overlay.bitrate.clear();
        self.ui.stats_overlay.hwdec.clear();
        self.ui.stats_overlay.dropped_frames = 0;
        self.ui.stats_overlay.cache_secs = 0.0;
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.ui.audio_tracks.clear();
        self.ui.subtitle_tracks.clear();
        self.youtube_heights.clear();
        self.current_youtube_quality = "auto".to_string();
        self.ui.youtube_quality_label = "Auto".to_string();
        self.pending_youtube_quality = None;
        self.youtube_quality_switch_in_flight = false;
        self.youtube_quality_switch_fallback_tried = false;
        self.youtube_quality_switch_time = 0.0;
        self.youtube_quality_switch_deadline = None;
        self.youtube_quality_switch_restore = None;
        self.pending_quality_restore_tracks = None;
        self.youtube_title_resolved = false;
        self.youtube_probe_deadline = None;
        self.pending_pot_mpv_load = None;
        self.pot_wait_deadline = None;
        self.ui.youtube_qualities_loading = false;
        self.ui.youtube_quality_options = self.youtube_quality_options();

        // Only allow resume when loading a standalone item (`playlist.len() == 1`);
        // navigating prev/next in a multi-item playlist starts from 0.
        let allow_resume = self.playlist.items.len() <= 1;
        if allow_resume && self.ui.auto_resume {
            let resume_t = self.db.get_resume_position(&item.path);
            if resume_t > 5.0 {
                self.pending_resume_seek =
                    Some((self.playback_session_id, item.path.clone(), resume_t));
            }
        }

        self.db.add_history(&item.path, Some(&item.title), 0.0);
        self.refresh_recent_files_from_history();

        if let Some(saved_speed) = self.db.get_speed(&item.path) {
            self.ui.speed = saved_speed;
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_speed(saved_speed);
            }
        }
        let saved_sub_delay_ms = self.db.get_subtitle_delay(&item.path);
        let sub_delay_sec = saved_sub_delay_ms / 1000.0;
        self.ui.subtitle_delay_secs = sub_delay_sec;
        if let Some(mpv) = self.mpv.as_ref().map(Arc::clone) {
            let _ = mpv.set_audio_delay(0.0);
            let default_fmt =
                build_ytdl_format_with_hdr("auto", Some(&item.path), None, self.hdr_output);
            let _ = mpv.set_property_string("ytdl-format", &default_fmt);
            let _ = mpv.set_sub_delay(sub_delay_sec);
            let _ = mpv.clear_ab_loop();
            if self.is_youtube && !self.pot_init_resolved {
                self.pending_pot_mpv_load = Some((self.playback_session_id, item.path.clone()));
                self.pot_wait_deadline = Some(Instant::now() + Duration::from_millis(5000));
            } else {
                self.spawn_mpv_load_file(mpv, item.path.clone(), None);
            }
        }

        if let Some(id) = vid_id {
            self.youtube_probe_deadline = Some((
                Instant::now() + Duration::from_millis(3500),
                self.playback_session_id,
                id,
                item.path.clone(),
            ));
        }

        self.update_smtc_metadata(&item.title);
        self.save_db();
    }


    fn is_near_end(t: f64, dur: f64) -> bool {
        if dur <= 0.0 || !t.is_finite() || !dur.is_finite() {
            return false;
        }
        let remaining = (dur - t).max(0.0);
        if remaining <= 2.0 {
            return true;
        }
        let pct = t / dur;
        let threshold = (dur * 0.05).clamp(2.0, 30.0);
        pct >= 0.95 && remaining <= threshold
    }


    /// Saves current playback position (`autoResume`) if > 5s and not near EOF.
    /// Does not delete saved resume entries on periodic ticks (cleared on EOF only).
    pub fn save_current_resume_position(&mut self) {
        if !self.ui.auto_resume || self.ui.is_live_stream {
            return;
        }
        let Some(path) = self.current_file.as_deref() else {
            return;
        };
        let t = self.ui.current_secs;
        let dur = self.ui.duration_secs;
        if t > 5.0 && !Self::is_near_end(t, dur) {
            self.db.save_resume_position(path, t);
        }
    }


    pub(super) fn try_execute_pending_resume(&mut self) {
        let Some((sess, path, resume_t)) = self.pending_resume_seek.clone() else {
            return;
        };
        if sess != self.playback_session_id || self.current_file.as_deref() != Some(path.as_str()) {
            self.pending_resume_seek = None;
            return;
        }
        self.pending_resume_seek = None;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.seek(resume_t, "absolute+exact");
        }
        self.ui.current_secs = resume_t;
        self.push_toast(
            ToastKind::Info,
            format!("Resuming from {}", UiState::format_time(resume_t)),
        );
    }


    pub(super) fn resync_mpv_properties(&mut self) {
        let Some(mpv) = self.mpv.as_ref().map(Arc::clone) else {
            return;
        };
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let props = tokio::task::spawn_blocking(move || {
                const PROPS: &[&str] = &[
                    "pause",
                    "time-pos",
                    "duration",
                    "volume",
                    "mute",
                    "speed",
                    "media-title",
                    "paused-for-cache",
                    "sub-visibility",
                    "sid",
                    "aid",
                    "sub-delay",
                    "audio-delay",
                    "track-list",
                    "chapter-list",
                    "chapter",
                    "video-params",
                ];
                PROPS
                    .iter()
                    .filter_map(|prop| {
                        mpv.get_property_json(prop)
                            .ok()
                            .map(|value| (prop.to_string(), value))
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            if !props.is_empty() {
                let _ = tx.send(BridgeAsyncMsg::MpvPropertiesResynced(props));
            }
        });
    }


    /// Applies mpv's authoritative pause state to every UI mirror of it.
    ///
    /// mpv does not emit a `pause` property-change event when `pause` keeps its value
    /// across a `loadfile`. Callers that start or restore playback must therefore seed
    /// this state themselves, otherwise `ui.playing` can stay `false` while mpv is
    /// actually playing (stale paused-frame drawn over live video, Play icon shown,
    /// audio still running).
    pub(super) fn apply_pause_ui_state(&mut self, paused: bool) {
        let has_media = self.current_file.is_some() && !self.ui.welcome_active;
        let (playing, smtc_status) = resolve_pause_ui_state(has_media, paused);
        self.ui.playing = playing;
        if playing {
            self.hide_paused_frame();
        } else {
            self.schedule_paused_frame_capture(Duration::from_millis(120));
        }
        if let Some(smtc) = &self.smtc {
            let _ = smtc.set_playback_status(smtc_status);
        }
    }


    /// Re-reads mpv's current pause state and reconciles the UI with it.
    /// Used at reliable sync points (file loaded / playback restart) to recover from
    /// dropped or misordered property-change events.
    pub(super) fn sync_playback_state_from_mpv(&mut self) {
        let Some(mpv) = self.mpv.as_ref().map(Arc::clone) else {
            return;
        };
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let paused = tokio::task::spawn_blocking(move || {
                mpv.get_property_json("pause")
                    .ok()
                    .and_then(|v| v.as_bool())
            })
            .await
            .ok()
            .flatten();
            if let Some(paused) = paused {
                let _ = tx.send(BridgeAsyncMsg::MpvPauseResynced(paused));
            }
        });
    }


    pub(super) fn has_active_media_for_action(&self) -> bool {
        self.current_file.is_some()
            || !self.ui.welcome_active
            || self.ui.duration_secs > 0.0
            || self.ui.current_secs > 0.0
    }


    pub fn apply_speed_preset(&mut self, idx: usize) {
        if let Some(&rate) = SPEED_PRESETS.get(idx) {
            self.set_speed(rate);
        }
    }


    pub fn toggle_play(&mut self) {
        if self.current_file.is_none() || self.ui.welcome_active {
            return;
        }
        if let Some(mpv) = &self.mpv {
            if let Ok(paused) = mpv.toggle_pause() {
                self.ui.playing = !paused;
            }
        } else {
            self.ui.playing = !self.ui.playing;
        }
    }


    pub fn set_locked(&mut self, locked: bool) {
        let was_locked = self.ui.locked;
        self.ui.set_locked_ui(locked);
        if locked {
            self.flush_eq_debounce();
            self.ui.close_modals();
            self.set_focused_input(None);
            if !was_locked {
                self.ui.playlist_was_open_before_lock = self.ui.playlist.open;
                self.ui.playlist.open = false;
                self.ui.anim.playlist_closing = false;
                self.ui.anim.playlist_t = 1.0;
                let raw_combo = self
                    .ui
                    .custom_shortcuts
                    .get("unlock-ui")
                    .cloned()
                    .unwrap_or_else(|| {
                        ShortcutManager::get_default_binding("unlock-ui").to_string()
                    });
                let raw_combo = if raw_combo.trim().is_empty() {
                    self.ui
                        .custom_shortcuts
                        .get("toggle-lock")
                        .cloned()
                        .unwrap_or_else(|| {
                            ShortcutManager::get_default_binding("toggle-lock").to_string()
                        })
                } else {
                    raw_combo
                };
                let display_combo = format_combo_compact(&raw_combo);
                let msg = if display_combo.is_empty() {
                    "Controls locked".to_string()
                } else {
                    format!("Controls locked ({display_combo} to unlock)")
                };
                self.push_toast(ToastKind::Info, msg);
            }
        } else if was_locked {
            if self.ui.playlist_was_open_before_lock {
                self.ui.playlist_was_open_before_lock = false;
                self.ui.playlist.open = true;
                self.ui.anim.trigger_playlist_in();
            }
            self.push_toast(ToastKind::Info, "Controls unlocked");
        }
    }


    pub(super) fn clear_playback_ui_state(&mut self, window_title: &str) {
        self.flush_subtitle_delay_persist();
        self.burst_session_id = None;
        self.burst_in_flight = false;
        self.burst_finalize_pending = None;
        self.burst_seq = 0;
        self.ui.ab_loop = AbLoopState::Off;
        self.ui.playing = false;
        self.loading_pending = false;
        self.loading_started_at = None;
        self.loading_failsafe_at = None;
        self.loading_complete_at = None;
        self.ui.loading_visible = false;
        self.ui.network_loading_visible = false;
        self.ui.video_curtain_visible = false;
        self.pending_network_confirmation = None;
        self.paused_by_offline = false;
        self.active_youtube_playlist_url = None;
        self.youtube_playlist_request_id = self.youtube_playlist_request_id.wrapping_add(1);
        self.ui.welcome_active = true;
        self.ui.is_audio_only = false;
        self.ui.is_live_stream = false;
        self.ui.audio_delay_secs = 0.0;
        self.ui.current_secs = 0.0;
        self.ui.duration_secs = 0.0;
        self.ui.buffered_secs = 0.0;
        self.ui.video_aspect_ratio = 16.0 / 9.0;
        self.ui.window_title = window_title.to_string();
        self.ui.chapter_positions_norm.clear();
        self.ui.chapter_times_secs.clear();
        self.ui.chapter_titles.clear();
        self.ui.current_chapter = None;
        self.ui.hover_thumb_norm = None;
        self.ui.hover_thumb_has_frame = false;
        self.ui.hover_thumb_loading = false;
        self.ui.audio_tracks.clear();
        self.ui.subtitle_tracks.clear();
        self.ui.is_youtube = false;
        self.ui.youtube_qualities_loading = false;
        self.ui.youtube_quality_label = "Auto".to_string();
        self.pending_youtube_quality = None;
        self.ui.carousel_mode = CarouselMode::Hidden;
        self.vo_dropped_frames = 0;
        self.decoder_dropped_frames = 0;
        self.ui.stats_overlay.codec.clear();
        self.ui.stats_overlay.resolution.clear();
        self.ui.stats_overlay.fps.clear();
        self.ui.stats_overlay.bitrate.clear();
        self.ui.stats_overlay.hwdec.clear();
        self.ui.stats_overlay.dropped_frames = 0;
        self.ui.stats_overlay.cache_secs = 0.0;
        self.current_file = None;
        self.current_title = None;
        self.current_uploader = None;
        self.last_smtc_timeline_at = None;
        self.last_smtc_timeline_pos_ms = -1;
        self.last_smtc_timeline_dur_ms = -1;
        self.current_aid = None;
        self.current_sid = None;
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.video_dimensions = None;
        self.video_fps = None;
        self.is_youtube = false;
        self.youtube_heights.clear();
        self.current_youtube_quality = "auto".to_string();
        self.youtube_quality_switch_in_flight = false;
        self.youtube_quality_switch_fallback_tried = false;
        self.youtube_quality_switch_time = 0.0;
        self.youtube_quality_switch_deadline = None;
        self.youtube_quality_switch_restore = None;
        self.pending_quality_restore_tracks = None;
        self.youtube_title_resolved = false;
        self.youtube_probe_deadline = None;
        self.pending_pot_mpv_load = None;
        self.pot_wait_deadline = None;
        self.yt_retry_deadline = None;
        self.yt_auto_retry_used = false;
        self.yt_use_fallback_extractor = false;
        self.yt_retry_in_progress = false;
        self.ui.youtube_quality_options = self.youtube_quality_options();
        self.reset_screenshot_session();
        if let Some(smtc) = &self.smtc {
            let _ = smtc.set_playback_status(SmtcPlaybackStatus::Stopped);
        }
    }


    pub fn stop_playlist_playback(&mut self) {
        self.cancel_clip_recording(false);
        self.playback_session_id = self.playback_session_id.saturating_add(1);
        self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel);
        self.pending_resume_seek = None;
        self.last_skip_at = None;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.clear_ab_loop();
            let _ = mpv.stop();
        }
        self.clear_playback_ui_state("No media loaded");
        self.save_db();
    }


    pub fn reset_to_idle_state(&mut self) {
        self.cancel_clip_recording(false);
        self.playback_session_id = self.playback_session_id.saturating_add(1);
        self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel);
        self.pending_resume_seek = None;
        self.last_skip_at = None;
        self.youtube_quality_switch_in_flight = false;
        self.youtube_quality_switch_fallback_tried = false;
        self.clear_playback_ui_state("Hybrid Player");
    }


    pub fn stop_playback(&mut self) {
        self.save_current_resume_position();
        self.cancel_clip_recording(true);
        self.playback_session_id = self.playback_session_id.saturating_add(1);
        self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel);
        self.pending_resume_seek = None;
        self.last_skip_at = None;
        self.youtube_quality_switch_in_flight = false;
        self.youtube_quality_switch_fallback_tried = false;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.clear_ab_loop();
            let _ = mpv.stop();
        }
        self.clear_playback_ui_state("Hybrid Player");
        self.save_db();
    }


    pub fn seek_relative(&mut self, delta: f64) {
        if !self.has_active_media_for_action() {
            return;
        }
        if self.ui.is_live_stream && delta > 0.0 {
            return;
        }
        let is_network = self
            .current_file
            .as_deref()
            .is_some_and(|path| normalize_network_media_url(path).is_some());
        if is_network {
            self.begin_loading();
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.seek_relative(delta);
        }
        self.record_skip_osd(delta);
    }


    fn record_skip_osd(&mut self, delta: f64) {
        let rounded = delta.round() as i32;
        if rounded == 0 {
            return;
        }
        let is_forward = rounded > 0;
        let now = Instant::now();
        let within_window = self
            .last_skip_at
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(800));
        if within_window
            && self.ui.skip_indicator.visible
            && self.ui.skip_indicator.forward == is_forward
        {
            self.ui.skip_indicator.accumulated_secs = self
                .ui
                .skip_indicator
                .accumulated_secs
                .saturating_add(rounded.abs());
        } else {
            self.ui.skip_indicator.forward = is_forward;
            self.ui.skip_indicator.accumulated_secs = rounded.abs();
        }
        self.last_skip_at = Some(now);
        self.ui.skip_indicator.visible = true;
        self.ui.anim.trigger_skip_osd();
    }


    pub fn preview_seek_normalized(&mut self, norm: f64) {
        if self.ui.is_live_stream {
            return;
        }
        let clamped = norm.clamp(0.0, 1.0);
        if self.ui.duration_secs > 0.0 {
            let target = clamped * self.ui.duration_secs;
            self.ui.current_secs = target;
            self.pending_seek = Some((target, Instant::now() + Duration::from_millis(50)));
        }
    }


    pub fn seek_normalized(&mut self, norm: f64) {
        self.pending_seek = None;
        if self.ui.is_live_stream {
            return;
        }
        let clamped = norm.clamp(0.0, 1.0);
        if self.ui.duration_secs > 0.0 {
            let target = clamped * self.ui.duration_secs;
            self.ui.current_secs = target;
            if self
                .current_file
                .as_deref()
                .is_some_and(|path| normalize_network_media_url(path).is_some())
            {
                self.begin_loading();
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.seek(target, "absolute+exact");
            }
        }
    }


    pub fn adjust_volume(&mut self, delta: i32) {
        let max_vol = if self.ui.volume_boost_enabled {
            200
        } else {
            100
        };
        let next = (self.ui.volume_pct as i32 + delta).clamp(0, max_vol) as u32;
        self.set_volume_pct(next);
    }


    pub fn set_volume_boost(&mut self, enabled: bool) {
        self.ui.volume_boost_enabled = enabled;
        self.db.preferences.set("volumeBoost", &json!(enabled));
        if !enabled && self.ui.volume_pct > 100 {
            self.set_volume_pct(100);
        }
        self.save_db();
    }


    pub fn set_volume_pct(&mut self, pct: u32) {
        let max_vol = if self.ui.volume_boost_enabled {
            200
        } else {
            100
        };
        let clamped = pct.min(max_vol);
        self.ui.volume_pct = clamped;
        if self.current_file.is_some() {
            self.ui.volume_osd.visible = true;
            self.ui.volume_osd.percent = clamped;
            self.ui.anim.trigger_volume_osd();
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_volume(clamped as f64);
        }
        let norm = (clamped as f64) / 100.0;
        self.db.preferences.set("volume", &json!(norm));
        self.db_save_deadline = Some(Instant::now() + Duration::from_millis(120));
    }


    pub fn toggle_mute(&mut self) {
        let next = !self.ui.muted;
        self.ui.muted = next;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_mute(next);
        }
    }


    pub fn set_speed(&mut self, speed: f64) {
        let clamped = speed.clamp(0.1, 16.0);
        self.ui.speed = clamped;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_speed(clamped);
        }
        if let Some(path) = self.current_file.as_deref() {
            self.db.save_speed(path, clamped);
            self.schedule_debounced_db_save();
        }
    }


    pub fn next_track(&mut self) {
        if let NavigationAction::PlayIndex(idx) = self.playlist.play_next(false) {
            self.play_playlist_index(idx);
        }
    }


    pub fn previous_track(&mut self) {
        match self.playlist.play_previous(self.ui.current_secs) {
            NavigationAction::PlayIndex(idx) => self.play_playlist_index(idx),
            NavigationAction::RestartCurrent => {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.seek(0.0, "absolute");
                }
                self.ui.current_secs = 0.0;
            }
            NavigationAction::None => {}
        }
    }


    pub fn cycle_ab_loop(&mut self) {
        if !self.has_active_media_for_action() {
            return;
        }
        let cur = self.ui.current_secs.max(0.0);
        let (next, toast) = match self.ui.ab_loop {
            AbLoopState::Off => {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_ab_loop_a(cur);
                }
                let a_ms = (cur * 1000.0).round() as u64;
                (
                    AbLoopState::PointASet(a_ms),
                    (
                        ToastKind::Info,
                        format!("Point A set at {}", UiState::format_time(cur)),
                    ),
                )
            }
            AbLoopState::PointASet(a_ms) => {
                let a_sec = (a_ms as f64) / 1000.0;
                if (cur - a_sec).abs() < 0.25 {
                    (
                        AbLoopState::PointASet(a_ms),
                        (
                            ToastKind::Info,
                            "Loop duration must be at least 0.25 seconds".to_string(),
                        ),
                    )
                } else {
                    let (a_out, b_out) = if cur < a_sec {
                        if let Some(mpv) = &self.mpv {
                            let _ = mpv.set_ab_loop_a(cur);
                            let _ = mpv.set_ab_loop_b(a_sec);
                        }
                        ((cur * 1000.0).round() as u64, a_ms)
                    } else {
                        if let Some(mpv) = &self.mpv {
                            let _ = mpv.set_ab_loop_b(cur);
                        }
                        (a_ms, (cur * 1000.0).round() as u64)
                    };
                    (
                        AbLoopState::Active(a_out, b_out),
                        (ToastKind::Info, "Loop A-B active".to_string()),
                    )
                }
            }
            AbLoopState::Active(_, _) => {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.clear_ab_loop();
                }
                (
                    AbLoopState::Off,
                    (ToastKind::Info, "Loop cleared".to_string()),
                )
            }
        };
        self.ui.ab_loop = next;
        self.push_toast(toast.0, toast.1);
    }

    // ─── Screenshots, Burst, Undo/Restore, Clip Recording ────────────────────

}

#[cfg(windows)]
pub(super) fn confirm_private_stream_message_box(owner_hwnd: Option<isize>) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDOK, MB_ICONWARNING, MB_OKCANCEL};

    let message = "This stream points to a local or private network address. Open it only if you trust the source.";
    let message_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title_w: Vec<u16> = "Hybrid Player"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let owner = owner_hwnd.map(|h| HWND(h as *mut core::ffi::c_void));
    let result = unsafe {
        MessageBoxW(
            owner,
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OKCANCEL | MB_ICONWARNING,
        )
    };
    result == IDOK
}

pub fn normalize_network_media_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    // Share the exact `url::Url::parse` gate and canonicalized output with
    // `classify_network_url_fast` (`AUD-02`) so parser differentials (e.g. RFC 6874 IPv6 zone
    // IDs, malformed credentials, or backslash authority tricks like `http://a\@127.0.0.1/`)
    // fail closed and never reach mpv/ffmpeg uncanonicalized.
    hybrid_core::network::normalize_supported_network_url(trimmed)
}

pub(super) fn resolve_pause_ui_state(has_active_media: bool, paused: bool) -> (bool, SmtcPlaybackStatus) {
    if !has_active_media {
        (false, SmtcPlaybackStatus::Stopped)
    } else if paused {
        (false, SmtcPlaybackStatus::Paused)
    } else {
        (true, SmtcPlaybackStatus::Playing)
    }
}

pub(super) fn should_update_smtc_timeline(
    last_at: Option<Instant>,
    last_pos_ms: i64,
    last_dur_ms: i64,
    pos_ms: i64,
    dur_ms: i64,
    now: Instant,
) -> bool {
    match last_at {
        None => true,
        Some(last) => {
            dur_ms != last_dur_ms
                || pos_ms.saturating_sub(last_pos_ms).saturating_abs() >= 1500
                || now.saturating_duration_since(last) >= Duration::from_secs(1)
        }
    }
}
