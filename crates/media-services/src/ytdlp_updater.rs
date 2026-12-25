use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::process::Command;

pub const RELEASE_CHECK_CACHE_MS: u64 = 15 * 60 * 1000;
pub const YTDLP_VERSION_TIMEOUT_MS: u64 = 10_000;
pub const YTDLP_SELF_UPDATE_TIMEOUT_MS: u64 = 90_000;
pub const YTDLP_RELEASES_LATEST_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest";
pub const YTDLP_API_LATEST_URL: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
/// Upper bound for a downloaded yt-dlp executable (~20 MB typical) so a hostile or
/// misconfigured mirror cannot exhaust memory/disk.
pub const YTDLP_MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("yt-dlp executable not found")]
    BinaryNotFound,
    #[error("Could not resolve latest release tag")]
    TagResolutionFailed,
    #[error("HTTP request failed: {0}")]
    Http(String),
    #[error("Downloaded binary is too small or corrupt")]
    BinaryTooSmall,
    #[error("Checksum verification failed (expected: {expected}, got: {actual})")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("Checksum verification unavailable: could not fetch or parse SHA2-256SUMS for {0}")]
    ChecksumUnavailable(String),
    #[error("Failed to install updated binary: {0}")]
    InstallFailed(String),
    #[error("Update is already in progress")]
    AlreadyUpdating,
    #[error("Update failed: {0}")]
    SelfUpdateFailed(String),
}

static UPDATE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct UpdateInFlightGuard;

impl UpdateInFlightGuard {
    fn try_acquire() -> Option<Self> {
        UPDATE_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for UpdateInFlightGuard {
    fn drop(&mut self) {
        UPDATE_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub has_update: bool,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfUpdateResult {
    pub success: bool,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub message: Option<String>,
    pub error: Option<String>,
}

/// Parses a CalVer string like `2025.03.31` or `v2025.03.31-1` into numeric components.
pub fn parse_calver(ver_str: &str) -> Option<Vec<u32>> {
    let trimmed = ver_str.trim();
    let cleaned = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if cleaned.is_empty() {
        return None;
    }
    let parts: Vec<u32> = cleaned
        .split(['.', '-'])
        .map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().unwrap_or(0)
        })
        .collect();
    if parts.is_empty() || parts.iter().all(|&n| n == 0) {
        return None;
    }
    Some(parts)
}

pub fn is_newer_calver(candidate: &str, current: &str) -> bool {
    let Some(c_parts) = parse_calver(candidate) else {
        return false;
    };
    let Some(cur_parts) = parse_calver(current) else {
        return false;
    };
    let len = c_parts.len().max(cur_parts.len());
    for i in 0..len {
        let a = c_parts.get(i).copied().unwrap_or(0);
        let b = cur_parts.get(i).copied().unwrap_or(0);
        if a > b {
            return true;
        }
        if a < b {
            return false;
        }
    }
    false
}

pub fn parse_sha256_sums(sums_text: &str, binary_filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 {
            let fname = parts[1].trim_start_matches('*');
            if fname == binary_filename {
                return Some(parts[0].to_ascii_lowercase());
            }
        }
    }
    None
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn extract_tag_from_redirect_location(location: &str) -> Option<String> {
    let idx = location.find("tag/")?;
    let after = &location[idx + 4..];
    let raw_tag = after.split(['/', '?', '#']).next()?.trim();
    if raw_tag.is_empty() {
        return None;
    }
    Some(raw_tag.strip_prefix('v').unwrap_or(raw_tag).to_string())
}

#[derive(Debug)]
struct CachedCheck {
    result: UpdateCheckResult,
    checked_at: Instant,
}

#[derive(Debug)]
pub struct ReleaseCheckCache {
    ttl: Duration,
    cached: Mutex<Option<CachedCheck>>,
}

impl Default for ReleaseCheckCache {
    fn default() -> Self {
        Self::new(Duration::from_millis(RELEASE_CHECK_CACHE_MS))
    }
}

impl ReleaseCheckCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            cached: Mutex::new(None),
        }
    }

    pub fn get(&self, now: Instant) -> Option<UpdateCheckResult> {
        let guard = self.cached.lock().ok()?;
        let entry = guard.as_ref()?;
        if now.duration_since(entry.checked_at) < self.ttl {
            Some(entry.result.clone())
        } else {
            None
        }
    }

    pub fn set(&self, result: UpdateCheckResult, now: Instant) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = Some(CachedCheck {
                result,
                checked_at: now,
            });
        }
    }

    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = None;
        }
    }
}

pub async fn get_ytdlp_version(bin: &Path) -> Option<String> {
    if !bin.is_file() {
        return None;
    }
    let mut cmd = Command::new(bin);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.kill_on_drop(true);

    let output = crate::ffmpeg_clip::run_command_with_job_timeout(
        &mut cmd,
        Duration::from_millis(YTDLP_VERSION_TIMEOUT_MS),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let ver = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if ver.is_empty() {
        None
    } else {
        Some(ver)
    }
}

pub fn build_http_client_no_redirect() -> Result<reqwest::Client, UpdaterError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .user_agent("HybridPlayer")
        .build()
        .map_err(|e| UpdaterError::Http(e.to_string()))
}

pub fn build_http_client_default() -> Result<reqwest::Client, UpdaterError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("HybridPlayer")
        .build()
        .map_err(|e| UpdaterError::Http(e.to_string()))
}

pub async fn get_latest_ytdlp_release_tag() -> Option<String> {
    get_latest_ytdlp_release_tag_with_urls(YTDLP_RELEASES_LATEST_URL, YTDLP_API_LATEST_URL).await
}

pub async fn get_latest_ytdlp_release_tag_with_urls(
    releases_latest_url: &str,
    api_latest_url: &str,
) -> Option<String> {
    if let Ok(no_redir) = build_http_client_no_redirect() {
        if let Ok(res) = no_redir.get(releases_latest_url).send().await {
            if let Some(loc) = res.headers().get(reqwest::header::LOCATION) {
                if let Ok(loc_str) = loc.to_str() {
                    if let Some(tag) = extract_tag_from_redirect_location(loc_str) {
                        return Some(tag);
                    }
                }
            }
        }
    }

    if let Ok(client) = build_http_client_default() {
        if let Ok(res) = client
            .get(api_latest_url)
            .timeout(Duration::from_secs(10))
            .send()
            .await
        {
            if res.status().is_success() {
                if let Ok(json) = res.json::<serde_json::Value>().await {
                    if let Some(tag) = json.get("tag_name").and_then(|v| v.as_str()) {
                        let clean = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
                        if !clean.is_empty() {
                            return Some(clean.to_string());
                        }
                    }
                }
            }
        }
    }

    None
}

pub async fn check_for_ytdlp_update(
    bin: Option<&Path>,
    cache: Option<&ReleaseCheckCache>,
    force: bool,
) -> UpdateCheckResult {
    let now = Instant::now();
    if !force {
        if let Some(c) = cache {
            if let Some(hit) = c.get(now) {
                return hit;
            }
        }
    }

    let current_version = match bin {
        Some(p) => get_ytdlp_version(p).await,
        None => None,
    };
    let (latest_version, error) = if bin.is_none() {
        (None, Some("yt-dlp executable not found".to_string()))
    } else if current_version.is_none() {
        (
            None,
            Some("Failed to read installed yt-dlp version".to_string()),
        )
    } else {
        let latest = get_latest_ytdlp_release_tag().await;
        let err = if latest.is_none() {
            Some("Failed to fetch latest yt-dlp release version".to_string())
        } else {
            None
        };
        (latest, err)
    };
    let has_update = match (latest_version.as_deref(), current_version.as_deref()) {
        (Some(latest), Some(cur)) => is_newer_calver(latest, cur),
        _ => false,
    };

    let result = UpdateCheckResult {
        has_update,
        current_version,
        latest_version,
        error,
    };
    if result.error.is_none() {
        if let Some(c) = cache {
            c.set(result.clone(), Instant::now());
        }
    }
    result
}

/// Moves `temp_path` into `final_path` with up to 5 attempts and `150 * (attempt + 1)` ms backoff
/// to handle transient Windows `EPERM`/`EBUSY` file locks. If rename fails, the fallback stages a
/// sibling copy and renames that over the destination so the live binary is never overwritten in
/// place (an interruption mid-copy would otherwise leave a truncated executable).
pub async fn install_binary_with_retry(
    temp_path: &Path,
    final_path: &Path,
) -> Result<(), UpdaterError> {
    let mut last_err: Option<std::io::Error> = None;
    let file_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("yt-dlp");

    for attempt in 0..5_usize {
        let attempt_res = match fs::rename(temp_path, final_path) {
            Ok(()) => Ok(()),
            Err(rename_err) => {
                let staging_path = final_path.with_file_name(format!(
                    ".{file_name}.staging-{}-{attempt}",
                    std::process::id()
                ));
                match fs::copy(temp_path, &staging_path) {
                    Ok(_) => match fs::rename(&staging_path, final_path) {
                        Ok(()) => {
                            let _ = fs::remove_file(temp_path);
                            Ok(())
                        }
                        Err(err) => {
                            let _ = fs::remove_file(&staging_path);
                            Err(err)
                        }
                    },
                    Err(_) => {
                        let _ = fs::remove_file(&staging_path);
                        Err(rename_err)
                    }
                }
            }
        };

        match attempt_res {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                tokio::time::sleep(Duration::from_millis(150 * ((attempt as u64) + 1))).await;
            }
        }
    }

    let _ = fs::remove_file(temp_path);
    Err(UpdaterError::InstallFailed(
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".to_string()),
    ))
}

pub async fn download_ytdlp_update(
    user_data_bin_dir: &Path,
    target_tag: Option<&str>,
    download_base_override: Option<&str>,
) -> Result<PathBuf, UpdaterError> {
    let _guard = UpdateInFlightGuard::try_acquire().ok_or(UpdaterError::AlreadyUpdating)?;
    download_ytdlp_update_inner(user_data_bin_dir, target_tag, download_base_override).await
}

pub fn is_valid_release_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && !tag.contains("..")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn is_directory_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".hybrid-write-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

async fn download_ytdlp_update_inner(
    user_data_bin_dir: &Path,
    target_tag: Option<&str>,
    download_base_override: Option<&str>,
) -> Result<PathBuf, UpdaterError> {
    let tag = match target_tag {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => get_latest_ytdlp_release_tag()
            .await
            .ok_or(UpdaterError::TagResolutionFailed)?,
    };
    if download_base_override.is_none() && !is_valid_release_tag(&tag) {
        return Err(UpdaterError::Http(format!(
            "Invalid yt-dlp release tag: {tag}"
        )));
    }

    let binary_filename = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    fs::create_dir_all(user_data_bin_dir)
        .map_err(|e| UpdaterError::InstallFailed(e.to_string()))?;

    let final_path = user_data_bin_dir.join(binary_filename);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let temp_path = user_data_bin_dir.join(format!("{binary_filename}.tmp-{now_ms}"));

    let base_url = download_base_override
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://github.com/yt-dlp/yt-dlp/releases/download/{tag}"));

    let client = build_http_client_default()?;

    // Fetch and require SHA2-256SUMS (fail closed if unavailable or missing entry)
    let sums_url = format!("{base_url}/SHA2-256SUMS");
    let mut expected_sha: Option<String> = None;
    if let Ok(res) = client
        .get(&sums_url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(sums_text) = res.text().await {
                expected_sha = parse_sha256_sums(&sums_text, binary_filename);
            }
        }
    }
    let expected = expected_sha
        .ok_or_else(|| UpdaterError::ChecksumUnavailable(binary_filename.to_string()))?;

    let bin_url = format!("{base_url}/{binary_filename}");
    let mut bin_res = client
        .get(&bin_url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| UpdaterError::Http(e.to_string()))?;

    if !bin_res.status().is_success() {
        return Err(UpdaterError::Http(format!(
            "Failed to download binary: HTTP {}",
            bin_res.status().as_u16()
        )));
    }

    if let Some(len) = bin_res.content_length() {
        if len > YTDLP_MAX_DOWNLOAD_BYTES as u64 {
            return Err(UpdaterError::Http(format!(
                "yt-dlp binary exceeds maximum download size ({len} > {YTDLP_MAX_DOWNLOAD_BYTES} bytes)"
            )));
        }
    }

    let mut temp_file =
        fs::File::create(&temp_path).map_err(|e| UpdaterError::InstallFailed(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut total_bytes: usize = 0;

    let stream_res: Result<(), UpdaterError> = async {
        while let Some(chunk) = bin_res
            .chunk()
            .await
            .map_err(|e| UpdaterError::Http(e.to_string()))?
        {
            total_bytes = total_bytes.saturating_add(chunk.len());
            if total_bytes > YTDLP_MAX_DOWNLOAD_BYTES {
                return Err(UpdaterError::Http(format!(
                    "yt-dlp binary exceeds maximum download size ({YTDLP_MAX_DOWNLOAD_BYTES} bytes)"
                )));
            }
            hasher.update(&chunk);
            temp_file
                .write_all(&chunk)
                .map_err(|e| UpdaterError::InstallFailed(e.to_string()))?;
        }
        temp_file
            .sync_all()
            .map_err(|e| UpdaterError::InstallFailed(e.to_string()))?;
        Ok(())
    }
    .await;
    drop(temp_file);

    if let Err(err) = stream_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if total_bytes <= 1024 {
        let _ = fs::remove_file(&temp_path);
        return Err(UpdaterError::BinaryTooSmall);
    }

    let digest = hasher.finalize();
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        let _ = fs::remove_file(&temp_path);
        return Err(UpdaterError::ChecksumMismatch { expected, actual });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o755));
    }

    install_binary_with_retry(&temp_path, &final_path).await?;
    Ok(final_path)
}

pub async fn run_ytdlp_self_update(
    current_binary: &Path,
    user_data_bin_dir: &Path,
    cache: Option<&ReleaseCheckCache>,
) -> SelfUpdateResult {
    let Some(_guard) = UpdateInFlightGuard::try_acquire() else {
        return SelfUpdateResult {
            success: false,
            old_version: None,
            new_version: None,
            message: None,
            error: Some(UpdaterError::AlreadyUpdating.to_string()),
        };
    };
    let has_current = current_binary.is_file();
    let old_version = if has_current {
        get_ytdlp_version(current_binary).await
    } else {
        None
    };
    let latest_version = get_latest_ytdlp_release_tag().await;

    match download_ytdlp_update_inner(user_data_bin_dir, latest_version.as_deref(), None).await {
        Ok(downloaded_path) => {
            if let Some(c) = cache {
                c.invalidate();
            }
            let new_version = get_ytdlp_version(&downloaded_path)
                .await
                .or_else(|| latest_version.clone())
                .or_else(|| old_version.clone());
            let ver_label = new_version.as_deref().unwrap_or("latest");
            SelfUpdateResult {
                success: true,
                old_version,
                new_version: new_version.clone(),
                message: Some(format!(
                    "Updated yt-dlp to {ver_label} via verified release download"
                )),
                error: None,
            }
        }
        Err(download_err) => {
            let parent_writable = current_binary.parent().is_some_and(is_directory_writable);
            if !has_current
                || !parent_writable
                || matches!(
                    download_err,
                    UpdaterError::ChecksumMismatch { .. } | UpdaterError::ChecksumUnavailable(_)
                )
            {
                return SelfUpdateResult {
                    success: false,
                    old_version,
                    new_version: None,
                    message: None,
                    error: Some(download_err.to_string()),
                };
            }
            let mut cmd = Command::new(current_binary);
            cmd.arg("-U")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            #[cfg(windows)]
            {
                use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            cmd.kill_on_drop(true);

            let res = crate::ffmpeg_clip::run_command_with_job_timeout(
                &mut cmd,
                Duration::from_millis(YTDLP_SELF_UPDATE_TIMEOUT_MS),
            )
            .await;

            match res {
                Ok(Ok(output)) if output.status.success() => {
                    if let Some(c) = cache {
                        c.invalidate();
                    }
                    let stdout_msg = String::from_utf8_lossy(&output.stdout).trim().to_string();
                    let new_version = get_ytdlp_version(current_binary)
                        .await
                        .or_else(|| old_version.clone());
                    SelfUpdateResult {
                        success: true,
                        old_version,
                        new_version,
                        message: Some(if stdout_msg.is_empty() {
                            "Update completed successfully".to_string()
                        } else {
                            stdout_msg
                        }),
                        error: None,
                    }
                }
                Ok(Ok(output)) => {
                    let stderr_msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
                    SelfUpdateResult {
                        success: false,
                        old_version,
                        new_version: None,
                        message: None,
                        error: Some(if stderr_msg.is_empty() {
                            download_err.to_string()
                        } else {
                            stderr_msg
                        }),
                    }
                }
                Ok(Err(err)) => SelfUpdateResult {
                    success: false,
                    old_version,
                    new_version: None,
                    message: None,
                    error: Some(err.to_string()),
                },
                Err(_) => SelfUpdateResult {
                    success: false,
                    old_version,
                    new_version: None,
                    message: None,
                    error: Some("yt-dlp self-update timed out".to_string()),
                },
            }
        }
    }
}
