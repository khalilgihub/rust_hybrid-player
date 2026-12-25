use once_cell_like::LazyRegex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use url::Url;

pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";
// The YouTube player client must match the auth state and anti-bot requirements:
//  - Default/Preferred: matches Electron `YTDLP_EXTRACTOR_ARGS = ''`, allowing desktop
//    web client to return full 4K/2160p and 8K manifests without artificial quality caps.
//  - Fallbacks: `web_embedded,tv_simply` (authenticated) and `web_embedded,android_vr` (anonymous)
//    when bot-check / HTTP 403 blocks standard desktop extractor (verified on yt-dlp 2026.10.26).
pub const YTDLP_EXTRACTOR_ARGS_DEFAULT: &str = "";
pub const YTDLP_EXTRACTOR_ARGS_ANONYMOUS: &str = "youtube:player_client=android";
pub const YTDLP_EXTRACTOR_ARGS_AUTHENTICATED: &str = "youtube:player_client=web_safari,tv_samsung";
pub const YTDLP_EXTRACTOR_ARGS_AUTHENTICATED_FALLBACK: &str =
    "youtube:player_client=web_embedded,tv_simply";
pub const YTDLP_EXTRACTOR_ARGS_ANONYMOUS_FALLBACK: &str =
    "youtube:player_client=web_embedded,android_vr";
pub const POT_EXTRACTOR_ARGS: &str = "youtubepot-bgutilhttp:base_url=http://127.0.0.1:4416";

/// Pick the extractor client that matches whether cookies will be used.
/// Defaults to empty string matching Electron parity to allow desktop 4K/8K manifests.
pub fn preferred_extractor_args(_has_cookies: bool) -> &'static str {
    YTDLP_EXTRACTOR_ARGS_DEFAULT
}

/// Fallback extractor client when the preferred client encounters a bot-check or 403 error.
pub fn fallback_extractor_args(has_cookies: bool) -> &'static str {
    if has_cookies {
        YTDLP_EXTRACTOR_ARGS_AUTHENTICATED_FALLBACK
    } else {
        YTDLP_EXTRACTOR_ARGS_ANONYMOUS_FALLBACK
    }
}
pub const YT_DLP_TIMEOUT_MS: u64 = 20_000;
pub const YT_DLP_PLAYLIST_TIMEOUT_MS: u64 = 45_000;
pub const YT_DLP_PLAYLIST_MAX_ENTRIES: usize = 300;
pub const YT_DLP_INFO_CACHE_TTL_MS: u64 = 30 * 60 * 1000;
/// Failures are cached only briefly: enough to stop hammering YouTube after a
/// transient rate-limit / sign-in failure, but short enough to recover quickly.
pub const YT_DLP_ERROR_CACHE_TTL_MS: u64 = 30 * 1000;
const MAX_URL_LENGTH: usize = 4096;
const MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;

pub const YOUTUBE_HOSTS: [&str; 7] = [
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "www.youtube-nocookie.com",
];

mod once_cell_like {
    use regex::Regex;
    use std::sync::OnceLock;

    pub struct LazyRegex(OnceLock<Regex>, &'static str);

    impl LazyRegex {
        pub const fn new(pattern: &'static str) -> Self {
            Self(OnceLock::new(), pattern)
        }

        pub fn get(&self) -> &Regex {
            self.0
                .get_or_init(|| Regex::new(self.1).expect("valid static regex"))
        }
    }
}

#[derive(Debug, Error)]
pub enum YtDlpError {
    #[error("Invalid or non-YouTube URL")]
    InvalidUrl,
    #[error("Missing playlist ID in URL")]
    MissingPlaylistId,
    #[error("yt-dlp binary not found")]
    BinaryNotFound,
    #[error("Failed to execute yt-dlp: {0}")]
    SpawnFailed(String),
    #[error("yt-dlp timed out after {0}ms")]
    Timeout(u64),
    #[error("yt-dlp returned invalid JSON: {0}")]
    InvalidJson(String),
    #[error("yt-dlp failed: {0}")]
    CommandFailed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YoutubeVideoInfo {
    pub video_id: Option<String>,
    pub heights: Vec<u32>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
    pub is_live: bool,
    pub live_status: Option<String>,
    pub thumbnail: Option<String>,
    pub webpage_url: String,
    pub error: Option<String>,
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YoutubePlaylistEntry {
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub duration: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YoutubePlaylistInfo {
    pub playlist_id: String,
    pub title: Option<String>,
    pub entries: Vec<YoutubePlaylistEntry>,
    pub has_more: bool,
    pub total_estimated: usize,
}

pub fn is_valid_youtube_id(id: &str) -> bool {
    static RE_ID: LazyRegex = LazyRegex::new(r"^[a-zA-Z0-9_-]{11}$");
    RE_ID.get().is_match(id)
}

pub fn normalize_youtube_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LENGTH {
        return None;
    }
    let unwrapped = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("ytdl://"))
    {
        let rest = trimmed[7..].trim();
        if rest.is_empty() {
            return None;
        }
        if is_valid_youtube_id(rest) {
            return Some(format!("https://www.youtube.com/watch?v={rest}"));
        }
        if rest
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || rest
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        {
            rest.to_string()
        } else {
            format!("https://{rest}")
        }
    } else {
        trimmed.to_string()
    };
    let parsed = Url::parse(&unwrapped).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !YOUTUBE_HOSTS.contains(&host.as_str()) {
        return None;
    }
    Some(parsed.into())
}

pub fn extract_youtube_id(raw: &str) -> Option<String> {
    // Electron always normalizes first — a bare 11-char ID is NOT accepted.
    let normalized = normalize_youtube_url(raw)?;
    let parsed = Url::parse(&normalized).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let id = if host == "youtu.be" {
        parsed.path_segments()?.find(|s| !s.is_empty())?.to_string()
    } else if let Some(v) = parsed
        .query_pairs()
        .find(|(k, _)| k == "v")
        .map(|(_, v)| v.into_owned())
    {
        v
    } else {
        // Electron uses `findIndex`, so the marker may appear anywhere in the path.
        let segments: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        let idx = segments
            .iter()
            .position(|s| matches!(*s, "shorts" | "embed" | "live" | "v"))?;
        segments.get(idx + 1)?.to_string()
    };
    if is_valid_youtube_id(&id) {
        Some(id)
    } else {
        None
    }
}

pub fn extract_youtube_playlist_id(raw: &str) -> Option<String> {
    // Electron returns the raw `list=` value without validation.
    let normalized = normalize_youtube_url(raw)?;
    let parsed = Url::parse(&normalized).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "list")
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
}

pub fn extractor_arg_pair() -> Vec<String> {
    extractor_arg_pair_for(false)
}

pub fn extractor_arg_pair_for(has_cookies: bool) -> Vec<String> {
    let args = preferred_extractor_args(has_cookies);
    if args.is_empty() {
        Vec::new()
    } else {
        vec!["--extractor-args".to_string(), args.to_string()]
    }
}

pub fn playlist_items_range_for_url(target_url: &str) -> String {
    if let Ok(parsed) = Url::parse(target_url) {
        for (k, v) in parsed.query_pairs() {
            if k == "index" {
                if let Ok(idx) = v.parse::<usize>() {
                    if idx > 0 {
                        let half_window = YT_DLP_PLAYLIST_MAX_ENTRIES / 2;
                        let start = idx.saturating_sub(half_window).max(1);
                        let end = start.saturating_add(YT_DLP_PLAYLIST_MAX_ENTRIES - 1);
                        return format!("{start}-{end}");
                    }
                }
            }
        }
    }
    format!("1-{YT_DLP_PLAYLIST_MAX_ENTRIES}")
}

pub fn combine_extractor_args(base_args: &str, pot_active: bool) -> String {
    let trimmed = base_args.trim();
    if pot_active {
        if trimmed.is_empty() {
            POT_EXTRACTOR_ARGS.to_string()
        } else {
            format!("{trimmed};{POT_EXTRACTOR_ARGS}")
        }
    } else {
        trimmed.to_string()
    }
}

pub fn build_ytdlp_video_info_args(target_url: &str, cookies_path: Option<&Path>) -> Vec<String> {
    build_ytdlp_video_info_args_with_pot(target_url, cookies_path, false)
}

pub fn build_ytdlp_video_info_args_with_pot(
    target_url: &str,
    cookies_path: Option<&Path>,
    pot_active: bool,
) -> Vec<String> {
    build_ytdlp_video_info_args_with_options(target_url, cookies_path, pot_active, false)
}

pub fn build_ytdlp_video_info_args_with_options(
    target_url: &str,
    cookies_path: Option<&Path>,
    pot_active: bool,
    use_fallback_extractor: bool,
) -> Vec<String> {
    let valid_cookies = cookies_path.filter(|p| p.is_file());
    let mut args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--no-playlist".to_string(),
        "--skip-download".to_string(),
        "--no-write-comments".to_string(),
        "--user-agent".to_string(),
        DEFAULT_USER_AGENT.to_string(),
    ];
    let base_args = if use_fallback_extractor {
        fallback_extractor_args(valid_cookies.is_some())
    } else {
        preferred_extractor_args(valid_cookies.is_some())
    };
    let combined_extractor = combine_extractor_args(base_args, pot_active);
    if !combined_extractor.is_empty() {
        args.push("--extractor-args".to_string());
        args.push(combined_extractor);
    }
    if let Some(cookies) = valid_cookies {
        args.push("--cookies".to_string());
        args.push(cookies.to_string_lossy().into_owned());
    }
    args.push("--".to_string());
    args.push(target_url.to_string());
    args
}

pub fn build_ytdlp_playlist_args(
    playlist_id: &str,
    items_range: &str,
    cookies_path: Option<&Path>,
) -> Vec<String> {
    build_ytdlp_playlist_args_with_pot(playlist_id, items_range, cookies_path, false)
}

pub fn build_ytdlp_playlist_args_with_pot(
    playlist_id: &str,
    items_range: &str,
    cookies_path: Option<&Path>,
    pot_active: bool,
) -> Vec<String> {
    build_ytdlp_playlist_args_with_options(
        playlist_id,
        items_range,
        cookies_path,
        pot_active,
        false,
    )
}

pub fn build_ytdlp_playlist_args_with_options(
    playlist_id: &str,
    items_range: &str,
    cookies_path: Option<&Path>,
    pot_active: bool,
    use_fallback_extractor: bool,
) -> Vec<String> {
    let valid_cookies = cookies_path.filter(|p| p.is_file());
    let mut args = vec![
        "-J".to_string(),
        "--no-warnings".to_string(),
        "--flat-playlist".to_string(),
        "--yes-playlist".to_string(),
        "--playlist-items".to_string(),
        items_range.to_string(),
        "--user-agent".to_string(),
        DEFAULT_USER_AGENT.to_string(),
    ];
    let base_args = if use_fallback_extractor {
        fallback_extractor_args(valid_cookies.is_some())
    } else {
        preferred_extractor_args(valid_cookies.is_some())
    };
    let combined_extractor = combine_extractor_args(base_args, pot_active);
    if !combined_extractor.is_empty() {
        args.push("--extractor-args".to_string());
        args.push(combined_extractor);
    }
    if let Some(cookies) = valid_cookies {
        args.push("--cookies".to_string());
        args.push(cookies.to_string_lossy().into_owned());
    }
    let encoded_list: String =
        url::form_urlencoded::byte_serialize(playlist_id.as_bytes()).collect();
    args.push("--".to_string());
    args.push(format!(
        "https://www.youtube.com/playlist?list={encoded_list}"
    ));
    args
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct YtDlpFormatPayload {
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub format_note: Option<String>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
}

pub fn map_format_to_standard_height(format: &YtDlpFormatPayload) -> Option<u32> {
    static RE_NOTE_HEIGHT: LazyRegex = LazyRegex::new(r"^(\d{3,4})p");
    if format.vcodec.as_deref() == Some("none") {
        return None;
    }
    let note = format
        .format_note
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    if let Some(caps) = RE_NOTE_HEIGHT.get().captures(&note) {
        if let Ok(parsed) = caps[1].parse::<u32>() {
            if parsed > 0 {
                return Some(parsed);
            }
        }
    }
    if note.contains("4k") || note.contains("2160p") {
        return Some(2160);
    }
    if note.contains("8k") || note.contains("4320p") {
        return Some(4320);
    }

    let h = format
        .height
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    let w = format
        .width
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    if h <= 0.0 && w <= 0.0 {
        return None;
    }

    if h > 0.0 && w > 0.0 {
        let long_side = h.max(w);
        let short_side = h.min(w);

        if short_side >= 3200.0 || (long_side >= 7000.0 && short_side >= 2800.0) {
            Some(4320)
        } else if short_side >= 1800.0 || (long_side >= 3600.0 && short_side >= 1500.0) {
            Some(2160)
        } else if short_side >= 1200.0 {
            Some(1440)
        } else if short_side >= 900.0 || (long_side >= 1800.0 && short_side >= 800.0) {
            Some(1080)
        } else if short_side >= 576.0 || long_side >= 1200.0 {
            Some(720)
        } else if short_side >= 400.0 || long_side >= 760.0 {
            Some(480)
        } else if short_side >= 300.0 || long_side >= 560.0 {
            Some(360)
        } else if short_side >= 180.0 || long_side >= 360.0 {
            Some(240)
        } else {
            Some(144)
        }
    } else if h > 0.0 {
        if h >= 3200.0 {
            Some(4320)
        } else if h >= 1800.0 {
            Some(2160)
        } else if h >= 1200.0 {
            Some(1440)
        } else if h >= 900.0 {
            Some(1080)
        } else if h >= 576.0 {
            Some(720)
        } else if h >= 400.0 {
            Some(480)
        } else if h >= 300.0 {
            Some(360)
        } else if h >= 180.0 {
            Some(240)
        } else {
            Some(144)
        }
    } else if w >= 7000.0 {
        Some(4320)
    } else if w >= 3600.0 {
        Some(2160)
    } else if w >= 2500.0 {
        Some(1440)
    } else if w >= 1800.0 {
        Some(1080)
    } else if w >= 1200.0 {
        Some(720)
    } else if w >= 760.0 {
        Some(480)
    } else if w >= 560.0 {
        Some(360)
    } else if w >= 360.0 {
        Some(240)
    } else {
        Some(144)
    }
}

#[derive(Debug)]
struct CachedInfoEntry {
    info: YoutubeVideoInfo,
    fetched_at: Instant,
}

#[derive(Debug)]
pub struct YoutubeInfoCache {
    ttl: Duration,
    error_ttl: Duration,
    entries: Mutex<HashMap<String, CachedInfoEntry>>,
}

impl Default for YoutubeInfoCache {
    fn default() -> Self {
        Self::new(Duration::from_millis(YT_DLP_INFO_CACHE_TTL_MS))
    }
}

impl YoutubeInfoCache {
    pub fn new(ttl: Duration) -> Self {
        Self::with_error_ttl(ttl, Duration::from_millis(YT_DLP_ERROR_CACHE_TTL_MS))
    }

    pub fn with_error_ttl(ttl: Duration, error_ttl: Duration) -> Self {
        Self {
            ttl,
            error_ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, video_id: &str) -> Option<YoutubeVideoInfo> {
        self.get_at(video_id, Instant::now())
    }

    pub fn get_at(&self, video_id: &str, now: Instant) -> Option<YoutubeVideoInfo> {
        if video_id.is_empty() {
            return None;
        }
        let mut guard = self.entries.lock().ok()?;
        let entry = guard.get(video_id)?;
        let ttl = if entry.info.error.is_some() {
            self.error_ttl
        } else {
            self.ttl
        };
        if now.duration_since(entry.fetched_at) > ttl {
            guard.remove(video_id);
            return None;
        }
        Some(entry.info.clone())
    }

    pub fn insert(&self, video_id: impl Into<String>, info: YoutubeVideoInfo) {
        self.insert_at(video_id, info, Instant::now());
    }

    const MAX_ENTRIES: usize = 256;

    pub fn insert_at(&self, video_id: impl Into<String>, info: YoutubeVideoInfo, now: Instant) {
        let key = video_id.into();
        if key.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.entries.lock() {
            // Prune expired entries first, then enforce bounded capacity by evicting oldest.
            guard.retain(|_, entry| {
                let ttl = if entry.info.error.is_some() {
                    self.error_ttl
                } else {
                    self.ttl
                };
                now.duration_since(entry.fetched_at) <= ttl
            });
            while guard.len() >= Self::MAX_ENTRIES && !guard.contains_key(&key) {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.fetched_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                } else {
                    break;
                }
            }
            guard.insert(
                key,
                CachedInfoEntry {
                    info,
                    fetched_at: now,
                },
            );
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

pub fn parse_ytdlp_video_payload(
    payload: &serde_json::Value,
    target_url: &str,
    video_id: Option<&str>,
) -> YoutubeVideoInfo {
    let Some(formats) = payload.get("formats").and_then(|v| v.as_array()) else {
        return YoutubeVideoInfo {
            video_id: video_id.map(str::to_string),
            heights: Vec::new(),
            title: None,
            uploader: None,
            duration: None,
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: target_url.to_string(),
            error: Some("Video unavailable or sign-in required".to_string()),
            code: Some("YT_EXTRACT_FAILED".to_string()),
        };
    };

    let mut heights = BTreeSet::new();
    for raw_fmt in formats {
        if let Ok(fmt) = serde_json::from_value::<YtDlpFormatPayload>(raw_fmt.clone()) {
            if let Some(h) = map_format_to_standard_height(&fmt) {
                heights.insert(h);
            }
        }
    }
    let sorted_heights: Vec<u32> = heights.into_iter().rev().collect();

    let resolved_id = video_id.map(str::to_string).or_else(|| {
        payload
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    });

    let uploader = payload
        .get("uploader")
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("channel").and_then(|v| v.as_str()))
        .map(str::to_string);

    YoutubeVideoInfo {
        video_id: resolved_id,
        heights: sorted_heights,
        title: payload
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        uploader,
        duration: payload
            .get("duration")
            .and_then(|v| v.as_f64())
            .filter(|d| d.is_finite() && *d > 0.0),
        is_live: payload.get("is_live").and_then(|v| v.as_bool()) == Some(true),
        live_status: payload
            .get("live_status")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        thumbnail: payload
            .get("thumbnail")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        webpage_url: target_url.to_string(),
        error: None,
        code: None,
    }
}

pub fn parse_ytdlp_playlist_payload(
    payload: &serde_json::Value,
    playlist_id: &str,
) -> Option<YoutubePlaylistInfo> {
    let raw_entries = payload.get("entries")?.as_array()?;
    let total_estimated = payload
        .get("playlist_count")
        .and_then(|v| v.as_u64())
        .or_else(|| payload.get("n_entries").and_then(|v| v.as_u64()))
        .map(|n| n as usize)
        .unwrap_or(raw_entries.len());
    let has_more = total_estimated > YT_DLP_PLAYLIST_MAX_ENTRIES
        || raw_entries.len() >= YT_DLP_PLAYLIST_MAX_ENTRIES;

    let mut entries = Vec::new();
    for raw in raw_entries {
        let id = raw
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                raw.get("url")
                    .or_else(|| raw.get("webpage_url"))
                    .and_then(|v| v.as_str())
                    .and_then(extract_youtube_id)
            });
        let Some(id) = id else {
            continue;
        };
        entries.push(YoutubePlaylistEntry {
            url: format!("https://www.youtube.com/watch?v={id}"),
            id,
            title: raw
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            duration: raw
                .get("duration")
                .and_then(|v| v.as_f64())
                .filter(|d| d.is_finite() && *d > 0.0),
        });
        if entries.len() >= YT_DLP_PLAYLIST_MAX_ENTRIES {
            break;
        }
    }

    Some(YoutubePlaylistInfo {
        playlist_id: playlist_id.to_string(),
        title: payload
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        entries,
        has_more,
        total_estimated,
    })
}

pub async fn run_ytdlp_json(
    bin: &Path,
    args: &[String],
    timeout_ms: u64,
) -> Result<serde_json::Value, YtDlpError> {
    if !bin.is_file() {
        return Err(YtDlpError::BinaryNotFound);
    }

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| YtDlpError::SpawnFailed(e.to_string()))?;

    // Assign yt-dlp.exe to a Windows Job Object (KILL_ON_JOB_CLOSE) so PyInstaller inner
    // children & helper processes are guaranteed to terminate on timeout, cancellation, or exit.
    let job = crate::ffmpeg_clip::ProcessTreeJob::new();
    #[cfg(windows)]
    if let (Some(ref j), Some(raw_handle)) = (&job, child.raw_handle()) {
        unsafe {
            let _ = j.assign_process(raw_handle as windows_sys::Win32::Foundation::HANDLE);
        }
    }

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let rem = MAX_STDOUT_BYTES.saturating_sub(buf.len());
                        if rem > 0 {
                            buf.extend_from_slice(&chunk[..n.min(rem)]);
                        }
                    }
                }
            }
        }
        buf
    });

    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let mut chunk = [0u8; 4096];
            loop {
                match pipe.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let rem = 16_384_usize.saturating_sub(buf.len());
                        if rem > 0 {
                            buf.extend_from_slice(&chunk[..n.min(rem)]);
                        }
                    }
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let wait_res = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await;
    match wait_res {
        Err(_) => {
            if let Some(ref j) = job {
                j.terminate_tree();
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            Err(YtDlpError::Timeout(timeout_ms))
        }
        Ok(Err(e)) => {
            if let Some(ref j) = job {
                j.terminate_tree();
            }
            stdout_task.abort();
            stderr_task.abort();
            Err(YtDlpError::CommandFailed(e.to_string()))
        }
        Ok(Ok(status)) => {
            let stdout_bytes = stdout_task.await.unwrap_or_default();
            let stderr_msg = stderr_task.await.unwrap_or_default();
            if !status.success() {
                return Err(YtDlpError::CommandFailed(if stderr_msg.trim().is_empty() {
                    format!("exited with code {:?}", status.code())
                } else {
                    stderr_msg.trim().to_string()
                }));
            }
            serde_json::from_slice(&stdout_bytes)
                .map_err(|e| YtDlpError::InvalidJson(e.to_string()))
        }
    }
}

pub async fn get_youtube_video_info(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
    cache: Option<&YoutubeInfoCache>,
) -> Result<YoutubeVideoInfo, YtDlpError> {
    get_youtube_video_info_with_pot(ytdlp_bin, cookies_path, url, cache, false).await
}

pub async fn get_youtube_video_info_with_pot(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
    cache: Option<&YoutubeInfoCache>,
    pot_active: bool,
) -> Result<YoutubeVideoInfo, YtDlpError> {
    get_youtube_video_info_with_options(ytdlp_bin, cookies_path, url, cache, pot_active, false)
        .await
}

pub async fn get_youtube_video_info_with_options(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
    cache: Option<&YoutubeInfoCache>,
    pot_active: bool,
    use_fallback_extractor: bool,
) -> Result<YoutubeVideoInfo, YtDlpError> {
    let target = normalize_youtube_url(url).ok_or(YtDlpError::InvalidUrl)?;
    let video_id = extract_youtube_id(&target);

    if let (Some(c), Some(vid)) = (cache, video_id.as_deref()) {
        if let Some(hit) = c.get(vid) {
            if !(use_fallback_extractor && hit.error.is_some()) {
                return Ok(hit);
            }
        }
    }

    let args = build_ytdlp_video_info_args_with_options(
        &target,
        cookies_path,
        pot_active,
        use_fallback_extractor,
    );
    let payload = run_ytdlp_json(ytdlp_bin, &args, YT_DLP_TIMEOUT_MS).await?;
    let info = parse_ytdlp_video_payload(&payload, &target, video_id.as_deref());
    if let (Some(c), Some(vid)) = (cache, info.video_id.as_deref()) {
        c.insert(vid, info.clone());
    }
    Ok(info)
}

pub async fn get_youtube_playlist(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
) -> Result<YoutubePlaylistInfo, YtDlpError> {
    get_youtube_playlist_with_pot(ytdlp_bin, cookies_path, url, false).await
}

pub async fn get_youtube_playlist_with_pot(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
    pot_active: bool,
) -> Result<YoutubePlaylistInfo, YtDlpError> {
    get_youtube_playlist_with_options(ytdlp_bin, cookies_path, url, pot_active, false).await
}

pub async fn get_youtube_playlist_with_options(
    ytdlp_bin: &Path,
    cookies_path: Option<&Path>,
    url: &str,
    pot_active: bool,
    use_fallback_extractor: bool,
) -> Result<YoutubePlaylistInfo, YtDlpError> {
    let target = normalize_youtube_url(url).ok_or(YtDlpError::InvalidUrl)?;
    let playlist_id = extract_youtube_playlist_id(&target).ok_or(YtDlpError::MissingPlaylistId)?;
    let range = playlist_items_range_for_url(&target);
    let args = build_ytdlp_playlist_args_with_options(
        &playlist_id,
        &range,
        cookies_path,
        pot_active,
        use_fallback_extractor,
    );
    let payload = run_ytdlp_json(ytdlp_bin, &args, YT_DLP_PLAYLIST_TIMEOUT_MS).await?;
    parse_ytdlp_playlist_payload(&payload, &playlist_id)
        .ok_or_else(|| YtDlpError::InvalidJson("no entries in playlist payload".to_string()))
}

pub fn normalize_cookies_path_candidate(p: Option<PathBuf>) -> Option<PathBuf> {
    p.filter(|path| path.is_file())
}
