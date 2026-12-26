use super::*;

impl MediaBridge {
    pub fn default_screenshot_dir(&self) -> PathBuf {
        self.user_data_dir.join("screenshots")
    }


    pub(super) fn cancel_clip_recording(&mut self, notify: bool) {
        if self.clip_start_secs.take().is_some() || self.clip_started_at.is_some() {
            self.clip_started_at = None;
            self.active_clip_file = None;
            self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
            if notify {
                self.push_toast(
                    ToastKind::Info,
                    "Clip recording stopped because the source changed",
                );
            }
        }
    }


    pub(super) fn handle_configured_mouse_screenshot(&mut self, button: i32) {
        if self.ui.screenshot_mouse_button == button && self.current_file.is_some() {
            self.take_single_screenshot(None);
        }
    }


    /// Clears screenshot delete/restore history when the playback source changes so
    /// screenshots from the previous video cannot be previewed, deleted, or restored
    /// during the next video.
    pub(super) fn reset_screenshot_session(&mut self) {
        self.single_screenshot_stack.clear();
        self.session_screenshots.clear();
        for rec in self.deleted_screenshot_stack.drain(..) {
            if rec.staged_path.exists() && std::fs::remove_file(&rec.staged_path).is_err() {
                let _ = trash_file(&rec.staged_path);
            }
        }
        self.ui.carousel_mode = CarouselMode::Hidden;
        self.ui.carousel_total = 0;
        self.ui.carousel_index = 0;
        self.ui.screenshot_badge = None;
        self.ui.screenshot_notice = None;
        self.ui.anim.screenshot_t = 1.0;
        self.ui.anim.screenshot_deleting = false;
        self.ui.anim.screenshot_hiding = false;
        self.ui.anim.screenshot_exit_t = 0.0;
        self.ui.anim.screenshot_ttl_secs = 0.0;
        self.ui.anim.screenshot_notice_t = 1.0;
        self.ui.anim.screenshot_notice_ttl_secs = 0.0;
        self.ui.anim.screenshot_notice_hiding = false;
        self.ui.anim.screenshot_notice_exit_t = 0.0;
    }


    pub(super) fn record_captured_screenshot(&mut self, path: PathBuf) -> String {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("screenshot")
            .to_string();
        self.single_screenshot_stack.push(path.clone());
        self.session_screenshots.push(SessionScreenshot {
            file_path: path,
            file_name: file_name.clone(),
            timestamp_ms: now_millis(),
        });
        if self.session_screenshots.len() > MAX_SESSION_SCREENSHOTS {
            self.session_screenshots.remove(0);
        }
        self.ui.carousel_total = self.session_screenshots.len();
        self.ui.carousel_index = self.session_screenshots.len().saturating_sub(1);
        file_name
    }


    pub(super) fn cache_decoded_screenshot(&mut self, key: String, width: u32, height: u32, rgba: Vec<u8>) {
        if width > 0 && height > 0 && rgba.len() >= (width * height * 4) as usize {
            if !self.decoded_screenshots.contains_key(&key) {
                self.screenshot_order.push_back(key.clone());
            }
            self.decoded_screenshots.insert(key, (width, height, rgba));
            while self.decoded_screenshots.len() > 32 {
                if let Some(old) = self.screenshot_order.pop_front() {
                    self.decoded_screenshots.remove(&old);
                }
            }
        }
    }


    fn push_captured_screenshot(&mut self, path: PathBuf) {
        self.push_captured_screenshot_with_rgba(path, None);
    }


    pub(super) fn push_captured_screenshot_with_rgba(
        &mut self,
        path: PathBuf,
        decoded: Option<(u32, u32, Vec<u8>)>,
    ) {
        let _file_name = self.record_captured_screenshot(path.clone());
        if let Some((width, height, rgba)) = decoded {
            let cache_key = format!(
                "screenshot:{}|{}",
                self.ui.carousel_index,
                path.to_string_lossy()
            );
            self.pending_screenshots.remove(&cache_key);
            self.cache_decoded_screenshot(cache_key, width, height, rgba);
        }
        if matches!(
            self.ui.carousel_mode,
            CarouselMode::Hidden | CarouselMode::SinglePreview
        ) {
            self.ui.carousel_mode = CarouselMode::SinglePreview;
            self.ui.screenshot_badge = None;
            self.ui.anim.trigger_screenshot_in(1.8);
        }
        self.ui.screenshot_notice = None;
    }

    // ─── Playback & Shortcut Actions ─────────────────────────────────────────


    pub fn effective_screenshot_dir(&self) -> PathBuf {
        if !self.db.preferences.screenshot_dir.trim().is_empty() {
            PathBuf::from(&self.db.preferences.screenshot_dir)
        } else {
            self.default_screenshot_dir()
        }
    }


    pub fn open_recording_folder(&mut self) {
        let dir = self.effective_screenshot_dir();
        if hybrid_core::media_scanner::is_unc_or_network_path(&dir.to_string_lossy()) {
            self.push_toast(
                ToastKind::Error,
                "Refusing to open network/UNC screenshot folder",
            );
            return;
        }
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.push_toast(
                ToastKind::Error,
                format!("Could not create folder {}: {err}", dir.display()),
            );
            return;
        }
        let open_dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        let dir_str = open_dir.to_string_lossy();
        let clean_dir = dir_str.strip_prefix(r"\\?\").unwrap_or(&dir_str);
        if clean_dir.starts_with('/') || clean_dir.starts_with('-') {
            self.push_toast(ToastKind::Error, "Invalid screenshot folder path");
            return;
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer.exe")
                .arg(clean_dir)
                .spawn();
        }
    }


    pub fn take_single_screenshot(&mut self, fmt_override: Option<ScreenshotFormat>) {
        if !self.has_active_media_for_action() {
            return;
        }
        let Some(mpv) = &self.mpv else {
            return;
        };
        let mpv_clone = Arc::clone(mpv);
        let tx = self.async_tx.clone();
        let session_id = self.playback_session_id;
        self.rt.spawn(async move {
            let result = mpv_clone
                .screenshot(ScreenshotMode::Video, fmt_override)
                .await
                .map_err(|e| e.to_string());
            let decoded = match &result {
                Ok(path) => {
                    let decode_path = path.clone();
                    tokio::task::spawn_blocking(move || decode_image_file_rgba(&decode_path))
                        .await
                        .ok()
                        .flatten()
                }
                Err(_) => None,
            };
            let _ = tx.send(BridgeAsyncMsg::SingleScreenshotCaptured {
                session_id,
                result,
                decoded,
            });
        });
    }


    pub fn start_burst_capture(&mut self) {
        if self.burst_session_id.is_some() {
            return;
        }
        let session_id = format!("{}", now_millis());
        self.burst_session_id = Some(session_id);
        self.burst_seq = 0;
        self.burst_in_flight = false;
        self.burst_finalize_pending = None;
        self.ui.set_burst_capture(0, None);
        self.burst_tick_frame();
    }


    pub fn burst_tick_frame(&mut self) {
        if self.burst_in_flight {
            return;
        }
        let Some(session_id) = self.burst_session_id.clone() else {
            return;
        };
        let Some(mpv) = &self.mpv else {
            return;
        };
        self.burst_in_flight = true;
        let seq = self.burst_seq.saturating_add(1);
        let mpv_clone = Arc::clone(mpv);
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let res = mpv_clone
                .screenshot_burst_frame(&session_id, seq, ScreenshotMode::Video)
                .await
                .map(|info| info.frame_path)
                .map_err(|e| e.to_string());
            let _ = tx.send(BridgeAsyncMsg::BurstFrameCaptured {
                session_id,
                result: res,
            });
        });
    }


    pub fn stop_burst_capture(&mut self) {
        let Some(session_id) = self.burst_session_id.clone() else {
            return;
        };
        if self.burst_in_flight {
            // Wait for the outstanding frame so it is counted and cannot write into the
            // folder after finalization flattened or removed it.
            self.burst_finalize_pending = Some(session_id);
            return;
        }
        self.burst_session_id = None;
        self.finish_burst_session(&session_id);
    }


    pub(super) fn finish_burst_session(&mut self, session_id: &str) {
        let count = self.burst_seq as usize;
        if let Some(mpv) = &self.mpv {
            let mpv_clone = Arc::clone(mpv);
            let tx = self.async_tx.clone();
            let session_id = session_id.to_string();
            let playback_session_id = self.playback_session_id;
            self.rt.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    mpv_clone.finalize_burst_session(&session_id, count)
                })
                .await;
                let result = res.unwrap_or(hybrid_mpv_engine::BurstFinalizeResult {
                    in_subfolder: false,
                    count: 0,
                    folder_name: String::new(),
                    files: Vec::new(),
                });
                let _ = tx.send(BridgeAsyncMsg::BurstFinalized {
                    session_id: playback_session_id,
                    result,
                });
            });
        } else {
            self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
        }
    }


    pub(super) fn move_file_with_cross_volume_fallback(src: &std::path::Path, dst: &std::path::Path) -> bool {
        if std::fs::rename(src, dst).is_ok() {
            return true;
        }
        if !src.is_file() {
            return false;
        }
        let tmp_dst = dst.with_file_name(format!(
            ".{}.restore-tmp-{}-{}",
            dst.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default(),
            std::process::id(),
            now_millis()
        ));
        if std::fs::copy(src, &tmp_dst).is_ok() {
            if std::fs::rename(&tmp_dst, dst).is_ok() {
                let _ = std::fs::remove_file(src);
                return true;
            }
            let _ = std::fs::remove_file(&tmp_dst);
        } else {
            let _ = std::fs::remove_file(&tmp_dst);
        }
        false
    }


    fn stage_delete_file(target: &std::path::Path, file_name: &str) -> Option<PathBuf> {
        if !target.exists() {
            return None;
        }
        let staged_path = std::env::temp_dir().join(format!(
            "hybrid-undo-{}-{}-{file_name}",
            std::process::id(),
            now_millis()
        ));
        if std::fs::rename(target, &staged_path).is_ok() {
            return Some(staged_path);
        }
        if std::fs::copy(target, &staged_path).is_ok() {
            if trash_file(target).is_ok() {
                return Some(staged_path);
            }
            let _ = std::fs::remove_file(&staged_path);
        }
        None
    }


    pub fn delete_latest_screenshot(&mut self) {
        let Some(target) = self.single_screenshot_stack.last().cloned() else {
            self.ui.screenshot_notice = Some("No screenshots to delete".to_string());
            self.ui.anim.trigger_screenshot_notice();
            return;
        };
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("screenshot")
            .to_string();
        if let Some(staged_path) = Self::stage_delete_file(&target, &file_name) {
            if self.single_screenshot_stack.last() == Some(&target) {
                self.single_screenshot_stack.pop();
            }
            self.session_screenshots.retain(|s| s.file_path != target);
            self.deleted_screenshot_stack.push(DeletedScreenshotRecord {
                original_path: target,
                staged_path,
                file_name: file_name.clone(),
            });
            self.ui.carousel_total = self.session_screenshots.len();
            self.ui.carousel_index = self.deleted_screenshot_stack.len().saturating_sub(1);
            self.ui.carousel_mode = CarouselMode::SinglePreview;
            self.ui.screenshot_badge = Some(("DELETED".to_string(), true));
            self.ui.anim.trigger_screenshot_delete();
            self.ui.screenshot_notice = None;
        } else {
            self.push_toast(ToastKind::Error, "Failed to delete screenshot");
        }
    }


    pub fn restore_latest_screenshot(&mut self) {
        let Some(rec) = self.deleted_screenshot_stack.pop() else {
            self.ui.screenshot_notice = Some("No screenshots to restore".to_string());
            self.ui.anim.trigger_screenshot_notice();
            return;
        };
        let restored = if rec.staged_path.exists() {
            if let Some(parent) = rec.original_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            Self::move_file_with_cross_volume_fallback(&rec.staged_path, &rec.original_path)
        } else {
            false
        };
        if restored {
            self.push_captured_screenshot(rec.original_path);
            self.ui.screenshot_badge = Some(("RESTORED".to_string(), false));
            self.ui.anim.trigger_screenshot_in(1.8);
            self.ui.screenshot_notice = None;
        } else {
            self.deleted_screenshot_stack.push(rec);
            self.push_toast(ToastKind::Error, "Failed to restore screenshot");
        }
    }


    pub fn toggle_carousel(&mut self, restore_mode: bool) {
        let desired = if restore_mode {
            CarouselMode::RestoreCarousel
        } else {
            CarouselMode::DeleteCarousel
        };
        if self.ui.carousel_mode == desired {
            self.ui.carousel_mode = CarouselMode::Hidden;
            self.ui.screenshot_badge = None;
            return;
        }
        let total = if restore_mode {
            self.deleted_screenshot_stack.len()
        } else {
            self.session_screenshots.len()
        };
        if total == 0 {
            self.ui.screenshot_notice = Some(if restore_mode {
                "No screenshots to restore".to_string()
            } else {
                "No screenshots to delete".to_string()
            });
            self.ui.anim.trigger_screenshot_notice();
            return;
        }
        self.ui.carousel_total = total;
        self.ui.carousel_index = total.saturating_sub(1);
        self.ui.carousel_mode = desired;
        self.ui.screenshot_badge = None;
        self.ui.screenshot_notice = None;
        self.ui.anim.screenshot_t = 1.0;
        self.ui.anim.screenshot_deleting = false;
        self.ui.anim.screenshot_hiding = false;
        self.ui.anim.screenshot_exit_t = 0.0;
        self.ui.anim.screenshot_ttl_secs = 0.0;
    }


    pub fn navigate_carousel(&mut self, delta: i32) {
        if self.ui.carousel_total == 0 {
            return;
        }
        let len = self.ui.carousel_total as isize;
        let cur = self.ui.carousel_index as isize;
        let next = (cur + delta as isize).rem_euclid(len) as usize;
        self.ui.carousel_index = next;
    }


    pub fn confirm_carousel_action(&mut self) {
        match self.ui.carousel_mode {
            CarouselMode::DeleteCarousel => {
                let idx = self.ui.carousel_index;
                if idx >= self.session_screenshots.len() {
                    self.ui.carousel_mode = CarouselMode::Hidden;
                    self.ui.carousel_total = 0;
                    return;
                }
                let item = self.session_screenshots[idx].clone();
                if let Some(staged_path) = Self::stage_delete_file(&item.file_path, &item.file_name)
                {
                    self.session_screenshots.remove(idx);
                    self.single_screenshot_stack
                        .retain(|p| p != &item.file_path);
                    self.deleted_screenshot_stack.push(DeletedScreenshotRecord {
                        original_path: item.file_path,
                        staged_path,
                        file_name: item.file_name.clone(),
                    });
                    self.ui.carousel_total = self.session_screenshots.len();
                    self.ui.carousel_index = self.deleted_screenshot_stack.len().saturating_sub(1);
                    self.ui.carousel_mode = CarouselMode::SinglePreview;
                    self.ui.screenshot_badge = Some(("DELETED".to_string(), true));
                    self.ui.anim.trigger_screenshot_delete();
                    self.ui.screenshot_notice = None;
                } else {
                    self.push_toast(ToastKind::Error, "Failed to delete screenshot");
                }
            }
            CarouselMode::RestoreCarousel => {
                let idx = self.ui.carousel_index;
                if idx >= self.deleted_screenshot_stack.len() {
                    self.ui.carousel_mode = CarouselMode::Hidden;
                    self.ui.carousel_total = 0;
                    return;
                }
                let rec = self.deleted_screenshot_stack.remove(idx);
                let restored = if rec.staged_path.exists() {
                    if let Some(parent) = rec.original_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    Self::move_file_with_cross_volume_fallback(&rec.staged_path, &rec.original_path)
                } else {
                    false
                };
                if restored {
                    self.single_screenshot_stack.push(rec.original_path.clone());
                    self.session_screenshots.push(SessionScreenshot {
                        file_path: rec.original_path,
                        file_name: rec.file_name.clone(),
                        timestamp_ms: now_millis(),
                    });
                    if self.session_screenshots.len() > MAX_SESSION_SCREENSHOTS {
                        self.session_screenshots.remove(0);
                    }
                    self.ui.carousel_total = self.deleted_screenshot_stack.len();
                    self.ui.carousel_index = self.session_screenshots.len().saturating_sub(1);
                    self.ui.carousel_mode = CarouselMode::SinglePreview;
                    self.ui.screenshot_badge = Some(("RESTORED".to_string(), false));
                    self.ui.anim.trigger_screenshot_in(0.4);
                    self.ui.screenshot_notice = None;
                } else {
                    self.deleted_screenshot_stack.insert(idx, rec);
                    self.push_toast(ToastKind::Error, "Failed to restore screenshot");
                }
            }
            CarouselMode::SinglePreview | CarouselMode::Hidden => {}
        }
    }


    pub fn toggle_clip_recording(&mut self) {
        if let Some(start_secs) = self.clip_start_secs.take() {
            self.clip_started_at = None;
            let clip_file = self
                .active_clip_file
                .take()
                .or_else(|| self.current_file.clone());
            let end_secs = self.ui.current_secs;
            let duration = end_secs - start_secs;
            let Some(file_path) = clip_file else {
                self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                return;
            };
            if !SeekThumbnailer::is_valid_local_media(&file_path) {
                self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                self.push_toast(
                    ToastKind::Error,
                    "Clip recording only works for local files",
                );
                return;
            }
            if self.current_file.as_deref() != Some(file_path.as_str()) {
                self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                self.push_toast(
                    ToastKind::Error,
                    "Clip recording stopped because the source changed",
                );
                return;
            }
            if duration <= 0.2 {
                self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                self.push_toast(ToastKind::Error, "Clip duration is too short");
                return;
            }
            // The oracle defers the ffmpeg lookup to the main-process clip export; a
            // missing binary surfaces asynchronously as "ffmpeg binary not found".
            let ffmpeg = self.resolve_ffmpeg_bin();
            self.ui
                .begin_clip_stop_save(((end_secs - start_secs) * 10.0).floor() as u64);
            self.ui.clip_export_in_flight = true;
            self.ui.recording_indicator = RecordingIndicatorMode::ClipSaving;
            self.push_toast(ToastKind::Info, "Stop Recording");
            let output_dir = Some(self.effective_screenshot_dir());
            let tx = self.async_tx.clone();
            self.clip_export_seq = self.clip_export_seq.wrapping_add(1).max(1);
            let export_id = self.clip_export_seq;
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
            let done = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
            let done_for_task = Arc::clone(&done);
            let handle = self.rt.spawn(async move {
                let _guard = ClipDoneGuard(done_for_task);
                let result = clip_media_segment_cancellable(
                    ClipRequest {
                        file_path,
                        start_time: start_secs,
                        duration,
                        output_dir,
                        ffmpeg_binary: ffmpeg,
                        timeout_ms: None,
                    },
                    cancel_rx,
                )
                .await;
                let _ = tx.send(BridgeAsyncMsg::ClipFinished { export_id, result });
            });
            self.active_clip_export = Some(InFlightClipExport {
                export_id,
                cancel_tx: Some(cancel_tx),
                done,
                handle,
            });
        } else {
            if self.active_clip_export.is_some() {
                self.push_toast(
                    ToastKind::Info,
                    "Please wait for the current clip to finish saving",
                );
                return;
            }
            let Some(path) = self.current_file.as_deref() else {
                return;
            };
            if !SeekThumbnailer::is_valid_local_media(path) {
                self.push_toast(
                    ToastKind::Error,
                    "Clip recording only works for local files",
                );
                return;
            }
            self.clip_start_secs = Some(self.ui.current_secs);
            self.active_clip_file = Some(path.to_string());
            self.clip_started_at = Some(Instant::now());
            self.ui.recording_indicator = RecordingIndicatorMode::ClipActive { elapsed_ds: 0 };
            self.push_toast(ToastKind::Info, "Recording started");
        }
    }

    // ─── Appearance, yt-dlp Updates, Option A Auth ───────────────────────────


    fn seek_thumb_cache_key(&self, norm: f32) -> Option<(String, String, f64)> {
        let media_path = self.current_file.as_deref()?;
        if self.ui.duration_secs <= 0.0 || !SeekThumbnailer::is_valid_local_media(media_path) {
            return None;
        }
        let target_time = (norm.clamp(0.0, 1.0) as f64) * self.ui.duration_secs;
        let quantized = SeekThumbnailer::quantize_time(target_time);
        let (cache_key, _) = SeekThumbnailer::cache_key_and_sha1(media_path, quantized);
        Some((cache_key, media_path.to_string(), quantized))
    }


    /// Requests async `SeekThumbnailer` capture + RGBA decode for a normalized progress bar hover position.
    pub fn request_seek_thumbnail(&mut self, norm: f32) {
        let Some(thumbnailer) = self.thumbnailer.as_ref().map(Arc::clone) else {
            return;
        };
        let Some((cache_key, media_path, quantized)) = self.seek_thumb_cache_key(norm) else {
            return;
        };
        if self.decoded_seek_thumbs.contains_key(&cache_key)
            || self.pending_seek_thumbs.contains(&cache_key)
        {
            return;
        }
        self.pending_seek_thumbs.insert(cache_key.clone());
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let Some(payload) = thumbnailer.capture_thumbnail(&media_path, quantized).await else {
                let _ = tx.send(BridgeAsyncMsg::SeekThumbnailFailed { cache_key });
                return;
            };
            let decoded = tokio::task::spawn_blocking(move || {
                let img = image::load_from_memory(&payload.jpeg_bytes)
                    .ok()?
                    .to_rgba8();
                let (w, h) = img.dimensions();
                if w == 0 || h == 0 {
                    return None;
                }
                Some((w, h, img.into_raw()))
            })
            .await
            .ok()
            .flatten();

            match decoded {
                Some((width, height, rgba)) => {
                    let _ = tx.send(BridgeAsyncMsg::SeekThumbnailDecoded {
                        cache_key,
                        width,
                        height,
                        rgba,
                    });
                }
                None => {
                    let _ = tx.send(BridgeAsyncMsg::SeekThumbnailFailed { cache_key });
                }
            }
        });
    }


    /// Returns cached `(width, height, rgba)` for a normalized seekbar hover position if decoded.
    pub fn get_seek_thumbnail_rgba(&self, norm: f32) -> Option<&(u32, u32, Vec<u8>)> {
        let (cache_key, _, _) = self.seek_thumb_cache_key(norm)?;
        self.decoded_seek_thumbs.get(&cache_key)
    }


    /// Returns `true` if a seekbar hover thumbnail request is in flight for `norm`.
    pub fn is_seek_thumb_pending(&self, norm: f32) -> bool {
        self.seek_thumb_cache_key(norm)
            .is_some_and(|(cache_key, _, _)| self.pending_seek_thumbs.contains(&cache_key))
    }


    /// Returns `true` if `current_file` is a valid local media file eligible for hover thumbnails.
    pub fn has_local_seek_thumbnails(&self) -> bool {
        self.current_file.as_deref().is_some_and(|p| {
            self.ui.duration_secs > 0.0 && SeekThumbnailer::is_valid_local_media(p)
        })
    }


    /// Returns cached `(width, height, rgba)` for a screenshot preview/carousel slot, or spawns async decode.
    pub fn resolve_or_request_screenshot_rgba(
        &mut self,
        slot_key: &str,
        idx: usize,
        restore_mode: bool,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let (path, orig_path_fallback) = if restore_mode {
            let rec = self.deleted_screenshot_stack.get(idx)?;
            (rec.staged_path.clone(), Some(rec.original_path.clone()))
        } else {
            let s = self.session_screenshots.get(idx)?;
            (s.file_path.clone(), None)
        };

        let cache_key = format!("{}|{}", slot_key, path.to_string_lossy());
        if let Some(cached) = self.decoded_screenshots.get(&cache_key) {
            return Some(cached.clone());
        }
        let target_str = path.to_string_lossy();
        if let Some(existing) = self
            .decoded_screenshots
            .iter()
            .find(|(k, _)| {
                k.split_once('|')
                    .is_some_and(|(_, p)| p == target_str.as_ref())
            })
            .map(|(_, v)| v.clone())
        {
            self.cache_decoded_screenshot(cache_key, existing.0, existing.1, existing.2.clone());
            return Some(existing);
        }
        if let Some(orig) = orig_path_fallback {
            let orig_str = orig.to_string_lossy();
            if let Some(existing) = self
                .decoded_screenshots
                .iter()
                .find(|(k, _)| {
                    k.split_once('|')
                        .is_some_and(|(_, p)| p == orig_str.as_ref())
                })
                .map(|(_, v)| v.clone())
            {
                self.cache_decoded_screenshot(
                    cache_key,
                    existing.0,
                    existing.1,
                    existing.2.clone(),
                );
                return Some(existing);
            }
        }
        self.resolve_or_request_image_path_rgba(slot_key, path)
    }


    pub fn resolve_or_request_gridmotion_thumb_rgba(
        &mut self,
        slot_key: &str,
        idx: usize,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let raw = self.gridmotion_custom_pictures.get(idx)?.clone();
        self.resolve_or_request_image_path_rgba(slot_key, PathBuf::from(raw))
    }


    fn resolve_or_request_image_path_rgba(
        &mut self,
        slot_key: &str,
        path: PathBuf,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let cache_key = format!("{}|{}", slot_key, path.to_string_lossy());
        if let Some(cached) = self.decoded_screenshots.get(&cache_key) {
            return Some(cached.clone());
        }
        if !self.pending_screenshots.contains(&cache_key) {
            self.pending_screenshots.insert(cache_key.clone());
            let tx = self.async_tx.clone();
            self.rt.spawn(async move {
                let decoded = tokio::task::spawn_blocking(move || decode_image_file_rgba(&path))
                    .await
                    .ok()
                    .flatten();

                match decoded {
                    Some((width, height, rgba)) => {
                        let _ = tx.send(BridgeAsyncMsg::ScreenshotImageDecoded {
                            key: cache_key,
                            width,
                            height,
                            rgba,
                        });
                    }
                    None => {
                        let _ = tx.send(BridgeAsyncMsg::ScreenshotImageFailed { key: cache_key });
                    }
                }
            });
        }
        None
    }

}

pub(super) fn decode_image_file_rgba(path: &std::path::Path) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h, img.into_raw()))
}
