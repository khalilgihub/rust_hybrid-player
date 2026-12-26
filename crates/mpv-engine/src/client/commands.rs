use super::*;

impl MpvClient {
    pub(super) fn send_subprocess_ipc(
        &self,
        sub: &SubprocessIpcInner,
        command: Value,
        request_id: u64,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "command": command,
            "request_id": request_id,
        });
        let mut line = serde_json::to_string(&payload).map_err(|e| MpvError::Api {
            code: -1,
            message: format!("serialize IPC command: {e}"),
        })?;
        line.push('\n');

        let mut writer_guard = lock_unpoisoned(&sub.pipe_writer);
        let writer = writer_guard.as_mut().ok_or_else(|| MpvError::Api {
            code: -1,
            message: "mpv subprocess IPC pipe closed".to_owned(),
        })?;
        writer.write_all(line.as_bytes())?;
        writer.flush()?;
        Ok(())
    }

    pub(super) fn subprocess_command_sync(&self, sub: &SubprocessIpcInner, command: Value) -> Result<Value> {
        let id = sub.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        lock_unpoisoned(&sub.pending_sync).insert(id, tx);
        let mut guard = PendingReplyGuard::new(&sub.pending_sync, id);
        self.send_subprocess_ipc(sub, command, id)?;
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(res) => {
                guard.disarm();
                res
            }
            Err(_) => Err(MpvError::Timeout(
                "mpv subprocess IPC command timed out".to_owned(),
            )),
        }
    }

    pub(super) async fn subprocess_command_async(
        &self,
        sub: &SubprocessIpcInner,
        command: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let id = sub.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock_unpoisoned(&sub.pending_async).insert(id, tx);
        let mut guard = PendingReplyGuard::new(&sub.pending_async, id);
        self.send_subprocess_ipc(sub, command, id)?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(result) => {
                guard.disarm();
                result.map_err(|_| MpvError::Api {
                    code: -1,
                    message: "mpv subprocess async reply channel closed".to_owned(),
                })?
            }
            Err(_) => Err(MpvError::Timeout(format!(
                "mpv subprocess async command did not reply within {}s",
                timeout.as_secs()
            ))),
        }
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start(
                    "command",
                    args.first().copied().unwrap_or(""),
                );
                let c_args: Vec<CString> = args
                    .iter()
                    .map(|a| to_cstring(a))
                    .collect::<Result<Vec<_>>>()?;
                let mut ptrs: Vec<*const std::os::raw::c_char> =
                    c_args.iter().map(|s| s.as_ptr()).collect();
                ptrs.push(std::ptr::null());
                let code = unsafe { (inner.api.command)(inner.handle, ptrs.as_ptr()) };
                inner.api.check(code)
            }
            MpvClientBackend::Subprocess(sub) => {
                let arr: Vec<Value> = args
                    .iter()
                    .map(|s| Value::String((*s).to_owned()))
                    .collect();
                let _ = self.subprocess_command_sync(sub, Value::Array(arr))?;
                Ok(())
            }
        }
    }

    /// Default timeout for an mpv async command reply. Keep short for ordinary
    /// property/command traffic so a dead mpv is detected quickly.
    const COMMAND_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// `loadfile` for a YouTube URL can take several seconds while mpv's
    /// ytdl_hook resolves a direct stream URL, so it needs a longer reply window.
    const LOADFILE_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

    pub async fn command_async(&self, args: &[&str]) -> Result<Value> {
        self.command_async_with_timeout(args, Self::COMMAND_REPLY_TIMEOUT)
            .await
    }

    pub async fn command_async_with_timeout(
        &self,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> Result<Value> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                // Build fallible C strings before registering the reply channel so
                // an interior-NUL argument cannot leak a pending sender.
                let c_args: Vec<CString> = args
                    .iter()
                    .map(|a| to_cstring(a))
                    .collect::<Result<Vec<_>>>()?;
                let id = inner.next_userdata.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = oneshot::channel();
                lock_unpoisoned(&inner.pending_replies).insert(id, tx);
                let mut guard = PendingReplyGuard::new(&inner.pending_replies, id);

                let code = {
                    let mut ptrs: Vec<*const std::os::raw::c_char> =
                        c_args.iter().map(|s| s.as_ptr()).collect();
                    ptrs.push(std::ptr::null());
                    unsafe { (inner.api.command_async)(inner.handle, id, ptrs.as_ptr()) }
                };

                if code < 0 {
                    return Err(MpvError::Api {
                        code,
                        message: inner.api.error_message(code),
                    });
                }

                match tokio::time::timeout(timeout, rx).await {
                    Ok(result) => {
                        guard.disarm();
                        result.map_err(|_| MpvError::Api {
                            code: -1,
                            message: "mpv async reply channel closed".to_owned(),
                        })?
                    }
                    Err(_) => Err(MpvError::Timeout(format!(
                        "mpv async command did not reply within {}s",
                        timeout.as_secs()
                    ))),
                }
            }
            MpvClientBackend::Subprocess(sub) => {
                let arr: Vec<Value> = args
                    .iter()
                    .map(|s| Value::String((*s).to_owned()))
                    .collect();
                self.subprocess_command_async(sub, Value::Array(arr), timeout)
                    .await
            }
        }
    }

    // ── Convenience Playback Controls ────────────────────────

    pub async fn load_file(&self, file_path: &str) -> Result<()> {
        self.load_file_at(file_path, None).await
    }

    pub async fn load_file_at(&self, file_path: &str, start_secs: Option<f64>) -> Result<()> {
        let _ = self
            .load_file_at_with_entry_id(file_path, start_secs)
            .await?;
        Ok(())
    }

    pub async fn load_file_at_with_entry_id(
        &self,
        file_path: &str,
        start_secs: Option<f64>,
    ) -> Result<Option<i64>> {
        // Serialize `options/start` + `loadfile` so concurrent opens / quality switches
        // cannot interleave `options/start` or execute out of order.
        let _load_guard = self.load_mutex.lock().await;
        let start_val = match start_secs {
            Some(s) if s.is_finite() && s > 0.0 => format!("{s:.3}"),
            _ => "0".to_string(),
        };
        let _ = self.set_property_string("options/start", &start_val);
        let reply = self
            .command_async_with_timeout(
                &["loadfile", file_path, "replace"],
                Self::LOADFILE_REPLY_TIMEOUT,
            )
            .await?;
        *lock_unpoisoned(&self.current_file) = Some(file_path.to_owned());
        let entry_id = reply
            .get("playlist_entry_id")
            .and_then(|v| v.as_i64())
            .filter(|&id| id > 0);
        Ok(entry_id)
    }

    pub fn load_file_sync(&self, file_path: &str) -> Result<()> {
        self.load_file_sync_at(file_path, None)
    }

    pub fn load_file_sync_at(&self, file_path: &str, start_secs: Option<f64>) -> Result<()> {
        // Serialize with the async load path through the same mutex without a fixed 1ms busy-loop.
        let _load_guard = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| self.load_mutex.blocking_lock())
            }
            Ok(_) => loop {
                if let Ok(guard) = self.load_mutex.try_lock() {
                    break guard;
                }
                thread::yield_now();
            },
            Err(_) => self.load_mutex.blocking_lock(),
        };
        let start_val = match start_secs {
            Some(s) if s.is_finite() && s > 0.0 => format!("{s:.3}"),
            _ => "0".to_string(),
        };
        let _ = self.set_property_string("options/start", &start_val);
        let result = self.command(&["loadfile", file_path, "replace"]);
        if result.is_ok() {
            *lock_unpoisoned(&self.current_file) = Some(file_path.to_owned());
        }
        result
    }

    pub fn play(&self) -> Result<()> {
        self.set_property_bool("pause", false)
    }

    pub fn pause(&self) -> Result<()> {
        self.set_property_bool("pause", true)
    }

    pub fn toggle_pause(&self) -> Result<bool> {
        self.command(&["cycle", "pause"])?;
        Ok(self
            .get_property_json("pause")
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }

    pub fn stop(&self) -> Result<()> {
        *lock_unpoisoned(&self.current_file) = None;
        self.command(&["stop"])
    }

    pub fn seek(&self, seconds: f64, flags: &str) -> Result<()> {
        let sec_str = format!("{seconds:.6}");
        self.command(&["seek", &sec_str, flags])
    }

    pub async fn seek_async(&self, seconds: f64, flags: &str) -> Result<()> {
        let sec_str = format!("{seconds:.6}");
        self.command_async(&["seek", &sec_str, flags]).await?;
        Ok(())
    }

    pub fn seek_relative(&self, seconds: f64) -> Result<()> {
        self.seek(seconds, "relative+exact")
    }

    pub async fn seek_relative_async(&self, seconds: f64) -> Result<()> {
        self.seek_async(seconds, "relative+exact").await
    }

    pub fn seek_percent(&self, pct: f64) -> Result<()> {
        self.seek(pct, "absolute-percent+exact")
    }

    pub fn set_volume(&self, vol: f64) -> Result<()> {
        self.set_property_f64("volume", vol.clamp(0.0, 200.0))
    }

    pub fn set_mute(&self, muted: bool) -> Result<()> {
        self.set_property_bool("mute", muted)
    }

    pub fn set_speed(&self, speed: f64) -> Result<()> {
        self.set_property_f64("speed", speed.clamp(0.1, 16.0))
    }

    pub fn cycle_subtitles(&self) -> Result<()> {
        self.command(&["cycle", "sub"])
    }

    pub fn set_sub(&self, track_id: &str) -> Result<()> {
        self.set_property_string("sid", track_id)
    }

    pub fn set_sub_delay(&self, sec: f64) -> Result<()> {
        self.set_property_f64("sub-delay", sec)
    }

    pub fn set_sub_visibility(&self, vis: bool) -> Result<()> {
        self.set_property_bool("sub-visibility", vis)
    }

    pub fn add_sub_file(&self, path: &str) -> Result<()> {
        self.command(&["sub-add", path, "select"])
    }

    pub fn cycle_audio(&self) -> Result<()> {
        self.command(&["cycle", "audio"])
    }

    pub fn set_audio(&self, track_id: &str) -> Result<()> {
        self.set_property_string("aid", track_id)
    }

    pub fn set_audio_delay(&self, sec: f64) -> Result<()> {
        self.set_property_f64("audio-delay", sec)
    }

    pub fn set_chapter(&self, idx: i64) -> Result<()> {
        self.set_property_i64("chapter", idx)
    }

    pub fn next_chapter(&self) -> Result<()> {
        self.command(&["add", "chapter", "1"])
    }

    pub fn prev_chapter(&self) -> Result<()> {
        self.command(&["add", "chapter", "-1"])
    }

    pub fn frame_step(&self) -> Result<()> {
        self.command(&["frame-step"])
    }

    pub fn frame_back_step(&self) -> Result<()> {
        self.command(&["frame-back-step"])
    }

    pub fn set_ab_loop_a(&self, time: f64) -> Result<()> {
        self.set_property_f64("ab-loop-a", time)
    }

    pub fn set_ab_loop_b(&self, time: f64) -> Result<()> {
        self.set_property_f64("ab-loop-b", time)
    }

    pub fn clear_ab_loop(&self) -> Result<()> {
        self.set_property_string("ab-loop-a", "no")?;
        self.set_property_string("ab-loop-b", "no")
    }

    pub fn refresh_ytdl_options(
        &self,
        extractor_args: &str,
        cookies_path: Option<&Path>,
    ) -> Result<()> {
        let raw = build_ytdl_raw_options(extractor_args, &self.user_agent, cookies_path);
        self.set_property_string("ytdl-raw-options", &raw)
    }

    pub fn set_ytdl_path(&self, ytdl_path: Option<&Path>) -> Result<()> {
        if let Some(p) = ytdl_path {
            let normalized = p.to_string_lossy().replace('\\', "/");
            let formatted = crate::config::format_ytdl_option_value(&normalized);
            self.set_property_string("script-opts", &format!("ytdl_hook-ytdl_path={formatted}"))
        } else {
            self.set_property_string("script-opts", "")
        }
    }
}
