//! CLI argument parsing, headless snapshot options, userData directory resolution,
//! Win32 single-instance mutex + named-pipe forwarding, and startup shell bootstrap.

use std::path::{Path, PathBuf};

use hybrid_core::media_scanner::is_media_extension;
use hybrid_shaders::{ThemeMode, WelcomeBackgroundKind};
use hybrid_ui::state::ModalId;
use hybrid_win32_shell::{
    cleanup_temp_files, setup_windows_shell_integration, HighResTimerGuard, SingleInstanceOutcome,
    SingleInstanceServer,
};

pub const SINGLE_INSTANCE_MUTEX_NAME: &str = hybrid_win32_shell::DEFAULT_SINGLE_INSTANCE_MUTEX;
pub const SINGLE_INSTANCE_PIPE_NAME: &str = hybrid_win32_shell::DEFAULT_SINGLE_INSTANCE_PIPE;

/// Overlay state override for `--headless-snapshot` (`overlay-*` golden captures).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnapshotOverlayKind {
    #[default]
    None,
    BurstPill,
    ClipBezel,
    Carousel,
}

/// Configuration for `--headless-snapshot` offscreen GPU rendering (`qa/` pixel-diff mode).
#[derive(Debug, Clone, PartialEq)]
pub struct HeadlessSnapshotOptions {
    pub output_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub dpr: f32,
    pub theme: ThemeMode,
    pub welcome_bg: WelcomeBackgroundKind,
    pub modal: Option<ModalId>,
    pub playlist_open: bool,
    pub bg_accordion_open: bool,
    pub overlay: SnapshotOverlayKind,
    pub burst_count: usize,
    pub carousel_index: usize,
    pub clip_time_secs: f64,
    pub playback_sample: bool,
    /// Force the loading / network-loading spinner on for visual QA.
    pub loading: bool,
    pub network_loading: bool,
    /// Force the YouTube-quality dropdown open for visual QA.
    pub quality_dropdown: bool,
    pub snapshot_media: Option<PathBuf>,
    pub time_secs: f32,
    pub preview_time_secs: Option<f32>,
    /// Mid-animation progress for the screenshot delete preview (`0.0..=1.0`).
    pub screenshot_anim_t: Option<f32>,
}

impl Default for HeadlessSnapshotOptions {
    fn default() -> Self {
        Self {
            output_path: PathBuf::from("snapshot.png"),
            width: 1280,
            height: 720,
            dpr: 1.0,
            theme: ThemeMode::Dark,
            welcome_bg: WelcomeBackgroundKind::Dither,
            modal: None,
            playlist_open: false,
            bg_accordion_open: false,
            overlay: SnapshotOverlayKind::None,
            burst_count: 12,
            carousel_index: 1,
            clip_time_secs: 4.2,
            playback_sample: false,
            loading: false,
            network_loading: false,
            quality_dropdown: false,
            snapshot_media: None,
            time_secs: 1.5,
            preview_time_secs: None,
            screenshot_anim_t: None,
        }
    }
}

/// Parsed command-line options for `hybrid-player.exe`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppCliArgs {
    pub media_inputs: Vec<String>,
    pub app_data_dir: Option<PathBuf>,
    pub headless_snapshot: Option<HeadlessSnapshotOptions>,
    pub focus_only: bool,
    pub show_help: bool,
    pub show_version: bool,
}

impl AppCliArgs {
    /// Human-readable CLI help text printed for `-h` / `--help`.
    pub fn usage_text() -> &'static str {
        concat!(
            "Hybrid Player ",
            env!("CARGO_PKG_VERSION"),
            "\n\n",
            "Usage:\n",
            "  hybrid-app [OPTIONS] [MEDIA_PATH_OR_URL ...]\n\n",
            "Options:\n",
            "  -h, --help                     Print this help text and exit\n",
            "  -V, --version                  Print version information and exit\n",
            "  --file <PATH_OR_URL>           Open a specific media file or supported stream URL\n",
            "  --app-data-dir <DIR>           Override userData directory\n",
            "  --focus                        Focus an existing instance without opening media inputs\n",
            "  --headless-snapshot <PNG>      Render an offscreen UI snapshot and exit\n",
            "    --width <PX>                 Snapshot width in logical pixels (320..=7680)\n",
            "    --height <PX>                Snapshot height in logical pixels (240..=4320)\n",
            "    --dpr <FLOAT>                Device pixel ratio (0.5..=4.0)\n",
            "    --theme <dark|oled|light>    UI theme for snapshot\n",
            "    --welcome-bg <KIND>          dither|particles|faulty|gridmotion|none\n",
            "    --modal <ID>                 none|eq|speed|sub|audio|settings|network|bg\n",
            "    --playlist-open              Open playlist sidebar in snapshot\n",
            "    --bg-accordion               Open welcome background accordion in snapshot\n",
            "    --overlay <KIND>             none|burst-pill|clip-bezel|carousel\n",
            "    --burst-count <N>            Burst frame count in burst-pill snapshot\n",
            "    --carousel-index <N>         Active index in carousel snapshot\n",
            "    --clip-time <SECS>           Elapsed clip seconds in clip-bezel snapshot\n",
            "    --playback-sample            Render playback controls instead of welcome screen\n",
            "    --loading                    Show loading spinner in snapshot\n",
            "    --network-loading            Show network loading spinner in snapshot\n",
            "    --quality-dropdown           Open YouTube quality dropdown in snapshot\n",
            "    --media <PATH>               Load media frame for playback snapshot\n",
            "    --time-secs <SECS>           Animation/playback timestamp in seconds\n",
            "    --preview-time-secs <SECS>   Preview shader timestamp in seconds\n",
            "    --screenshot-anim <0..1>     Screenshot delete animation progress\n\n",
            "Environment:\n",
            "  HYBRID_PERF_PROBE=<LOG_PATH>   Enable opt-in stall/frame-timing probe log and\n",
            "                                 isolate the single-instance mutex/pipe so a\n",
            "                                 diagnostic session can run beside an active player.\n",
        )
    }

    /// Version string printed for `-V` / `--version`.
    pub fn version_text() -> &'static str {
        concat!("Hybrid Player ", env!("CARGO_PKG_VERSION"))
    }

    /// Parses CLI arguments excluding `argv[0]`.
    pub fn parse_from_iter<I, S>(iter: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let raw: Vec<String> = iter.into_iter().map(Into::into).collect();
        let mut parsed = Self::default();
        let mut snapshot: Option<HeadlessSnapshotOptions> = None;
        let mut has_headless_snapshot_flag = false;

        let mut i = 0usize;
        while i < raw.len() {
            let arg = &raw[i];
            match arg.as_str() {
                "--headless-snapshot" => {
                    i += 1;
                    let out = raw
                        .get(i)
                        .ok_or_else(|| "--headless-snapshot requires an output path".to_string())?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.output_path = PathBuf::from(out);
                    snapshot = Some(opts);
                    has_headless_snapshot_flag = true;
                }
                "--width" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--width requires a pixel value".to_string())?;
                    let width: u32 = v
                        .parse()
                        .map_err(|_| format!("invalid --width value: {v}"))?;
                    if width == 0 {
                        return Err("--width must be greater than 0".to_string());
                    }
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.width = width.clamp(320, 7680);
                    snapshot = Some(opts);
                }
                "--height" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--height requires a pixel value".to_string())?;
                    let height: u32 = v
                        .parse()
                        .map_err(|_| format!("invalid --height value: {v}"))?;
                    if height == 0 {
                        return Err("--height must be greater than 0".to_string());
                    }
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.height = height.clamp(240, 4320);
                    snapshot = Some(opts);
                }
                "--dpr" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--dpr requires a float scale factor".to_string())?;
                    let dpr: f32 = v.parse().map_err(|_| format!("invalid --dpr value: {v}"))?;
                    if !dpr.is_finite() || dpr <= 0.0 {
                        return Err(format!("--dpr must be a positive finite number: {v}"));
                    }
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.dpr = dpr.clamp(0.5, 4.0);
                    snapshot = Some(opts);
                }
                "--theme" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--theme requires dark|oled|light".to_string())?;
                    let theme = parse_theme_arg(v)?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.theme = theme;
                    snapshot = Some(opts);
                }
                "--welcome-bg" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--welcome-bg requires an effect name".to_string())?;
                    let bg = parse_welcome_bg_arg(v)?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.welcome_bg = bg;
                    snapshot = Some(opts);
                }
                "--modal" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--modal requires a modal identifier".to_string())?;
                    let modal = parse_modal_arg(v)?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.modal = modal;
                    snapshot = Some(opts);
                }
                "--playlist-open" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.playlist_open = true;
                    snapshot = Some(opts);
                }
                "--bg-accordion" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.bg_accordion_open = true;
                    snapshot = Some(opts);
                }
                "--overlay" => {
                    i += 1;
                    let v = raw.get(i).ok_or_else(|| {
                        "--overlay requires none|burst-pill|clip-bezel|carousel".to_string()
                    })?;
                    let overlay = parse_overlay_arg(v)?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.overlay = overlay;
                    snapshot = Some(opts);
                }
                "--burst-count" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--burst-count requires a positive integer".to_string())?;
                    let count: usize = v
                        .parse()
                        .map_err(|_| format!("invalid --burst-count value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.burst_count = count;
                    snapshot = Some(opts);
                }
                "--carousel-index" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--carousel-index requires an integer".to_string())?;
                    let idx: usize = v
                        .parse()
                        .map_err(|_| format!("invalid --carousel-index value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.carousel_index = idx;
                    snapshot = Some(opts);
                }
                "--clip-time" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--clip-time requires a float value".to_string())?;
                    let secs: f64 = v
                        .parse()
                        .map_err(|_| format!("invalid --clip-time value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.clip_time_secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
                    snapshot = Some(opts);
                }
                "--playback-sample" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.playback_sample = true;
                    snapshot = Some(opts);
                }
                "--loading" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.loading = true;
                    snapshot = Some(opts);
                }
                "--network-loading" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.network_loading = true;
                    snapshot = Some(opts);
                }
                "--quality-dropdown" => {
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.quality_dropdown = true;
                    snapshot = Some(opts);
                }
                "--media" => {
                    i += 1;
                    let p = raw
                        .get(i)
                        .ok_or_else(|| "--media requires a file path".to_string())?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.playback_sample = true;
                    opts.snapshot_media = Some(PathBuf::from(p));
                    snapshot = Some(opts);
                }
                "--time-secs" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--time-secs requires a float value".to_string())?;
                    let t: f32 = v
                        .parse()
                        .map_err(|_| format!("invalid --time-secs value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.time_secs = if t.is_finite() { t.max(0.0) } else { 0.0 };
                    snapshot = Some(opts);
                }
                "--preview-time-secs" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--preview-time-secs requires a float value".to_string())?;
                    let t: f32 = v
                        .parse()
                        .map_err(|_| format!("invalid --preview-time-secs value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.preview_time_secs = Some(if t.is_finite() { t.max(0.0) } else { 0.0 });
                    snapshot = Some(opts);
                }
                "--screenshot-anim" => {
                    i += 1;
                    let v = raw
                        .get(i)
                        .ok_or_else(|| "--screenshot-anim requires a float value".to_string())?;
                    let t: f32 = v
                        .parse()
                        .map_err(|_| format!("invalid --screenshot-anim value: {v}"))?;
                    let mut opts = snapshot.take().unwrap_or_default();
                    opts.screenshot_anim_t = if t.is_finite() {
                        Some(t.clamp(0.0, 1.0))
                    } else {
                        None
                    };
                    snapshot = Some(opts);
                }
                "--app-data-dir" => {
                    i += 1;
                    let dir = raw
                        .get(i)
                        .ok_or_else(|| "--app-data-dir requires a directory path".to_string())?;
                    parsed.app_data_dir = Some(PathBuf::from(dir));
                }
                "-h" | "--help" => {
                    parsed.show_help = true;
                }
                "-V" | "--version" => {
                    parsed.show_version = true;
                }
                "--file" => {
                    i += 1;
                    let path = raw
                        .get(i)
                        .ok_or_else(|| "--file requires a path or URL".to_string())?;
                    if is_supported_cli_input(path) {
                        parsed.media_inputs.push(normalize_cli_input(path));
                    } else {
                        return Err(format!("unsupported or missing --file input: '{path}'"));
                    }
                }
                "--focus" => {
                    parsed.focus_only = true;
                }
                "--" => {
                    for positional in &raw[i + 1..] {
                        if is_supported_cli_input(positional) {
                            parsed.media_inputs.push(normalize_cli_input(positional));
                        } else {
                            return Err(format!(
                                "unsupported or missing media input: '{positional}'"
                            ));
                        }
                    }
                    break;
                }
                other if other.starts_with('-') => {
                    return Err(format!(
                        "unknown option '{other}' (run with --help for usage)"
                    ));
                }
                other if is_supported_cli_input(other) => {
                    parsed.media_inputs.push(normalize_cli_input(other));
                }
                other => {
                    return Err(format!("unsupported or missing media input: '{other}'"));
                }
            }
            i += 1;
        }

        if snapshot.is_some()
            && !has_headless_snapshot_flag
            && !parsed.show_help
            && !parsed.show_version
        {
            return Err(
                "headless snapshot options require --headless-snapshot <PNG> (run with --help for usage)"
                    .to_string(),
            );
        }

        parsed.headless_snapshot = if has_headless_snapshot_flag {
            snapshot
        } else {
            None
        };
        Ok(parsed)
    }

    pub fn parse_env() -> Result<Self, String> {
        Self::parse_from_iter(std::env::args().skip(1))
    }

    /// Arguments forwarded across the single-instance named pipe to an existing primary window.
    pub fn forward_payload(&self) -> Vec<String> {
        if self.focus_only || self.media_inputs.is_empty() {
            vec!["--focus".to_string()]
        } else {
            self.media_inputs.clone()
        }
    }
}

pub fn parse_theme_arg(raw: &str) -> Result<ThemeMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dark" => Ok(ThemeMode::Dark),
        "oled" => Ok(ThemeMode::Oled),
        "light" => Ok(ThemeMode::Light),
        other => Err(format!("unknown theme '{other}', expected dark|oled|light")),
    }
}

pub fn parse_welcome_bg_arg(raw: &str) -> Result<WelcomeBackgroundKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dither" => Ok(WelcomeBackgroundKind::Dither),
        "particles" => Ok(WelcomeBackgroundKind::Particles),
        "faulty" | "terminal" => Ok(WelcomeBackgroundKind::Faulty),
        "gridmotion" | "grid-motion" | "grid" => Ok(WelcomeBackgroundKind::Gridmotion),
        "none" | "off" => Ok(WelcomeBackgroundKind::None),
        other => Err(format!(
            "unknown welcome background '{other}', expected dither|particles|faulty|gridmotion|none"
        )),
    }
}

pub fn parse_modal_arg(raw: &str) -> Result<Option<ModalId>, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(None),
        "eq" | "equalizer" => Ok(Some(ModalId::Equalizer)),
        "speed" => Ok(Some(ModalId::Speed)),
        "sub" | "subs" | "subtitles" => Ok(Some(ModalId::Subtitles)),
        "audio" => Ok(Some(ModalId::Audio)),
        "settings" => Ok(Some(ModalId::Settings)),
        "network" | "stream" | "network-stream" => Ok(Some(ModalId::NetworkStream)),
        "bg" | "bg-settings" | "background" => Ok(Some(ModalId::BgSettings)),
        other => Err(format!("unknown modal '{other}'")),
    }
}

pub fn parse_overlay_arg(raw: &str) -> Result<SnapshotOverlayKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(SnapshotOverlayKind::None),
        "burst-pill" | "burst" => Ok(SnapshotOverlayKind::BurstPill),
        "clip-bezel" | "clip" => Ok(SnapshotOverlayKind::ClipBezel),
        "carousel" | "screenshot-carousel" => Ok(SnapshotOverlayKind::Carousel),
        other => Err(format!(
            "unknown overlay '{other}', expected none|burst-pill|clip-bezel|carousel"
        )),
    }
}

/// Decodes a `file://` URL into a local `PathBuf` (rejecting non-local/UNC hosts).
pub fn decode_file_url_to_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if !trimmed.to_ascii_lowercase().starts_with("file://") {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let path = parsed.to_file_path().ok()?;
    if hybrid_core::media_scanner::is_unc_or_network_path(&path.to_string_lossy()) {
        return None;
    }
    Some(path)
}

/// Validates a positional CLI input (HTTP/HTTPS/RTSP/RTMP/RTMPS/SRT URL, `file://`, existing local path, or media extension).
pub fn is_supported_cli_input(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
    {
        return true;
    }
    if lower.starts_with("file://") {
        return decode_file_url_to_path(trimmed)
            .is_some_and(|p| p.exists() || is_media_extension(&p));
    }
    if hybrid_core::media_scanner::is_unc_or_network_path(trimmed) {
        return false;
    }
    let p = Path::new(trimmed);
    p.exists() || is_media_extension(p)
}

fn normalize_cli_input(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
    {
        return trimmed.to_string();
    }
    if let Some(decoded) = decode_file_url_to_path(trimmed) {
        if let Ok(abs) = std::fs::canonicalize(&decoded) {
            return abs.to_string_lossy().into_owned();
        }
        return decoded.to_string_lossy().into_owned();
    }
    if hybrid_core::media_scanner::is_unc_or_network_path(trimmed) {
        return trimmed.to_string();
    }
    let p = Path::new(trimmed);
    if let Ok(abs) = std::fs::canonicalize(p) {
        // Keep the verbatim `\\?\` prefix when canonicalize produced one: on
        // Windows it is required to open paths longer than MAX_PATH. mpv accepts
        // the prefixed form (verified with the bundled mpv.exe).
        return abs.to_string_lossy().into_owned();
    }
    trimmed.to_string()
}

/// Resolves the Hybrid Player `userData` directory (`%APPDATA%\hybrid-player` on Windows).
pub fn resolve_user_data_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("hybrid-player");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("hybrid-player");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("hybrid-player-data")
}

/// Result of attempting single-instance lock acquisition.
pub enum SingleInstanceBootstrap {
    Primary(SingleInstanceServer),
    SecondaryForwarded,
}

/// Returns `true` when `HYBRID_PERF_PROBE` is set to a non-empty log path.
pub fn perf_probe_isolation_enabled() -> bool {
    hybrid_mpv_engine::config::is_perf_probe_enabled()
}

/// Resolves the single-instance mutex and named-pipe names.
///
/// When `HYBRID_PERF_PROBE` is set to a non-empty path, returns isolated diagnostic
/// names so a probed session can run alongside an existing Hybrid Player window.
pub fn resolve_single_instance_names(perf_probe_active: bool) -> (&'static str, &'static str) {
    if perf_probe_active {
        (
            "Local\\com.hybridplayer.app.perf-probe",
            "\\\\.\\pipe\\hybrid-player-perf-probe",
        )
    } else {
        (SINGLE_INSTANCE_MUTEX_NAME, SINGLE_INSTANCE_PIPE_NAME)
    }
}

/// Acquires the single-instance mutex or forwards args to the running primary window.
pub fn acquire_single_instance(args: &AppCliArgs) -> Result<SingleInstanceBootstrap, String> {
    let payload = args.forward_payload();
    let (mutex_name, pipe_name) = resolve_single_instance_names(perf_probe_isolation_enabled());
    match SingleInstanceServer::acquire(mutex_name, pipe_name, &payload) {
        Ok(SingleInstanceOutcome::Primary(server)) => Ok(SingleInstanceBootstrap::Primary(server)),
        Ok(SingleInstanceOutcome::SecondaryForwarded) => {
            Ok(SingleInstanceBootstrap::SecondaryForwarded)
        }
        Err(err) => Err(format!("single-instance initialization failed: {err}")),
    }
}

/// Holds OS startup guards released cleanly on application exit.
pub struct StartupRuntimeGuards {
    pub timer_guard: HighResTimerGuard,
}

/// Performs Win32 startup bootstrap: `timeBeginPeriod(1)`, AUMID + Start Menu shortcut,
/// and stale PID-scoped temp cleanup.
pub fn startup_shell_bootstrap(create_shortcut: bool) -> StartupRuntimeGuards {
    let timer_guard = HighResTimerGuard::acquire();
    let ico = locate_asset_icon("icon.ico");
    let png = locate_asset_icon("icon.png");
    let _ = setup_windows_shell_integration(ico.as_deref(), png.as_deref(), create_shortcut);
    cleanup_temp_files(&std::env::temp_dir(), std::process::id(), false);
    StartupRuntimeGuards { timer_guard }
}

/// Maximum size in bytes for diagnostic logs (`hybrid-app-lifecycle.log`, `hybrid-app-panic.log`,
/// `hybrid-debug.log`) before oldest entries are rotated/trimmed (matches Electron `MAX_DEBUG_LOG_BYTES`).
pub const MAX_DIAGNOSTIC_LOG_BYTES: u64 = 512 * 1024;

/// Returns the current wall-clock timestamp in milliseconds since Unix epoch.
fn now_unix_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Appends a timestamped line to a bounded log file, trimming the file to its newest half
/// whenever it exceeds `MAX_DIAGNOSTIC_LOG_BYTES`. Serialized with an in-process mutex and
/// atomic temp-file swap on rotation so concurrent writers cannot corrupt or lose lines.
pub fn append_bounded_log(path: &Path, entry: &str) {
    use std::io::Write as _;
    static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() >= MAX_DIAGNOSTIC_LOG_BYTES {
            if let Ok(bytes) = std::fs::read(path) {
                let keep_from = bytes.len() / 2;
                let cut = bytes[keep_from..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|p| keep_from + p + 1)
                    .unwrap_or(keep_from);
                let tmp = path.with_extension(format!("log.tmp.{}", std::process::id()));
                if std::fs::write(&tmp, &bytes[cut..]).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "[{}ms] {}", now_unix_millis(), entry.trim_end());
    }
}

/// Unified debug log file path (mirrors Electron `debug:get-log-file-path`).
pub fn debug_log_path() -> PathBuf {
    std::env::temp_dir().join("hybrid-app-debug.log")
}

/// Appends a bounded, timestamped debug log entry (mirrors Electron `debug:append-log`).
pub fn append_debug_log(category: &str, message: &str) {
    append_bounded_log(&debug_log_path(), &format!("[{category}] {message}"));
}

/// Returns up to `max_lines` trailing lines from the debug log (mirrors Electron `debug:tail-log`).
pub fn tail_debug_log(max_lines: usize) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(debug_log_path()) else {
        return Vec::new();
    };
    let lines: Vec<String> = content.lines().map(str::to_string).collect();
    let keep = max_lines.min(lines.len());
    lines[lines.len().saturating_sub(keep)..].to_vec()
}

/// Cleans up temp files created by this PID on graceful shutdown.
pub fn shutdown_temp_cleanup() {
    cleanup_temp_files(&std::env::temp_dir(), std::process::id(), true);
}

pub(crate) fn locate_asset_icon(file_name: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for candidate in [
                parent
                    .join("resources")
                    .join("assets")
                    .join("icons")
                    .join(file_name),
                parent.join("resources").join("assets").join(file_name),
                parent.join("assets").join("icons").join(file_name),
                parent.join("assets").join(file_name),
            ] {
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }
    [
        PathBuf::from("assets/icons").join(file_name),
        PathBuf::from("assets").join(file_name),
        PathBuf::from("hybrid-player/assets/icons").join(file_name),
        PathBuf::from("hybrid-player/assets").join(file_name),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

#[cfg(test)]
mod tests {
    use super::AppCliArgs;

    #[test]
    fn aud42_double_dash_allows_leading_hyphen_media_filenames() {
        let parsed = AppCliArgs::parse_from_iter(["--", "-weird.mp4"])
            .expect("-- separator must accept leading-hyphen media filename");
        assert_eq!(parsed.media_inputs, vec!["-weird.mp4".to_string()]);

        let rejected = AppCliArgs::parse_from_iter(["-weird.mp4"]);
        assert!(
            rejected.is_err(),
            "leading-hyphen argument without -- must still be rejected as an unknown flag"
        );
    }
}
