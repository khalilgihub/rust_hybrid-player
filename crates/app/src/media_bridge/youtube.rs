use super::*;

/// Rust-only YouTube extras (POT provider/badge and browser/file cookie import) are
/// opt-in via environment so the default UI and background behavior match the
/// Electron oracle. Set `HYBRID_ENABLE_YOUTUBE_EXTRAS=1` to enable them.
pub fn youtube_extras_opt_in_enabled() -> bool {
    std::env::var("HYBRID_ENABLE_YOUTUBE_EXTRAS")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Which sign-in surface Electron would use for the current machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum YoutubeSignInRoute {
    /// Genuine Chrome/Edge plus the native companion status window.
    External,
    /// Embedded WebView2 window (Electron's `BrowserWindow` fallback).
    Embedded,
    /// Neither Chrome/Edge nor the WebView2 runtime is available.
    Unavailable,
}

pub(crate) fn resolve_youtube_sign_in_route(
    browser_available: bool,
    webview2_available: bool,
) -> YoutubeSignInRoute {
    if browser_available {
        YoutubeSignInRoute::External
    } else if webview2_available {
        YoutubeSignInRoute::Embedded
    } else {
        YoutubeSignInRoute::Unavailable
    }
}

impl MediaBridge {
    pub fn refresh_mpv_ytdl_options(&mut self) {
        let cookies_opt =
            hybrid_media_services::youtube_auth::resolve_yt_dlp_cookies_path(&self.user_data_dir);
        let has_cookies = cookies_opt.as_ref().is_some_and(|p| p.is_file());
        let base_extractor = if self.yt_use_fallback_extractor {
            fallback_extractor_args(has_cookies)
        } else {
            preferred_extractor_args(has_cookies)
        };
        let extractor_args = combine_extractor_args(base_extractor, self.ui.youtube_pot_active);
        let raw =
            build_ytdl_raw_options(&extractor_args, DEFAULT_USER_AGENT, cookies_opt.as_deref());
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property_string("ytdl-raw-options", &raw);
        }
    }


    /// Drains any already-completed `YoutubePotStatus` message without blocking the main thread.
    pub fn drain_pot_status_nonblocking(&mut self) {
        let mut deferred = Vec::new();
        let mut pot_changed = false;
        while let Ok(msg) = self.async_rx.try_recv() {
            match msg {
                BridgeAsyncMsg::YoutubePotStatus { active, guard } => {
                    if let Some(g) = guard {
                        self.pot_child_guard = Some(g);
                    }
                    if self.ui.youtube_pot_active != active {
                        self.ui.youtube_pot_active = active;
                        pot_changed = true;
                    }
                    self.pot_init_resolved = true;
                }
                other => deferred.push(other),
            }
        }
        for msg in deferred {
            let _ = self.async_tx.tx.send(msg);
        }
        if pot_changed {
            self.youtube_cache.clear();
            self.refresh_mpv_ytdl_options();
        }
        if !self.pot_init_resolved {
            let (lock, _) = &*self.pot_init_done;
            if lock.lock().is_ok_and(|g| *g) {
                self.pot_init_resolved = true;
            }
        }
    }


    /// Waits briefly for the startup PO Token Provider probe/spawn to finish and drains
    /// any pending `YoutubePotStatus` message so `mpv` & `yt-dlp` start with POT active.
    pub fn ensure_pot_ready_blocking(&mut self, timeout: Duration) {
        let (lock, cvar) = &*self.pot_init_done;
        if let Ok(guard) = lock.lock() {
            if !*guard {
                let _ = cvar.wait_timeout_while(guard, timeout, |done| !*done);
            }
        }
        self.drain_pot_status_nonblocking();
    }


    pub(super) fn is_raw_youtube_title_fallback(title: &str, current_vid: Option<&str>) -> bool {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return true;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("shorts/")
            || lower.contains("watch?v=")
            || lower.contains("playlist?list=")
            || lower.contains("youtu.be/")
            || lower.contains("youtube.com/")
        {
            return true;
        }
        if let Some(vid) = current_vid {
            if trimmed.eq_ignore_ascii_case(vid) {
                return true;
            }
        }
        false
    }


    pub fn refresh_youtube_cookie_state(&mut self) {
        let state = resolve_yt_dlp_cookies_path(&self.user_data_dir)
            .map(|p| get_cookie_file_session_state(&p))
            .unwrap_or(CookieSessionState {
                exists: false,
                logged_in: false,
                has_youtube_cookies: false,
                cookie_count: 0,
            });
        self.ui.youtube_signed_in = state.logged_in;
    }


    pub(super) fn fetch_youtube_info_async(&mut self, video_id: String, url: String) {
        let use_fallback = self.yt_use_fallback_extractor;
        self.fetch_youtube_info_async_with_fallback(video_id, url, use_fallback);
    }


    pub(super) fn fetch_youtube_info_async_with_fallback(
        &mut self,
        video_id: String,
        url: String,
        use_fallback_extractor: bool,
    ) {
        let Some(ytdl_bin) = self.resolve_ytdlp_bin() else {
            self.ui.youtube_qualities_loading = false;
            self.ui.youtube_quality_options = self.youtube_quality_options();
            return;
        };
        self.ui.youtube_qualities_loading = true;
        self.ui.youtube_quality_options = self.youtube_quality_options();
        let cookies_opt = resolve_yt_dlp_cookies_path(&self.user_data_dir);
        let cache = Arc::clone(&self.youtube_cache);
        let tx = self.async_tx.clone();

        let pot_active = self.ui.youtube_pot_active;
        let session_id = self.playback_session_id;
        self.rt.spawn(async move {
            let res = get_youtube_video_info_with_options(
                &ytdl_bin,
                cookies_opt.as_deref(),
                &url,
                Some(&cache),
                pot_active,
                use_fallback_extractor,
            )
            .await
            .map(Box::new)
            .map_err(|e| e.to_string());
            let _ = tx.send(BridgeAsyncMsg::YoutubeInfoReady {
                session_id,
                video_id,
                used_fallback: use_fallback_extractor,
                result: res,
            });
        });
    }


    pub(super) fn fetch_youtube_playlist_async(&mut self, url: String) -> bool {
        self.youtube_playlist_request_id = self.youtube_playlist_request_id.wrapping_add(1);
        let request_id = self.youtube_playlist_request_id;
        self.active_youtube_playlist_url = Some(url.clone());
        let Some(ytdl_bin) = self.resolve_ytdlp_bin() else {
            return false;
        };
        let cookies_opt = resolve_yt_dlp_cookies_path(&self.user_data_dir);
        let pot_active = self.ui.youtube_pot_active;
        let use_fallback_extractor = self.yt_use_fallback_extractor;
        let tx = self.async_tx.clone();

        self.rt.spawn(async move {
            let mut pl_res = get_youtube_playlist_with_options(
                &ytdl_bin,
                cookies_opt.as_deref(),
                &url,
                pot_active,
                use_fallback_extractor,
            )
            .await;
            let needs_fallback = match &pl_res {
                Err(_) => true,
                Ok(pl) => pl.entries.is_empty(),
            };
            if needs_fallback && !use_fallback_extractor {
                pl_res = get_youtube_playlist_with_options(
                    &ytdl_bin,
                    cookies_opt.as_deref(),
                    &url,
                    pot_active,
                    true,
                )
                .await;
            }
            if let Ok(pl) = pl_res {
                if !pl.entries.is_empty() {
                    let _ = tx.send(BridgeAsyncMsg::YoutubePlaylistReady {
                        request_id,
                        source_url: url,
                        entries: pl.entries,
                    });
                    return;
                }
            }
            let _ = tx.send(BridgeAsyncMsg::YoutubePlaylistFailed {
                request_id,
                source_url: url,
            });
        });
        true
    }


    pub fn youtube_quality_options(&self) -> Vec<String> {
        let mut options = vec!["auto".to_string(), "audio".to_string()];
        if self.ui.youtube_qualities_loading && self.youtube_heights.is_empty() {
            options.push("loading...".to_string());
            return options;
        }
        for h in &self.youtube_heights {
            if *h > 0 {
                let s = h.to_string();
                if !options.contains(&s) {
                    options.push(s);
                }
            }
        }
        options
    }


    pub fn cycle_youtube_quality(&mut self) {
        let options: Vec<String> = self
            .youtube_quality_options()
            .into_iter()
            .filter(|o| !o.eq_ignore_ascii_case("loading...") && !o.eq_ignore_ascii_case("loading"))
            .collect();
        if options.is_empty() {
            return;
        }
        let pos = options
            .iter()
            .position(|o| o.eq_ignore_ascii_case(&self.current_youtube_quality))
            .unwrap_or(0);
        let next = options[(pos + 1) % options.len()].clone();
        self.apply_youtube_quality(&next);
    }


    pub(super) fn apply_quality_switch_playback_restore(&mut self) {
        let Some((sess, was_paused, saved_ab)) = self.youtube_quality_switch_restore.take() else {
            return;
        };
        if sess != self.playback_session_id {
            return;
        }
        self.ui.ab_loop = saved_ab;
        if let Some(mpv) = &self.mpv {
            match saved_ab {
                AbLoopState::Off => {
                    let _ = mpv.clear_ab_loop();
                }
                AbLoopState::PointASet(a_ms) => {
                    let _ = mpv.clear_ab_loop();
                    let _ = mpv.set_ab_loop_a(a_ms as f64 / 1000.0);
                }
                AbLoopState::Active(a_ms, b_ms) => {
                    let _ = mpv.set_ab_loop_a(a_ms as f64 / 1000.0);
                    let _ = mpv.set_ab_loop_b(b_ms as f64 / 1000.0);
                }
            }
            if was_paused {
                self.ui.playing = false;
                let _ = mpv.pause();
            }
        } else if was_paused {
            self.ui.playing = false;
        }
    }


    pub(super) fn apply_pending_quality_track_restore(&mut self) {
        let Some((sess, saved_aid, saved_sid, saved_sub_vis)) =
            self.pending_quality_restore_tracks.take()
        else {
            return;
        };
        if sess != self.playback_session_id {
            return;
        }
        if let Some(aid) = saved_aid {
            if self.audio_tracks.iter().any(|t| t.id == aid) {
                self.current_aid = Some(aid);
                for t in &mut self.ui.audio_tracks {
                    t.selected = t.id == aid;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_audio(&aid.to_string());
                }
            }
        }
        if !saved_sub_vis {
            self.sub_visible = false;
            self.current_sid = None;
            for t in &mut self.ui.subtitle_tracks {
                t.selected = false;
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_sub_visibility(false);
            }
        } else if let Some(sid) = saved_sid {
            if self.subtitle_tracks.iter().any(|t| t.id == sid) {
                self.current_sid = Some(sid);
                self.sub_visible = true;
                for t in &mut self.ui.subtitle_tracks {
                    t.selected = t.id == sid;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_sub(&sid.to_string());
                    let _ = mpv.set_sub_visibility(true);
                }
            }
        }
    }


    pub fn apply_youtube_quality(&mut self, quality: &str) {
        if quality.eq_ignore_ascii_case("loading...") || quality.eq_ignore_ascii_case("loading") {
            return;
        }
        if self.youtube_quality_switch_in_flight {
            return;
        }
        let next = quality.to_string();
        if next.eq_ignore_ascii_case(&self.current_youtube_quality) {
            return;
        }

        let fmt = build_ytdl_format_with_hdr(
            &next,
            self.current_file.as_deref(),
            self.video_dimensions,
            self.hdr_output,
        );
        let is_audio =
            next.eq_ignore_ascii_case("audio") || next.eq_ignore_ascii_case("audio only");
        if is_audio {
            self.video_dimensions = None;
        }
        let mpv_for_quality = self.mpv.as_ref().map(Arc::clone);
        if let Some(mpv) = mpv_for_quality {
            if self.is_youtube && self.current_file.is_some() {
                // Use the observed `time-pos` cache instead of a blocking IPC read on the
                // event-loop thread; mpv can stall this call for up to 3 seconds.
                let playback_time =
                    if self.ui.current_secs.is_finite() && self.ui.current_secs > 0.0 {
                        self.ui.current_secs
                    } else {
                        0.0
                    };

                let was_paused = !self.ui.playing;
                let saved_aid = self.current_aid;
                let saved_sid = self.current_sid;
                let saved_sub_vis = self.sub_visible;
                let saved_ab = self.ui.ab_loop;

                self.pot_wait_deadline = None;
                self.pending_pot_mpv_load = None;
                self.playback_session_id = self.playback_session_id.saturating_add(1);
                let session_id = self.playback_session_id;
                if let Some((_, ref mut probe_sess, _, _)) = self.youtube_probe_deadline {
                    *probe_sess = session_id;
                }
                self.youtube_quality_switch_in_flight = true;
                self.youtube_quality_switch_fallback_tried = false;
                self.youtube_quality_switch_time = playback_time;
                self.youtube_quality_switch_deadline =
                    Some(Instant::now() + Duration::from_secs(15));
                self.youtube_quality_switch_restore = Some((session_id, was_paused, saved_ab));
                self.pending_quality_restore_tracks =
                    Some((session_id, saved_aid, saved_sid, saved_sub_vis));
                self.pending_youtube_quality = Some((session_id, next));

                let _ = mpv.set_property_string("ytdl-format", &fmt);
                if let Some(target_url) = self.current_file.clone() {
                    self.begin_loading();
                    let mpv_clone = Arc::clone(&mpv);
                    let tx = self.async_tx.clone();
                    let seq = self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    let latest = Arc::clone(&self.latest_mpv_load_seq);
                    self.rt.spawn(async move {
                        if latest.load(Ordering::Acquire) != seq {
                            return;
                        }
                        Self::apply_demuxer_cache_for_source(&mpv_clone, &target_url);
                        if let Err(err) = mpv_clone
                            .load_file_at(
                                &target_url,
                                (playback_time > 0.5).then_some(playback_time),
                            )
                            .await
                        {
                            if latest.load(Ordering::Acquire) == seq {
                                let _ = tx.send(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
                                    session_id,
                                    error: format!("Failed to reload stream: {err}"),
                                });
                            }
                        }
                    });
                }
            } else {
                self.current_youtube_quality = next.clone();
                self.ui.youtube_quality_label =
                    hybrid_core::network::map_quality_label(&next).to_string();
                let _ = mpv.set_property_string("ytdl-format", &fmt);
            }
        } else {
            self.current_youtube_quality = next.clone();
            self.ui.youtube_quality_label =
                hybrid_core::network::map_quality_label(&next).to_string();
        }
    }


    pub fn check_ytdlp_update_async(&mut self, force: bool) {
        if self.ui.ytdlp_checking || self.ui.ytdlp_updating {
            return;
        }
        let bin = self.resolve_ytdlp_bin();
        self.ui.ytdlp_checking = true;
        self.ui.ytdlp_status_text = "Checking for updates...".to_string();
        let cache = Arc::clone(&self.release_cache);
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let res = Ok(check_for_ytdlp_update(bin.as_deref(), Some(&cache), force).await);
            let _ = tx.send(BridgeAsyncMsg::YtdlpUpdateChecked(res));
        });
    }


    pub fn perform_ytdlp_update_async(&mut self) {
        if self.ui.ytdlp_updating {
            return;
        }
        let target_dir = self.user_data_dir.join("bin");
        let _ = std::fs::create_dir_all(&target_dir);
        let current_bin = self.resolve_ytdlp_bin();
        let cache = Arc::clone(&self.release_cache);
        self.ui.ytdlp_updating = true;
        for t in &mut self.ui.toasts {
            if t.kind == ToastKind::UpdateAvailable {
                t.downloading = true;
            }
        }
        self.ui.ytdlp_status_text = "Downloading yt-dlp update...".to_string();
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let bin_ref = current_bin.unwrap_or_default();
            let upd = run_ytdlp_self_update(&bin_ref, &target_dir, Some(&cache)).await;
            let res = if upd.success {
                Ok(upd.new_version.unwrap_or_else(|| "latest".to_string()))
            } else {
                Err(upd
                    .error
                    .unwrap_or_else(|| "yt-dlp update failed".to_string()))
            };
            let _ = tx.send(BridgeAsyncMsg::YtdlpUpdateInstalled(res));
        });
    }


    pub fn start_youtube_sign_in(&mut self, switch_account: bool) {
        self.start_youtube_sign_in_with_browser(switch_account, find_installed_chromium_browser());
    }


    pub(crate) fn start_youtube_sign_in_with_browser(
        &mut self,
        switch_account: bool,
        browser: Option<ChromiumInstall>,
    ) {
        if self.auth_controller.is_some() {
            return;
        }
        let route = resolve_youtube_sign_in_route(browser.is_some(), self.webview2_available());
        match route {
            YoutubeSignInRoute::External => {}
            YoutubeSignInRoute::Embedded => {
                // Electron falls back to an embedded BrowserWindow when no external
                // Chrome/Edge install is found (`youtube-auth.js:1097-1196`).
                self.start_embedded_youtube_sign_in(switch_account);
                return;
            }
            YoutubeSignInRoute::Unavailable => {
                self.push_toast(
                    ToastKind::Error,
                    "Google Chrome or Microsoft Edge is required to sign in to YouTube.",
                );
                return;
            }
        }
        let install = browser.expect("external sign-in route requires a browser");
        let browser_name = install.browser.display_name().to_string();

        self.push_toast_with_ttl(
            ToastKind::Info,
            if switch_account {
                "Sign-in window opened \u{2014} sign in to switch account and close when done"
            } else {
                "Sign-in window opened \u{2014} complete sign-in and close it when done; cookies save automatically"
            },
            6.0,
        );

        let controller = Arc::new(CompanionAuthController::new());
        let handle = controller.handle();
        let handle_for_win = handle.clone();

        if let Ok(win) = CompanionAuthHandle::open(
            CompanionAuthOptions {
                browser_display_name: browser_name.clone(),
                switch_account,
                initial_status: format!("Waiting for sign-in in {browser_name}..."),
            },
            move |action| match action {
                CompanionAuthAction::FinishAndImport => handle_for_win.request_finish(),
                CompanionAuthAction::Cancel | CompanionAuthAction::WindowClosed => {
                    handle_for_win.request_cancel();
                }
            },
        ) {
            self.auth_window = Some(win);
        }

        self.auth_controller = Some(Arc::clone(&controller));
        self.ui.youtube_auth_in_flight = true;
        let user_data = self.user_data_dir.clone();
        let tx = self.async_tx.clone();

        self.rt.spawn(async move {
            let mut sub = handle.subscribe();
            let tx_status = tx.clone();
            let watcher = tokio::spawn(async move {
                while sub.changed().await.is_ok() {
                    let st = sub.borrow().clone();
                    let (text, finishing) = match st {
                        CompanionAuthState::Idle => continue,
                        CompanionAuthState::Launched { browser, .. } => (
                            format!("Launched {} — opening YouTube...", browser.display_name()),
                            false,
                        ),
                        CompanionAuthState::WaitingForSignIn { browser } => (
                            format!(
                                "Waiting for YouTube sign-in in {}...",
                                browser.display_name()
                            ),
                            false,
                        ),
                        CompanionAuthState::Extracting { browser } => (
                            format!("Extracting cookies from {}...", browser.display_name()),
                            true,
                        ),
                        CompanionAuthState::Complete {
                            cookie_count,
                            logged_in,
                        } => (
                            if logged_in {
                                format!("Signed in ({cookie_count} cookies imported)")
                            } else {
                                format!("Finished ({cookie_count} cookies imported)")
                            },
                            false,
                        ),
                        CompanionAuthState::Cancelled => ("Sign-in cancelled".to_string(), false),
                        CompanionAuthState::Blocked => {
                            let _ = tx_status.send(BridgeAsyncMsg::YoutubeAuthBlocked);
                            continue;
                        }
                        CompanionAuthState::Error(msg) => (msg, false),
                    };
                    let _ = tx_status.send(BridgeAsyncMsg::YoutubeAuthStatus { text, finishing });
                }
            });

            let res = run_option_a_sign_in_with_install(
                &user_data,
                &controller,
                switch_account,
                Some(install),
            )
            .await
            .map(|st| st.logged_in)
            .map_err(|e| e.to_string());
            watcher.abort();
            let _ = tx.send(BridgeAsyncMsg::YoutubeAuthFinished(res));
        });
    }


    /// Electron's embedded `BrowserWindow` fallback (`youtube-auth.js:1097-1196`), backed
    /// by the WebView2 Evergreen runtime when no Chrome/Edge installation exists.
    fn start_embedded_youtube_sign_in(&mut self, switch_account: bool) {
        if self.auth_controller.is_some() {
            return;
        }
        if !self.webview2_available() {
            self.push_toast(
                ToastKind::Error,
                "Google Chrome or Microsoft Edge is required to sign in to YouTube.",
            );
            return;
        }

        self.push_toast_with_ttl(
            ToastKind::Info,
            if switch_account {
                "Sign-in window opened \u{2014} sign in to switch account and close when done"
            } else {
                "Sign-in window opened \u{2014} complete sign-in and close it when done; cookies save automatically"
            },
            6.0,
        );

        let controller = Arc::new(CompanionAuthController::new());
        let handle = controller.handle();
        self.auth_controller = Some(Arc::clone(&controller));
        self.ui.youtube_auth_in_flight = true;
        let user_data = self.user_data_dir.clone();
        let tx = self.async_tx.clone();

        self.rt.spawn(async move {
            let mut sub = handle.subscribe();
            let tx_status = tx.clone();
            let watcher = tokio::spawn(async move {
                while sub.changed().await.is_ok() {
                    if matches!(*sub.borrow(), CompanionAuthState::Blocked) {
                        let _ = tx_status.send(BridgeAsyncMsg::YoutubeAuthBlocked);
                    }
                }
            });

            let res =
                run_embedded_youtube_sign_in(&user_data, Arc::clone(&controller), switch_account)
                    .await
                    .map(|st| st.logged_in)
                    .map_err(|e| e.to_string());
            watcher.abort();
            let _ = tx.send(BridgeAsyncMsg::YoutubeAuthFinished(res));
        });
    }


    pub fn sign_out_youtube(&mut self) {
        if let Some(controller) = &self.auth_controller {
            controller.handle().request_cancel();
        }
        match sign_out_youtube_in_dir(&self.user_data_dir) {
            Ok(_) => self.push_toast(
                ToastKind::Info,
                "Signed out of YouTube \u{2014} cookies cleared",
            ),
            Err(_) => self.push_toast(ToastKind::Error, "Could not sign out of YouTube"),
        }
        self.refresh_youtube_cookie_state();
        self.youtube_cache.clear();
        self.refresh_mpv_ytdl_options();
    }


    /// Option B fallback (`youtube-auth.js:1326-1443`): extract YouTube/Google cookies from
    /// installed Chromium CDP or Firefox/yt-dlp supported browsers into `cookies.txt`.
    pub fn import_youtube_browser_cookies(&mut self) {
        if self.ui.youtube_import_in_flight {
            return;
        }
        self.ui.youtube_import_in_flight = true;
        self.push_toast(ToastKind::Info, "Importing YouTube cookies from browser...");
        let user_data = self.user_data_dir.clone();
        let ytdlp_bin = self.resolve_ytdlp_bin();
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            let res = import_cookies_from_browser(&user_data, ytdlp_bin.as_deref()).await;
            let _ = tx.send(BridgeAsyncMsg::YoutubeBrowserImportFinished(res));
        });
    }


    /// Imports a user-selected Netscape `cookies.txt` file into `userData/cookies.txt` (`main.js:818-850`).
    pub fn import_youtube_cookies_file(&mut self) {
        let Some(src) =
            pick_native_paths(FileDialogKind::CookiesTxt, self.owner_hwnd, self.ui.theme)
                .into_iter()
                .next()
        else {
            return;
        };
        if let Err(err) = self.import_youtube_cookies_from_path(&src) {
            self.push_toast(ToastKind::Error, err);
        }
    }


    /// Bounded (<= 4 MiB) & atomic cookie file importer (`AUD-23`).
    pub fn import_youtube_cookies_from_path(
        &mut self,
        src: &std::path::Path,
    ) -> Result<(), String> {
        use std::io::Read;
        const MAX_COOKIE_IMPORT_BYTES: u64 = 4 * 1024 * 1024;
        let meta = std::fs::metadata(src)
            .map_err(|_| "Failed to read selected cookies file".to_string())?;
        if meta.len() > MAX_COOKIE_IMPORT_BYTES {
            return Err("Selected cookies file exceeds 4 MiB limit".to_string());
        }
        let file = std::fs::File::open(src)
            .map_err(|_| "Failed to read selected cookies file".to_string())?;
        let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
        file.take(MAX_COOKIE_IMPORT_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|_| "Failed to read selected cookies file".to_string())?;
        if buf.len() as u64 > MAX_COOKIE_IMPORT_BYTES {
            return Err("Selected cookies file exceeds 4 MiB limit".to_string());
        }
        let content = String::from_utf8(buf)
            .map_err(|_| "Not a valid Netscape cookies.txt file".to_string())?;
        let header: String = content.chars().take(512).collect();
        let header_lower = header.to_ascii_lowercase();
        let looks_like_cookies = header_lower.contains("# netscape http cookie file")
            || header_lower.contains("# http cookie file")
            || has_youtube_cookie_lines(&content);
        if !looks_like_cookies {
            return Err("Not a valid Netscape cookies.txt file".to_string());
        }
        atomic_write_cookie_file(&self.user_data_dir, "import", content.as_bytes())
            .map_err(|err| format!("Failed to save cookies.txt: {err}"))?;
        self.refresh_youtube_cookie_state();
        self.youtube_cache.clear();
        self.refresh_mpv_ytdl_options();
        self.push_toast(ToastKind::Info, "Imported YouTube cookies.txt");
        Ok(())
    }

    // ─── Seekbar Hover Thumbnails & Screenshot Image Decoding ────────────────

}

#[allow(dead_code)]
pub(super) fn build_ytdl_format(
    selected: &str,
    stream_url: Option<&str>,
    video_dimensions: Option<(u32, u32)>,
) -> String {
    build_ytdl_format_with_hdr(selected, stream_url, video_dimensions, false)
}

pub(super) fn build_ytdl_format_with_hdr(
    selected: &str,
    stream_url: Option<&str>,
    video_dimensions: Option<(u32, u32)>,
    hdr_output: bool,
) -> String {
    let trimmed = selected.trim();
    if trimmed.eq_ignore_ascii_case("audio") || trimmed.eq_ignore_ascii_case("audio only") {
        return "bestaudio/best".to_string();
    }
    let token = trimmed.split_whitespace().next().unwrap_or(trimmed);
    let height_opt = if token.eq_ignore_ascii_case("4k") {
        Some(2160)
    } else if token.eq_ignore_ascii_case("8k") {
        Some(4320)
    } else {
        token.parse::<u32>().ok().or_else(|| {
            token
                .strip_suffix(['p', 'P'])
                .and_then(|digits| digits.parse::<u32>().ok())
        })
    };
    let dr_filter = if hdr_output {
        "[dynamic_range][dynamic_range!=SDR]"
    } else {
        "[dynamic_range?=SDR]"
    };
    if let Some(h) = height_opt {
        let is_shorts = stream_url.is_some_and(|u| u.contains("/shorts/") || u.contains("/shorts"))
            || video_dimensions.is_some_and(|(w, vh)| w > 0 && vh > w);
        let dim = if is_shorts { "width" } else { "height" };
        format!(
            "bestvideo[{dim}<=?{h}]{dr_filter}+bestaudio/bestvideo[{dim}<=?{h}]+bestaudio/best[{dim}<=?{h}]/best"
        )
    } else {
        format!("bestvideo{dr_filter}+bestaudio/bestvideo+bestaudio/best")
    }
}
