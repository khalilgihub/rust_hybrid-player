use super::*;

#[derive(Debug, Clone)]
pub struct BurstFrameInfo {
    pub frame_path: PathBuf,
    pub file_name: String,
    pub burst_folder: String,
    pub seq_num: u32,
}

#[derive(Debug, Clone)]
pub struct BurstFileEntry {
    pub file_path: PathBuf,
    pub file_name: String,
}

#[derive(Debug, Clone)]
pub struct BurstFinalizeResult {
    pub in_subfolder: bool,
    pub count: usize,
    pub folder_name: String,
    pub files: Vec<BurstFileEntry>,
}

#[derive(Debug, Clone)]
pub(super) struct BurstSession {
    base_dir: PathBuf,
    burst_folder: String,
    burst_dir_path: PathBuf,
    format: ScreenshotFormat,
}

impl MpvClient {
    // ── Screenshots & Burst Capture ─────────────────────────

    pub fn set_screenshot_dir(&self, dir: Option<&Path>) -> Result<()> {
        let target = match dir {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => self.default_screenshot_dir.clone(),
        };
        fs::create_dir_all(&target)?;
        *lock_unpoisoned(&self.screenshot_dir) = target.clone();
        let _ = self.set_property_string("screenshot-directory", &target.to_string_lossy());
        Ok(())
    }

    pub fn screenshot_dir(&self) -> PathBuf {
        lock_unpoisoned(&self.screenshot_dir).clone()
    }

    pub fn set_screenshot_format(&self, fmt: ScreenshotFormat) -> Result<()> {
        *lock_unpoisoned(&self.screenshot_format) = fmt;
        self.set_property_string("screenshot-format", fmt.as_str())?;
        if fmt == ScreenshotFormat::Webp {
            let _ = self.set_property_string("screenshot-webp-quality", "80");
            let _ = self.set_property_string("screenshot-webp-compression", "0");
            let _ = self.set_property_string("screenshot-webp-lossless", "no");
        }
        Ok(())
    }

    pub fn set_auto_organize_screenshots(&self, enabled: bool) {
        self.auto_organize_screenshots
            .store(enabled, Ordering::Relaxed);
    }

    pub fn effective_screenshot_dir(&self) -> PathBuf {
        let base = lock_unpoisoned(&self.screenshot_dir).clone();
        if !self.auto_organize_screenshots.load(Ordering::Relaxed) {
            return base;
        }
        let current_path = self
            .get_property_string("path")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .or_else(|| lock_unpoisoned(&self.current_file).clone())
            .unwrap_or_default();
        let media_title = self
            .get_property_string("media-title")
            .ok()
            .flatten()
            .unwrap_or_default();
        let subfolder =
            hybrid_core::media_scanner::resolve_screenshot_subfolder(&current_path, &media_title);
        if !subfolder.as_os_str().is_empty() {
            return base.join(subfolder);
        }
        base
    }

    /// Captures a subtitle-inclusive paused frame to a caller-owned temporary path.
    /// Unlike `screenshot`, this never applies media folder organization or gallery naming.
    pub async fn capture_paused_frame(&self, path: &Path) -> Result<PathBuf> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let path_str = path.to_string_lossy().into_owned();
        self.command_async(&[
            "screenshot-to-file",
            &path_str,
            ScreenshotMode::Subtitles.as_str(),
        ])
        .await?;
        Ok(path.to_path_buf())
    }

    pub async fn screenshot(
        &self,
        mode: ScreenshotMode,
        format_override: Option<ScreenshotFormat>,
    ) -> Result<PathBuf> {
        let dir = self.effective_screenshot_dir();
        fs::create_dir_all(&dir)?;
        let fmt = format_override.unwrap_or(*lock_unpoisoned(&self.screenshot_format));
        let name = generate_screenshot_filename(fmt);
        let path = dir.join(name);
        let path_str = path.to_string_lossy().into_owned();
        self.command_async(&["screenshot-to-file", &path_str, mode.as_str()])
            .await?;
        Ok(path)
    }

    /// Captures a single frame in a burst session (`mpv-process.js:1045-1074`).
    pub async fn screenshot_burst_frame(
        &self,
        session_id: &str,
        seq_num: u32,
        mode: ScreenshotMode,
    ) -> Result<BurstFrameInfo> {
        // Check existing session without holding `burst_sessions` across blocking FFI/IPC or disk I/O.
        // Bind outside `if let` so the temporary `MutexGuard` is dropped before entering `else`.
        let existing = lock_unpoisoned(&self.burst_sessions)
            .get(session_id)
            .cloned();
        let session = if let Some(existing) = existing {
            existing
        } else {
            let base_dir = self.effective_screenshot_dir();
            let fmt = *lock_unpoisoned(&self.screenshot_format);
            let burst_folder = format!("burst_{session_id}");
            let burst_dir_path = base_dir.join(&burst_folder);
            fs::create_dir_all(&burst_dir_path)?;
            let created = BurstSession {
                base_dir,
                burst_folder,
                burst_dir_path,
                format: fmt,
            };
            let mut map = lock_unpoisoned(&self.burst_sessions);
            map.entry(session_id.to_owned()).or_insert(created).clone()
        };

        let file_name = format!("frame-{seq_num:05}.{}", session.format.as_str());
        let expected_path = session.burst_dir_path.join(&file_name);
        let path_str = expected_path.to_string_lossy().into_owned();
        self.command_async(&["screenshot-to-file", &path_str, mode.as_str()])
            .await?;

        Ok(BurstFrameInfo {
            frame_path: expected_path,
            file_name,
            burst_folder: session.burst_folder,
            seq_num,
        })
    }

    /// Finalizes a burst session (`mpv-process.js:1083-1177`):
    /// - Polls up to 2500ms (400ms if `total_count == 0`) for non-zero sizes and Windows write-lock release.
    /// - If fewer than 20 frames: flattens to `hybrid-burst-<session_id>_<file>` in parent dir & removes subfolder.
    /// - If >= 20 frames: keeps organized inside `burst_<session_id>`.
    pub fn finalize_burst_session(
        &self,
        session_id: &str,
        total_count: usize,
    ) -> BurstFinalizeResult {
        let session = lock_unpoisoned(&self.burst_sessions).remove(session_id);
        let base_dir = session
            .as_ref()
            .map(|s| s.base_dir.clone())
            .unwrap_or_else(|| self.effective_screenshot_dir());
        let burst_folder = session
            .as_ref()
            .map(|s| s.burst_folder.clone())
            .unwrap_or_else(|| format!("burst_{session_id}"));
        let burst_dir_path = session
            .as_ref()
            .map(|s| s.burst_dir_path.clone())
            .unwrap_or_else(|| base_dir.join(&burst_folder));

        if !burst_dir_path.exists() {
            return BurstFinalizeResult {
                in_subfolder: false,
                count: 0,
                folder_name: String::new(),
                files: Vec::new(),
            };
        }

        let wait_timeout = Duration::from_millis(if total_count > 0 { 2500 } else { 400 });
        let start = Instant::now();

        while start.elapsed() < wait_timeout {
            let mut entries = match list_dir_files(&burst_dir_path) {
                Ok(e) => e,
                Err(_) => break,
            };
            entries.sort();
            if !entries.is_empty() && entries.len() >= total_count {
                let all_ready = entries.iter().all(|path| {
                    let size_ok = fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false);
                    if !size_ok {
                        return false;
                    }
                    // Verify Windows write-lock release (`r+` exclusive check)
                    OpenOptions::new().read(true).write(true).open(path).is_ok()
                });
                if all_ready {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }

        let mut files = list_dir_files(&burst_dir_path).unwrap_or_default();
        files.sort();
        let count = files.len();

        if count < 20 {
            let mut moved_files = Vec::with_capacity(count);
            for src_path in files {
                let Some(orig_name) = src_path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let dest_name = format!("hybrid-burst-{session_id}_{orig_name}");
                let dest_path = base_dir.join(&dest_name);
                let mut moved = false;
                for _attempt in 0..5 {
                    if fs::rename(&src_path, &dest_path).is_ok() {
                        moved = true;
                        break;
                    }
                    if fs::copy(&src_path, &dest_path).is_ok() && fs::remove_file(&src_path).is_ok()
                    {
                        moved = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
                if moved {
                    moved_files.push(BurstFileEntry {
                        file_path: dest_path,
                        file_name: dest_name,
                    });
                }
            }
            let _ = fs::remove_dir(&burst_dir_path);
            return BurstFinalizeResult {
                in_subfolder: false,
                count: moved_files.len(),
                folder_name: String::new(),
                files: moved_files,
            };
        }

        let subfolder_files = files
            .into_iter()
            .filter_map(|p| {
                let name = p.file_name()?.to_str()?.to_owned();
                Some(BurstFileEntry {
                    file_path: p,
                    file_name: name,
                })
            })
            .collect();

        BurstFinalizeResult {
            in_subfolder: true,
            count,
            folder_name: burst_folder,
            files: subfolder_files,
        }
    }
}

fn list_dir_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_file() {
            out.push(p);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScreenshotTimestamp {
    pub(super) year: u16,
    pub(super) month: u16,
    pub(super) day: u16,
    pub(super) hour: u16,
    pub(super) minute: u16,
    pub(super) second: u16,
    pub(super) millis: u16,
}

pub(super) fn format_screenshot_filename(
    ts: ScreenshotTimestamp,
    nonce: u32,
    fmt: ScreenshotFormat,
) -> String {
    format!(
        "hybrid-player-{:04}-{:02}-{:02}-{:02}-{:02}-{:02}-{:03}-{:06x}.{}",
        ts.year,
        ts.month,
        ts.day,
        ts.hour,
        ts.minute,
        ts.second,
        ts.millis,
        nonce & 0x00ff_ffff,
        fmt.as_str()
    )
}

fn generate_screenshot_filename(fmt: ScreenshotFormat) -> String {
    let mut local = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut local);
    }
    let nonce: u32 = rand::rng().random();
    format_screenshot_filename(
        ScreenshotTimestamp {
            year: local.wYear,
            month: local.wMonth,
            day: local.wDay,
            hour: local.wHour,
            minute: local.wMinute,
            second: local.wSecond,
            millis: local.wMilliseconds,
        },
        nonce,
        fmt,
    )
}
