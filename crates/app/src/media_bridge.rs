//! Application state coordinator bridging `hybrid-core` (DB, playlist, equalizer,
//! tracks, folder scanner, binary resolver), `hybrid-media-services` (FFmpeg clip,
//! yt-dlp probe/update, Option A YouTube auth), `hybrid-mpv-engine` (`MpvClient`,
//! `SeekThumbnailer`), `hybrid-win32-shell` (SMTC, Recycle Bin, Companion Auth window),
//! and `hybrid-ui` (`UiState`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::perf_probe;

use hybrid_core::binary_resolver::{
    resolve_ffmpeg_binary, resolve_lib_mpv_with_options, resolve_mpv_binary, resolve_yt_dlp_binary,
    BinarySearchPaths, ResolveOptions,
};
use hybrid_core::db::{
    load_database, now_millis, save_database_atomic, Database, PlaylistItemEntry,
};
use hybrid_core::equalizer::{EqualizerPreset, EqualizerState};
use hybrid_core::media_scanner::{is_unc_or_network_path, scan_folder_for_media};
use hybrid_core::playlist::{
    NavigationAction, PlaylistItem, PlaylistState, RepeatMode as CoreRepeatMode,
};
use hybrid_core::shortcuts::{format_combo_compact, ShortcutManager};
use hybrid_core::tracks::{
    clamp_audio_sync_ms, format_language_name, next_audio_track, next_subtitle_track,
    select_subs_dubs_mode, subtitle_sec_to_ms, MediaTrack, SubsDubsMode, SubtitleStyle,
    DEFAULT_SUBTITLE_FONT_FAMILY, SUBTITLE_SYNC_MAX_SEC, SUBTITLE_SYNC_MIN_SEC,
};
use hybrid_media_services::ffmpeg_clip::{
    clip_media_segment_cancellable, ClipError, ClipRequest, ClipResult,
};
use hybrid_media_services::youtube_auth::{
    find_installed_chromium_browser, get_cookie_file_path, get_cookie_file_session_state,
    has_youtube_cookie_lines, import_cookies_from_browser, refresh_youtube_cookies_on_startup,
    resolve_yt_dlp_cookies_path, run_option_a_sign_in_with_install, sign_out_youtube_in_dir,
    BrowserImportResult, ChromiumInstall, CompanionAuthController, CompanionAuthState,
    CookieSessionState,
};
use hybrid_media_services::youtube_webview2::{
    is_webview2_runtime_available, run_embedded_youtube_sign_in,
};
use hybrid_media_services::ytdlp::{
    combine_extractor_args, extract_youtube_id, extract_youtube_playlist_id,
    fallback_extractor_args, get_youtube_playlist_with_options,
    get_youtube_video_info_with_options, normalize_youtube_url, preferred_extractor_args,
    YoutubeInfoCache, YoutubeVideoInfo,
};
use hybrid_media_services::ytdlp_updater::{
    check_for_ytdlp_update, get_ytdlp_version, run_ytdlp_self_update, ReleaseCheckCache,
    UpdateCheckResult,
};
use hybrid_mpv_engine::{
    build_ytdl_raw_options, extract_video_dimensions, MpvApi, MpvClient, MpvEvent,
    MpvStartupConfig, ScreenshotFormat, ScreenshotMode, SeekThumbnailer, DEFAULT_USER_AGENT,
};
use hybrid_shaders::{
    parse_hex_rgb, DitherWavesConfig, FaultyTerminalConfig, GridAspectRatio, GridMotionConfig,
    ParticlesConfig, QualityTier, ThemeMode, WelcomeBackgroundKind,
};
use hybrid_ui::motion::MotionProfile;
use hybrid_ui::primitives::HitTarget;
use hybrid_ui::state::{
    AbLoopState, BgControlInputType, CarouselMode, ColorPickerTarget, DropdownKind, ModalId,
    RecordingIndicatorMode, RepeatMode as UiRepeatMode, ToastAction, ToastItem, ToastKind,
    TrackOption, UiState, WindowMaximizeState, BG_CONTROLS_CATALOG, SPEED_PRESETS,
};
use hybrid_win32_shell::{
    trash_file, CompanionAuthAction, CompanionAuthHandle, CompanionAuthOptions, SmtcCommand,
    SmtcController, SmtcMetadata, SmtcPlaybackStatus, SmtcTimeline,
};
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

const YOUTUBE_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const RELEASE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_SESSION_SCREENSHOTS: usize = 100;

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

/// Staged deleted screenshot record for `Ctrl+Z` / carousel undo recovery.
#[derive(Debug, Clone)]
pub struct DeletedScreenshotRecord {
    pub original_path: PathBuf,
    pub staged_path: PathBuf,
    pub file_name: String,
}

/// Active session screenshot entry shown in the preview card & carousel.
#[derive(Debug, Clone)]
pub struct SessionScreenshot {
    pub file_path: PathBuf,
    pub file_name: String,
    pub timestamp_ms: u64,
}

/// Asynchronous task completions routed back into the UI/event loop thread.
#[derive(Debug)]
pub enum BridgeAsyncMsg {
    SingleScreenshotCaptured {
        session_id: u64,
        result: Result<PathBuf, String>,
        decoded: Option<(u32, u32, Vec<u8>)>,
    },
    BurstFrameCaptured {
        session_id: String,
        result: Result<PathBuf, String>,
    },
    ClipFinished {
        export_id: u64,
        result: Result<ClipResult, ClipError>,
    },
    YoutubeInfoReady {
        session_id: u64,
        video_id: String,
        used_fallback: bool,
        result: Result<Box<YoutubeVideoInfo>, String>,
    },
    YoutubePlaylistReady {
        request_id: u64,
        source_url: String,
        entries: Vec<hybrid_media_services::ytdlp::YoutubePlaylistEntry>,
    },
    YoutubePlaylistFailed {
        request_id: u64,
        source_url: String,
    },
    YtdlpUpdateChecked(Result<UpdateCheckResult, String>),
    YtdlpBackgroundUpdateChecked(UpdateCheckResult),
    YtdlpUpdateInstalled(Result<String, String>),
    YtdlpVersionResolved(Option<String>),
    YoutubeAuthStatus {
        text: String,
        finishing: bool,
    },
    YoutubeAuthFinished(Result<bool, String>),
    /// Embedded WebView2 window hit Google's blocked-browser page.
    YoutubeAuthBlocked,
    /// Startup self-heal regenerated `cookies.txt` from a persisted sign-in profile.
    YoutubeCookiesRefreshed(CookieSessionState),
    YoutubeBrowserImportFinished(BrowserImportResult),
    YoutubePotStatus {
        active: bool,
        guard: Option<hybrid_media_services::pot_provider::PotChildGuard>,
    },
    YoutubeQualitySwitchFailed {
        session_id: u64,
        error: String,
    },
    /// Result of an off-thread `pause` property resync.
    MpvPauseResynced(bool),
    /// Result of an off-thread full property resync after broadcast lag.
    MpvPropertiesResynced(Vec<(String, Value)>),
    ThumbnailReady {
        key: String,
        path: PathBuf,
    },
    SeekThumbnailDecoded {
        cache_key: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    SeekThumbnailFailed {
        cache_key: String,
    },
    ScreenshotImageDecoded {
        key: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    ScreenshotImageFailed {
        key: String,
    },
    PausedFrameCaptured {
        session_id: u64,
        result: Result<PathBuf, String>,
    },
    PausedFrameDecoded {
        session_id: u64,
        generation: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    BurstFinalized {
        session_id: u64,
        result: hybrid_mpv_engine::BurstFinalizeResult,
    },
    SmtcCommand(SmtcCommand),
    NetworkUrlClassified {
        url: String,
        classification: hybrid_core::network::NetworkUrlClassification,
    },
    Toast {
        kind: ToastKind,
        message: String,
    },
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct WakeAsyncSender {
    tx: mpsc::UnboundedSender<BridgeAsyncMsg>,
    wake: Arc<std::sync::Mutex<Option<WakeCallback>>>,
}

impl WakeAsyncSender {
    fn wake_now(&self) {
        if let Ok(guard) = self.wake.lock() {
            if let Some(cb) = guard.as_ref() {
                cb();
            }
        }
    }

    fn send(&self, msg: BridgeAsyncMsg) -> Result<(), mpsc::error::SendError<BridgeAsyncMsg>> {
        let res = self.tx.send(msg);
        if res.is_ok() {
            self.wake_now();
        }
        res
    }
}

/// Active text input focused by pointer click, keyboard Tab, or AccessKit `Focus` action.
pub use hybrid_ui::state::FocusedTextField;

struct InFlightClipExport {
    export_id: u64,
    cancel_tx: Option<tokio::sync::oneshot::Sender<()>>,
    done: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    handle: tokio::task::JoinHandle<()>,
}

struct ClipDoneGuard(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

impl Drop for ClipDoneGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}

/// Main-thread coordinator synchronizing `Database`, `MpvClient`, `UiState`,
/// media services, SMTC, and native Win32 companion auth.
pub struct MediaBridge {
    pub user_data_dir: PathBuf,
    pub db_path: PathBuf,
    pub db: Database,
    pub ui: UiState,
    pub playlist: PlaylistState,
    pub equalizer: EqualizerState,
    pub subtitle_style: SubtitleStyle,

    pub rt: Arc<Runtime>,
    pub mpv_api: Option<Arc<MpvApi>>,
    pub mpv: Option<Arc<MpvClient>>,
    pub mpv_rx: Option<tokio::sync::broadcast::Receiver<MpvEvent>>,
    pub thumbnailer: Option<Arc<SeekThumbnailer>>,

    pub smtc: Option<SmtcController>,
    pub smtc_rx: Option<std::sync::mpsc::Receiver<SmtcCommand>>,

    async_tx: WakeAsyncSender,
    async_rx: mpsc::UnboundedReceiver<BridgeAsyncMsg>,

    youtube_cache: Arc<YoutubeInfoCache>,
    release_cache: Arc<ReleaseCheckCache>,

    // Active playback metadata & track lists
    pub current_file: Option<String>,
    pub current_title: Option<String>,
    pub current_uploader: Option<String>,
    pub is_youtube: bool,
    pub youtube_heights: Vec<u32>,
    pub current_youtube_quality: String,
    pub audio_tracks: Vec<MediaTrack>,
    pub subtitle_tracks: Vec<MediaTrack>,
    pub current_aid: Option<i64>,
    pub current_sid: Option<i64>,
    pub video_dimensions: Option<(u32, u32)>,
    pub video_fps: Option<f64>,
    pub playback_session_id: u64,
    pub pending_resume_seek: Option<(u64, String, f64)>,
    pub last_skip_at: Option<Instant>,
    pub eq_debounce_deadline: Option<Instant>,
    pub sub_visible: bool,

    // Screenshot / burst / clip state
    pub single_screenshot_stack: Vec<PathBuf>,
    pub deleted_screenshot_stack: Vec<DeletedScreenshotRecord>,
    pub session_screenshots: Vec<SessionScreenshot>,
    pub burst_session_id: Option<String>,
    pub burst_seq: u32,
    pub burst_in_flight: bool,
    /// Set when the hold was released while a frame capture was still in flight;
    /// finalization is deferred until that frame completes so it is counted and the
    /// session id cannot be reused by a newer burst mid-write.
    pub burst_finalize_pending: Option<String>,
    pub clip_start_secs: Option<f64>,
    pub clip_started_at: Option<Instant>,
    pub active_clip_file: Option<String>,

    // Companion auth & window focus/exit flags
    pub owner_hwnd: Option<isize>,
    pub yt_auto_retry_used: bool,
    pub yt_use_fallback_extractor: bool,
    pub yt_retry_in_progress: bool,
    pub yt_retry_deadline: Option<(Instant, String)>,
    pub last_failed_load_url: Option<String>,
    auth_controller: Option<Arc<CompanionAuthController>>,
    auth_window: Option<CompanionAuthHandle>,
    next_toast_id: u64,
    last_resume_save: Instant,
    db_write_lock: Arc<std::sync::Mutex<()>>,
    db_save_gen: Arc<AtomicU64>,
    db_async_completed: Arc<AtomicU64>,
    last_smtc_timeline_at: Option<Instant>,
    last_smtc_timeline_pos_ms: i64,
    last_smtc_timeline_dur_ms: i64,
    pub focused_input: Option<FocusedTextField>,
    pub is_dragging_progress: bool,
    pub quit_requested: bool,
    pub loading_pending: bool,
    pub loading_started_at: Option<Instant>,
    pub loading_failsafe_at: Option<Instant>,
    pub loading_complete_at: Option<Instant>,
    pub paused_by_offline: bool,
    pub pending_network_confirmation: Option<String>,
    pub youtube_playlist_request_id: u64,
    pub active_youtube_playlist_url: Option<String>,

    // Decoded thumbnail & screenshot RGBA caches + GridMotion custom pictures
    decoded_seek_thumbs: HashMap<String, (u32, u32, Vec<u8>)>,
    seek_thumb_order: VecDeque<String>,
    pending_seek_thumbs: HashSet<String>,
    decoded_screenshots: HashMap<String, (u32, u32, Vec<u8>)>,
    screenshot_order: VecDeque<String>,
    pending_screenshots: HashSet<String>,
    pub gridmotion_custom_pictures: Vec<String>,
    pub gridmotion_pictures_gen: u64,
    pub gridmotion_zoom_save_deadline: Option<Instant>,
    /// Pending subtitle-delay DB write captured as `(deadline, file path, delay_ms)`
    /// so switching files before the debounce fires cannot retarget or drop it.
    pub sub_delay_persist: Option<(Instant, String, f64)>,
    pub last_visible_playlist_index: isize,
    pub paused_frame_capture_in_flight: bool,
    pub paused_frame_capture_at: Option<Instant>,
    pub paused_frame_data: Option<(u32, u32, Vec<u8>)>,
    pub pending_fullscreen_toggle: bool,
    pub pending_fullscreen_exit: bool,
    pub pending_mpv_click_deadline: Option<Instant>,
    pub prevent_exit_fullscreen: bool,
    pub active_playlist_entry_id: Option<i64>,
    pub pending_seek: Option<(f64, Instant)>,
    pub db_save_deadline: Option<Instant>,
    pub youtube_quality_switch_in_flight: bool,
    pub youtube_quality_switch_fallback_tried: bool,
    pub youtube_quality_switch_time: f64,
    pub youtube_quality_switch_deadline: Option<Instant>,
    pub youtube_quality_switch_restore: Option<(u64, bool, AbLoopState)>,
    pub pending_quality_restore_tracks: Option<(u64, Option<i64>, Option<i64>, bool)>,
    pub hdr_output: bool,
    vo_dropped_frames: u64,
    decoder_dropped_frames: u64,
    pub pending_youtube_quality: Option<(u64, String)>,
    pub youtube_probe_deadline: Option<(Instant, u64, String, String)>,
    pub youtube_title_resolved: bool,
    pub pot_child_guard: Option<hybrid_media_services::pot_provider::PotChildGuard>,
    pot_init_done: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    pub pot_init_resolved: bool,
    pub pending_pot_mpv_load: Option<(u64, String)>,
    pub pot_wait_deadline: Option<Instant>,
    latest_mpv_load_seq: Arc<AtomicU64>,
    clip_export_seq: u64,
    active_clip_export: Option<InFlightClipExport>,
    #[cfg(test)]
    ytdlp_bin_override: Option<PathBuf>,
    #[cfg(test)]
    ffmpeg_bin_override: Option<PathBuf>,
    #[cfg(test)]
    pub(crate) webview2_available_override: Option<bool>,
}

impl Drop for MediaBridge {
    fn drop(&mut self) {
        self.cancel_and_drain_active_clip_export();
    }
}

impl MediaBridge {
    /// Initializes persistence (`hybrid-player-db.json`), populates `UiState`, and prepares async channels.
    pub fn new(user_data_dir: PathBuf, rt: Arc<Runtime>) -> Self {
        let _ = std::fs::create_dir_all(&user_data_dir);
        let db_path = user_data_dir.join("hybrid-player-db.json");
        let loaded = load_database(&db_path);
        let db = loaded.db;

        let (raw_tx, async_rx) = mpsc::unbounded_channel();
        let async_tx = WakeAsyncSender {
            tx: raw_tx,
            wake: Arc::new(std::sync::Mutex::new(None)),
        };
        let mut bridge = Self {
            user_data_dir,
            db_path,
            db,
            ui: UiState::default(),
            playlist: PlaylistState::new(),
            equalizer: EqualizerState::default(),
            subtitle_style: SubtitleStyle::default(),
            rt,
            mpv_api: None,
            mpv: None,
            mpv_rx: None,
            thumbnailer: None,
            smtc: None,
            smtc_rx: None,
            async_tx,
            async_rx,
            youtube_cache: Arc::new(YoutubeInfoCache::new(YOUTUBE_CACHE_TTL)),
            release_cache: Arc::new(ReleaseCheckCache::new(RELEASE_CACHE_TTL)),
            current_file: None,
            current_title: None,
            current_uploader: None,
            is_youtube: false,
            youtube_heights: Vec::new(),
            current_youtube_quality: "auto".to_string(),
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            current_aid: None,
            current_sid: None,
            video_dimensions: None,
            video_fps: None,
            playback_session_id: 0,
            pending_resume_seek: None,
            last_skip_at: None,
            eq_debounce_deadline: None,
            sub_visible: true,
            single_screenshot_stack: Vec::new(),
            deleted_screenshot_stack: Vec::new(),
            session_screenshots: Vec::new(),
            burst_session_id: None,
            burst_seq: 0,
            burst_in_flight: false,
            burst_finalize_pending: None,
            clip_start_secs: None,
            clip_started_at: None,
            active_clip_file: None,
            owner_hwnd: None,
            yt_auto_retry_used: false,
            yt_use_fallback_extractor: false,
            yt_retry_in_progress: false,
            yt_retry_deadline: None,
            last_failed_load_url: None,
            auth_controller: None,
            auth_window: None,
            next_toast_id: 1,
            last_resume_save: Instant::now(),
            db_write_lock: Arc::new(std::sync::Mutex::new(())),
            db_save_gen: Arc::new(AtomicU64::new(0)),
            db_async_completed: Arc::new(AtomicU64::new(0)),
            last_smtc_timeline_at: None,
            last_smtc_timeline_pos_ms: -1,
            last_smtc_timeline_dur_ms: -1,
            focused_input: None,
            is_dragging_progress: false,
            quit_requested: false,
            loading_pending: false,
            loading_started_at: None,
            loading_failsafe_at: None,
            loading_complete_at: None,
            paused_by_offline: false,
            pending_network_confirmation: None,
            youtube_playlist_request_id: 0,
            active_youtube_playlist_url: None,
            decoded_seek_thumbs: HashMap::new(),
            seek_thumb_order: VecDeque::new(),
            pending_seek_thumbs: HashSet::new(),
            decoded_screenshots: HashMap::new(),
            screenshot_order: VecDeque::new(),
            pending_screenshots: HashSet::new(),
            gridmotion_custom_pictures: Vec::new(),
            gridmotion_pictures_gen: 0,
            gridmotion_zoom_save_deadline: None,
            sub_delay_persist: None,
            last_visible_playlist_index: -1,
            paused_frame_capture_in_flight: false,
            paused_frame_capture_at: None,
            paused_frame_data: None,
            pending_fullscreen_toggle: false,
            pending_fullscreen_exit: false,
            pending_mpv_click_deadline: None,
            prevent_exit_fullscreen: false,
            active_playlist_entry_id: None,
            pending_seek: None,
            db_save_deadline: None,
            youtube_quality_switch_in_flight: false,
            youtube_quality_switch_fallback_tried: false,
            youtube_quality_switch_time: 0.0,
            youtube_quality_switch_deadline: None,
            youtube_quality_switch_restore: None,
            pending_quality_restore_tracks: None,
            hdr_output: false,
            vo_dropped_frames: 0,
            decoder_dropped_frames: 0,
            pending_youtube_quality: None,
            youtube_probe_deadline: None,
            youtube_title_resolved: false,
            pot_child_guard: None,
            pot_init_done: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            pot_init_resolved: false,
            pending_pot_mpv_load: None,
            pot_wait_deadline: None,
            latest_mpv_load_seq: Arc::new(AtomicU64::new(0)),
            clip_export_seq: 0,
            active_clip_export: None,
            #[cfg(test)]
            ytdlp_bin_override: None,
            #[cfg(test)]
            ffmpeg_bin_override: None,
            #[cfg(test)]
            webview2_available_override: None,
        };

        bridge.ui.default_screenshot_dir = bridge
            .default_screenshot_dir()
            .to_string_lossy()
            .into_owned();
        bridge.sync_preferences_to_ui();
        bridge.refresh_youtube_cookie_state();

        // Electron re-exports the persisted sign-in session into `cookies.txt` on every
        // startup (`main.js:2495`). Regenerate it when missing/stale so a deleted file
        // does not silently sign the user out.
        {
            let heal_tx = bridge.async_tx.clone();
            let heal_dir = bridge.user_data_dir.clone();
            bridge.rt.spawn(async move {
                if let Some(state) = refresh_youtube_cookies_on_startup(&heal_dir).await {
                    let _ = heal_tx.send(BridgeAsyncMsg::YoutubeCookiesRefreshed(state));
                }
            });
        }

        let youtube_extras_enabled = youtube_extras_opt_in_enabled();
        bridge.ui.youtube_extras_enabled = youtube_extras_enabled;
        if youtube_extras_enabled {
            let pot_tx = bridge.async_tx.clone();
            let pot_data_dir = bridge.user_data_dir.clone();
            let pot_done_signal = Arc::clone(&bridge.pot_init_done);
            bridge.rt.spawn(async move {
                let port = hybrid_media_services::pot_provider::POT_DEFAULT_PORT;
                if hybrid_media_services::pot_provider::ping_pot_provider(port)
                    .await
                    .is_some()
                {
                    let _ = pot_tx.send(BridgeAsyncMsg::YoutubePotStatus {
                        active: true,
                        guard: None,
                    });
                } else {
                    match hybrid_media_services::pot_provider::ensure_pot_provider(
                        &pot_data_dir,
                        port,
                    )
                    .await
                    {
                        Ok(guard) => {
                            let _ = pot_tx.send(BridgeAsyncMsg::YoutubePotStatus {
                                active: true,
                                guard,
                            });
                        }
                        Err(_) => {
                            let _ = pot_tx.send(BridgeAsyncMsg::YoutubePotStatus {
                                active: false,
                                guard: None,
                            });
                        }
                    }
                }
                let (lock, cvar) = &*pot_done_signal;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            });
        } else {
            // POT provider is opt-in; resolve immediately so YouTube loads never wait
            // for a background capability that is disabled by default.
            bridge.pot_init_resolved = true;
            let (lock, cvar) = &*bridge.pot_init_done;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cvar.notify_all();
            }
        }
        if let Some(ytdlp_bin) = bridge.resolve_ytdlp_bin() {
            let tx = bridge.async_tx.clone();
            let ver_bin = ytdlp_bin.clone();
            bridge.rt.spawn(async move {
                let ver = get_ytdlp_version(&ver_bin).await;
                let _ = tx.send(BridgeAsyncMsg::YtdlpVersionResolved(ver));
            });

            // Match Electron `startYtDlpBackgroundCheck(win, { delayMs = 6000 })` (`main.js:2503`, `ytdlp-updater.js:343`)
            let bg_tx = bridge.async_tx.clone();
            let bg_cache = Arc::clone(&bridge.release_cache);
            let bg_bin = Some(ytdlp_bin);
            bridge.rt.spawn(async move {
                tokio::time::sleep(Duration::from_secs(6)).await;
                let res = check_for_ytdlp_update(bg_bin.as_deref(), Some(&bg_cache), false).await;
                let _ = bg_tx.send(BridgeAsyncMsg::YtdlpBackgroundUpdateChecked(res));
            });
        }
        if let Some(diag) = loaded.diagnostic {
            let msg = if !diag.message.trim().is_empty() {
                diag.message.trim().to_string()
            } else {
                "Hybrid Player recovered from a startup issue.".to_string()
            };
            bridge.push_toast(ToastKind::Info, msg);
            if let Some(detail) = diag.detail {
                eprintln!("[hybrid-db] {}: {detail}", diag.code);
            }
        }
        bridge
    }

    pub fn set_wake_callback(&mut self, wake: WakeCallback) {
        if let Ok(mut guard) = self.async_tx.wake.lock() {
            *guard = Some(wake);
        }
    }

    fn webview2_available(&self) -> bool {
        #[cfg(test)]
        if let Some(available) = self.webview2_available_override {
            return available;
        }
        is_webview2_runtime_available()
    }

    fn resolve_ytdlp_bin(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(ref bin) = self.ytdlp_bin_override {
            return Some(bin.clone());
        }
        let search = BinarySearchPaths::from_env();
        resolve_yt_dlp_binary(
            Some(&self.user_data_dir),
            search.resources_dir.as_deref(),
            search.exec_path.as_deref(),
            search.app_dir.as_deref(),
            ResolveOptions::for_runtime(),
        )
    }

    fn resolve_ffmpeg_bin(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(ref path) = self.ffmpeg_bin_override {
            return Some(path.clone());
        }
        let search = BinarySearchPaths::from_env();
        resolve_ffmpeg_binary(
            search.resources_dir.as_deref(),
            search.exec_path.as_deref(),
            search.app_dir.as_deref(),
            ResolveOptions::for_runtime(),
        )
    }

    fn build_mpv_startup_config(&self, libmpv_path: Option<PathBuf>) -> MpvStartupConfig {
        let ytdl_path = self.resolve_ytdlp_bin();
        let cookies_opt =
            hybrid_media_services::youtube_auth::resolve_yt_dlp_cookies_path(&self.user_data_dir);

        let screenshot_dir = if !self.db.preferences.screenshot_dir.trim().is_empty() {
            PathBuf::from(&self.db.preferences.screenshot_dir)
        } else {
            self.default_screenshot_dir()
        };

        let fmt = ScreenshotFormat::from_str_lossy(&self.db.preferences.screenshot_format)
            .unwrap_or(ScreenshotFormat::Jpg);

        let has_cookies = cookies_opt.as_ref().is_some_and(|p| p.is_file());
        let base_extractor = if self.yt_use_fallback_extractor {
            fallback_extractor_args(has_cookies)
        } else {
            preferred_extractor_args(has_cookies)
        };
        let extractor_args = combine_extractor_args(base_extractor, self.ui.youtube_pot_active);

        MpvStartupConfig {
            libmpv_path,
            ytdl_path,
            cookies_path: cookies_opt,
            enable_ytdl_raw_options: true,
            ytdl_extractor_args: extractor_args,
            screenshot_dir,
            screenshot_format: fmt,
            auto_organize_screenshots: self.db.preferences.auto_organize_screenshots,
            ..MpvStartupConfig::default()
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let mut min_deadline = None;
        for d in [
            self.pending_seek.map(|(_, d)| d),
            self.db_save_deadline,
            self.loading_failsafe_at,
            self.loading_complete_at,
            self.yt_retry_deadline.as_ref().map(|(d, _)| *d),
            self.youtube_probe_deadline.as_ref().map(|(d, _, _, _)| *d),
            self.youtube_quality_switch_deadline,
            self.pot_wait_deadline,
            self.gridmotion_zoom_save_deadline,
            self.sub_delay_persist.as_ref().map(|(d, _, _)| *d),
            self.paused_frame_capture_at,
            self.pending_mpv_click_deadline,
            self.eq_debounce_deadline,
        ]
        .into_iter()
        .flatten()
        {
            min_deadline = Some(match min_deadline {
                Some(cur) => (cur as Instant).min(d),
                None => d,
            });
        }
        min_deadline
    }

    pub fn flush_pending_db_save(&mut self) {
        if self.db_save_deadline.take().is_some() {
            self.save_db();
        }
    }

    pub fn startup_diagnostics(&self) -> serde_json::Value {
        serde_json::json!({
            "userDataDir": self.user_data_dir.to_string_lossy(),
            "dbPath": self.db_path.to_string_lossy(),
            "mpvReady": self.mpv.is_some(),
            "mpvSubprocess": self.mpv.as_ref().map(|m| m.is_subprocess()).unwrap_or(false),
            "ytdlpVersion": self.ui.ytdlp_version.clone(),
            "youtubeSignedIn": self.ui.youtube_signed_in,
            "youtubePotActive": self.ui.youtube_pot_active,
            "historyCount": self.db.history.len(),
            "recentFilesVisible": self.ui.recent_files.len(),
        })
    }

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

    fn is_raw_youtube_title_fallback(title: &str, current_vid: Option<&str>) -> bool {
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

    fn apply_demuxer_cache_for_source(mpv: &MpvClient, path: &str) {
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

    fn flush_pending_pot_mpv_load(&mut self) {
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

    pub fn refresh_recent_files_from_history(&mut self) {
        self.ui.recent_files = self
            .db
            .history
            .iter()
            .filter(|entry| {
                if normalize_network_media_url(&entry.path).is_some() {
                    true
                } else {
                    std::path::Path::new(&entry.path).exists()
                }
            })
            .take(5)
            .cloned()
            .collect();
    }

    /// Initializes live `MpvClient`, `SeekThumbnailer`, and observed property tracking when `libmpv-2.dll` is present,
    /// falling back to external `mpv.exe --wid=<hwnd>` IPC subprocess when `libmpv` is unavailable or fails.
    pub fn init_mpv_engine(&mut self) -> Result<(), String> {
        self.init_mpv_engine_with_wid(self.owner_hwnd)
    }

    pub fn init_mpv_engine_with_wid(&mut self, wid_hwnd: Option<isize>) -> Result<(), String> {
        self.drain_pot_status_nonblocking();
        let search = BinarySearchPaths::from_env();
        let opts = ResolveOptions::for_runtime();
        let libmpv_attempt: Result<(Arc<MpvApi>, Arc<MpvClient>), String> = (|| {
            let libmpv_path = resolve_lib_mpv_with_options(
                search.resources_dir.as_deref(),
                search.exec_path.as_deref(),
                search.app_dir.as_deref(),
                opts,
            )
            .ok_or_else(|| "libmpv-2.dll not found in bundled or app paths".to_string())?;
            let cfg = self.build_mpv_startup_config(Some(libmpv_path.clone()));
            let api = MpvApi::load(&libmpv_path).map_err(|e| format!("MpvApi::load: {e}"))?;
            let client = MpvClient::new(Arc::clone(&api), &cfg)
                .map_err(|e| format!("MpvClient::new: {e}"))?;
            Ok((api, client))
        })();

        match libmpv_attempt {
            Ok((api, client)) => {
                let rx = client.subscribe();
                self.spawn_mpv_wake_bridge(&client);
                let thumb = SeekThumbnailer::new(Arc::clone(&api)).ok().map(Arc::new);
                self.mpv_api = Some(api);
                self.mpv = Some(Arc::clone(&client));
                self.mpv_rx = Some(rx);
                self.thumbnailer = thumb;
                self.apply_initial_mpv_preferences(&client);
                Ok(())
            }
            Err(lib_err) => {
                if let Some(hwnd) = wid_hwnd {
                    if self.fallback_to_mpv_subprocess(hwnd).is_ok() {
                        self.push_toast(ToastKind::Info, "Recovered via native mpv fallback");
                        return Ok(());
                    }
                }
                Err(lib_err)
            }
        }
    }

    fn spawn_mpv_wake_bridge(&self, client: &Arc<MpvClient>) {
        let mut wake_rx = client.subscribe();
        let tx = self.async_tx.clone();
        self.rt.spawn(async move {
            while let Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =
                wake_rx.recv().await
            {
                tx.wake_now();
            }
        });
    }

    /// Falls back to external `mpv.exe --wid=<hwnd>` IPC subprocess (`mpv-process.js:414-510`).
    pub fn fallback_to_mpv_subprocess(&mut self, wid_hwnd: isize) -> Result<(), String> {
        let search = BinarySearchPaths::from_env();
        let mpv_exe = resolve_mpv_binary(
            search.resources_dir.as_deref(),
            search.exec_path.as_deref(),
            search.app_dir.as_deref(),
            ResolveOptions::for_runtime(),
        )
        .ok_or_else(|| "mpv.exe not found for --wid fallback".to_string())?;

        if let Some(old) = self.mpv.take() {
            old.shutdown();
        }
        self.mpv_api = None;
        self.thumbnailer = None;

        let cfg = self.build_mpv_startup_config(None);
        let client = MpvClient::new_subprocess(&mpv_exe, Some(wid_hwnd), &cfg)
            .map_err(|e| format!("mpv.exe --wid fallback failed: {e}"))?;
        let rx = client.subscribe();
        self.spawn_mpv_wake_bridge(&client);
        self.mpv = Some(Arc::clone(&client));
        self.mpv_rx = Some(rx);
        self.apply_initial_mpv_preferences(&client);
        Ok(())
    }

    pub fn set_owner_hwnd(&mut self, hwnd: isize) {
        self.owner_hwnd = if hwnd != 0 { Some(hwnd) } else { None };
    }

    /// Attaches Windows SMTC (`SystemMediaTransportControls`) to the primary `HWND`.
    pub fn attach_smtc(&mut self, hwnd: windows::Win32::Foundation::HWND) {
        self.set_owner_hwnd(hwnd.0 as isize);
        if let Ok((ctrl, rx)) = SmtcController::attach(hwnd) {
            self.smtc = Some(ctrl);
            // Forward blocking std::sync::mpsc SMTC commands onto WakeAsyncSender so
            // media keys immediately wake ControlFlow::Wait even while paused/idle.
            let tx = self.async_tx.clone();
            let _ = std::thread::Builder::new()
                .name("hybrid-smtc-wake".to_string())
                .spawn(move || {
                    while let Ok(cmd) = rx.recv() {
                        if tx.send(BridgeAsyncMsg::SmtcCommand(cmd)).is_err() {
                            break;
                        }
                    }
                });
            self.smtc_rx = None;
        }
    }

    pub fn default_screenshot_dir(&self) -> PathBuf {
        self.user_data_dir.join("screenshots")
    }

    /// Applies persisted `Database::preferences` into `UiState`, `EqualizerState`, and `SubtitleStyle`.
    pub fn sync_preferences_to_ui(&mut self) {
        let prefs = self.db.preferences.clone();
        self.ui.theme = match prefs.theme.as_str() {
            "oled" => ThemeMode::Oled,
            "light" => ThemeMode::Light,
            _ => ThemeMode::Dark,
        };
        self.ui.accent_hex = prefs.accent_color.clone();
        self.ui.font_config.brand_font_enabled = prefs.brand_font_enabled;
        self.ui.motion_profile = match prefs.motion_profile.as_str() {
            "reduced" => MotionProfile::Reduced,
            "showcase" => MotionProfile::Showcase,
            "balanced" => MotionProfile::Balanced,
            _ => {
                if hybrid_win32_shell::query_os_reduced_motion() {
                    MotionProfile::Reduced
                } else {
                    MotionProfile::Balanced
                }
            }
        };
        self.ui.welcome_background = match prefs.welcome_background.as_str() {
            "particles" => WelcomeBackgroundKind::Particles,
            "faulty" => WelcomeBackgroundKind::Faulty,
            "gridmotion" => WelcomeBackgroundKind::Gridmotion,
            "none" => WelcomeBackgroundKind::None,
            _ => WelcomeBackgroundKind::Dither,
        };
        self.ui.welcome_quality = match prefs.welcome_quality.as_str() {
            "low" => QualityTier::Low,
            "high" => QualityTier::High,
            "custom" => QualityTier::Custom,
            _ => QualityTier::Medium,
        };

        self.apply_saved_bg_configs_to_ui();

        let preset = EqualizerPreset::from_str_name(&prefs.equalizer_preset)
            .unwrap_or(EqualizerPreset::Flat);
        let bands = EqualizerState::normalize_bands(&prefs.equalizer_bands);
        self.equalizer = EqualizerState { preset, bands };
        self.ui.equalizer = self.equalizer.clone();

        self.ui.auto_resume = prefs.auto_resume;
        self.ui.double_click_fullscreen = prefs.double_click_fullscreen;
        self.ui.seek_step_secs = prefs.seek_step.clamp(1, 60);
        self.ui.volume_boost_enabled = prefs.volume_boost;
        let max_vol = if prefs.volume_boost { 200.0 } else { 100.0 };
        self.ui.volume_pct = (prefs.volume * 100.0).clamp(0.0, max_vol).round() as u32;
        self.ui.show_unlock_button = prefs.show_unlock_button;
        self.ui.screenshot_dir = prefs.screenshot_dir.clone();
        self.ui.screenshot_format = prefs.screenshot_format.clone();
        self.ui.auto_organize_screenshots = prefs.auto_organize_screenshots;
        self.ui.screenshot_mouse_button = prefs.screenshot_mouse_button;
        self.ui.custom_shortcuts = prefs.custom_shortcuts.clone();
        if let Some(pw) = prefs.playlist_width_px {
            if pw.is_finite() {
                self.ui.playlist.width_px = (pw as f32).clamp(200.0, 640.0);
            }
        }

        self.subtitle_style = SubtitleStyle {
            font_size: prefs.sub_font_size.round().clamp(12.0, 96.0) as u16,
            font_family: DEFAULT_SUBTITLE_FONT_FAMILY.to_string(),
            font_color: prefs.sub_font_color.clone(),
            bg_color: prefs.sub_bg_color.clone(),
            bg_opacity: prefs.sub_bg_opacity,
        }
        .sanitized();
        self.ui.subtitle_font_size = self.subtitle_style.font_size as u32;
        self.ui.subtitle_bg_opacity_pct = (self.subtitle_style.bg_opacity * 100.0).round() as u32;
        self.ui.subtitle_font_color = self.subtitle_style.font_color.clone();
        self.ui.subtitle_bg_color = self.subtitle_style.bg_color.clone();

        self.refresh_recent_files_from_history();
    }

    fn apply_saved_bg_configs_to_ui(&mut self) {
        let q = self.ui.welcome_quality;
        self.ui.dither_cfg = DitherWavesConfig::for_quality(q);
        self.ui.particles_cfg = ParticlesConfig::for_quality(q);
        self.ui.faulty_cfg = FaultyTerminalConfig::for_quality(q);
        self.ui.gridmotion_cfg = GridMotionConfig::for_quality(q);
        self.ui.gridmotion_cfg.brand_font_enabled = self.ui.font_config.brand_font_enabled;

        // Always load customPictures for GridMotion (settings.js:2692 preserves pictures across presets).
        if let Some(raw) = &self.db.preferences.bg_opts_gridmotion {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(arr) = v.get("customPictures").and_then(|x| x.as_array()) {
                    let pics: Vec<String> = arr
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    if pics != self.gridmotion_custom_pictures {
                        self.gridmotion_custom_pictures = pics.clone();
                        self.ui.gridmotion_custom_pictures = pics;
                        self.gridmotion_pictures_gen = self.gridmotion_pictures_gen.wrapping_add(1);
                    }
                }
            }
        }

        if q != QualityTier::Custom {
            return;
        }

        let finite_clamp = |v: f64, lo: f32, hi: f32| -> Option<f32> {
            v.is_finite().then(|| (v as f32).clamp(lo, hi))
        };

        if let Some(raw) = &self.db.preferences.bg_opts_dither {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.dither_cfg.wave_speed = s;
                }
                if let Some(s) = v
                    .get("frequency")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.1, 20.0))
                {
                    self.ui.dither_cfg.wave_frequency = s;
                }
                if let Some(s) = v
                    .get("amplitude")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.dither_cfg.wave_amplitude = s;
                }
                if let Some(rgb) = v
                    .get("color")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.dither_cfg.wave_color = rgb;
                }
                if let Some(rgb) = v
                    .get("bgColor")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.dither_cfg.bg_color = rgb;
                }
                if let Some(p) = v
                    .get("pixelSize")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 1.0, 32.0))
                {
                    self.ui.dither_cfg.pixel_size = p;
                }
                if let Some(c) = v
                    .get("colorNum")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 2.0, 32.0))
                {
                    self.ui.dither_cfg.color_num = c;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_particles {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(c) = v.get("count").and_then(|x| x.as_u64()) {
                    self.ui.particles_cfg.particle_count = c.min(10_000) as u32;
                }
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 20.0))
                {
                    self.ui.particles_cfg.speed = s;
                }
                if let Some(s) = v
                    .get("spread")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.5, 100.0))
                {
                    self.ui.particles_cfg.particle_spread = s;
                }
                if let Some(rgb) = v
                    .get("color")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.particles_cfg.particle_colors = vec![rgb];
                }
                if let Some(s) = v
                    .get("size")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 1.0, 1000.0))
                {
                    self.ui.particles_cfg.particle_base_size = s;
                }
                if let Some(a) = v.get("alpha").and_then(|x| x.as_bool()) {
                    self.ui.particles_cfg.alpha_particles = a;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_faulty {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(s) = v
                    .get("scale")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.1, 10.0))
                {
                    self.ui.faulty_cfg.scale = s;
                }
                if let Some(g) = v
                    .get("glitch")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 5.0))
                {
                    self.ui.faulty_cfg.glitch_amount = g;
                }
                if let Some(s) = v
                    .get("scanlines")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.faulty_cfg.scanline_intensity = s;
                }
                if let Some(f) = v
                    .get("flicker")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.faulty_cfg.flicker_amount = f;
                }
                if let Some(a) = v
                    .get("aberration")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 20.0))
                {
                    self.ui.faulty_cfg.chromatic_aberration = a;
                }
                if let Some(c) = v
                    .get("curvature")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 1.0))
                {
                    self.ui.faulty_cfg.curvature = c;
                }
                if let Some(rgb) = v
                    .get("tint")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.faulty_cfg.tint = rgb;
                }
                if let Some(b) = v
                    .get("brightness")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 5.0))
                {
                    self.ui.faulty_cfg.brightness = b;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_gridmotion {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(a) = v.get("autoMove").and_then(|x| x.as_bool()) {
                    self.ui.gridmotion_cfg.auto_move = a;
                }
                if let Some(s) = v
                    .get("scale")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.25, 4.0))
                {
                    self.ui.gridmotion_cfg.scale = s;
                }
                if let Some(ar) = v.get("aspectRatio").and_then(|x| x.as_str()) {
                    self.ui.gridmotion_cfg.aspect_ratio = GridAspectRatio::parse_str(ar);
                }
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 10.0))
                {
                    self.ui.gridmotion_cfg.speed = s;
                }
                if let Some(m) = v
                    .get("maxMove")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2000.0))
                {
                    self.ui.gridmotion_cfg.max_move = m;
                }
                if let Some(rgb) = v
                    .get("gradientColor")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.gridmotion_cfg.gradient_color = rgb;
                }
            }
        }
    }

    fn apply_initial_mpv_preferences(&self, client: &MpvClient) {
        let _ = client.set_volume(self.ui.volume_pct as f64);
        let af = self.equalizer.mpv_af_value();
        let _ = client.set_property_string("af", &af);
        self.apply_subtitle_style_to_mpv(client);
    }

    fn apply_subtitle_style_to_mpv(&self, client: &MpvClient) {
        let style = &self.subtitle_style;
        let ass_override = if style.has_custom_style() {
            "force"
        } else {
            "scale"
        };
        let _ = client.set_property_string("sub-ass-override", ass_override);
        let _ = client.set_property_f64("sub-font-size", style.font_size as f64);
        let _ = client.set_property_string("sub-font", &style.font_family);
        let _ = client.set_property_string("sub-color", &style.font_color);
        let _ = client.set_property_string("sub-back-color", &style.bg_color_with_alpha());
    }

    pub fn save_db(&self) {
        let _gen = self.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let _guard = self.db_write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let started = Instant::now();
        let _ = save_database_atomic(&self.db, &self.db_path);
        perf_probe::save_db_sample(perf_probe::micros_since(started));
    }

    pub fn save_db_async(&self) {
        let save_gen = self.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let db = self.db.clone();
        let db_path = self.db_path.clone();
        let lock = Arc::clone(&self.db_write_lock);
        let gen_ref = Arc::clone(&self.db_save_gen);
        let completed_ref = Arc::clone(&self.db_async_completed);
        self.rt.spawn_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if gen_ref.load(Ordering::Acquire) == save_gen {
                let started = Instant::now();
                let _ = save_database_atomic(&db, &db_path);
                perf_probe::save_db_sample(perf_probe::micros_since(started));
            }
            completed_ref.fetch_add(1, Ordering::AcqRel);
        });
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
    fn confirm_private_network_stream(&self) -> bool {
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

    fn open_url_or_path_confirmed(&mut self, raw: &str) {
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

    pub fn play_playlist_index(&mut self, index: usize) {
        if self.playlist.current_index == index as isize
            && self
                .playlist
                .items
                .get(index)
                .is_some_and(|item| self.current_file.as_deref() == Some(item.path.as_str()))
        {
            if !self.ui.playing
                || (self.ui.duration_secs > 0.0
                    && self.ui.current_secs >= self.ui.duration_secs - 0.5)
            {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.seek(0.0, "absolute+exact");
                    let _ = mpv.play();
                }
                self.ui.current_secs = 0.0;
            }
            return;
        }
        let Some(item) = self.playlist.set_current_index(index).cloned() else {
            return;
        };
        self.sync_playlist_to_ui();
        self.load_media_item(&item);
    }

    fn formatted_window_title(&self) -> String {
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

    fn cancel_clip_recording(&mut self, notify: bool) {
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

    fn load_media_item(&mut self, item: &PlaylistItem) {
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
        self.ui.center_play_visible = false;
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

    pub fn add_companion_subtitles(&mut self, subs: &[PathBuf]) {
        let Some(mpv) = &self.mpv else {
            return;
        };
        for p in subs {
            let _ = mpv.add_sub_file(&p.to_string_lossy());
        }
        if !subs.is_empty() {
            self.push_toast(
                ToastKind::Info,
                format!("Loaded {} external subtitle file(s)", subs.len()),
            );
        }
    }

    fn fetch_youtube_info_async(&mut self, video_id: String, url: String) {
        let use_fallback = self.yt_use_fallback_extractor;
        self.fetch_youtube_info_async_with_fallback(video_id, url, use_fallback);
    }

    fn fetch_youtube_info_async_with_fallback(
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

    fn fetch_youtube_playlist_async(&mut self, url: String) -> bool {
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

    pub fn reorder_playlist_item(&mut self, from_idx: usize, to_idx: usize) -> bool {
        if !self.playlist.reorder(from_idx, to_idx) {
            return false;
        }
        self.sync_playlist_to_ui();
        true
    }

    pub fn sync_playlist_to_ui(&mut self) {
        let previous_active = self.last_visible_playlist_index;
        let active = self.playlist.current_index;
        self.last_visible_playlist_index = active;
        self.ui.playlist.items = self
            .playlist
            .items
            .iter()
            .map(|item| PlaylistItemEntry {
                path: item.path.clone(),
                name: item.title.clone(),
            })
            .collect();
        self.ui.playlist.current_index = if self.playlist.current_index >= 0 {
            Some(self.playlist.current_index as usize)
        } else {
            None
        };
        self.ui.playlist.search_query = self.playlist.search_query.clone();
        self.ui.shuffle = self.playlist.shuffle;
        self.ui.repeat = match self.playlist.repeat {
            CoreRepeatMode::None => UiRepeatMode::None,
            CoreRepeatMode::All => UiRepeatMode::All,
            CoreRepeatMode::One => UiRepeatMode::One,
        };
        if previous_active != active && active >= 0 {
            let filtered = self.ui.playlist.filtered_items();
            if let Some(position) = filtered
                .iter()
                .position(|(index, _)| *index == active as usize)
            {
                let row_h = hybrid_ui::state::PLAYLIST_ITEM_HEIGHT;
                let client_h = (self.ui.viewport_h - 174.0).max(120.0);
                let top = position as f32 * row_h;
                let scroll = self.ui.playlist.scroll_top_px;
                if top < scroll {
                    self.ui.playlist.scroll_top_px = top;
                } else if top + row_h > scroll + client_h {
                    self.ui.playlist.scroll_top_px = top + row_h - client_h;
                }
            }
        }
        if let Some(smtc) = &self.smtc {
            let len = self.playlist.items.len();
            let idx = self.playlist.current_index;
            let wrap = self.playlist.repeat != CoreRepeatMode::None || self.playlist.shuffle;
            let can_next = len > 1 && (wrap || (idx >= 0 && ((idx as usize) + 1) < len));
            let can_prev = len > 1 && (wrap || idx > 0);
            let _ = smtc.set_navigation_enabled(can_next, can_prev);
        }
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

    fn try_execute_pending_resume(&mut self) {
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

    fn resync_mpv_properties(&mut self) {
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

    /// Drains `MpvEvent`, `SmtcCommand`, and async background task messages once per frame/tick.
    pub fn poll_events(&mut self) -> bool {
        let poll_started = Instant::now();
        let mut dirty = false;

        let mut mpv_events = Vec::new();
        let mut mpv_lagged = false;
        if let Some(rx) = &mut self.mpv_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => mpv_events.push(ev),
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                        mpv_lagged = true;
                        continue;
                    }
                    Err(_) => break,
                }
            }
        }
        let n_mpv = mpv_events.len();
        let mpv_started = Instant::now();
        for ev in mpv_events {
            self.handle_mpv_event(ev);
            dirty = true;
        }
        let mpv_us = perf_probe::micros_since(mpv_started);
        if mpv_lagged {
            self.resync_mpv_properties();
            dirty = true;
        }

        let mut smtc_cmds = Vec::new();
        if let Some(rx) = &mut self.smtc_rx {
            while let Ok(cmd) = rx.try_recv() {
                smtc_cmds.push(cmd);
            }
        }
        for cmd in smtc_cmds {
            self.handle_smtc_command(cmd);
            dirty = true;
        }

        let mut async_msgs = Vec::new();
        while let Ok(msg) = self.async_rx.try_recv() {
            async_msgs.push(msg);
        }
        let n_async = async_msgs.len();
        let async_started = Instant::now();
        for msg in async_msgs {
            self.handle_async_msg(msg);
            dirty = true;
        }
        let async_us = perf_probe::micros_since(async_started);
        let deadline_started = Instant::now();

        if let Some(start_secs) = self.clip_start_secs {
            let elapsed_ds = ((self.ui.current_secs - start_secs).max(0.0) * 10.0).floor() as u64;
            let next_mode = RecordingIndicatorMode::ClipActive { elapsed_ds };
            if self.ui.recording_indicator != next_mode {
                self.ui.recording_indicator = next_mode;
                dirty = true;
            }
        }

        if let Some(deadline) = self.eq_debounce_deadline {
            if Instant::now() >= deadline {
                self.flush_eq_debounce();
                dirty = true;
            }
        }

        if let Some(deadline) = self.gridmotion_zoom_save_deadline {
            if Instant::now() >= deadline {
                self.gridmotion_zoom_save_deadline = None;
                self.persist_bg_control_pref(WelcomeBackgroundKind::Gridmotion);
                dirty = true;
            }
        }

        if let Some((deadline, sess_id, vid, url)) = self.youtube_probe_deadline.clone() {
            if Instant::now() >= deadline {
                self.youtube_probe_deadline = None;
                if sess_id == self.playback_session_id
                    && self.is_youtube
                    && self.current_file.as_deref() == Some(url.as_str())
                    && !self.ui.youtube_qualities_loading
                    && self.youtube_heights.is_empty()
                {
                    self.fetch_youtube_info_async(vid, url);
                    dirty = true;
                }
            }
        }

        if let Some(deadline) = self.pot_wait_deadline {
            if Instant::now() >= deadline {
                self.drain_pot_status_nonblocking();
                self.pot_init_resolved = true;
                self.flush_pending_pot_mpv_load();
                dirty = true;
            }
        }

        if let Some((deadline, retry_url)) = self.yt_retry_deadline.clone() {
            if Instant::now() >= deadline {
                self.yt_retry_deadline = None;
                if !self.ui.welcome_active
                    && self.current_file.as_deref() == Some(retry_url.as_str())
                {
                    let pot_before = self.ui.youtube_pot_active;
                    self.drain_pot_status_nonblocking();
                    if self.ui.youtube_pot_active != pot_before {
                        self.refresh_mpv_ytdl_options();
                    }
                    let item = self
                        .playlist
                        .current_item()
                        .cloned()
                        .unwrap_or_else(|| PlaylistItem::from_path(&retry_url, true));
                    self.yt_retry_in_progress = true;
                    self.load_media_item(&item);
                    self.yt_retry_in_progress = false;
                    dirty = true;
                }
            }
        }

        if let Some(deadline) = self.youtube_quality_switch_deadline {
            if Instant::now() >= deadline {
                self.youtube_quality_switch_deadline = None;
                if self.youtube_quality_switch_in_flight {
                    self.youtube_quality_switch_in_flight = false;
                    self.youtube_quality_switch_fallback_tried = false;
                    self.pending_youtube_quality = None;
                    self.youtube_quality_switch_restore = None;
                    self.pending_quality_restore_tracks = None;
                    self.finish_loading(true);
                    dirty = true;
                }
            }
        }

        if self.ui.playing && self.last_resume_save.elapsed() >= Duration::from_secs(5) {
            self.save_current_resume_position();
            self.save_db_async();
            self.last_resume_save = Instant::now();
        }

        if let Some(deadline) = self.pending_mpv_click_deadline {
            if Instant::now() >= deadline {
                self.pending_mpv_click_deadline = None;
                self.toggle_play();
                dirty = true;
            }
        }

        if let Some((deadline, _, _)) = self.sub_delay_persist {
            if Instant::now() >= deadline {
                self.flush_subtitle_delay_persist();
                dirty = true;
            }
        }

        if let Some((target_secs, deadline)) = self.pending_seek {
            if Instant::now() >= deadline {
                self.pending_seek = None;
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.seek(target_secs, "absolute+exact");
                }
                dirty = true;
            }
        }

        if let Some(deadline) = self.db_save_deadline {
            if Instant::now() >= deadline {
                self.flush_pending_db_save();
                dirty = true;
            }
        }

        if self
            .paused_frame_capture_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.capture_paused_frame_async();
            dirty = true;
        }

        if self
            .loading_failsafe_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.finish_loading(true);
            dirty = true;
        } else if self
            .loading_complete_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.loading_pending = false;
            self.loading_started_at = None;
            self.loading_complete_at = None;
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
            dirty = true;
        }

        let deadline_us = perf_probe::micros_since(deadline_started);
        perf_probe::poll_sample(
            perf_probe::micros_since(poll_started),
            mpv_us,
            async_us,
            deadline_us,
            n_mpv,
            n_async,
        );
        self.sample_perf_stats();

        dirty
    }

    /// Opt-in 1 Hz mpv playback-health sample logged when `HYBRID_PERF_PROBE` is enabled.
    fn sample_perf_stats(&mut self) {
        if !perf_probe::enabled() || !perf_probe::stats_due() {
            return;
        }
        let Some(mpv) = self.mpv.as_ref().map(Arc::clone) else {
            return;
        };
        let sample_started = Instant::now();
        let sample_start_us = perf_probe::now_us();
        use std::fmt::Write as _;
        let mut out = String::with_capacity(420);
        for prop in [
            "time-pos",
            "audio-pts",
            "video-pts",
            "avsync",
            "paused-for-cache",
            "demuxer-cache-duration",
            "cache-speed",
            "demuxer-cache-idle",
            "drop-frame-count",
            "decoder-frame-drop-count",
            "vo-drop-frame-count",
            "estimated-vf-fps",
            "container-fps",
            "display-fps",
            "hwdec-current",
            "video-codec",
            "audio-out-detected-device",
            "seeking",
            "eof-reached",
        ] {
            let started = Instant::now();
            let start_ms = perf_probe::now_ms();
            let value = mpv.get_property_json(prop);
            let elapsed_us = perf_probe::micros_since(started);
            if elapsed_us >= 5_000 {
                perf_probe::log(
                    "stats.prop.slow",
                    &format!(
                        "prop={prop} elapsed_us={elapsed_us} start_ms={start_ms} end_ms={}",
                        perf_probe::now_ms()
                    ),
                );
            }
            let Ok(value) = value else {
                continue;
            };
            let rendered = match &value {
                Value::String(s) => s.replace(' ', "_"),
                Value::Null => continue,
                other => other.to_string(),
            };
            let _ = write!(out, "{prop}={rendered} ");
        }
        let _ = write!(
            out,
            "ui_playing={} ui_pos={:.3} ui_buffered={:.3} loading={} sample_us={} sample_start_us={sample_start_us} sample_end_us={}",
            self.ui.playing,
            self.ui.current_secs,
            self.ui.buffered_secs,
            self.ui.loading_visible,
            perf_probe::micros_since(sample_started),
            perf_probe::now_us(),
        );
        perf_probe::log("stats", &out);
    }

    pub fn handle_mpv_event(&mut self, ev: MpvEvent) {
        match ev {
            MpvEvent::StartFile { playlist_entry_id } => {
                self.active_playlist_entry_id = Some(playlist_entry_id);
            }
            MpvEvent::FileLoaded => {
                self.youtube_quality_switch_in_flight = false;
                self.youtube_quality_switch_fallback_tried = false;
                self.youtube_quality_switch_deadline = None;
                if let Some((sess_id, quality)) = self.pending_youtube_quality.take() {
                    if sess_id == self.playback_session_id {
                        self.current_youtube_quality = quality.clone();
                        self.ui.youtube_quality_label =
                            hybrid_core::network::map_quality_label(&quality).to_string();
                        if quality.eq_ignore_ascii_case("audio")
                            || quality.eq_ignore_ascii_case("audio only")
                        {
                            self.video_dimensions = None;
                        }
                        self.push_toast(
                            ToastKind::Info,
                            format!("Quality: {}", self.ui.youtube_quality_label),
                        );
                    }
                }
                self.apply_quality_switch_playback_restore();
                self.sync_playback_state_from_mpv();
                self.finish_loading(false);
                self.try_execute_pending_resume();
            }
            MpvEvent::PlaybackRestart => {
                self.youtube_quality_switch_in_flight = false;
                self.youtube_quality_switch_fallback_tried = false;
                self.youtube_quality_switch_deadline = None;
                if let Some((sess_id, quality)) = self.pending_youtube_quality.take() {
                    if sess_id == self.playback_session_id {
                        self.current_youtube_quality = quality.clone();
                        self.ui.youtube_quality_label =
                            hybrid_core::network::map_quality_label(&quality).to_string();
                        if quality.eq_ignore_ascii_case("audio")
                            || quality.eq_ignore_ascii_case("audio only")
                        {
                            self.video_dimensions = None;
                        }
                        self.push_toast(
                            ToastKind::Info,
                            format!("Quality: {}", self.ui.youtube_quality_label),
                        );
                    }
                }
                self.apply_quality_switch_playback_restore();
                self.sync_playback_state_from_mpv();
                self.finish_loading(false);
                self.try_execute_pending_resume();
            }
            MpvEvent::EndFile {
                reason,
                error,
                playlist_entry_id,
            } => {
                if playlist_entry_id > 0
                    && self
                        .active_playlist_entry_id
                        .is_some_and(|active| active > 0 && playlist_entry_id != active)
                {
                    return;
                }
                // `app.js:764`: ignore `end-file(stop)` when a replacement load is already pending.
                if matches!(reason, hybrid_mpv_engine::EndFileReason::Stop)
                    && self.ui.loading_visible
                {
                    return;
                }
                if !matches!(reason, hybrid_mpv_engine::EndFileReason::Error) {
                    self.youtube_quality_switch_in_flight = false;
                    self.youtube_quality_switch_fallback_tried = false;
                    self.youtube_quality_switch_deadline = None;
                    self.youtube_quality_switch_restore = None;
                    self.pending_quality_restore_tracks = None;
                }
                self.finish_loading(true);
                match reason {
                    hybrid_mpv_engine::EndFileReason::Eof => {
                        if let Some(path) = self.current_file.as_deref() {
                            self.db.clear_resume_position(path);
                            self.save_db();
                        }
                        match self.playlist.play_next(true) {
                            NavigationAction::PlayIndex(idx) => self.play_playlist_index(idx),
                            NavigationAction::RestartCurrent => {
                                if let Some(mpv) = &self.mpv {
                                    let _ = mpv.seek(0.0, "absolute");
                                    let _ = mpv.play();
                                }
                            }
                            NavigationAction::None => {
                                self.ui.playing = false;
                                self.ui.center_play_visible = false;
                            }
                        }
                    }
                    hybrid_mpv_engine::EndFileReason::Error => {
                        self.pending_youtube_quality = None;
                        if self.youtube_quality_switch_in_flight
                            && !self.youtube_quality_switch_fallback_tried
                            && self.is_youtube
                        {
                            self.youtube_quality_switch_fallback_tried = true;
                            self.youtube_quality_switch_deadline =
                                Some(Instant::now() + Duration::from_secs(15));
                            self.current_youtube_quality = "auto".to_string();
                            self.ui.youtube_quality_label = "Auto".to_string();
                            self.push_toast(
                                ToastKind::Info,
                                "Selected quality failed to load, falling back to Auto",
                            );
                            let fmt = build_ytdl_format_with_hdr(
                                "auto",
                                self.current_file.as_deref(),
                                self.video_dimensions,
                                self.hdr_output,
                            );
                            let mpv_opt = self.mpv.as_ref().map(Arc::clone);
                            if let Some(mpv) = mpv_opt {
                                let _ = mpv.set_property_string("ytdl-format", &fmt);
                                if let Some(target_url) = self.current_file.clone() {
                                    self.begin_loading();
                                    let mpv_clone = Arc::clone(&mpv);
                                    let playback_time = self.youtube_quality_switch_time;
                                    let tx = self.async_tx.clone();
                                    let session_id = self.playback_session_id;
                                    let seq =
                                        self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                    let latest = Arc::clone(&self.latest_mpv_load_seq);
                                    self.rt.spawn(async move {
                                        if latest.load(Ordering::Acquire) != seq {
                                            return;
                                        }
                                        Self::apply_demuxer_cache_for_source(
                                            &mpv_clone,
                                            &target_url,
                                        );
                                        if let Err(err) = mpv_clone
                                            .load_file_at(
                                                &target_url,
                                                (playback_time > 0.5).then_some(playback_time),
                                            )
                                            .await
                                        {
                                            if latest.load(Ordering::Acquire) == seq {
                                                let _ = tx.send(
                                                    BridgeAsyncMsg::YoutubeQualitySwitchFailed {
                                                        session_id,
                                                        error: format!(
                                                            "Failed to reload stream: {err}"
                                                        ),
                                                    },
                                                );
                                            }
                                        }
                                    });
                                }
                            }
                            return;
                        }

                        self.youtube_quality_switch_in_flight = false;
                        self.youtube_quality_switch_fallback_tried = false;
                        self.youtube_quality_switch_deadline = None;
                        self.youtube_quality_switch_restore = None;
                        self.pending_quality_restore_tracks = None;

                        let was_youtube = self.is_youtube;
                        let failed_url = self.current_file.clone();
                        let msg =
                            error.unwrap_or_else(|| "Stream or file failed to load".to_string());

                        if was_youtube {
                            if let Some(url) = failed_url {
                                self.last_failed_load_url = Some(url.clone());
                                if !self.yt_auto_retry_used {
                                    self.yt_auto_retry_used = true;
                                    self.yt_use_fallback_extractor = true;
                                    self.refresh_mpv_ytdl_options();
                                    self.begin_loading();
                                    self.push_toast(
                                        ToastKind::Info,
                                        "YouTube blocked the request — retrying automatically...",
                                    );
                                    self.yt_retry_deadline =
                                        Some((Instant::now() + Duration::from_millis(1800), url));
                                    self.check_ytdlp_update_async(false);
                                    return;
                                }
                            }
                            self.reset_to_idle_state();
                            let lower = msg.to_ascii_lowercase();
                            let needs_auth_hint = lower.contains("no audio or video data")
                                || lower.contains("sign in to confirm")
                                || lower.contains("bot")
                                || lower.contains("403");
                            let full = if needs_auth_hint {
                                format!(
                                    "YouTube playback failed: {msg}. YouTube's anti-bot check is likely blocking this request — use \"Sign in to YouTube\" in Settings -> Streaming Engine to make access reliable."
                                )
                            } else {
                                format!("YouTube playback failed: {msg}")
                            };
                            self.push_error_toast_with_actions(
                                full,
                                vec![
                                    ToastAction::new("retry-youtube", "Retry"),
                                    ToastAction::new("ytdlp-update", "Update yt-dlp"),
                                ],
                            );
                            self.check_ytdlp_update_async(false);
                        } else {
                            self.push_toast(ToastKind::Error, msg);
                        }
                    }
                    _ => {}
                }
            }
            MpvEvent::PropertyChange { name, value, .. } => {
                self.handle_mpv_property(&name, &value);
            }
            MpvEvent::Seek => {
                self.ui.seek_indicator.visible = false;
                self.hide_paused_frame();
                self.schedule_paused_frame_capture(Duration::from_millis(140));
            }
            MpvEvent::ClientMessage { args } => self.handle_mpv_client_message(&args),
            MpvEvent::VideoReconfig | MpvEvent::LogMessage { .. } | MpvEvent::Shutdown => {}
        }
    }

    fn handle_mpv_client_message(&mut self, args: &[String]) {
        let Some(command) = args.first().map(String::as_str) else {
            return;
        };
        match command {
            "hybrid-toggle-fullscreen" => {
                self.pending_fullscreen_toggle = true;
            }
            "hybrid-exit-fullscreen" => {
                if self.ui.mini_player
                    || self.ui.window_maximize_state == WindowMaximizeState::Fullscreen
                {
                    self.pending_fullscreen_exit = true;
                } else {
                    self.ui.close_modals_animated();
                    self.ui.active_dropdown = None;
                    self.ui.bg_accordion_open = false;
                }
            }
            "hybrid-toggle-play" => self.toggle_play(),
            "hybrid-seek-back-5" => self.seek_relative(-(self.ui.seek_step_secs as f64)),
            "hybrid-seek-forward-5" => self.seek_relative(self.ui.seek_step_secs as f64),
            "hybrid-volume-up" => self.adjust_volume(5),
            "hybrid-volume-down" => self.adjust_volume(-5),
            "hybrid-toggle-mute" => self.toggle_mute(),
            "hybrid-cycle-audio" => self.cycle_audio_track(),
            "hybrid-screenshot" => self.take_single_screenshot(None),
            "hybrid-screenshot-png" => self.take_single_screenshot(Some(ScreenshotFormat::Png)),
            "hybrid-unlock-ui" => self.set_locked(false),
            "hybrid-mouse-click" if !self.ui.locked => {
                self.pending_mpv_click_deadline = Some(Instant::now() + Duration::from_millis(160));
            }
            "hybrid-mouse-dblclick" if !self.ui.locked => {
                self.pending_mpv_click_deadline = None;
                if self.ui.double_click_fullscreen {
                    self.pending_fullscreen_toggle = true;
                }
            }
            "hybrid-mouse-back" => self.handle_configured_mouse_screenshot(3),
            "hybrid-mouse-forward" => self.handle_configured_mouse_screenshot(4),
            "hybrid-mouse-mid" => self.handle_configured_mouse_screenshot(1),
            _ => {}
        }
    }

    fn handle_configured_mouse_screenshot(&mut self, button: i32) {
        if self.ui.screenshot_mouse_button == button && self.current_file.is_some() {
            self.take_single_screenshot(None);
        }
    }

    /// Applies mpv's authoritative pause state to every UI mirror of it.
    ///
    /// mpv does not emit a `pause` property-change event when `pause` keeps its value
    /// across a `loadfile`. Callers that start or restore playback must therefore seed
    /// this state themselves, otherwise `ui.playing` can stay `false` while mpv is
    /// actually playing (stale paused-frame drawn over live video, Play icon shown,
    /// audio still running).
    fn apply_pause_ui_state(&mut self, paused: bool) {
        let has_media = self.current_file.is_some() && !self.ui.welcome_active;
        let (playing, center_play, smtc_status) = resolve_pause_ui_state(has_media, paused);
        self.ui.playing = playing;
        self.ui.center_play_visible = center_play;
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
    fn sync_playback_state_from_mpv(&mut self) {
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

    fn handle_mpv_property(&mut self, name: &str, value: &Value) {
        match name {
            "pause" => {
                let paused = value.as_bool().unwrap_or(false);
                self.apply_pause_ui_state(paused);
            }
            "time-pos" => {
                if let Some(t) = value.as_f64() {
                    if !self.is_dragging_progress {
                        self.ui.current_secs = t.max(0.0);
                    }
                    if !self.ui.chapter_times_secs.is_empty() {
                        let pos = self.ui.current_secs;
                        self.ui.current_chapter = self
                            .ui
                            .chapter_times_secs
                            .iter()
                            .enumerate()
                            .rev()
                            .find(|(_, &ct)| pos + 0.05 >= ct)
                            .map(|(i, _)| i);
                    }
                    if let Some(smtc) = &self.smtc {
                        let dur_ms = (self.ui.duration_secs.max(0.0) * 1000.0).round() as i64;
                        let pos_ms = (self.ui.current_secs.max(0.0) * 1000.0).round() as i64;
                        let now = Instant::now();
                        if should_update_smtc_timeline(
                            self.last_smtc_timeline_at,
                            self.last_smtc_timeline_pos_ms,
                            self.last_smtc_timeline_dur_ms,
                            pos_ms,
                            dur_ms,
                            now,
                        ) {
                            let timeline_started = Instant::now();
                            let _ = smtc.set_timeline(SmtcTimeline {
                                start_ms: 0,
                                end_ms: dur_ms,
                                position_ms: pos_ms,
                                min_seek_ms: 0,
                                max_seek_ms: dur_ms,
                            });
                            self.last_smtc_timeline_at = Some(now);
                            self.last_smtc_timeline_pos_ms = pos_ms;
                            self.last_smtc_timeline_dur_ms = dur_ms;
                            perf_probe::timeline_sample(perf_probe::micros_since(timeline_started));
                        }
                    }
                }
            }
            "duration" => {
                if let Some(d) = value.as_f64() {
                    self.ui.duration_secs = d.max(0.0);
                    self.recompute_chapter_positions();
                    if let Some(path) = self.current_file.clone() {
                        let name = self.current_title.clone();
                        self.db.add_history(&path, name.as_deref(), d);
                    }
                }
            }
            "demuxer-cache-state" => {
                if let Some(cache_end) = value.get("cache-end").and_then(|v| v.as_f64()) {
                    if cache_end.is_finite() {
                        let ahead = (cache_end - self.ui.current_secs).max(0.0);
                        self.ui.buffered_secs = cache_end.max(self.ui.current_secs);
                        self.ui.stats_overlay.cache_secs = ahead;
                    }
                }
            }
            "demuxer-cache-duration" => {
                if let Some(c) = value.as_f64() {
                    self.ui.buffered_secs = self.ui.current_secs + c.max(0.0);
                    self.ui.stats_overlay.cache_secs = c.max(0.0);
                }
            }
            "volume" => {
                if let Some(v) = value.as_f64() {
                    let max_v = if self.ui.volume_boost_enabled {
                        200.0
                    } else {
                        100.0
                    };
                    self.ui.volume_pct = v.clamp(0.0, max_v).round() as u32;
                }
            }
            "mute" => {
                if let Some(m) = value.as_bool() {
                    self.ui.muted = m;
                }
            }
            "speed" => {
                if let Some(s) = value.as_f64() {
                    self.ui.speed = s;
                }
            }
            "media-title" => {
                if let Some(title) = value.as_str() {
                    let trimmed = title.trim();
                    if !trimmed.is_empty() {
                        // Parity with Electron (`app.js:1285-1289`): local files always keep their
                        // filename in the titlebar so embedded/copy-pasted MKV title tags or stale
                        // mpv `media-title` events across playlist transitions never overwrite the
                        // active file name.
                        let is_network = self
                            .current_file
                            .as_deref()
                            .is_some_and(|p| normalize_network_media_url(p).is_some());
                        if !self.is_youtube && !is_network {
                            return;
                        }
                        if self.is_youtube {
                            let current_vid =
                                self.current_file.as_deref().and_then(extract_youtube_id);
                            if self.youtube_title_resolved
                                || Self::is_raw_youtube_title_fallback(
                                    trimmed,
                                    current_vid.as_deref(),
                                )
                            {
                                return;
                            }
                        }
                        self.current_title = Some(trimmed.to_string());
                        self.ui.window_title = self.formatted_window_title();
                        self.update_smtc_metadata(trimmed);
                    }
                }
            }
            "paused-for-cache" => {
                if let Some(b) = value.as_bool() {
                    self.ui.loading_visible = b;
                }
            }
            "sub-visibility" => {
                if let Some(vis) = value.as_bool() {
                    self.sub_visible = vis;
                    for t in &mut self.ui.subtitle_tracks {
                        t.selected = vis && Some(t.id) == self.current_sid;
                    }
                }
            }
            "track-list" => self.parse_track_list(value),
            "chapter-list" => self.parse_chapter_list(value),
            "chapter" => {
                self.ui.current_chapter =
                    value
                        .as_i64()
                        .and_then(|c| if c >= 0 { Some(c as usize) } else { None });
            }
            "sid" => {
                self.current_sid = value.as_i64();
            }
            "aid" => {
                self.current_aid = value.as_i64();
            }
            "sub-delay" => {
                if let Some(s) = value.as_f64() {
                    self.ui.subtitle_delay_secs = s;
                }
            }
            "audio-delay" => {
                if let Some(s) = value.as_f64() {
                    self.ui.audio_delay_secs = s;
                }
            }
            "video-params" => {
                if let Some((w, h)) = extract_video_dimensions(value) {
                    self.video_dimensions = Some((w, h));
                    if h > 0 {
                        self.ui.video_aspect_ratio = ((w as f32) / (h as f32)).clamp(0.1, 10.0);
                    }
                    self.ui.stats_overlay.resolution = format!("{w}x{h}");
                }
                if let Some(codec) = value.get("codec").and_then(|v| v.as_str()) {
                    if self.ui.stats_overlay.codec.trim().is_empty() {
                        self.ui.stats_overlay.codec = codec.to_string();
                    }
                }
            }
            "estimated-vf-fps" => {
                if let Some(fps) = value.as_f64() {
                    if fps > 0.0 && fps.is_finite() {
                        self.video_fps = Some(fps.clamp(1.0, 240.0));
                    }
                    self.ui.stats_overlay.fps = format!("{fps:.1}");
                }
            }
            "video-bitrate" => {
                if let Some(bps) = value.as_f64() {
                    if bps > 0.0 {
                        let kbps = bps / 1000.0;
                        self.ui.stats_overlay.bitrate = format!("{kbps:.0} kbps");
                    } else {
                        self.ui.stats_overlay.bitrate = "-".to_string();
                    }
                }
            }
            "video-codec" => {
                if let Some(codec) = value.as_str().filter(|s| !s.is_empty()) {
                    self.ui.stats_overlay.codec = codec.to_string();
                }
            }
            "hwdec-current" => {
                self.ui.stats_overlay.hwdec = value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("no (sw)")
                    .to_string();
            }
            "drop-frame-count" | "frame-drop-count" => {
                if let Some(n) = value.as_u64() {
                    self.vo_dropped_frames = n;
                    self.ui.stats_overlay.dropped_frames = self
                        .vo_dropped_frames
                        .saturating_add(self.decoder_dropped_frames);
                }
            }
            "decoder-frame-drop-count" => {
                if let Some(n) = value.as_u64() {
                    self.decoder_dropped_frames = n;
                    self.ui.stats_overlay.dropped_frames = self
                        .vo_dropped_frames
                        .saturating_add(self.decoder_dropped_frames);
                }
            }
            _ => {}
        }
    }

    fn parse_track_list(&mut self, value: &Value) {
        let Some(arr) = value.as_array() else {
            return;
        };
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.ui.audio_tracks.clear();
        self.ui.subtitle_tracks.clear();

        let mut has_audio = false;
        let mut has_real_video = false;
        let mut has_albumart_video = false;

        let mut audio_idx = 0usize;
        for item in arr {
            let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "audio" {
                has_audio = true;
            } else if kind == "video" {
                let is_albumart = item
                    .get("albumart")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || item.get("image").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_albumart {
                    has_albumart_video = true;
                } else {
                    has_real_video = true;
                }
            }
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lang = item
                .get("lang")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let codec = item.get("codec").and_then(|v| v.as_str()).unwrap_or("");
            let selected = item
                .get("selected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let external = item
                .get("external")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let mt = MediaTrack {
                id,
                lang: lang.clone(),
                title: title.clone(),
                selected,
                external,
            };

            if kind == "audio" {
                audio_idx += 1;
                let lang_name = if !lang.trim().is_empty() {
                    Some(format_language_name(&lang))
                } else {
                    None
                };
                let mut label = if !title.trim().is_empty() {
                    if let Some(ln) = &lang_name {
                        if !title
                            .to_ascii_lowercase()
                            .contains(&ln.to_ascii_lowercase())
                        {
                            format!("{ln} • {title}")
                        } else {
                            title.clone()
                        }
                    } else {
                        title.clone()
                    }
                } else if let Some(ln) = lang_name {
                    ln
                } else {
                    format!("Track {audio_idx}")
                };
                if !codec.is_empty()
                    && !label
                        .to_ascii_lowercase()
                        .contains(&codec.to_ascii_lowercase())
                {
                    label.push_str(&format!(" ({})", codec.to_ascii_uppercase()));
                }
                if selected {
                    self.current_aid = Some(id);
                }
                self.audio_tracks.push(mt);
                self.ui.audio_tracks.push(TrackOption {
                    id,
                    label,
                    lang,
                    selected,
                    external,
                });
            } else if kind == "sub" {
                let base_label = if !title.trim().is_empty() {
                    title.clone()
                } else if !lang.trim().is_empty() {
                    lang.clone()
                } else {
                    format!("Sub {id}")
                };
                let label = if external {
                    format!("{base_label} (ext)")
                } else {
                    base_label
                };
                if selected {
                    self.current_sid = Some(id);
                }
                self.subtitle_tracks.push(mt);
                self.ui.subtitle_tracks.push(TrackOption {
                    id,
                    label,
                    lang,
                    selected: selected && self.sub_visible,
                    external,
                });
            }
        }

        let is_audio_only =
            has_audio && (!has_real_video || (has_albumart_video && !has_real_video));
        self.ui.is_audio_only = is_audio_only;
        if is_audio_only {
            self.loading_pending = false;
            self.loading_started_at = None;
            self.loading_failsafe_at = None;
            self.loading_complete_at = None;
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
            self.video_dimensions = None;
        }
        self.apply_pending_quality_track_restore();
    }

    fn recompute_chapter_positions(&mut self) {
        let dur = self.ui.duration_secs;
        if dur <= 0.0 {
            self.ui.chapter_positions_norm.clear();
            return;
        }
        self.ui.chapter_positions_norm = self
            .ui
            .chapter_times_secs
            .iter()
            .map(|&t| (t / dur).clamp(0.0, 1.0) as f32)
            .collect();
    }

    fn parse_chapter_list(&mut self, value: &Value) {
        let Some(arr) = value.as_array() else {
            return;
        };
        self.ui.chapter_times_secs.clear();
        self.ui.chapter_titles.clear();
        for (idx, c) in arr.iter().enumerate() {
            let Some(t) = c.get("time").and_then(|v| v.as_f64()) else {
                continue;
            };
            if !t.is_finite() || t < 0.0 {
                continue;
            }
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Chapter {}", idx + 1));
            self.ui.chapter_times_secs.push(t);
            self.ui.chapter_titles.push(title);
        }
        self.recompute_chapter_positions();
    }

    fn handle_smtc_command(&mut self, cmd: SmtcCommand) {
        match cmd {
            SmtcCommand::Play => {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.play();
                }
            }
            SmtcCommand::Pause => {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.pause();
                }
            }
            SmtcCommand::Next => self.next_track(),
            SmtcCommand::Previous => self.previous_track(),
            SmtcCommand::FastForward => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(step);
            }
            SmtcCommand::Rewind => {
                let step = self.ui.seek_step_secs as f64;
                self.seek_relative(-step);
            }
            SmtcCommand::Stop => self.stop_playback(),
        }
    }

    pub fn handle_async_msg(&mut self, msg: BridgeAsyncMsg) {
        match msg {
            BridgeAsyncMsg::PausedFrameCaptured { session_id, result } => {
                self.paused_frame_capture_in_flight = false;
                if session_id != self.playback_session_id || self.ui.playing {
                    if let Ok(path) = result {
                        let _ = std::fs::remove_file(path);
                    }
                    return;
                }
                if let Ok(path) = result {
                    let tx = self.async_tx.clone();
                    let generation = self.ui.paused_frame_generation.wrapping_add(1);
                    self.ui.paused_frame_generation = generation;
                    self.rt.spawn(async move {
                        let decoded = tokio::task::spawn_blocking(move || {
                            let bytes = std::fs::read(&path).ok()?;
                            let _ = std::fs::remove_file(&path);
                            let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
                            let (width, height) = image.dimensions();
                            (width > 0 && height > 0).then_some((width, height, image.into_raw()))
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some((width, height, rgba)) = decoded {
                            let _ = tx.send(BridgeAsyncMsg::PausedFrameDecoded {
                                session_id,
                                generation,
                                width,
                                height,
                                rgba,
                            });
                        }
                    });
                }
            }
            BridgeAsyncMsg::PausedFrameDecoded {
                session_id,
                generation,
                width,
                height,
                rgba,
            } => {
                if session_id == self.playback_session_id
                    && generation == self.ui.paused_frame_generation
                    && !self.ui.playing
                    && rgba.len() >= (width as usize) * (height as usize) * 4
                {
                    self.paused_frame_data = Some((width, height, rgba));
                    self.ui.paused_frame_visible = true;
                }
            }
            BridgeAsyncMsg::SingleScreenshotCaptured {
                session_id,
                result,
                decoded,
            } => {
                if session_id == self.playback_session_id {
                    match result {
                        Ok(path) => {
                            self.push_captured_screenshot_with_rgba(path, decoded);
                        }
                        Err(err) => {
                            self.push_toast(ToastKind::Error, format!("Screenshot failed: {err}"))
                        }
                    }
                }
            }
            BridgeAsyncMsg::BurstFrameCaptured { session_id, result } => {
                // Ignore completions from a superseded session: clearing their in-flight
                // flag here would let the new session overlap captures and reuse `seq`.
                if self.burst_session_id.as_deref() == Some(session_id.as_str()) {
                    self.burst_in_flight = false;
                    if result.is_ok() {
                        self.burst_seq = self.burst_seq.saturating_add(1);
                        let count = self.burst_seq as usize;
                        let pts = self
                            .ui
                            .current_secs
                            .is_finite()
                            .then(|| UiState::format_time(self.ui.current_secs));
                        self.ui.set_burst_capture(count, pts);
                    }
                    if self.burst_finalize_pending.as_deref() == Some(session_id.as_str()) {
                        self.burst_finalize_pending = None;
                        self.burst_session_id = None;
                        self.finish_burst_session(&session_id);
                    }
                }
            }
            BridgeAsyncMsg::YoutubePotStatus { active, guard } => {
                if let Some(g) = guard {
                    self.pot_child_guard = Some(g);
                }
                if self.ui.youtube_pot_active != active {
                    self.ui.youtube_pot_active = active;
                    self.youtube_cache.clear();
                    self.refresh_mpv_ytdl_options();
                }
                self.pot_init_resolved = true;
                self.flush_pending_pot_mpv_load();
            }
            BridgeAsyncMsg::MpvPauseResynced(paused) => {
                self.apply_pause_ui_state(paused);
            }
            BridgeAsyncMsg::MpvPropertiesResynced(props) => {
                for (name, value) in props {
                    self.handle_mpv_event(MpvEvent::PropertyChange {
                        name,
                        value,
                        userdata: 0,
                    });
                }
            }
            BridgeAsyncMsg::YoutubeQualitySwitchFailed { session_id, error } => {
                if session_id == self.playback_session_id {
                    self.pending_youtube_quality = None;
                    if self.youtube_quality_switch_in_flight
                        && !self.youtube_quality_switch_fallback_tried
                        && self.is_youtube
                    {
                        self.youtube_quality_switch_fallback_tried = true;
                        self.youtube_quality_switch_deadline =
                            Some(Instant::now() + Duration::from_secs(15));
                        self.current_youtube_quality = "auto".to_string();
                        self.ui.youtube_quality_label = "Auto".to_string();
                        self.push_toast(
                            ToastKind::Info,
                            "Selected quality failed to load, falling back to Auto",
                        );
                        let fmt = build_ytdl_format_with_hdr(
                            "auto",
                            self.current_file.as_deref(),
                            self.video_dimensions,
                            self.hdr_output,
                        );
                        let mpv_opt = self.mpv.as_ref().map(Arc::clone);
                        if let Some(mpv) = mpv_opt {
                            let _ = mpv.set_property_string("ytdl-format", &fmt);
                            if let Some(target_url) = self.current_file.clone() {
                                self.begin_loading();
                                let mpv_clone = Arc::clone(&mpv);
                                let playback_time = self.youtube_quality_switch_time;
                                let tx = self.async_tx.clone();
                                let new_session = self.playback_session_id;
                                let seq =
                                    self.latest_mpv_load_seq.fetch_add(1, Ordering::AcqRel) + 1;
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
                                            let _ = tx.send(
                                                BridgeAsyncMsg::YoutubeQualitySwitchFailed {
                                                    session_id: new_session,
                                                    error: format!(
                                                        "Failed to reload stream: {err}"
                                                    ),
                                                },
                                            );
                                        }
                                    }
                                });
                            }
                        }
                        return;
                    }
                    self.youtube_quality_switch_in_flight = false;
                    self.youtube_quality_switch_fallback_tried = false;
                    self.youtube_quality_switch_deadline = None;
                    self.youtube_quality_switch_restore = None;
                    self.pending_quality_restore_tracks = None;
                    self.finish_loading(true);
                    self.push_toast(ToastKind::Error, error);
                    self.reset_to_idle_state();
                }
            }
            BridgeAsyncMsg::ClipFinished { export_id, result } => {
                if export_id != 0
                    && self.active_clip_export.as_ref().map(|e| e.export_id) != Some(export_id)
                {
                    return;
                }
                self.active_clip_export = None;
                self.ui.clip_export_in_flight = false;
                self.clip_start_secs = None;
                self.clip_started_at = None;
                let prev_elapsed = self.ui.clip_stop_elapsed_secs;
                self.ui.begin_clip_stop_save(0);
                if prev_elapsed > 0.0 {
                    self.ui.clip_stop_elapsed_secs = prev_elapsed;
                }
                self.ui.recording_indicator = RecordingIndicatorMode::Saved {
                    label_frames: false,
                };
                match result {
                    Ok(clip) => {
                        self.ui.anim.trigger_recording_saved();
                        let name = clip
                            .output_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("clip");
                        self.push_toast(ToastKind::Info, format!("Clip saved: {name}"));
                    }
                    Err(ClipError::Cancelled) => {
                        self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                    }
                    Err(err) => {
                        self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                        let err_str = err.to_string();
                        let message = if err_str.trim().is_empty() {
                            "Clip export failed".to_string()
                        } else {
                            err_str
                        };
                        self.push_toast(ToastKind::Error, message);
                    }
                }
            }
            BridgeAsyncMsg::YoutubeInfoReady {
                session_id,
                video_id,
                used_fallback,
                result,
            } => {
                if !self.is_youtube || session_id != self.playback_session_id {
                    return;
                }
                let current_vid = self.current_file.as_deref().and_then(extract_youtube_id);
                if current_vid.as_deref() != Some(video_id.as_str()) {
                    return;
                }
                let probe_failed = match &result {
                    Err(_) => true,
                    Ok(info) => info.error.is_some() || info.heights.is_empty(),
                };
                if probe_failed && !used_fallback && !self.yt_use_fallback_extractor {
                    if let Some(url) = self.current_file.clone() {
                        self.fetch_youtube_info_async_with_fallback(video_id, url, true);
                        return;
                    }
                }
                self.ui.youtube_qualities_loading = false;
                if let Ok(info) = result {
                    if info.error.is_none() {
                        self.youtube_heights = info.heights;
                        if !self.youtube_quality_switch_in_flight
                            && self.current_youtube_quality != "auto"
                            && self.current_youtube_quality != "audio"
                            && !self
                                .youtube_heights
                                .iter()
                                .any(|h| h.to_string() == self.current_youtube_quality)
                        {
                            self.current_youtube_quality = "auto".to_string();
                            self.ui.youtube_quality_label = "Auto".to_string();
                            if let Some(mpv) = &self.mpv {
                                let fmt = build_ytdl_format_with_hdr(
                                    "auto",
                                    self.current_file.as_deref(),
                                    self.video_dimensions,
                                    self.hdr_output,
                                );
                                let _ = mpv.set_property_string("ytdl-format", &fmt);
                            }
                        }
                        self.ui.is_live_stream =
                            info.is_live || info.live_status.as_deref() == Some("is_live");
                        if let Some(uploader) = info.uploader.filter(|u| !u.trim().is_empty()) {
                            self.current_uploader = Some(uploader);
                        }
                        if let Some(title) = info.title.filter(|t| !t.trim().is_empty()) {
                            self.youtube_title_resolved = true;
                            self.current_title = Some(title.clone());
                            self.update_smtc_metadata(&title);
                        }
                        self.ui.window_title = self.formatted_window_title();
                    }
                }
                self.ui.youtube_quality_options = self.youtube_quality_options();
            }
            BridgeAsyncMsg::YoutubePlaylistReady {
                request_id,
                source_url,
                entries,
            } => {
                if request_id != self.youtube_playlist_request_id
                    || self.active_youtube_playlist_url.as_deref() != Some(source_url.as_str())
                    || !self.is_youtube
                {
                    return;
                }
                let current_id = extract_youtube_id(&source_url);
                let mut items: Vec<PlaylistItem> = entries
                    .into_iter()
                    .map(|entry| {
                        let mut item = PlaylistItem::from_path(&entry.url, true);
                        item.title = entry
                            .title
                            .filter(|title| !title.trim().is_empty())
                            .unwrap_or_else(|| entry.id.clone());
                        item.duration = entry
                            .duration
                            .filter(|d| d.is_finite() && *d >= 0.0)
                            .map(|d| d as u64);
                        item
                    })
                    .collect();
                if let Some(id) = current_id.as_deref() {
                    if !items
                        .iter()
                        .any(|item| extract_youtube_id(&item.path).as_deref() == Some(id))
                    {
                        items.insert(0, PlaylistItem::from_path(&source_url, true));
                    }
                }
                if items.is_empty() {
                    return;
                }
                self.playlist.items = items;
                let target_idx = current_id
                    .as_deref()
                    .and_then(|id| {
                        self.playlist
                            .items
                            .iter()
                            .position(|item| extract_youtube_id(&item.path).as_deref() == Some(id))
                    })
                    .unwrap_or(0);
                self.playlist.current_index = if current_id.is_some() {
                    target_idx as isize
                } else {
                    -1
                };
                self.playlist.set_shuffle(self.playlist.shuffle);
                self.sync_playlist_to_ui();
                if current_id.is_none() {
                    self.play_playlist_index(0);
                }
                let count = self.playlist.items.len();
                self.push_toast(
                    ToastKind::Info,
                    format!(
                        "Loaded {count} playlist item{}",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
            BridgeAsyncMsg::YoutubePlaylistFailed {
                request_id,
                source_url,
            } => {
                if request_id != self.youtube_playlist_request_id
                    || self.active_youtube_playlist_url.as_deref() != Some(source_url.as_str())
                    || !self.is_youtube
                {
                    return;
                }
                if self.playlist.items.is_empty() {
                    let item = PlaylistItem::from_path(&source_url, true);
                    self.playlist.add_item(item);
                    self.sync_playlist_to_ui();
                    self.play_playlist_index(0);
                }
            }
            BridgeAsyncMsg::YtdlpVersionResolved(ver) => {
                if let Some(v) = ver.filter(|s| !s.trim().is_empty()) {
                    self.ui.ytdlp_version = v;
                }
            }
            BridgeAsyncMsg::YtdlpBackgroundUpdateChecked(check) => {
                if let Some(cur) = check
                    .current_version
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    self.ui.ytdlp_version = cur.to_string();
                }
                self.ui.ytdlp_update_available = check.has_update;
                self.ui.ytdlp_latest_version = check.latest_version.clone();
                if check.has_update {
                    self.ui.ytdlp_status_text = format!(
                        "Update available: {} -> {}",
                        check.current_version.as_deref().unwrap_or("bundled"),
                        check.latest_version.as_deref().unwrap_or("latest")
                    );
                    let id = self.next_toast_id;
                    self.next_toast_id += 1;
                    let mut toast =
                        ToastItem::new(id, ToastKind::UpdateAvailable, "yt-dlp update available");
                    toast.version_tag = check.latest_version;
                    self.ui.push_toast(toast);
                } else if let Some(err) = check.error.as_deref() {
                    if !self.ui.ytdlp_updating {
                        self.ui.ytdlp_status_text = format!("Update check failed: {err}");
                    }
                } else if check.current_version.is_some() && check.latest_version.is_some() {
                    self.ui.ytdlp_status_text = format!(
                        "Up to date ({})",
                        check.current_version.as_deref().unwrap_or("ready")
                    );
                }
            }
            BridgeAsyncMsg::YtdlpUpdateChecked(res) => {
                self.ui.ytdlp_checking = false;
                match res {
                    Ok(check) => {
                        if let Some(cur) = check
                            .current_version
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                        {
                            self.ui.ytdlp_version = cur.to_string();
                        }
                        self.ui.ytdlp_update_available = check.has_update;
                        self.ui.ytdlp_latest_version = check.latest_version.clone();
                        if !self.ui.ytdlp_updating {
                            self.ui.ytdlp_status_text = if check.has_update {
                                format!(
                                    "Update available: {} -> {}",
                                    check.current_version.as_deref().unwrap_or("bundled"),
                                    check.latest_version.as_deref().unwrap_or("latest")
                                )
                            } else if let Some(err) = check.error.as_deref() {
                                format!("Update check failed: {err}")
                            } else {
                                format!(
                                    "Up to date ({})",
                                    check.current_version.as_deref().unwrap_or("ready")
                                )
                            };
                        }
                        if check.has_update {
                            let id = self.next_toast_id;
                            self.next_toast_id += 1;
                            let mut toast = ToastItem::new(
                                id,
                                ToastKind::UpdateAvailable,
                                "yt-dlp update available",
                            );
                            toast.version_tag = check.latest_version;
                            self.ui.push_toast(toast);
                        }
                    }
                    Err(err) => {
                        if !self.ui.ytdlp_updating {
                            self.ui.ytdlp_status_text = format!("Update check failed: {err}");
                        }
                    }
                }
            }
            BridgeAsyncMsg::YtdlpUpdateInstalled(res) => {
                self.ui.ytdlp_updating = false;
                match res {
                    Ok(ver) => {
                        self.ui.ytdlp_update_available = false;
                        self.ui.ytdlp_latest_version = None;
                        if !ver.trim().is_empty() && ver != "latest" {
                            self.ui.ytdlp_version = ver.clone();
                        }
                        self.ui
                            .toasts
                            .retain(|t| t.kind != ToastKind::UpdateAvailable);
                        self.ui.ytdlp_status_text = format!("Updated to {ver}");
                        self.push_toast(
                            ToastKind::UpdateSuccess,
                            format!("yt-dlp updated to {ver}"),
                        );
                        self.youtube_cache.clear();
                        let updated_bin = self.resolve_ytdlp_bin();
                        if let (Some(mpv), Some(bin_path)) = (&self.mpv, updated_bin.as_deref()) {
                            let _ = mpv.set_ytdl_path(Some(bin_path));
                        }
                        self.refresh_mpv_ytdl_options();
                    }
                    Err(err) => {
                        for t in &mut self.ui.toasts {
                            if t.kind == ToastKind::UpdateAvailable {
                                t.downloading = false;
                            }
                        }
                        self.ui.ytdlp_status_text = format!("Update failed: {err}");
                        self.push_toast(ToastKind::Error, format!("yt-dlp update failed: {err}"));
                    }
                }
            }
            BridgeAsyncMsg::YoutubeAuthStatus { text, finishing } => {
                if let Some(win) = &self.auth_window {
                    win.set_finishing(finishing);
                    win.set_status(text);
                }
            }
            BridgeAsyncMsg::YoutubeAuthFinished(res) => {
                self.ui.youtube_auth_in_flight = false;
                if let Some(win) = self.auth_window.take() {
                    win.close();
                }
                self.auth_controller = None;
                self.refresh_youtube_cookie_state();
                match res {
                    Ok(true) => {
                        // If the user signed out while the completion message was in
                        // flight, the cookie file is already gone; don't claim success.
                        if self.ui.youtube_signed_in {
                            self.youtube_cache.clear();
                            self.refresh_mpv_ytdl_options();
                            self.push_toast_with_ttl(
                                ToastKind::Info,
                                "YouTube account linked \u{2014} cookies saved and auto-refresh from now on",
                                5.0,
                            );
                        }
                    }
                    Ok(false) => {
                        // Oracle only raises `youtube:signin-success` after a logged-in
                        // session; an aborted sign-in closes silently.
                    }
                    Err(err) => {
                        self.push_toast(ToastKind::Error, format!("YouTube sign-in failed: {err}"));
                    }
                }
            }
            BridgeAsyncMsg::YoutubeAuthBlocked => {
                self.push_toast(
                    ToastKind::Error,
                    "Google blocked the sign-in window. Please try signing in again.",
                );
            }
            BridgeAsyncMsg::YoutubeCookiesRefreshed(state) => {
                if state.logged_in {
                    self.refresh_youtube_cookie_state();
                    self.youtube_cache.clear();
                    self.refresh_mpv_ytdl_options();
                }
            }
            BridgeAsyncMsg::YoutubeBrowserImportFinished(res) => {
                self.ui.youtube_import_in_flight = false;
                self.refresh_youtube_cookie_state();
                if res.success {
                    self.youtube_cache.clear();
                    self.refresh_mpv_ytdl_options();
                    let browser = res.browser.as_deref().unwrap_or("browser");
                    self.push_toast(
                        ToastKind::Info,
                        format!("Imported YouTube cookies from {browser}"),
                    );
                } else {
                    let err = res
                        .error
                        .unwrap_or_else(|| "Could not import browser cookies".to_string());
                    self.push_toast(ToastKind::Error, err);
                }
            }
            BridgeAsyncMsg::ThumbnailReady { .. } => {}
            BridgeAsyncMsg::SeekThumbnailDecoded {
                cache_key,
                width,
                height,
                rgba,
            } => {
                self.pending_seek_thumbs.remove(&cache_key);
                if width > 0 && height > 0 && rgba.len() >= (width * height * 4) as usize {
                    if !self.decoded_seek_thumbs.contains_key(&cache_key) {
                        self.seek_thumb_order.push_back(cache_key.clone());
                    }
                    self.decoded_seek_thumbs
                        .insert(cache_key, (width, height, rgba));
                    while self.decoded_seek_thumbs.len() > 64 {
                        if let Some(old) = self.seek_thumb_order.pop_front() {
                            self.decoded_seek_thumbs.remove(&old);
                        }
                    }
                    if self.has_local_seek_thumbnails() {
                        let was_has_frame = self.ui.hover_thumb_has_frame;
                        let is_hovering = self.ui.hover_thumb_norm.is_some();
                        if is_hovering {
                            self.ui.hover_thumb_has_frame = true;
                            if !was_has_frame {
                                self.ui.anim.trigger_hover_thumb_in();
                            }
                        }
                        self.ui.hover_thumb_loading = self
                            .ui
                            .hover_thumb_norm
                            .is_some_and(|n| self.is_seek_thumb_pending(n));
                    }
                }
            }
            BridgeAsyncMsg::SeekThumbnailFailed { cache_key } => {
                self.pending_seek_thumbs.remove(&cache_key);
                self.ui.hover_thumb_loading = self
                    .ui
                    .hover_thumb_norm
                    .is_some_and(|n| self.is_seek_thumb_pending(n));
            }
            BridgeAsyncMsg::ScreenshotImageDecoded {
                key,
                width,
                height,
                rgba,
            } => {
                self.pending_screenshots.remove(&key);
                self.cache_decoded_screenshot(key, width, height, rgba);
            }
            BridgeAsyncMsg::ScreenshotImageFailed { key } => {
                self.pending_screenshots.remove(&key);
            }
            BridgeAsyncMsg::BurstFinalized { session_id, result } => {
                // Drop finalizes from a previous video so its burst frames cannot
                // repopulate the new video's screenshot delete/restore history.
                if session_id != self.playback_session_id {
                    return;
                }
                for f in result.files {
                    if !self
                        .session_screenshots
                        .iter()
                        .any(|s| s.file_path == f.file_path)
                    {
                        self.record_captured_screenshot(f.file_path);
                    }
                }
                // Do not clobber a newer active burst if the user started another burst before finalize completed.
                if self.burst_session_id.is_some() {
                    return;
                }
                if result.count == 0 {
                    self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
                    self.take_single_screenshot(None);
                } else if self.clip_started_at.is_some() {
                    let unit = if result.count == 1 { "frame" } else { "frames" };
                    self.push_toast(ToastKind::Info, format!("Saved {} {unit}", result.count));
                } else {
                    self.ui.recording_saved_frame_count = result.count;
                    self.ui.recording_indicator =
                        RecordingIndicatorMode::Saved { label_frames: true };
                    self.ui.anim.trigger_recording_saved();
                }
            }
            BridgeAsyncMsg::SmtcCommand(cmd) => self.handle_smtc_command(cmd),
            BridgeAsyncMsg::NetworkUrlClassified {
                url,
                classification,
            } => match classification {
                hybrid_core::network::NetworkUrlClassification::Private => {
                    if self.confirm_private_network_stream() {
                        self.open_url_or_path_confirmed(&url);
                    }
                }
                hybrid_core::network::NetworkUrlClassification::NotNetworkOrPublic => {
                    self.open_url_or_path_confirmed(&url);
                }
                hybrid_core::network::NetworkUrlClassification::Unresolved
                | hybrid_core::network::NetworkUrlClassification::NeedsDnsLookup => {
                    self.push_toast(
                        ToastKind::Error,
                        "Could not resolve stream host — check your network connection",
                    );
                }
            },
            BridgeAsyncMsg::Toast { kind, message } => self.push_toast(kind, message),
        }
    }

    fn update_smtc_metadata(&self, title: &str) {
        if let Some(smtc) = &self.smtc {
            let is_audio_only = self.current_file.as_deref().is_some_and(|p| {
                let lower = p.to_ascii_lowercase();
                [
                    ".mp3", ".flac", ".wav", ".aac", ".ogg", ".m4a", ".wma", ".opus", ".aiff",
                    ".alac",
                ]
                .iter()
                .any(|ext| lower.ends_with(ext))
            });
            let subtitle_or_artist = self
                .current_uploader
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_default();
            let thumbnail_path = self
                .session_screenshots
                .last()
                .map(|s| s.file_path.to_string_lossy().into_owned())
                .or_else(|| {
                    crate::cli::locate_asset_icon("icon.png")
                        .map(|p| p.to_string_lossy().into_owned())
                });
            let _ = smtc.set_metadata(&SmtcMetadata {
                title: title.to_string(),
                subtitle_or_artist,
                thumbnail_path,
                is_audio_only,
            });
        }
    }

    /// Clears screenshot delete/restore history when the playback source changes so
    /// screenshots from the previous video cannot be previewed, deleted, or restored
    /// during the next video.
    fn reset_screenshot_session(&mut self) {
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

    fn record_captured_screenshot(&mut self, path: PathBuf) -> String {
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

    fn cache_decoded_screenshot(&mut self, key: String, width: u32, height: u32, rgba: Vec<u8>) {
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

    fn push_captured_screenshot_with_rgba(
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
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.frame_step();
                }
                self.schedule_paused_frame_capture(Duration::from_millis(40));
                self.push_toast(ToastKind::Info, "Frame →");
            }
            "frame-backward" => {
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
                    "Hybrid Player v12.6.0 — Next-gen media player",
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

    /// Cancels any in-flight FFmpeg clip export and waits (bounded) for the child process tree
    /// and partial temp file cleanup to finish so exiting never leaves a corrupt partial clip.
    pub fn cancel_and_drain_active_clip_export(&mut self) {
        let Some(mut active) = self.active_clip_export.take() else {
            return;
        };
        if let Some(tx) = active.cancel_tx.take() {
            let _ = tx.send(());
        }
        let (lock, cvar) = &*active.done;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut finished = false;
        if let Ok(mut done) = lock.lock() {
            loop {
                if *done {
                    finished = true;
                    break;
                }
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                match cvar.wait_timeout(done, rem) {
                    Ok((guard, _)) => done = guard,
                    Err(_) => break,
                }
            }
        }
        if !finished {
            active.handle.abort();
        }
        self.ui.recording_indicator = RecordingIndicatorMode::Hidden;
    }

    /// Saves resume/DB state, cancels in-flight clip export, shuts down mpv, and flags exit.
    pub fn shutdown_for_exit(&mut self) {
        self.cancel_and_drain_active_clip_export();
        self.flush_eq_debounce();
        self.flush_subtitle_delay_persist();
        if self.gridmotion_zoom_save_deadline.take().is_some() {
            self.persist_bg_control_pref(WelcomeBackgroundKind::Gridmotion);
        }
        self.save_current_resume_position();
        self.save_db();
        if let Some(mpv) = &self.mpv {
            mpv.shutdown();
        }
        self.quit_requested = true;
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
                let px = (12.0 + rx * 52.0).round().clamp(12.0, 64.0) as u32;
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
                let paths = pick_native_paths(FileDialogKind::Subtitle, self.owner_hwnd);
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
                let paths = pick_native_paths(FileDialogKind::GridmotionImages, self.owner_hwnd);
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
                if let Some(dir) = pick_native_paths(FileDialogKind::Folder, self.owner_hwnd)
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

    pub fn set_subtitle_delay(&mut self, secs: f64) {
        let next = secs.clamp(SUBTITLE_SYNC_MIN_SEC, SUBTITLE_SYNC_MAX_SEC);
        self.ui.subtitle_delay_secs = next;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_delay(next);
        }
        if self.current_file.is_some() {
            self.schedule_subtitle_delay_persist();
        }
    }

    fn schedule_subtitle_delay_persist(&mut self) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        let value = subtitle_sec_to_ms(self.ui.subtitle_delay_secs) as f64;
        self.sub_delay_persist = Some((Instant::now() + Duration::from_millis(120), path, value));
    }

    pub fn flush_subtitle_delay_persist(&mut self) {
        if let Some((_, path, value)) = self.sub_delay_persist.take() {
            self.db.save_subtitle_delay(&path, value);
            self.save_db();
        }
    }

    pub fn set_subtitle_font_size(&mut self, px: u32) {
        let px = px.clamp(12, 96);
        self.ui.subtitle_font_size = px;
        self.subtitle_style.font_size = px as u16;
        if let Some(mpv) = &self.mpv {
            self.apply_subtitle_style_to_mpv(mpv);
        }
        self.db.preferences.set("subFontSize", &json!(px));
        self.save_db();
    }

    pub fn set_subtitle_bg_opacity(&mut self, opacity: f64) {
        let clamped = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            hybrid_core::tracks::DEFAULT_SUBTITLE_BG_OPACITY
        };
        let pct = (clamped * 100.0).round() as u32;
        self.ui.subtitle_bg_opacity_pct = pct;
        self.subtitle_style.bg_opacity = (pct as f64) / 100.0;
        if let Some(mpv) = &self.mpv {
            self.apply_subtitle_style_to_mpv(mpv);
        }
        self.db
            .preferences
            .set("subBgOpacity", &json!(self.subtitle_style.bg_opacity));
        self.save_db();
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

    fn apply_quality_switch_playback_restore(&mut self) {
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

    fn apply_pending_quality_track_restore(&mut self) {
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

    pub fn cycle_eq_preset(&mut self) {
        let presets = EqualizerPreset::BUILTIN_PRESETS;
        let idx = presets
            .iter()
            .position(|p| *p == self.equalizer.preset)
            .map(|i| (i + 1) % presets.len())
            .unwrap_or(0);
        self.set_eq_preset(presets[idx]);
    }

    pub fn apply_speed_preset(&mut self, idx: usize) {
        if let Some(&rate) = SPEED_PRESETS.get(idx) {
            self.set_speed(rate);
        }
    }

    fn persist_gridmotion_custom_pictures(&mut self) {
        let aspect_str = match self.ui.gridmotion_cfg.aspect_ratio {
            GridAspectRatio::Ratio16x9 => "16:9",
            GridAspectRatio::Ratio1x1 => "1:1",
            GridAspectRatio::Ratio3x4 => "3:4",
            GridAspectRatio::Ratio4x3 => "4:3",
            GridAspectRatio::Auto => "auto",
        };
        let c = self.ui.gridmotion_cfg.gradient_color;
        let hex = format!(
            "#{:02x}{:02x}{:02x}",
            (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        );
        let raw = json!({
            "autoMove": self.ui.gridmotion_cfg.auto_move,
            "scale": self.ui.gridmotion_cfg.scale,
            "aspectRatio": aspect_str,
            "speed": self.ui.gridmotion_cfg.speed,
            "maxMove": self.ui.gridmotion_cfg.max_move,
            "gradientColor": hex,
            "customPictures": self.gridmotion_custom_pictures,
        })
        .to_string();
        self.db.preferences.bg_opts_gridmotion = Some(raw);
        self.save_db();
    }

    pub fn commit_shortcut_rebind(&mut self, action_id: &str, raw_combo: &str) {
        let mut mgr = ShortcutManager::default();
        mgr.apply_custom_shortcuts(&self.ui.custom_shortcuts);
        if let Ok(outcome) = mgr.set_shortcut(action_id, raw_combo) {
            let overrides = mgr.get_custom_overrides();
            self.ui.custom_shortcuts = overrides.clone();
            self.db
                .preferences
                .set("customShortcuts", &json!(overrides));
            self.save_db();
            let msg = if let Some(displaced) = &outcome.displaced_action_label {
                format!(
                    "Shortcut '{}' set to {} (unbound from \"{}\")",
                    outcome.label, outcome.display_combo, displaced
                )
            } else {
                format!(
                    "Shortcut '{}' set to {}",
                    outcome.label, outcome.display_combo
                )
            };
            self.push_toast(ToastKind::Info, msg);
        }
        self.ui.recording_shortcut_id = None;
        self.ui.recording_shortcut_preview = None;
    }

    pub fn reset_single_shortcut(&mut self, action_id: &str) {
        let mut mgr = ShortcutManager::default();
        mgr.apply_custom_shortcuts(&self.ui.custom_shortcuts);
        let default_combo = ShortcutManager::get_default_binding(action_id);
        if mgr.set_shortcut(action_id, default_combo).is_ok() {
            let overrides = mgr.get_custom_overrides();
            self.ui.custom_shortcuts = overrides.clone();
            self.db
                .preferences
                .set("customShortcuts", &json!(overrides));
            self.save_db();
        }
        if self.ui.recording_shortcut_id.as_deref() == Some(action_id) {
            self.ui.recording_shortcut_id = None;
        }
    }

    pub fn reset_all_shortcuts(&mut self) {
        self.ui.custom_shortcuts.clear();
        self.ui.recording_shortcut_id = None;
        self.db.preferences.set(
            "customShortcuts",
            &json!(std::collections::BTreeMap::<String, String>::new()),
        );
        self.save_db();
        self.push_toast(ToastKind::Info, "All shortcuts reset to defaults");
    }

    pub fn reset_current_bg_effect(&mut self) {
        let q = self.ui.welcome_quality;
        match self.ui.welcome_background {
            WelcomeBackgroundKind::Dither => {
                self.ui.dither_cfg = DitherWavesConfig::for_quality(q);
                self.db.preferences.bg_opts_dither = None;
            }
            WelcomeBackgroundKind::Particles => {
                self.ui.particles_cfg = ParticlesConfig::for_quality(q);
                self.db.preferences.bg_opts_particles = None;
            }
            WelcomeBackgroundKind::Faulty => {
                self.ui.faulty_cfg = FaultyTerminalConfig::for_quality(q);
                self.db.preferences.bg_opts_faulty = None;
            }
            WelcomeBackgroundKind::Gridmotion => {
                self.ui.gridmotion_cfg = GridMotionConfig::for_quality(q);
                self.db.preferences.bg_opts_gridmotion = None;
            }
            WelcomeBackgroundKind::None => {}
        }
        self.save_db();
        self.push_toast(ToastKind::Info, "Welcome effect settings reset");
    }

    pub fn current_bg_control_range_value(&self, ctrl_id: &str) -> Option<f32> {
        match ctrl_id {
            "bgDitherSpeed" => Some(self.ui.dither_cfg.wave_speed),
            "bgDitherFrequency" => Some(self.ui.dither_cfg.wave_frequency),
            "bgDitherAmplitude" => Some(self.ui.dither_cfg.wave_amplitude),
            "bgDitherPixelSize" => Some(self.ui.dither_cfg.pixel_size),
            "bgDitherColorNum" => Some(self.ui.dither_cfg.color_num),
            "bgParticlesCount" => Some(self.ui.particles_cfg.particle_count as f32),
            "bgParticlesSpeed" => Some(self.ui.particles_cfg.speed),
            "bgParticlesSpread" => Some(self.ui.particles_cfg.particle_spread),
            "bgParticlesSize" => Some(self.ui.particles_cfg.particle_base_size),
            "bgFaultyScale" => Some(self.ui.faulty_cfg.scale),
            "bgFaultyGlitch" => Some(self.ui.faulty_cfg.glitch_amount),
            "bgFaultyScanlines" => Some(self.ui.faulty_cfg.scanline_intensity),
            "bgFaultyFlicker" => Some(self.ui.faulty_cfg.flicker_amount),
            "bgFaultyAberration" => Some(self.ui.faulty_cfg.chromatic_aberration),
            "bgFaultyCurvature" => Some(self.ui.faulty_cfg.curvature),
            "bgFaultyBrightness" => Some(self.ui.faulty_cfg.brightness),
            "bgGridmotionScale" => Some(self.ui.gridmotion_cfg.scale),
            "bgGridmotionSpeed" => Some(self.ui.gridmotion_cfg.speed),
            "bgGridmotionMaxMove" => Some(self.ui.gridmotion_cfg.max_move),
            _ => None,
        }
    }

    pub fn set_bg_control_value(&mut self, ctrl_id: &str, value: f32) -> bool {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return false;
        };
        let BgControlInputType::Range { min, max, .. } = desc.input_type else {
            return false;
        };
        let lo = min.parse::<f32>().unwrap_or(0.0);
        let hi = max.parse::<f32>().unwrap_or(1.0);
        let span = (hi - lo).max(1e-6);
        let rx = ((value - lo) / span).clamp(0.0, 1.0);
        self.set_bg_control_ratio(ctrl_id, rx);
        true
    }

    pub fn set_bg_control_ratio(&mut self, ctrl_id: &str, rx: f32) {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return;
        };
        let BgControlInputType::Range { min, max, step } = desc.input_type else {
            self.step_bg_control(ctrl_id);
            return;
        };
        let lo = min.parse::<f32>().unwrap_or(0.0);
        let hi = max.parse::<f32>().unwrap_or(1.0);
        let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
        let steps = ((rx.clamp(0.0, 1.0) * (hi - lo)) / st).round();
        let val = (((lo + steps * st) * 1000.0).round() / 1000.0).clamp(lo, hi);

        match ctrl_id {
            "bgDitherSpeed" => self.ui.dither_cfg.wave_speed = val,
            "bgDitherFrequency" => self.ui.dither_cfg.wave_frequency = val,
            "bgDitherAmplitude" => self.ui.dither_cfg.wave_amplitude = val,
            "bgDitherPixelSize" => self.ui.dither_cfg.pixel_size = val,
            "bgDitherColorNum" => self.ui.dither_cfg.color_num = val,
            "bgParticlesCount" => self.ui.particles_cfg.particle_count = val.round() as u32,
            "bgParticlesSpeed" => self.ui.particles_cfg.speed = val,
            "bgParticlesSpread" => self.ui.particles_cfg.particle_spread = val,
            "bgParticlesSize" => self.ui.particles_cfg.particle_base_size = val,
            "bgFaultyScale" => self.ui.faulty_cfg.scale = val,
            "bgFaultyGlitch" => self.ui.faulty_cfg.glitch_amount = val,
            "bgFaultyScanlines" => self.ui.faulty_cfg.scanline_intensity = val,
            "bgFaultyFlicker" => self.ui.faulty_cfg.flicker_amount = val,
            "bgFaultyAberration" => self.ui.faulty_cfg.chromatic_aberration = val,
            "bgFaultyCurvature" => self.ui.faulty_cfg.curvature = val,
            "bgFaultyBrightness" => self.ui.faulty_cfg.brightness = val,
            "bgGridmotionScale" => self.ui.gridmotion_cfg.scale = val,
            "bgGridmotionSpeed" => self.ui.gridmotion_cfg.speed = val,
            "bgGridmotionMaxMove" => self.ui.gridmotion_cfg.max_move = val,
            _ => return,
        }
        self.persist_bg_control_pref(desc.bg);
    }

    pub fn step_bg_control(&mut self, ctrl_id: &str) {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return;
        };
        let step_range = |cur: f32| -> f32 {
            if let BgControlInputType::Range { min, max, step } = desc.input_type {
                let lo = min.parse::<f32>().unwrap_or(0.0);
                let hi = max.parse::<f32>().unwrap_or(1.0);
                let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                let next = cur + st;
                if next > hi + st * 0.25 {
                    lo
                } else {
                    (((next * 1000.0).round()) / 1000.0).clamp(lo, hi)
                }
            } else {
                cur
            }
        };
        let cycle_color = |cur: [f32; 3]| -> [f32; 3] {
            const PALETTE: [[f32; 3]; 5] = [
                [0.502, 0.502, 0.502],
                [1.0, 1.0, 1.0],
                [0.655, 0.937, 0.620],
                [0.231, 0.510, 0.965],
                [0.0, 0.0, 0.0],
            ];
            let idx = PALETTE
                .iter()
                .position(|c| {
                    (c[0] - cur[0]).abs() < 0.05
                        && (c[1] - cur[1]).abs() < 0.05
                        && (c[2] - cur[2]).abs() < 0.05
                })
                .map(|i| (i + 1) % PALETTE.len())
                .unwrap_or(0);
            PALETTE[idx]
        };

        match ctrl_id {
            "bgDitherSpeed" => {
                self.ui.dither_cfg.wave_speed = step_range(self.ui.dither_cfg.wave_speed)
            }
            "bgDitherFrequency" => {
                self.ui.dither_cfg.wave_frequency = step_range(self.ui.dither_cfg.wave_frequency);
            }
            "bgDitherAmplitude" => {
                self.ui.dither_cfg.wave_amplitude = step_range(self.ui.dither_cfg.wave_amplitude);
            }
            "bgDitherColor" => {
                self.ui.dither_cfg.wave_color = cycle_color(self.ui.dither_cfg.wave_color)
            }
            "bgDitherBgColor" => {
                self.ui.dither_cfg.bg_color = cycle_color(self.ui.dither_cfg.bg_color)
            }
            "bgDitherPixelSize" => {
                self.ui.dither_cfg.pixel_size = step_range(self.ui.dither_cfg.pixel_size)
            }
            "bgDitherColorNum" => {
                self.ui.dither_cfg.color_num = step_range(self.ui.dither_cfg.color_num)
            }
            "bgParticlesCount" => {
                self.ui.particles_cfg.particle_count =
                    step_range(self.ui.particles_cfg.particle_count as f32).round() as u32;
            }
            "bgParticlesSpeed" => {
                self.ui.particles_cfg.speed = step_range(self.ui.particles_cfg.speed)
            }
            "bgParticlesSpread" => {
                self.ui.particles_cfg.particle_spread =
                    step_range(self.ui.particles_cfg.particle_spread);
            }
            "bgParticlesColor" => {
                let first = self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]);
                self.ui.particles_cfg.particle_colors = vec![cycle_color(first)];
            }
            "bgParticlesSize" => {
                self.ui.particles_cfg.particle_base_size =
                    step_range(self.ui.particles_cfg.particle_base_size);
            }
            "bgParticlesAlpha" => {
                self.ui.particles_cfg.alpha_particles = !self.ui.particles_cfg.alpha_particles;
            }
            "bgFaultyScale" => self.ui.faulty_cfg.scale = step_range(self.ui.faulty_cfg.scale),
            "bgFaultyGlitch" => {
                self.ui.faulty_cfg.glitch_amount = step_range(self.ui.faulty_cfg.glitch_amount)
            }
            "bgFaultyScanlines" => {
                self.ui.faulty_cfg.scanline_intensity =
                    step_range(self.ui.faulty_cfg.scanline_intensity);
            }
            "bgFaultyFlicker" => {
                self.ui.faulty_cfg.flicker_amount = step_range(self.ui.faulty_cfg.flicker_amount)
            }
            "bgFaultyAberration" => {
                self.ui.faulty_cfg.chromatic_aberration =
                    step_range(self.ui.faulty_cfg.chromatic_aberration);
            }
            "bgFaultyCurvature" => {
                self.ui.faulty_cfg.curvature = step_range(self.ui.faulty_cfg.curvature)
            }
            "bgFaultyTint" => self.ui.faulty_cfg.tint = cycle_color(self.ui.faulty_cfg.tint),
            "bgFaultyBrightness" => {
                self.ui.faulty_cfg.brightness = step_range(self.ui.faulty_cfg.brightness)
            }
            "bgGridmotionAutoMove" => {
                self.ui.gridmotion_cfg.auto_move = !self.ui.gridmotion_cfg.auto_move;
            }
            "bgGridmotionScale" => {
                self.ui.gridmotion_cfg.scale = step_range(self.ui.gridmotion_cfg.scale)
            }
            "bgGridmotionAspectRatio" => {
                self.ui.gridmotion_cfg.aspect_ratio = match self.ui.gridmotion_cfg.aspect_ratio {
                    GridAspectRatio::Ratio16x9 => GridAspectRatio::Ratio1x1,
                    GridAspectRatio::Ratio1x1 => GridAspectRatio::Ratio3x4,
                    GridAspectRatio::Ratio3x4 => GridAspectRatio::Ratio4x3,
                    GridAspectRatio::Ratio4x3 => GridAspectRatio::Auto,
                    GridAspectRatio::Auto => GridAspectRatio::Ratio16x9,
                };
            }
            "bgGridmotionSpeed" => {
                self.ui.gridmotion_cfg.speed = step_range(self.ui.gridmotion_cfg.speed)
            }
            "bgGridmotionMaxMove" => {
                self.ui.gridmotion_cfg.max_move = step_range(self.ui.gridmotion_cfg.max_move)
            }
            "bgGridmotionGradientColor" => {
                self.ui.gridmotion_cfg.gradient_color =
                    cycle_color(self.ui.gridmotion_cfg.gradient_color);
            }
            _ => return,
        }
        self.persist_bg_control_pref(desc.bg);
    }

    fn persist_bg_control_pref(&mut self, bg: WelcomeBackgroundKind) {
        let rgb_to_hex = |rgb: [f32; 3]| -> String {
            format!(
                "#{:02x}{:02x}{:02x}",
                (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            )
        };

        if self.ui.welcome_quality != QualityTier::Custom {
            self.ui.welcome_quality = QualityTier::Custom;
            self.db.preferences.set("welcomeQuality", &json!("custom"));
        }

        match bg {
            WelcomeBackgroundKind::Dither => {
                let raw = json!({
                    "speed": self.ui.dither_cfg.wave_speed,
                    "frequency": self.ui.dither_cfg.wave_frequency,
                    "amplitude": self.ui.dither_cfg.wave_amplitude,
                    "color": rgb_to_hex(self.ui.dither_cfg.wave_color),
                    "bgColor": rgb_to_hex(self.ui.dither_cfg.bg_color),
                    "pixelSize": self.ui.dither_cfg.pixel_size.round() as u32,
                    "colorNum": self.ui.dither_cfg.color_num.round() as u32,
                })
                .to_string();
                self.db.preferences.bg_opts_dither = Some(raw);
            }
            WelcomeBackgroundKind::Particles => {
                let first_col = self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]);
                let raw = json!({
                    "count": self.ui.particles_cfg.particle_count,
                    "speed": self.ui.particles_cfg.speed,
                    "spread": self.ui.particles_cfg.particle_spread,
                    "color": rgb_to_hex(first_col),
                    "size": self.ui.particles_cfg.particle_base_size,
                    "alpha": self.ui.particles_cfg.alpha_particles,
                })
                .to_string();
                self.db.preferences.bg_opts_particles = Some(raw);
            }
            WelcomeBackgroundKind::Faulty => {
                let raw = json!({
                    "scale": self.ui.faulty_cfg.scale,
                    "glitch": self.ui.faulty_cfg.glitch_amount,
                    "scanlines": self.ui.faulty_cfg.scanline_intensity,
                    "flicker": self.ui.faulty_cfg.flicker_amount,
                    "aberration": self.ui.faulty_cfg.chromatic_aberration,
                    "curvature": self.ui.faulty_cfg.curvature,
                    "tint": rgb_to_hex(self.ui.faulty_cfg.tint),
                    "brightness": self.ui.faulty_cfg.brightness,
                })
                .to_string();
                self.db.preferences.bg_opts_faulty = Some(raw);
            }
            WelcomeBackgroundKind::Gridmotion => {
                let aspect_str = match self.ui.gridmotion_cfg.aspect_ratio {
                    GridAspectRatio::Ratio16x9 => "16:9",
                    GridAspectRatio::Ratio1x1 => "1:1",
                    GridAspectRatio::Ratio3x4 => "3:4",
                    GridAspectRatio::Ratio4x3 => "4:3",
                    GridAspectRatio::Auto => "auto",
                };
                let raw = json!({
                    "autoMove": self.ui.gridmotion_cfg.auto_move,
                    "scale": self.ui.gridmotion_cfg.scale,
                    "aspectRatio": aspect_str,
                    "speed": self.ui.gridmotion_cfg.speed,
                    "maxMove": self.ui.gridmotion_cfg.max_move,
                    "gradientColor": rgb_to_hex(self.ui.gridmotion_cfg.gradient_color),
                    "customPictures": self.gridmotion_custom_pictures,
                })
                .to_string();
                self.db.preferences.bg_opts_gridmotion = Some(raw);
            }
            WelcomeBackgroundKind::None => {}
        }
        self.save_db();
    }

    pub fn set_focused_input(&mut self, field: Option<FocusedTextField>) {
        self.focused_input = field;
        self.ui.text_field_focus(field);
    }

    fn sync_playlist_search_from_ui(&mut self, field: FocusedTextField) {
        if field == FocusedTextField::PlaylistSearch {
            self.playlist.search_query = self.ui.playlist.search_query.clone();
        }
    }

    pub fn persist_playlist_width(&mut self) {
        let w = self.ui.playlist.width_px as f64;
        if w.is_finite() && self.db.preferences.set("playlistWidthPx", &json!(w)) {
            self.db_save_deadline = Some(Instant::now() + Duration::from_millis(120));
        }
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

    pub fn open_file_dialog(&mut self, multi: bool, replace_playlist: bool) {
        let kind = if multi {
            FileDialogKind::MediaMulti
        } else {
            FileDialogKind::MediaSingle
        };
        let paths = pick_native_paths(kind, self.owner_hwnd);
        if !paths.is_empty() {
            self.ui.close_modals_animated();
            self.open_files(&paths, replace_playlist, true);
        }
    }

    pub fn open_folder_dialog(&mut self) {
        let paths = pick_native_paths(FileDialogKind::Folder, self.owner_hwnd);
        if !paths.is_empty() {
            self.open_files(&paths, true, true);
        }
    }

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

    pub fn toggle_play(&mut self) {
        if self.current_file.is_none() || self.ui.welcome_active {
            return;
        }
        if let Some(mpv) = &self.mpv {
            if let Ok(paused) = mpv.toggle_pause() {
                self.ui.playing = !paused;
                self.ui.center_play_visible = false;
            }
        } else {
            self.ui.playing = !self.ui.playing;
            self.ui.center_play_visible = false;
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

    fn clear_playback_ui_state(&mut self, window_title: &str) {
        self.flush_subtitle_delay_persist();
        self.burst_session_id = None;
        self.burst_in_flight = false;
        self.burst_finalize_pending = None;
        self.burst_seq = 0;
        self.ui.ab_loop = AbLoopState::Off;
        self.ui.playing = false;
        self.ui.center_play_visible = false;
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
            self.save_db();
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

    pub fn toggle_dropdown(&mut self, kind: DropdownKind) {
        self.ui.active_color_picker = None;
        self.ui.dropdown_scroll_y = 0.0;
        let opening = self.ui.active_dropdown != Some(kind);
        if kind == DropdownKind::YoutubeQuality {
            if opening
                && self.is_youtube
                && self.youtube_heights.is_empty()
                && !self.ui.youtube_qualities_loading
            {
                self.youtube_probe_deadline = None;
                if let Some(url) = self.current_file.clone() {
                    if let Some(vid) = extract_youtube_id(&url) {
                        self.fetch_youtube_info_async(vid, url);
                    }
                }
            }
            self.ui.youtube_quality_options = self.youtube_quality_options();
        }
        if !opening {
            self.ui.active_dropdown = None;
        } else {
            self.ui.active_dropdown = Some(kind);
        }
    }

    pub fn apply_dropdown_option(&mut self, idx: usize) {
        let Some(kind) = self.ui.active_dropdown.take() else {
            return;
        };
        match kind {
            DropdownKind::SettingsTheme => {
                const THEMES: [(ThemeMode, &str); 3] = [
                    (ThemeMode::Dark, "dark"),
                    (ThemeMode::Oled, "oled"),
                    (ThemeMode::Light, "light"),
                ];
                if let Some(&(mode, key)) = THEMES.get(idx) {
                    self.ui.theme = mode;
                    self.db.preferences.set("theme", &json!(key));
                    self.save_db();
                }
            }
            DropdownKind::SettingsMotion => {
                const PROFILES: [(MotionProfile, &str); 3] = [
                    (MotionProfile::Reduced, "reduced"),
                    (MotionProfile::Balanced, "balanced"),
                    (MotionProfile::Showcase, "showcase"),
                ];
                if let Some(&(prof, key)) = PROFILES.get(idx) {
                    self.ui.motion_profile = prof;
                    self.db.preferences.set("motionProfile", &json!(key));
                    self.save_db();
                }
            }
            DropdownKind::SettingsSeekStep => {
                const STEPS: [u32; 3] = [3, 5, 10];
                if let Some(&step) = STEPS.get(idx) {
                    self.ui.seek_step_secs = step;
                    self.db.preferences.set("seekStep", &json!(step));
                    self.save_db();
                }
            }
            DropdownKind::SettingsScreenshotFormat => {
                const FORMATS: [&str; 3] = ["jpg", "png", "webp"];
                if let Some(&fmt_str) = FORMATS.get(idx) {
                    self.ui.screenshot_format = fmt_str.to_string();
                    self.db.preferences.set("screenshotFormat", &json!(fmt_str));
                    if let Some(mpv) = &self.mpv {
                        let fmt = ScreenshotFormat::from_str_lossy(fmt_str)
                            .unwrap_or(ScreenshotFormat::Jpg);
                        let _ = mpv.set_screenshot_format(fmt);
                    }
                    self.save_db();
                }
            }
            DropdownKind::SettingsMouseScreenshot => {
                const BTNS: [i32; 4] = [3, 4, 1, -1];
                if let Some(&btn) = BTNS.get(idx) {
                    self.ui.set_screenshot_mouse_button(btn);
                    self.db
                        .preferences
                        .set("screenshotMouseButton", &json!(btn));
                    self.save_db();
                }
            }
            DropdownKind::EqPreset => {
                if let Some(&preset) = EqualizerPreset::BUILTIN_PRESETS.get(idx) {
                    self.set_eq_preset(preset);
                } else if idx == EqualizerPreset::BUILTIN_PRESETS.len() {
                    self.equalizer.preset = EqualizerPreset::Custom;
                    self.ui.equalizer = self.equalizer.clone();
                    self.apply_and_persist_equalizer();
                }
            }
            DropdownKind::YoutubeQuality => {
                let options = if !self.ui.youtube_quality_options.is_empty() {
                    self.ui.youtube_quality_options.clone()
                } else {
                    self.youtube_quality_options()
                };
                if let Some(q) = options.get(idx).cloned() {
                    self.apply_youtube_quality(&q);
                }
            }
            DropdownKind::MiniPlayerSubtitles => {
                if idx == 0 {
                    self.handle_hit_target(&HitTarget::SubtitleTrackSelect(-1));
                } else if let Some(id) = self.ui.subtitle_tracks.get(idx - 1).map(|t| t.id) {
                    self.handle_hit_target(&HitTarget::SubtitleTrackSelect(id));
                }
            }
            DropdownKind::BgGridmotionAspectRatio => {
                const RATIOS: [GridAspectRatio; 5] = [
                    GridAspectRatio::Ratio16x9,
                    GridAspectRatio::Ratio1x1,
                    GridAspectRatio::Ratio3x4,
                    GridAspectRatio::Ratio4x3,
                    GridAspectRatio::Auto,
                ];
                if let Some(&ar) = RATIOS.get(idx) {
                    self.ui.gridmotion_cfg.aspect_ratio = ar;
                    self.persist_bg_control_pref(WelcomeBackgroundKind::Gridmotion);
                }
            }
        }
    }

    pub(crate) fn current_color_picker_rgb(&self) -> [f32; 3] {
        match self.ui.active_color_picker.as_ref() {
            Some(ColorPickerTarget::Accent) => {
                parse_hex_rgb(&self.ui.accent_hex).unwrap_or([0.231, 0.510, 0.965])
            }
            Some(ColorPickerTarget::SubtitleFontColor) => {
                parse_hex_rgb(&self.ui.subtitle_font_color).unwrap_or([1.0, 1.0, 1.0])
            }
            Some(ColorPickerTarget::SubtitleBgColor) => {
                parse_hex_rgb(&self.ui.subtitle_bg_color).unwrap_or([0.0, 0.0, 0.0])
            }
            Some(ColorPickerTarget::BgControl(id)) => match id.as_str() {
                "bgDitherColor" => self.ui.dither_cfg.wave_color,
                "bgDitherBgColor" => self.ui.dither_cfg.bg_color,
                "bgParticlesColor" => self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]),
                "bgFaultyTint" => self.ui.faulty_cfg.tint,
                "bgGridmotionGradientColor" => self.ui.gridmotion_cfg.gradient_color,
                _ => [1.0, 1.0, 1.0],
            },
            None => [1.0, 1.0, 1.0],
        }
    }

    pub fn toggle_color_picker(&mut self, target: ColorPickerTarget) {
        self.ui.active_dropdown = None;
        if self.ui.active_color_picker.as_ref() == Some(&target) {
            self.ui.active_color_picker = None;
        } else {
            self.ui.active_color_picker = Some(target);
            let rgb = self.current_color_picker_rgb();
            let (h, s, _v) = rgb_to_hsv(rgb);
            if s > 1e-3 {
                self.ui.color_picker_hue = h;
            }
        }
    }

    fn apply_color_picker_rgb(&mut self, rgb: [f32; 3]) {
        let Some(target) = self.ui.active_color_picker.clone() else {
            return;
        };
        let clamped = [
            rgb[0].clamp(0.0, 1.0),
            rgb[1].clamp(0.0, 1.0),
            rgb[2].clamp(0.0, 1.0),
        ];
        let hex = format!(
            "#{:02x}{:02x}{:02x}",
            (clamped[0] * 255.0).round() as u8,
            (clamped[1] * 255.0).round() as u8,
            (clamped[2] * 255.0).round() as u8,
        );
        match target {
            ColorPickerTarget::Accent => {
                self.ui.accent_hex = hex.clone();
                self.db.preferences.set("accentColor", &json!(hex));
                self.save_db();
            }
            ColorPickerTarget::SubtitleFontColor => {
                self.ui.subtitle_font_color = hex.clone();
                self.subtitle_style.font_color = hex.clone();
                if let Some(mpv) = &self.mpv {
                    self.apply_subtitle_style_to_mpv(mpv);
                }
                self.db.preferences.set("subFontColor", &json!(hex));
                self.save_db();
            }
            ColorPickerTarget::SubtitleBgColor => {
                self.ui.subtitle_bg_color = hex.clone();
                self.subtitle_style.bg_color = hex.clone();
                if let Some(mpv) = &self.mpv {
                    self.apply_subtitle_style_to_mpv(mpv);
                }
                self.db.preferences.set("subBgColor", &json!(hex));
                self.save_db();
            }
            ColorPickerTarget::BgControl(id) => {
                let bg = match id.as_str() {
                    "bgDitherColor" => {
                        self.ui.dither_cfg.wave_color = clamped;
                        WelcomeBackgroundKind::Dither
                    }
                    "bgDitherBgColor" => {
                        self.ui.dither_cfg.bg_color = clamped;
                        WelcomeBackgroundKind::Dither
                    }
                    "bgParticlesColor" => {
                        self.ui.particles_cfg.particle_colors = vec![clamped];
                        WelcomeBackgroundKind::Particles
                    }
                    "bgFaultyTint" => {
                        self.ui.faulty_cfg.tint = clamped;
                        WelcomeBackgroundKind::Faulty
                    }
                    "bgGridmotionGradientColor" => {
                        self.ui.gridmotion_cfg.gradient_color = clamped;
                        WelcomeBackgroundKind::Gridmotion
                    }
                    _ => return,
                };
                self.persist_bg_control_pref(bg);
            }
        }
    }

    pub fn apply_color_picker_swatch(&mut self, idx: usize) {
        if let Some(&hex) = hybrid_ui::state::COLOR_PICKER_SWATCHES.get(idx) {
            if let Some(rgb) = parse_hex_rgb(hex) {
                let (h, s, _) = rgb_to_hsv(rgb);
                if s > 1e-3 {
                    self.ui.color_picker_hue = h;
                }
                self.apply_color_picker_rgb(rgb);
            }
        }
    }

    pub fn apply_color_picker_spectrum(&mut self, rx: f32, ry: f32) {
        let s = rx.clamp(0.0, 1.0);
        let v = (1.0 - ry).clamp(0.0, 1.0);
        let rgb = hsv_to_rgb(self.ui.color_picker_hue, s, v);
        self.apply_color_picker_rgb(rgb);
    }

    pub fn apply_color_picker_channel(&mut self, ch: u8, rx: f32) {
        let rx = rx.clamp(0.0, 1.0);
        let mut rgb = self.current_color_picker_rgb();
        if ch == 0 {
            let hue = rx * 360.0;
            self.ui.color_picker_hue = hue;
            let (_, s, v) = rgb_to_hsv(rgb);
            rgb = hsv_to_rgb(hue, s.max(0.01), v.max(0.01));
        } else {
            let idx = (ch - 1).min(2) as usize;
            rgb[idx] = rx;
            let (h, s, _) = rgb_to_hsv(rgb);
            if s > 1e-3 {
                self.ui.color_picker_hue = h;
            }
        }
        self.apply_color_picker_rgb(rgb);
    }

    pub fn toggle_playlist(&mut self) {
        self.ui.active_dropdown = None;
        self.ui.active_color_picker = None;
        self.ui.playlist.open = !self.ui.playlist.open;
        if self.ui.playlist.open {
            // The playlist drawer and the Welcome Effects drawer are independent
            // surfaces: opening the queue must not dismiss or reset background
            // settings. Both are composed side-by-side by the layout.
            self.ui.anim.trigger_playlist_in();
        } else {
            self.ui.anim.trigger_playlist_out();
        }
    }

    pub fn toggle_modal(&mut self, modal: ModalId) {
        if modal == ModalId::BgSettings && !self.ui.welcome_active {
            if self.ui.active_modal == Some(ModalId::BgSettings) {
                self.ui.close_modals_animated();
            }
            self.ui.bg_accordion_open = false;
            return;
        }
        if self.ui.active_modal == Some(modal) {
            self.ui.close_modals_animated();
        } else {
            if modal == ModalId::Settings {
                self.ui.settings_scroll_y = 0.0;
                self.ui.shortcut_scroll_y = 0.0;
            } else if modal == ModalId::BgSettings {
                self.ui.bg_settings_scroll_y = 0.0;
            }
            self.ui.open_modal_animated(modal);
        }
    }

    pub fn scroll_settings_modal(&mut self, delta_px: f32) {
        if self.ui.active_modal == Some(ModalId::Settings) && delta_px.is_finite() {
            let max_scroll = hybrid_ui::layout::settings_scroll_max(&self.ui);
            self.ui.settings_scroll_y =
                (self.ui.settings_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }

    pub fn scroll_bg_settings_modal(&mut self, delta_px: f32) {
        if self.ui.active_modal == Some(ModalId::BgSettings) && delta_px.is_finite() {
            let max_scroll = hybrid_ui::layout::bg_settings_scroll_max(&self.ui);
            self.ui.bg_settings_scroll_y =
                (self.ui.bg_settings_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }

    pub fn scroll_compact_modal(&mut self, delta_px: f32) {
        if matches!(
            self.ui.active_modal,
            Some(ModalId::Equalizer | ModalId::Subtitles | ModalId::Audio)
        ) && delta_px.is_finite()
        {
            let max_scroll = hybrid_ui::layout::modal_scroll_max(&self.ui);
            self.ui.modal_scroll_y = (self.ui.modal_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }

    pub fn set_eq_band(&mut self, idx: usize, gain_db: f64) {
        self.eq_debounce_deadline = None;
        self.equalizer.set_band(idx, gain_db);
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }

    pub fn set_eq_band_debounced(&mut self, idx: usize, gain_db: f64) {
        self.equalizer.set_band(idx, gain_db);
        self.ui.equalizer = self.equalizer.clone();
        self.eq_debounce_deadline = Some(Instant::now() + Duration::from_millis(100));
    }

    pub fn flush_eq_debounce(&mut self) {
        if self.eq_debounce_deadline.take().is_some() {
            self.apply_and_persist_equalizer();
        }
    }

    pub fn set_eq_preset(&mut self, preset: EqualizerPreset) {
        self.eq_debounce_deadline = None;
        self.equalizer.apply_preset(preset);
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }

    pub fn reset_equalizer(&mut self) {
        self.eq_debounce_deadline = None;
        self.equalizer = EqualizerState::default();
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }

    fn apply_and_persist_equalizer(&mut self) {
        let af = self.equalizer.mpv_af_value();
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property_string("af", &af);
        }
        self.db
            .preferences
            .set("equalizerPreset", &json!(self.equalizer.preset.as_str()));
        self.db
            .preferences
            .set("equalizerBands", &json!(self.equalizer.bands.to_vec()));
        self.save_db();
    }

    pub fn toggle_subtitles_visibility(&mut self) {
        if self.subtitle_tracks.is_empty() {
            self.push_toast(ToastKind::Info, "No subtitles available");
            return;
        }
        let visible = !self.sub_visible;
        self.sub_visible = visible;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_visibility(visible);
        }
        for t in &mut self.ui.subtitle_tracks {
            t.selected = visible && Some(t.id) == self.current_sid;
        }
    }

    pub fn cycle_audio_track(&mut self) {
        if self.audio_tracks.is_empty() {
            self.push_toast(ToastKind::Info, "No audio tracks found");
            return;
        }
        if self.audio_tracks.len() == 1 && !self.subtitle_tracks.is_empty() {
            let visible = !self.sub_visible;
            self.sub_visible = visible;
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_sub_visibility(visible);
            }
            self.push_toast(
                ToastKind::Info,
                if visible {
                    "Subtitles On (Subs)"
                } else {
                    "Subtitles Off"
                },
            );
            return;
        }
        if self.audio_tracks.len() == 1 && self.subtitle_tracks.is_empty() {
            self.push_toast(
                ToastKind::Info,
                "No alternate audio or subtitle tracks found",
            );
            return;
        }
        if let Some(next) = next_audio_track(&self.audio_tracks, self.current_aid).cloned() {
            self.current_aid = Some(next.id);
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_audio(&next.id.to_string());
            }
        }
    }

    pub fn cycle_subtitle_track(&mut self) {
        match next_subtitle_track(&self.subtitle_tracks, self.current_sid).cloned() {
            Some(next) => {
                self.current_sid = Some(next.id);
                self.sub_visible = true;
                for t in &mut self.ui.subtitle_tracks {
                    t.selected = t.id == next.id;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_sub(&next.id.to_string());
                    let _ = mpv.set_sub_visibility(true);
                }
            }
            None => {
                self.current_sid = None;
                self.sub_visible = false;
                for t in &mut self.ui.subtitle_tracks {
                    t.selected = false;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_sub_visibility(false);
                }
            }
        }
    }

    pub fn apply_subs_dubs_preset(&mut self, mode: SubsDubsMode) {
        let Some(sel) = select_subs_dubs_mode(&self.audio_tracks, &self.subtitle_tracks, mode)
        else {
            return;
        };
        if let Some(aid) = sel.audio_track_id {
            self.current_aid = Some(aid);
            for t in &mut self.ui.audio_tracks {
                t.selected = t.id == aid;
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_audio(&aid.to_string());
            }
        }
        self.current_sid = sel.subtitle_track_id;
        self.sub_visible = sel.subtitle_visible;
        for t in &mut self.ui.subtitle_tracks {
            t.selected = sel.subtitle_visible && Some(t.id) == sel.subtitle_track_id;
        }
        if let Some(mpv) = &self.mpv {
            if let Some(sid) = sel.subtitle_track_id {
                let _ = mpv.set_sub(&sid.to_string());
            }
            let _ = mpv.set_sub_visibility(sel.subtitle_visible);
        }
    }

    pub fn adjust_subtitle_delay(&mut self, delta_sec: f64) {
        let next = (self.ui.subtitle_delay_secs + delta_sec)
            .clamp(SUBTITLE_SYNC_MIN_SEC, SUBTITLE_SYNC_MAX_SEC);
        let rounded = (next * 100.0).round() / 100.0;
        self.push_toast(ToastKind::Info, format!("Subtitle delay: {rounded:+.1}s"));
        self.ui.subtitle_delay_secs = next;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_delay(next);
        }
        if self.current_file.is_some() {
            self.schedule_subtitle_delay_persist();
        }
    }

    pub fn reset_audio_delay(&mut self) {
        self.ui.audio_delay_secs = 0.0;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_audio_delay(0.0);
        }
    }

    pub fn adjust_audio_delay(&mut self, delta_ms: i64) {
        let cur_ms = (self.ui.audio_delay_secs * 1000.0).round() as i64;
        let next_ms = clamp_audio_sync_ms(cur_ms + delta_ms);
        let next_sec = (next_ms as f64) / 1000.0;
        self.ui.audio_delay_secs = next_sec;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_audio_delay(next_sec);
        }
    }

    pub fn cycle_ab_loop(&mut self) {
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

    pub fn take_single_screenshot(&mut self, fmt_override: Option<ScreenshotFormat>) {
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

    fn finish_burst_session(&mut self, session_id: &str) {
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

    fn move_file_with_cross_volume_fallback(src: &std::path::Path, dst: &std::path::Path) -> bool {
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

    pub fn update_gridmotion_scale_from_wheel(&mut self, new_scale: f32) {
        let rounded = (new_scale.clamp(0.4, 1.4) * 100.0).round() / 100.0;
        if (rounded - self.ui.gridmotion_cfg.scale).abs() > 1e-4 {
            self.ui.gridmotion_cfg.scale = rounded;
            if self.ui.welcome_quality != QualityTier::Custom {
                self.ui.welcome_quality = QualityTier::Custom;
                self.db.preferences.set("welcomeQuality", &json!("custom"));
            }
            self.gridmotion_zoom_save_deadline = Some(Instant::now() + Duration::from_millis(300));
        }
    }

    pub fn set_welcome_background(&mut self, kind: WelcomeBackgroundKind) {
        if kind == WelcomeBackgroundKind::Faulty && self.ui.welcome_background != kind {
            self.ui.faulty_cfg.page_load_progress = 0.0;
        }
        self.ui.welcome_background = kind;
        let key = match kind {
            WelcomeBackgroundKind::Dither => "dither",
            WelcomeBackgroundKind::Particles => "particles",
            WelcomeBackgroundKind::Faulty => "faulty",
            WelcomeBackgroundKind::Gridmotion => "gridmotion",
            WelcomeBackgroundKind::None => "none",
        };
        self.db.preferences.set("welcomeBackground", &json!(key));
        self.save_db();
    }

    pub fn set_welcome_quality(&mut self, tier: QualityTier) {
        self.ui.welcome_quality = tier;
        let key = match tier {
            QualityTier::Low => "low",
            QualityTier::Medium => "medium",
            QualityTier::High => "high",
            QualityTier::Custom => "custom",
        };
        self.db.preferences.set("welcomeQuality", &json!(key));
        self.apply_saved_bg_configs_to_ui();
        self.save_db();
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
        let Some(src) = pick_native_paths(FileDialogKind::CookiesTxt, self.owner_hwnd)
            .into_iter()
            .next()
        else {
            return;
        };
        let Ok(content) = std::fs::read_to_string(&src) else {
            self.push_toast(ToastKind::Error, "Failed to read selected cookies file");
            return;
        };
        let header: String = content.chars().take(512).collect();
        let header_lower = header.to_ascii_lowercase();
        let looks_like_cookies = header_lower.contains("# netscape http cookie file")
            || header_lower.contains("# http cookie file")
            || has_youtube_cookie_lines(&content);
        if !looks_like_cookies {
            self.push_toast(ToastKind::Error, "Not a valid Netscape cookies.txt file");
            return;
        }
        let _ = std::fs::create_dir_all(&self.user_data_dir);
        let dest = get_cookie_file_path(&self.user_data_dir);
        if let Err(err) = std::fs::write(&dest, content) {
            self.push_toast(
                ToastKind::Error,
                format!("Failed to save cookies.txt: {err}"),
            );
            return;
        }
        self.refresh_youtube_cookie_state();
        self.youtube_cache.clear();
        self.refresh_mpv_ytdl_options();
        self.push_toast(ToastKind::Info, "Imported YouTube cookies.txt");
    }

    // ─── Seekbar Hover Thumbnails & Screenshot Image Decoding ────────────────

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

fn decode_image_file_rgba(path: &std::path::Path) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h, img.into_raw()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDialogKind {
    MediaSingle,
    MediaMulti,
    Folder,
    Subtitle,
    GridmotionImages,
    CookiesTxt,
}

impl FileDialogKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::MediaSingle => "Open Media File",
            Self::MediaMulti => "Open Multiple Media Files",
            Self::Folder => "Open Folder",
            Self::Subtitle => "Load Subtitle File",
            Self::GridmotionImages => "Select Background Images",
            Self::CookiesTxt => "Import cookies.txt",
        }
    }

    pub fn is_folder(self) -> bool {
        matches!(self, Self::Folder)
    }

    pub fn is_multi(self) -> bool {
        matches!(self, Self::MediaMulti | Self::GridmotionImages)
    }
}

/// Returns Win32 `COMDLG_FILTERSPEC` `(name, semicolon-separated pattern)` pairs matching
/// Electron `main.js:58-63, 111-118`, `ipc-handlers.js:1089-1091`, and `settings.js:229`.
pub fn build_file_dialog_filters(kind: FileDialogKind) -> Vec<(&'static str, &'static str)> {
    match kind {
        FileDialogKind::MediaSingle | FileDialogKind::MediaMulti => vec![
            (
                "Media Files",
                "*.mp4;*.mkv;*.avi;*.mov;*.webm;*.flv;*.m4v;*.wmv;*.mpg;*.mpeg;*.ts;*.m2ts;*.mts;*.vob;*.ogv;*.3gp;*.mp3;*.flac;*.wav;*.aac;*.ogg;*.m4a;*.wma;*.opus;*.aiff;*.alac;*.m3u;*.m3u8;*.pls;*.mpd",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::Folder => Vec::new(),
        FileDialogKind::Subtitle => vec![
            (
                "Subtitle Files",
                "*.srt;*.vtt;*.ass;*.ssa;*.sub;*.idx;*.sup",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::GridmotionImages => vec![
            (
                "Image Files",
                "*.png;*.jpg;*.jpeg;*.webp;*.gif;*.bmp;*.avif;*.svg;*.ico;*.tif;*.tiff",
            ),
            ("All Files", "*.*"),
        ],
        FileDialogKind::CookiesTxt => vec![("cookies.txt", "*.txt")],
    }
}

#[cfg(windows)]
fn pick_native_paths(kind: FileDialogKind, owner_hwnd: Option<isize>) -> Vec<PathBuf> {
    // NOTE: this must run on the thread that owns `owner_hwnd` (the winit UI
    // thread) and pump messages modally while open. Running a modal dialog
    // on a spawned thread while the UI thread blocks in `join()` (not
    // pumping) deadlocks — the dialog never appears and the main window is
    // ghosted as "(Not Responding)".
    //
    // VLC on Windows uses the native Explorer file dialog. Prefer it here
    // too: it gives users the familiar sidebar, breadcrumb bar, live search,
    // thumbnails, and shell namespace (This PC, drives, network). The custom
    // GDI picker is only a fallback for the rare case where the shell dialog
    // cannot be created (for example COM/shell failures).
    let owner = owner_hwnd
        .filter(|&h| h != 0)
        .map(|h| windows::Win32::Foundation::HWND(h as *mut std::ffi::c_void));
    let _paint_guard = hybrid_win32_shell::ModalDialogPaintGuard::enter(owner);
    match pick_native_paths_shell(kind, owner_hwnd) {
        Some(paths) => paths,
        None => pick_custom_paths(kind, owner_hwnd).unwrap_or_default(),
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct PickerDialogPlacement {
    title: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// The shell persists dialog placement, and a saved maximized state makes the
/// picker cover the whole screen. VLC opens a normal centered window, so watch
/// for our dialog while `Show` pumps its modal loop and restore that size.
#[cfg(windows)]
fn spawn_picker_dialog_placer(
    placement: PickerDialogPlacement,
) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, IsWindow, IsZoomed, SetWindowPos, ShowWindowAsync,
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
    };

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_thread = std::sync::Arc::clone(&stop);
    let _ = std::thread::Builder::new()
        .name("hybrid-picker-place".to_string())
        .spawn(move || {
            let class: Vec<u16> = "#32770\0".encode_utf16().collect();
            let title: Vec<u16> = placement.title.encode_utf16().chain(Some(0)).collect();
            let pid = unsafe { GetCurrentProcessId() };

            let mut target = None;
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if stop_thread.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(hwnd) =
                    unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr())) }
                {
                    let mut window_pid = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
                    }
                    if window_pid == pid {
                        target = Some(hwnd);
                        break;
                    }
                }
            }
            let Some(hwnd) = target else {
                return;
            };

            let apply = || unsafe {
                // Use async cross-thread window positioning so the watcher thread can never
                // deadlock against the UI thread's modal shell dialog loop.
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    placement.x,
                    placement.y,
                    placement.width,
                    placement.height,
                    SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            };

            std::thread::sleep(std::time::Duration::from_millis(400));
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            apply();

            // The shell may re-apply a saved maximized state while its content
            // initializes; check once more after it has settled.
            std::thread::sleep(std::time::Duration::from_millis(700));
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() && IsZoomed(hwnd).as_bool() {
                    apply();
                }
            }
        });
    stop
}

#[cfg(windows)]
unsafe fn picker_dialog_placement(
    owner: Option<windows::Win32::Foundation::HWND>,
    title: &str,
) -> PickerDialogPlacement {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let dpi = owner.map(|h| GetDpiForWindow(h)).unwrap_or(96).max(96);
    let scale = dpi as f32 / 96.0;
    let mut width = (1000.0 * scale).round() as i32;
    let mut height = (680.0 * scale).round() as i32;

    let mut work = RECT::default();
    let mut have_work = false;
    if let Some(owner) = owner {
        let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            work = info.rcWork;
            have_work = true;
        }
    }
    if !have_work {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }

    let margin = (24.0 * scale).round() as i32;
    let work_w = (work.right - work.left).max(0);
    let work_h = (work.bottom - work.top).max(0);
    let max_w = (work_w - margin * 2).max(1);
    let max_h = (work_h - margin * 2).max(1);
    let min_w = 320.min(max_w);
    let min_h = 240.min(max_h);
    width = width.clamp(min_w, max_w.max(min_w));
    height = height.clamp(min_h, max_h.max(min_h));

    let mut center_x = (work.left + work.right) / 2;
    let mut center_y = (work.top + work.bottom) / 2;
    if let Some(owner) = owner {
        let mut owner_rect = RECT::default();
        if GetWindowRect(owner, &mut owner_rect).is_ok() {
            center_x = (owner_rect.left + owner_rect.right) / 2;
            center_y = (owner_rect.top + owner_rect.bottom) / 2;
        }
    }

    let min_x = work.left + margin;
    let max_x = (work.right - width - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - height - margin).max(min_y);

    PickerDialogPlacement {
        title: title.to_string(),
        x: (center_x - width / 2).clamp(min_x, max_x),
        y: (center_y - height / 2).clamp(min_y, max_y),
        width,
        height,
    }
}

#[cfg(windows)]
fn pick_native_paths_shell(
    kind: FileDialogKind,
    owner_hwnd: Option<isize>,
) -> Option<Vec<PathBuf>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, S_FALSE};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_ALLOWMULTISELECT, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let needs_uninit = init_hr.is_ok() || init_hr == S_FALSE;

        // HRESULT_FROM_WIN32(ERROR_CANCELLED): the user closed the dialog.
        // That is a normal outcome, not a reason to open the fallback picker.
        const HRESULT_CANCELLED: i32 = 0x8007_04C7u32 as i32;

        let mut out = Vec::new();
        if let Ok(dialog) =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_ALL)
        {
            if let Ok(mut opts) = dialog.GetOptions() {
                // Keep CWD stable so browsed directories are never locked by the process.
                // Do not force FOS_FORCEFILESYSTEM during view enumeration; selected items
                // are resolved on demand via SIGDN_FILESYSPATH.
                opts |= FOS_NOCHANGEDIR;
                if kind.is_folder() {
                    opts |= FOS_PICKFOLDERS;
                }
                if kind.is_multi() && !kind.is_folder() {
                    opts |= FOS_ALLOWMULTISELECT;
                }
                let _ = dialog.SetOptions(opts);
            }
            let title_wide: Vec<u16> = kind.title().encode_utf16().chain(Some(0)).collect();
            let _ = dialog.SetTitle(PCWSTR(title_wide.as_ptr()));

            // Reopen where the previous picker left off, like VLC does.
            if let Some(dir) = picker::last_dir() {
                let dir_wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_wide.as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
            }

            // Keep wide backing strings alive across SetFileTypes and Show!
            let filter_pairs = build_file_dialog_filters(kind);
            let wide_filters: Vec<(Vec<u16>, Vec<u16>)> = filter_pairs
                .iter()
                .map(|(name, spec)| {
                    (
                        name.encode_utf16().chain(Some(0)).collect(),
                        spec.encode_utf16().chain(Some(0)).collect(),
                    )
                })
                .collect();
            let specs: Vec<COMDLG_FILTERSPEC> = wide_filters
                .iter()
                .map(|(name_w, spec_w)| COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name_w.as_ptr()),
                    pszSpec: PCWSTR(spec_w.as_ptr()),
                })
                .collect();
            if !specs.is_empty() {
                let _ = dialog.SetFileTypes(&specs);
                let _ = dialog.SetFileTypeIndex(1);
            }

            let owner = owner_hwnd
                .filter(|&h| h != 0)
                .map(|h| HWND(h as *mut std::ffi::c_void));

            // The shell persists dialog placement; if it was maximized, put it
            // back to a VLC-like windowed size while the dialog is open.
            let placement = picker_dialog_placement(owner, kind.title());
            let stop_placer = spawn_picker_dialog_placer(placement);
            let show_result = dialog.Show(owner);
            stop_placer.store(true, std::sync::atomic::Ordering::Relaxed);

            match show_result {
                Ok(()) => {
                    if let Ok(results) = dialog.GetResults() {
                        if let Ok(count) = results.GetCount() {
                            for idx in 0..count {
                                if let Ok(item) = results.GetItemAt(idx) {
                                    if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                                        if !pwstr.is_null() {
                                            if let Ok(s) = pwstr.to_string() {
                                                if !s.is_empty() {
                                                    out.push(PathBuf::from(s));
                                                }
                                            }
                                            CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) if err.code().0 == HRESULT_CANCELLED => {}
                Err(_) => {
                    if needs_uninit {
                        CoUninitialize();
                    }
                    return None;
                }
            }
        } else {
            if needs_uninit {
                CoUninitialize();
            }
            return None;
        }

        picker::remember_selection(&out, kind.is_folder());
        if needs_uninit {
            CoUninitialize();
        }
        Some(out)
    }
}

#[cfg(windows)]
mod picker;

#[cfg(windows)]
fn pick_custom_paths(kind: FileDialogKind, owner_hwnd: Option<isize>) -> Option<Vec<PathBuf>> {
    picker::pick_custom_paths(kind, owner_hwnd)
}

#[cfg(not(windows))]
fn pick_native_paths(_kind: FileDialogKind, _owner_hwnd: Option<isize>) -> Vec<PathBuf> {
    Vec::new()
}

fn rgb_to_hsv(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}

#[cfg(windows)]
fn confirm_private_stream_message_box(owner_hwnd: Option<isize>) -> bool {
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
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if !matches!(
        scheme_lower.as_str(),
        "http" | "https" | "rtsp" | "rtmp" | "rtmps" | "srt"
    ) {
        return None;
    }
    let host_part = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_part.rsplit('@').next().unwrap_or("");
    if host.is_empty() || host.starts_with(':') {
        return None;
    }
    Some(format!("{scheme_lower}://{rest}"))
}

#[allow(dead_code)]
fn build_ytdl_format(
    selected: &str,
    stream_url: Option<&str>,
    video_dimensions: Option<(u32, u32)>,
) -> String {
    build_ytdl_format_with_hdr(selected, stream_url, video_dimensions, false)
}

fn build_ytdl_format_with_hdr(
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

fn resolve_pause_ui_state(
    has_active_media: bool,
    paused: bool,
) -> (bool, bool, SmtcPlaybackStatus) {
    if !has_active_media {
        (false, false, SmtcPlaybackStatus::Stopped)
    } else if paused {
        (false, false, SmtcPlaybackStatus::Paused)
    } else {
        (true, false, SmtcPlaybackStatus::Playing)
    }
}

fn should_update_smtc_timeline(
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual smoke test: opens the native Explorer file dialog used by VLC
    /// so its appearance can be inspected without launching the player.
    #[test]
    #[ignore = "manual visual smoke test; close the dialog to finish"]
    #[cfg(windows)]
    fn native_shell_picker_visual_smoke() {
        let paths = pick_native_paths_shell(FileDialogKind::MediaMulti, None);
        assert!(paths.is_some());
    }

    #[test]
    fn loading_media_seeds_playing_state_even_without_a_pause_event() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-load-play-state-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let mut bridge = MediaBridge::new(dir, rt);

        // Simulate the "Recently Played" path: the app was on Welcome (playing=false),
        // then a file is loaded. mpv starts playing but emits no `pause` event because
        // its pause property never changed.
        assert!(!bridge.ui.playing);
        bridge.current_file = Some("video.mkv".to_string());
        bridge.ui.welcome_active = false;
        bridge.ui.paused_frame_visible = true;
        bridge.apply_pause_ui_state(false);

        assert!(
            bridge.ui.playing,
            "UI must reflect that mpv started playing"
        );
        assert!(
            !bridge.ui.paused_frame_visible,
            "stale paused-frame overlay must be hidden"
        );
        assert!(!bridge.ui.center_play_visible);
    }

    #[test]
    fn youtube_sign_in_route_prefers_external_then_embedded_then_error() {
        assert_eq!(
            resolve_youtube_sign_in_route(true, true),
            YoutubeSignInRoute::External
        );
        assert_eq!(
            resolve_youtube_sign_in_route(true, false),
            YoutubeSignInRoute::External
        );
        assert_eq!(
            resolve_youtube_sign_in_route(false, true),
            YoutubeSignInRoute::Embedded
        );
        assert_eq!(
            resolve_youtube_sign_in_route(false, false),
            YoutubeSignInRoute::Unavailable
        );
    }

    #[test]
    fn youtube_auth_finished_after_sign_out_does_not_claim_linked() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-auth-stale-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let mut bridge = MediaBridge::new(dir, rt);
        bridge.ui.toasts.clear();

        // The embedded/external flow wrote cookies, but the user signed out before
        // the completion message was pumped; the success toast must be suppressed.
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeAuthFinished(Ok(true)));
        assert!(!bridge.ui.youtube_signed_in);
        assert!(bridge
            .ui
            .toasts
            .iter()
            .all(|t| !t.message.contains("account linked")));
        assert!(bridge.auth_controller.is_none());
        assert!(!bridge.ui.youtube_auth_in_flight);
    }

    #[test]
    fn resolve_pause_ui_state_stays_stopped_while_idle_on_welcome() {
        assert_eq!(
            resolve_pause_ui_state(false, false),
            (false, false, SmtcPlaybackStatus::Stopped)
        );
        assert_eq!(
            resolve_pause_ui_state(false, true),
            (false, false, SmtcPlaybackStatus::Stopped)
        );
        assert_eq!(
            resolve_pause_ui_state(true, false),
            (true, false, SmtcPlaybackStatus::Playing)
        );
        assert_eq!(
            resolve_pause_ui_state(true, true),
            (false, false, SmtcPlaybackStatus::Paused)
        );
    }

    #[test]
    fn normalize_network_media_url_validates_allowed_schemes_and_length() {
        assert_eq!(
            normalize_network_media_url("  HTTPS://www.youtube.com/watch?v=dQw4w9WgXcQ  ")
                .as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert!(normalize_network_media_url("rtsp://192.168.1.10:554/stream").is_some());
        assert!(normalize_network_media_url("rtmp://live.example.com/app/key").is_some());
        assert!(normalize_network_media_url("rtmps://live.example.com:443/app").is_some());
        assert!(normalize_network_media_url("srt://example.com:9000?mode=caller").is_some());

        assert!(normalize_network_media_url("").is_none());
        assert!(normalize_network_media_url("   ").is_none());
        assert!(normalize_network_media_url("ftp://example.com/file.mp4").is_none());
        assert!(normalize_network_media_url("https://").is_none());
        assert!(normalize_network_media_url("https:///missing-host").is_none());
        assert!(normalize_network_media_url("https://example.com/has space").is_none());
        let too_long = format!("https://example.com/{}", "a".repeat(4096));
        assert!(normalize_network_media_url(&too_long).is_none());
    }

    #[test]
    fn build_ytdl_format_handles_auto_audio_landscape_and_shorts() {
        assert_eq!(
            build_ytdl_format(
                "auto",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1920, 1080))
            ),
            "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format(
                "",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1920, 1080))
            ),
            "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format(
                "audio",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1920, 1080))
            ),
            "bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format(
                "audio only",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1920, 1080))
            ),
            "bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format(
                "720p",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1920, 1080))
            ),
            "bestvideo[height<=?720][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?720]+bestaudio/best[height<=?720]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "4k",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((3840, 2160))
            ),
            "bestvideo[height<=?2160][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "8k",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((7680, 4320))
            ),
            "bestvideo[height<=?4320][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?4320]+bestaudio/best[height<=?4320]/best"
        );
        assert_eq!(
            build_ytdl_format("1080p", Some("https://www.youtube.com/shorts/xyz"), None),
            "bestvideo[width<=?1080][dynamic_range?=SDR]+bestaudio/bestvideo[width<=?1080]+bestaudio/best[width<=?1080]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "720p",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((1080, 1920))
            ),
            "bestvideo[width<=?720][dynamic_range?=SDR]+bestaudio/bestvideo[width<=?720]+bestaudio/best[width<=?720]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "1440p (HD)",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((2560, 1440))
            ),
            "bestvideo[height<=?1440][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?1440]+bestaudio/best[height<=?1440]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "4K (UHD)",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((3840, 2160))
            ),
            "bestvideo[height<=?2160][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
        );
        assert_eq!(
            build_ytdl_format(
                "8K (UHD)",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((7680, 4320))
            ),
            "bestvideo[height<=?4320][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?4320]+bestaudio/best[height<=?4320]/best"
        );
        assert_eq!(
            build_ytdl_format_with_hdr(
                "4k",
                Some("https://www.youtube.com/watch?v=abc"),
                Some((3840, 2160)),
                true
            ),
            "bestvideo[height<=?2160][dynamic_range][dynamic_range!=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
        );
        assert_eq!(
            build_ytdl_format_with_hdr(
                "auto",
                Some("https://www.youtube.com/watch?v=abc"),
                None,
                false
            ),
            "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format_with_hdr(
                "auto",
                Some("https://www.youtube.com/watch?v=abc"),
                None,
                true
            ),
            "bestvideo[dynamic_range][dynamic_range!=SDR]+bestaudio/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_ytdl_format_with_hdr(
                "audio",
                Some("https://www.youtube.com/watch?v=abc"),
                None,
                true
            ),
            "bestaudio/best"
        );
    }

    #[test]
    fn burst_frame_captured_does_not_push_stale_pre_finalize_paths() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-burst-unit-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.burst_session_id = Some("sess-1".into());
        bridge.burst_in_flight = true;

        bridge.handle_async_msg(BridgeAsyncMsg::BurstFrameCaptured {
            session_id: "sess-1".into(),
            result: Ok(dir
                .join("screenshots")
                .join("burst_sess-1")
                .join("frame_0001.jpg")),
        });

        assert!(!bridge.burst_in_flight);
        assert_eq!(bridge.burst_seq, 1);
        assert!(matches!(
            bridge.ui.recording_indicator,
            RecordingIndicatorMode::BurstActive { count: 1 }
        ));
        assert!(bridge.session_screenshots.is_empty());
        assert!(bridge.single_screenshot_stack.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_lifecycle_min_180ms_display_and_8s_failsafe() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-loading-test-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // 1. Begin loading
        bridge.begin_loading();
        assert!(bridge.loading_pending);
        assert!(bridge.ui.loading_visible);
        assert!(bridge.ui.video_curtain_visible);
        assert!(bridge.loading_failsafe_at.is_some());
        assert!(bridge.loading_complete_at.is_none());

        // 2. Finish loading early (< 180ms) -> Must NOT hide immediately, but schedule completion
        bridge.finish_loading(false);
        assert!(bridge.ui.loading_visible);
        assert!(bridge.ui.video_curtain_visible);
        assert!(bridge.loading_complete_at.is_some());

        // 3. Poll tick before deadline -> Still visible
        let _ = bridge.poll_events();
        assert!(bridge.ui.loading_visible);

        // 4. Advance time past complete deadline -> Poll tick hides loading
        bridge.loading_complete_at = Some(Instant::now() - Duration::from_millis(1));
        let dirty = bridge.poll_events();
        assert!(dirty);
        assert!(!bridge.ui.loading_visible);
        assert!(!bridge.ui.video_curtain_visible);
        assert!(!bridge.loading_pending);

        // 5. Finish loading after > 180ms -> Hides immediately
        bridge.begin_loading();
        bridge.loading_started_at = Some(Instant::now() - Duration::from_millis(250));
        bridge.finish_loading(false);
        assert!(!bridge.ui.loading_visible);
        assert!(!bridge.ui.video_curtain_visible);

        // 6. Failsafe (> 8s) -> Poll tick clears
        bridge.begin_loading();
        bridge.loading_failsafe_at = Some(Instant::now() - Duration::from_secs(1));
        let dirty = bridge.poll_events();
        assert!(dirty);
        assert!(!bridge.ui.loading_visible);
        assert!(!bridge.ui.video_curtain_visible);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_track_cycling_and_single_track_feedback_parity() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-audio-test-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // Case 1: 0 audio tracks -> "No audio tracks found"
        bridge.audio_tracks.clear();
        bridge.subtitle_tracks.clear();
        bridge.ui.toasts.clear();
        bridge.cycle_audio_track();
        assert_eq!(bridge.ui.toasts.len(), 1);
        assert_eq!(bridge.ui.toasts[0].message, "No audio tracks found");

        // Case 2: 1 audio track and 0 subtitles -> "No alternate audio or subtitle tracks found"
        bridge.ui.toasts.clear();
        bridge.audio_tracks = vec![MediaTrack {
            id: 1,
            title: "Stereo".into(),
            lang: "eng".into(),
            selected: true,
            external: false,
        }];
        bridge.subtitle_tracks.clear();
        bridge.cycle_audio_track();
        assert_eq!(bridge.ui.toasts.len(), 1);
        assert_eq!(
            bridge.ui.toasts[0].message,
            "No alternate audio or subtitle tracks found"
        );

        // Case 3: 1 audio track and subtitle tracks present -> Toggles subtitle visibility
        bridge.ui.toasts.clear();
        bridge.sub_visible = false;
        bridge.subtitle_tracks = vec![MediaTrack {
            id: 1,
            title: "English".into(),
            lang: "eng".into(),
            selected: true,
            external: false,
        }];
        bridge.cycle_audio_track();
        assert!(bridge.sub_visible);
        assert_eq!(bridge.ui.toasts.len(), 1);
        assert_eq!(bridge.ui.toasts[0].message, "Subtitles On (Subs)");

        bridge.ui.toasts.clear();
        bridge.cycle_audio_track();
        assert!(!bridge.sub_visible);
        assert_eq!(bridge.ui.toasts.len(), 1);
        assert_eq!(bridge.ui.toasts[0].message, "Subtitles Off");

        // Case 4: Multiple audio tracks -> Cycles without emitting "Audio: <label>" toast
        bridge.ui.toasts.clear();
        bridge.audio_tracks = vec![
            MediaTrack {
                id: 1,
                title: "English".into(),
                lang: "eng".into(),
                selected: true,
                external: false,
            },
            MediaTrack {
                id: 2,
                title: "Japanese".into(),
                lang: "jpn".into(),
                selected: false,
                external: false,
            },
        ];
        bridge.current_aid = Some(1);
        bridge.cycle_audio_track();
        assert_eq!(bridge.current_aid, Some(2));
        assert!(
            bridge.ui.toasts.is_empty(),
            "Normal audio cycling must NOT emit toast"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seek_thumbnail_decoded_triggers_hover_thumb_enter_animation_only_when_hovering() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-hover-thumb-unit-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let video_path = dir.join("video.mp4");
        std::fs::write(&video_path, b"mp4").unwrap();
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.current_file = Some(video_path.to_string_lossy().into_owned());
        bridge.ui.duration_secs = 120.0;
        bridge.ui.welcome_active = false;

        // Fresh MediaBridge must start with hover_thumb_has_frame == false (no blank card on initial hover).
        assert!(!bridge.ui.hover_thumb_has_frame);

        // If cursor already left seekbar before FFmpeg returned, don't reveal stale popup.
        bridge.ui.hover_thumb_norm = None;
        bridge.ui.anim.hover_thumb_t = 1.0;
        bridge.handle_async_msg(BridgeAsyncMsg::SeekThumbnailDecoded {
            cache_key: "k-stale".into(),
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        });
        assert!(!bridge.ui.hover_thumb_has_frame);
        assert_eq!(bridge.ui.anim.hover_thumb_t, 1.0);

        // While hovering with no frame yet, SeekThumbnailDecoded reveals card AND restarts enter anim (`0.0`).
        bridge.ui.hover_thumb_norm = Some(0.5);
        bridge.ui.anim.hover_thumb_t = 1.0;
        bridge.handle_async_msg(BridgeAsyncMsg::SeekThumbnailDecoded {
            cache_key: "k-live".into(),
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        });
        assert!(bridge.ui.hover_thumb_has_frame);
        assert_eq!(bridge.ui.anim.hover_thumb_t, 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_quality_options_parity_and_lock_handling() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-yt-quality-test-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // 1. Electron order parity: auto, audio, then heights
        bridge.youtube_heights = vec![2160, 1440, 1080, 720];
        let opts = bridge.youtube_quality_options();
        assert_eq!(opts, vec!["auto", "audio", "2160", "1440", "1080", "720"]);

        // 2. Load lock: in-flight quality switch blocks concurrent switch requests
        bridge.is_youtube = true;
        bridge.current_file = Some("https://www.youtube.com/watch?v=test".into());
        bridge.current_youtube_quality = "1080".into();
        bridge.youtube_quality_switch_in_flight = true;
        let prev_session = bridge.playback_session_id;

        bridge.apply_youtube_quality("720");
        assert_eq!(
            bridge.playback_session_id, prev_session,
            "in-flight switch must be guarded by load lock"
        );
        assert_eq!(bridge.current_youtube_quality, "1080");

        // 3. Stale session error is discarded
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
            session_id: prev_session + 999,
            error: "network failed".into(),
        });
        assert!(
            bridge.youtube_quality_switch_in_flight,
            "stale session error must not alter active lock"
        );

        // 4. Same-session failure triggers fallback to Auto when fallback not yet tried
        bridge.youtube_quality_switch_fallback_tried = false;
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
            session_id: prev_session,
            error: "format unavailable".into(),
        });
        assert!(bridge.youtube_quality_switch_fallback_tried);
        assert_eq!(bridge.current_youtube_quality, "auto");
        assert_eq!(bridge.ui.youtube_quality_label, "Auto");

        // 5. Subsequent failure after fallback releases lock and resets
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
            session_id: bridge.playback_session_id,
            error: "auto also failed".into(),
        });
        assert!(!bridge.youtube_quality_switch_in_flight);
        assert!(!bridge.youtube_quality_switch_fallback_tried);
        assert!(bridge.ui.welcome_active);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_c1_c3_youtube_retry_playlist_pot_cache_and_updater_regressions() {
        use hybrid_media_services::ytdlp::{YoutubePlaylistEntry, POT_EXTRACTOR_ARGS};

        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-audit-c1-c3-test-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mock_bin = dir.join("mock-yt-dlp.cmd");
        std::fs::write(&mock_bin, "@echo off\r\nexit /b 1\r\n").unwrap();
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.ytdlp_bin_override = Some(mock_bin);

        // C1-01: ensure_pot_ready_blocking drains startup POT check and preserves POT in startup config
        bridge.ensure_pot_ready_blocking(Duration::from_millis(500));
        bridge.ui.youtube_pot_active = true;
        let cfg = bridge.build_mpv_startup_config(None);
        assert!(cfg.ytdl_extractor_args.contains(POT_EXTRACTOR_ARGS));

        // C1-02 & C1-03: Persistent EndFileReason::Error uses fallback extractor ONCE and never infinite-loops
        bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(bridge.is_youtube);
        assert!(!bridge.yt_auto_retry_used);
        assert!(!bridge.yt_use_fallback_extractor);

        // First error -> schedules single auto-retry with fallback extractor
        bridge.handle_mpv_event(MpvEvent::EndFile {
            reason: hybrid_mpv_engine::EndFileReason::Error,
            error: Some("HTTP 403".into()),
            playlist_entry_id: 0,
        });
        assert!(bridge.yt_auto_retry_used);
        assert!(bridge.yt_use_fallback_extractor);
        assert!(bridge.yt_retry_deadline.is_some());
        let fallback_cfg = bridge.build_mpv_startup_config(None);
        assert!(fallback_cfg.ytdl_extractor_args.contains("player_client="));
        assert!(fallback_cfg
            .ytdl_extractor_args
            .contains(POT_EXTRACTOR_ARGS));

        // Simulate retry timer firing
        bridge.yt_retry_deadline = Some((
            Instant::now() - Duration::from_millis(10),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
        ));
        let _ = bridge.poll_events();
        assert!(
            bridge.yt_auto_retry_used,
            "auto-retry must NOT reset yt_auto_retry_used"
        );
        assert!(bridge.yt_use_fallback_extractor);

        // Second error -> must NOT schedule another auto-retry
        bridge.ui.toasts.clear();
        bridge.handle_mpv_event(MpvEvent::EndFile {
            reason: hybrid_mpv_engine::EndFileReason::Error,
            error: Some("HTTP 403 again".into()),
            playlist_entry_id: 0,
        });
        assert!(
            bridge.yt_retry_deadline.is_none(),
            "second error must stop auto-retrying"
        );
        assert!(
            bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error),
            "persistent failure must surface manual error toast"
        );

        // Fresh user open resets both flags back to preferred 4K/8K config
        bridge.open_url_or_path("https://www.youtube.com/watch?v=BaW_jenozKc");
        assert!(!bridge.yt_auto_retry_used);
        assert!(!bridge.yt_use_fallback_extractor);

        // C1-04: /playlist?list=... without v= preserves is_youtube and accepts fetched entries
        bridge.open_url_or_path("https://www.youtube.com/playlist?list=PLtest123");
        assert!(
            bridge.is_youtube,
            "/playlist?list= must keep is_youtube = true"
        );
        assert!(
            bridge.ui.is_youtube,
            "#btnYoutubeQuality must remain visible for playlist URL"
        );
        let req_id = bridge.youtube_playlist_request_id;
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
            request_id: req_id,
            source_url: "https://www.youtube.com/playlist?list=PLtest123".into(),
            entries: vec![
                YoutubePlaylistEntry {
                    id: "dQw4w9WgXcQ".into(),
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                    title: Some("Track One".into()),
                    duration: Some(120.0),
                },
                YoutubePlaylistEntry {
                    id: "BaW_jenozKc".into(),
                    url: "https://www.youtube.com/watch?v=BaW_jenozKc".into(),
                    title: Some("Track Two".into()),
                    duration: Some(60.0),
                },
            ],
        });
        assert_eq!(
            bridge.playlist.items.len(),
            2,
            "playlist entries must not be dropped"
        );
        assert_eq!(
            bridge.current_file.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );

        // [H-1] & [H-2]: initial probe is deferred 3.5s until dropdown opens (or timer elapses)
        assert!(
            bridge.youtube_probe_deadline.is_some(),
            "initial YouTube probe must be deferred 3.5s"
        );
        assert!(!bridge.ui.youtube_qualities_loading);
        bridge.toggle_dropdown(DropdownKind::YoutubeQuality);
        assert!(
            bridge.youtube_probe_deadline.is_none(),
            "opening quality dropdown cancels pending timer"
        );

        // C3-01: Stale YoutubeInfoReady ignored; valid YoutubeInfoReady clears loading & validates current quality
        assert!(bridge.ui.youtube_qualities_loading);
        assert!(bridge
            .youtube_quality_options()
            .contains(&"loading...".to_string()));
        bridge.current_youtube_quality = "2160".into();
        bridge.ui.youtube_quality_label = "4K".into();
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
            session_id: bridge.playback_session_id,
            video_id: "OTHER_VIDEO".into(),
            used_fallback: false,
            result: Ok(Box::new(YoutubeVideoInfo {
                video_id: Some("OTHER_VIDEO".into()),
                heights: vec![360],
                title: Some("Stale".into()),
                uploader: None,
                duration: None,
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=OTHER_VIDEO".into(),
                error: None,
                code: None,
            })),
        });
        assert!(
            bridge.youtube_heights.is_empty(),
            "stale video_id must be ignored"
        );
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
            session_id: bridge.playback_session_id,
            video_id: "dQw4w9WgXcQ".into(),
            used_fallback: false,
            result: Ok(Box::new(YoutubeVideoInfo {
                video_id: Some("dQw4w9WgXcQ".into()),
                heights: vec![1080, 720],
                title: Some("Actual Title".into()),
                uploader: Some("Channel".into()),
                duration: Some(120.0),
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                error: None,
                code: None,
            })),
        });
        assert!(!bridge.ui.youtube_qualities_loading);
        assert_eq!(bridge.youtube_heights, vec![1080, 720]);
        assert_eq!(
            bridge.current_youtube_quality, "auto",
            "unavailable 2160 height must reset to auto"
        );
        assert!(!bridge
            .youtube_quality_options()
            .contains(&"loading...".to_string()));

        // C3-01: Cookie changes clear youtube_cache
        bridge.youtube_cache.insert(
            "dQw4w9WgXcQ",
            YoutubeVideoInfo {
                video_id: Some("dQw4w9WgXcQ".into()),
                heights: vec![1080],
                title: None,
                uploader: None,
                duration: None,
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                error: None,
                code: None,
            },
        );
        bridge.sign_out_youtube();
        assert!(bridge.youtube_cache.get("dQw4w9WgXcQ").is_none());

        // C1-04: stale YoutubePlaylistReady from an earlier playlist URL must be ignored after opening a standalone video
        let stale_pl_req = bridge.youtube_playlist_request_id;
        bridge.active_youtube_playlist_url =
            Some("https://www.youtube.com/playlist?list=PLold".into());
        bridge.open_url_or_path("https://www.youtube.com/watch?v=9bZkp7q19f0");
        assert!(bridge.active_youtube_playlist_url.is_none());
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
            request_id: stale_pl_req,
            source_url: "https://www.youtube.com/playlist?list=PLold".into(),
            entries: vec![YoutubePlaylistEntry {
                id: "dQw4w9WgXcQ".into(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                title: Some("Stale Track".into()),
                duration: Some(120.0),
            }],
        });
        assert_eq!(bridge.playlist.items.len(), 1);
        assert_eq!(
            bridge.current_file.as_deref(),
            Some("https://www.youtube.com/watch?v=9bZkp7q19f0")
        );

        // C3-02: Updater guard + YtdlpUpdateInstalled clears guard and preserves POT;
        // late YtdlpUpdateChecked does not clobber active update status text
        bridge.ui.youtube_pot_active = true;
        bridge.ui.ytdlp_updating = true;
        bridge.ui.ytdlp_status_text = "Downloading yt-dlp update...".into();
        bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateChecked(Err("timeout".into())));
        assert_eq!(bridge.ui.ytdlp_status_text, "Downloading yt-dlp update...");
        bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateInstalled(
            Ok("2025.05.01".into()),
        ));
        assert!(!bridge.ui.ytdlp_updating);
        assert_eq!(bridge.ui.ytdlp_version, "2025.05.01");
        assert!(bridge.ui.youtube_pot_active);

        // C3-03: pending_youtube_quality commits only on FileLoaded
        bridge.current_youtube_quality = "auto".into();
        bridge.ui.youtube_quality_label = "Auto".into();
        let sess = bridge.playback_session_id;
        bridge.pending_youtube_quality = Some((sess, "1080".into()));
        bridge.handle_mpv_event(MpvEvent::FileLoaded);
        assert_eq!(bridge.current_youtube_quality, "1080");
        assert_eq!(bridge.ui.youtube_quality_label, "1080p");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_audit_regressions_deferred_probe_retry_title_cookies_pot_auth_and_aspect() {
        let dir = std::env::temp_dir().join(format!(
            "hybrid_yt_audit_regressions_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let rt = Arc::new(Runtime::new().unwrap());
        let _ = std::fs::create_dir_all(&dir);
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // [H-4]: Cookie resolution uses resolve_yt_dlp_cookies_path and detects authenticated session
        let cookie_file = hybrid_media_services::youtube_auth::get_cookie_file_path(&dir);
        std::fs::write(
            &cookie_file,
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tSAPISID\tabc\n",
        )
        .unwrap();
        bridge.refresh_youtube_cookie_state();
        assert!(bridge.ui.youtube_signed_in);

        // [H-5]: load_media_item resets quality switch state and defers probe [H-1]
        bridge.youtube_quality_switch_in_flight = true;
        bridge.youtube_quality_switch_fallback_tried = true;
        bridge.youtube_quality_switch_time = 42.0;
        bridge.open_url_or_path("https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        assert!(!bridge.youtube_quality_switch_in_flight);
        assert!(!bridge.youtube_quality_switch_fallback_tried);
        assert_eq!(bridge.youtube_quality_switch_time, 0.0);
        assert!(bridge.youtube_probe_deadline.is_some());
        assert!(!bridge.ui.youtube_qualities_loading);

        // [H-6]: POT init resolves asynchronously without blocking; YoutubePotStatus marks resolved & flushes.
        // POT provider is opt-in (disabled by default), so simulate the pending startup state.
        bridge.pot_init_resolved = false;
        bridge.pending_pot_mpv_load = Some((
            bridge.playback_session_id,
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
        ));
        bridge.pot_wait_deadline = Some(Instant::now() + Duration::from_secs(3));
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubePotStatus {
            active: true,
            guard: None,
        });
        assert!(bridge.pot_init_resolved);
        assert!(bridge.ui.youtube_pot_active);
        assert!(bridge.pending_pot_mpv_load.is_none());
        assert!(bridge.pot_wait_deadline.is_none());

        // [GUI-2]: Raw URL / watch?v=... / bare ID media-title updates are ignored for YouTube
        bridge.current_title = Some("Initial".into());
        for bad in [
            "watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            "youtu.be/aqz-KE-bpKQ",
            "aqz-KE-bpKQ",
        ] {
            bridge.handle_mpv_property("media-title", &serde_json::Value::String(bad.into()));
            assert_eq!(
                bridge.current_title.as_deref(),
                Some("Initial"),
                "rejected fallback title `{bad}`"
            );
        }

        // [H-8]: YoutubeInfoReady does not reset current_youtube_quality while switch is in flight
        bridge.current_youtube_quality = "1080".into();
        bridge.ui.youtube_quality_label = "1080p".into();
        bridge.youtube_quality_switch_in_flight = true;
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
            session_id: bridge.playback_session_id,
            video_id: "aqz-KE-bpKQ".into(),
            used_fallback: false,
            result: Ok(Box::new(YoutubeVideoInfo {
                video_id: Some("aqz-KE-bpKQ".into()),
                heights: vec![720, 480],
                title: Some("Big Buck Bunny 60fps 4K".into()),
                uploader: Some("Blender Foundation".into()),
                duration: Some(634.0),
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
                error: None,
                code: None,
            })),
        });
        assert_eq!(bridge.current_youtube_quality, "1080");
        assert!(bridge.youtube_title_resolved);
        assert_eq!(
            bridge.current_title.as_deref(),
            Some("Big Buck Bunny 60fps 4K")
        );

        // [GUI-2]: Once resolved via YoutubeInfoReady, mpv media-title cannot clobber title
        bridge.handle_mpv_property(
            "media-title",
            &serde_json::Value::String("Something Else".into()),
        );
        assert_eq!(
            bridge.current_title.as_deref(),
            Some("Big Buck Bunny 60fps 4K")
        );

        // [C-2] & [H-3]: Primary probe failure triggers fallback retry when !used_fallback, and does not loop when used_fallback=true
        bridge.youtube_quality_switch_in_flight = false;
        bridge.ui.youtube_qualities_loading = true;
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
            session_id: bridge.playback_session_id,
            video_id: "aqz-KE-bpKQ".into(),
            used_fallback: true,
            result: Err("fallback failed".into()),
        });
        assert!(
            !bridge.ui.youtube_qualities_loading,
            "failed fallback probe must stop loading without infinite loop"
        );

        // [M-3]: Ultrawide video aspect ratio > 2.5 is preserved (not clamped at 2.5)
        bridge.handle_mpv_property("video-params", &serde_json::json!({ "w": 3840, "h": 1080 }));
        assert!(
            bridge.ui.video_aspect_ratio > 3.5,
            "aspect ratio {} was clamped",
            bridge.ui.video_aspect_ratio
        );

        // [H-7]: Missing Chromium browser falls back to the embedded WebView2 window;
        // when WebView2 is unavailable too, an error toast is shown and no auth starts.
        bridge.ui.toasts.clear();
        bridge.webview2_available_override = Some(false);
        bridge.start_youtube_sign_in_with_browser(false, None);
        assert!(bridge.auth_controller.is_none());
        assert!(bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error));
        assert_eq!(
            resolve_youtube_sign_in_route(false, true),
            YoutubeSignInRoute::Embedded
        );

        // [GUI-1]: First YouTube EndFile::Error keeps player/loading active during retry window
        bridge.ui.welcome_active = false;
        bridge.yt_auto_retry_used = false;
        bridge.handle_mpv_event(MpvEvent::EndFile {
            reason: hybrid_mpv_engine::EndFileReason::Error,
            error: Some("Sign in to confirm".into()),
            playlist_entry_id: 0,
        });
        assert!(!bridge.ui.welcome_active);
        assert!(bridge.ui.loading_visible);
        assert!(bridge.current_file.is_some());
        assert!(bridge.yt_retry_deadline.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn youtube_deferred_probe_timer_and_mock_ytdlp_fallback_retry() {
        let dir = std::env::temp_dir().join(format!(
            "hybrid_yt_e2e_mock_{}_{}",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let log_path = dir.join("calls.log");
        let mock_bin = dir.join("mock-yt-dlp.cmd");
        let script = format!(
            "@echo off\r\n\
             echo %*>>\"{}\"\r\n\
             echo %* | findstr /C:\"web_embedded\" >nul\r\n\
             if errorlevel 1 (\r\n\
               echo ERROR: Sign in to confirm you're not a bot 1>&2\r\n\
               exit /b 1\r\n\
             )\r\n\
             echo %* | findstr /C:\"flat-playlist\" >nul\r\n\
             if not errorlevel 1 (\r\n\
               echo {{\"title\":\"Mock PL\",\"entries\":[{{\"id\":\"aqz-KE-bpKQ\",\"title\":\"PL Track 1\",\"duration\":634}}]}}\r\n\
               exit /b 0\r\n\
             )\r\n\
             echo {{\"id\":\"aqz-KE-bpKQ\",\"title\":\"Big Buck Bunny 60fps 4K\",\"uploader\":\"Blender Foundation\",\"duration\":634,\"formats\":[{{\"height\":1080,\"vcodec\":\"avc1\"}},{{\"height\":720,\"vcodec\":\"avc1\"}}]}}\r\n\
             exit /b 0\r\n",
            log_path.display()
        );
        std::fs::write(&mock_bin, script).unwrap();

        let rt = Arc::new(Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.ytdlp_bin_override = Some(mock_bin);

        // Ensure drain_pot_status_nonblocking clears cache when pot state changes
        bridge.youtube_cache.insert(
            "stale",
            YoutubeVideoInfo {
                video_id: Some("stale".into()),
                heights: vec![720],
                title: None,
                uploader: None,
                duration: None,
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=stale".into(),
                error: None,
                code: None,
            },
        );
        let _ = bridge.async_tx.send(BridgeAsyncMsg::YoutubePotStatus {
            active: true,
            guard: None,
        });
        bridge.drain_pot_status_nonblocking();
        assert!(bridge.pot_init_resolved);
        assert!(bridge.ui.youtube_pot_active);
        assert!(bridge.youtube_cache.get("stale").is_none());

        // [GUI-2]: shorts/ and playlist?list= fallback titles are rejected
        bridge.is_youtube = true;
        bridge.current_title = Some("Initial".into());
        for bad in ["shorts/aqz-KE-bpKQ", "playlist?list=PL123"] {
            bridge.handle_mpv_property("media-title", &serde_json::Value::String(bad.into()));
            assert_eq!(bridge.current_title.as_deref(), Some("Initial"));
        }

        // [H-1] & [C-2]/[H-3]: Open playlist + video URL, let 3.5s probe deadline fire via poll_events,
        // verify primary probe fails and automatically retries with fallback extractor args to completion.
        bridge.open_url_or_path("https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=PLfallback");
        assert!(bridge.youtube_probe_deadline.is_some());
        assert!(!bridge.ui.youtube_qualities_loading);

        // Expire the 3.5s deferred probe deadline and pump poll_events()
        if let Some((ref mut deadline, _, _, _)) = bridge.youtube_probe_deadline {
            *deadline = Instant::now() - Duration::from_millis(10);
        }
        assert!(bridge.poll_events());
        assert!(bridge.youtube_probe_deadline.is_none());
        assert!(bridge.ui.youtube_qualities_loading);

        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_deadline {
            let _ = bridge.poll_events();
            let pl_ready = bridge
                .playlist
                .items
                .first()
                .is_some_and(|it| it.title == "PL Track 1");
            if !bridge.ui.youtube_qualities_loading && bridge.youtube_title_resolved && pl_ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(
            !bridge.ui.youtube_qualities_loading,
            "fallback probe must finish and clear loading flag"
        );
        assert_eq!(bridge.youtube_heights, vec![1080, 720]);
        assert!(bridge.youtube_title_resolved);
        assert_eq!(
            bridge.current_title.as_deref(),
            Some("Big Buck Bunny 60fps 4K")
        );
        assert_eq!(bridge.playlist.items[0].title, "PL Track 1");

        let logged = std::fs::read_to_string(&log_path).unwrap();
        assert!(logged.contains("aqz-KE-bpKQ"));
        assert!(
            logged.contains("web_embedded"),
            "fallback retry must pass web_embedded extractor args, log:\n{logged}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_fixes_yt_f1_f4_f5_f6_and_ux_c1_media_bridge_regressions() {
        let rt = Arc::new(Runtime::new().unwrap());
        let dir = std::env::temp_dir().join(format!(
            "hybrid-audit-bridge-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // YT-F1: parse_track_list sets is_audio_only explicitly both true and false, and load_media_item/clear resets it
        bridge.parse_track_list(&serde_json::json!([
            { "id": 1, "type": "audio", "selected": true },
            { "id": 2, "type": "video", "albumart": true, "selected": true }
        ]));
        assert!(
            bridge.ui.is_audio_only,
            "audio + albumart must be audio-only"
        );
        bridge.parse_track_list(&serde_json::json!([
            { "id": 1, "type": "audio", "selected": true },
            { "id": 2, "type": "video", "albumart": false, "selected": true }
        ]));
        assert!(
            !bridge.ui.is_audio_only,
            "subsequent real video track must clear is_audio_only"
        );

        bridge.ui.is_audio_only = true;
        bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(
            !bridge.ui.is_audio_only,
            "loading a new item must reset is_audio_only"
        );
        bridge.ui.is_audio_only = true;
        bridge.clear_playback_ui_state("Hybrid Player");
        assert!(
            !bridge.ui.is_audio_only,
            "clear_playback_ui_state must reset is_audio_only"
        );

        // YT-F4: Auto-retry preserves playlist & resets fallback flags on switching to next playlist track
        bridge.playlist.clear();
        bridge.playlist.add_item(PlaylistItem::from_path(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            true,
        ));
        bridge.playlist.add_item(PlaylistItem::from_path(
            "https://www.youtube.com/watch?v=BaW_jenozKc",
            true,
        ));
        bridge.play_playlist_index(0);
        assert_eq!(bridge.playlist.items.len(), 2);
        bridge.ui.welcome_active = false;
        bridge.yt_auto_retry_used = false;
        bridge.handle_mpv_event(MpvEvent::EndFile {
            reason: hybrid_mpv_engine::EndFileReason::Error,
            error: Some("Sign in to confirm".into()),
            playlist_entry_id: 0,
        });
        assert!(bridge.yt_auto_retry_used);
        assert!(bridge.yt_use_fallback_extractor);
        if let Some((ref mut dl, _)) = bridge.yt_retry_deadline {
            *dl = Instant::now() - Duration::from_millis(10);
        }
        assert!(bridge.poll_events());
        assert_eq!(
            bridge.playlist.items.len(),
            2,
            "auto-retry must NOT wipe active playlist"
        );
        assert!(
            bridge.yt_auto_retry_used,
            "active retry preserves yt_auto_retry_used during reload"
        );
        assert!(
            bridge.yt_use_fallback_extractor,
            "active retry preserves fallback extractor during reload"
        );
        // Advancing to track 1 resets retry/fallback budget cleanly
        bridge.play_playlist_index(1);
        assert!(
            !bridge.yt_auto_retry_used,
            "next playlist track must reset yt_auto_retry_used"
        );
        assert!(
            !bridge.yt_use_fallback_extractor,
            "next playlist track must reset yt_use_fallback_extractor"
        );

        // YT-F5: YoutubeInfoReady ignores stale playback_session_id even for the SAME video_id
        bridge.youtube_heights.clear();
        let stale_sess = bridge.playback_session_id.saturating_sub(1);
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
            session_id: stale_sess,
            video_id: "BaW_jenozKc".into(),
            used_fallback: false,
            result: Ok(Box::new(YoutubeVideoInfo {
                video_id: Some("BaW_jenozKc".into()),
                heights: vec![360],
                title: Some("Stale Session Same ID".into()),
                uploader: None,
                duration: None,
                is_live: false,
                live_status: None,
                thumbnail: None,
                webpage_url: "https://www.youtube.com/watch?v=BaW_jenozKc".into(),
                error: None,
                code: None,
            })),
        });
        assert!(
            bridge.youtube_heights.is_empty(),
            "stale playback_session_id must be ignored even for same video_id"
        );

        // YT-F5: quality switch failsafe deadline unlocks stuck youtube_quality_switch_in_flight
        bridge.youtube_quality_switch_in_flight = true;
        bridge.youtube_quality_switch_deadline = Some(Instant::now() - Duration::from_millis(10));
        assert!(bridge.poll_events());
        assert!(!bridge.youtube_quality_switch_in_flight);

        // L20: ytdl:// is rejected with the oracle's exact toast and is not opened
        bridge.ui.toasts.clear();
        bridge.open_url_or_path("ytdl://dQw4w9WgXcQ");
        assert!(bridge
            .ui
            .toasts
            .iter()
            .any(|t| t.message == "Enter a valid HTTP, RTSP, RTMP, or SRT URL"));

        // YT-F6: ToastKind::UpdateAvailable deduplicated cleanly
        bridge.ui.toasts.clear();
        bridge.handle_async_msg(BridgeAsyncMsg::YtdlpBackgroundUpdateChecked(
            UpdateCheckResult {
                has_update: true,
                current_version: Some("2025.01.01".into()),
                latest_version: Some("2025.03.31".into()),
                error: None,
            },
        ));
        bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateChecked(Ok(UpdateCheckResult {
            has_update: true,
            current_version: Some("2025.01.01".into()),
            latest_version: Some("2025.03.31".into()),
            error: None,
        })));
        let update_toasts = bridge
            .ui
            .toasts
            .iter()
            .filter(|t| t.kind == ToastKind::UpdateAvailable)
            .count();
        assert_eq!(
            update_toasts, 1,
            "UpdateAvailable toast must be deduplicated"
        );

        // UX-C1: switching to "audio" clears video_dimensions
        bridge.video_dimensions = Some((1920, 1080));
        bridge.apply_youtube_quality("audio");
        assert!(bridge.video_dimensions.is_none());

        // YT-F6: frame-drop-count=5 followed by decoder-frame-drop-count=0 does not clobber dropped_frames
        bridge.handle_mpv_property("frame-drop-count", &serde_json::json!(5));
        bridge.handle_mpv_property("decoder-frame-drop-count", &serde_json::json!(0));
        assert_eq!(bridge.ui.stats_overlay.dropped_frames, 5);
        bridge.handle_mpv_property("decoder-frame-drop-count", &serde_json::json!(2));
        assert_eq!(bridge.ui.stats_overlay.dropped_frames, 7);

        // YT-F5: standalone /playlist?list= clears prior current_file and loads entry 0 on YoutubePlaylistReady
        // even when entry 0 matches the previously playing video URL
        let mock_yt = dir.join("mock-yt-pl.cmd");
        std::fs::write(&mock_yt, "@echo off\r\necho {}\r\n").unwrap();
        bridge.ytdlp_bin_override = Some(mock_yt);
        bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(
            bridge.current_file.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        let prev_sess = bridge.playback_session_id;
        bridge.open_url_or_path("https://www.youtube.com/playlist?list=PLstandalone123");
        assert!(
            bridge.current_file.is_none(),
            "standalone playlist startup must clear prior current_file while fetching"
        );
        assert!(bridge.playback_session_id > prev_sess);
        let req_id = bridge.youtube_playlist_request_id;
        bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
            request_id: req_id,
            source_url: "https://www.youtube.com/playlist?list=PLstandalone123".into(),
            entries: vec![hybrid_media_services::ytdlp::YoutubePlaylistEntry {
                id: "dQw4w9WgXcQ".into(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                title: Some("Entry 0".into()),
                duration: Some(212.0),
            }],
        });
        assert_eq!(
            bridge.current_file.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            "YoutubePlaylistReady must load entry 0 even if it matched the prior file"
        );
        assert_eq!(bridge.current_title.as_deref(), Some("Entry 0"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_events_drains_after_lagged_and_burst_finalized_respects_active_burst() {
        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let dir =
            std::env::temp_dir().join(format!("hybrid-review-c02-c07-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // C-02: broadcast channel overflow (Lagged) must still drain remaining events
        let (tx, rx) = tokio::sync::broadcast::channel::<MpvEvent>(2);
        bridge.mpv_rx = Some(rx);
        let _ = tx.send(MpvEvent::PropertyChange {
            name: "speed".into(),
            value: serde_json::json!(1.25),
            userdata: 0,
        });
        let _ = tx.send(MpvEvent::PropertyChange {
            name: "speed".into(),
            value: serde_json::json!(1.5),
            userdata: 0,
        });
        // Overflow capacity=2 so next try_recv hits Lagged(1), followed by speed=2.0
        let _ = tx.send(MpvEvent::PropertyChange {
            name: "speed".into(),
            value: serde_json::json!(2.0),
            userdata: 0,
        });
        assert!(bridge.poll_events());
        assert!(
            (bridge.ui.speed - 2.0).abs() < 1e-6,
            "poll_events must keep draining after TryRecvError::Lagged, got speed={}",
            bridge.ui.speed
        );

        // C-07: stale BurstFinalized arriving while a newer burst is active must not clobber BurstActive
        bridge.start_burst_capture();
        assert!(matches!(
            bridge.ui.recording_indicator,
            RecordingIndicatorMode::BurstActive { .. }
        ));
        let stale_path = dir.join("stale_burst_1.jpg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&stale_path, b"jpg").unwrap();
        let burst_session = bridge.playback_session_id;
        bridge.handle_async_msg(BridgeAsyncMsg::BurstFinalized {
            session_id: burst_session,
            result: hybrid_mpv_engine::BurstFinalizeResult {
                in_subfolder: false,
                count: 1,
                folder_name: String::new(),
                files: vec![hybrid_mpv_engine::BurstFileEntry {
                    file_path: stale_path.clone(),
                    file_name: "stale_burst_1.jpg".into(),
                }],
            },
        });
        assert!(
            matches!(
                bridge.ui.recording_indicator,
                RecordingIndicatorMode::BurstActive { .. }
            ),
            "stale BurstFinalized must not overwrite active BurstActive indicator"
        );
        assert!(
            bridge
                .session_screenshots
                .iter()
                .any(|s| s.file_path == stale_path),
            "stale BurstFinalized should still record captured files"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_file_with_cross_volume_fallback_preserves_existing_dst_when_src_missing() {
        let dir = std::env::temp_dir().join(format!(
            "hybrid-review-move-preserve-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let missing_src = dir.join("does_not_exist.jpg");
        let existing_dst = dir.join("important_existing.jpg");
        std::fs::write(&existing_dst, b"precious-bytes").unwrap();

        assert!(
            !MediaBridge::move_file_with_cross_volume_fallback(&missing_src, &existing_dst),
            "move with missing source must fail"
        );
        assert_eq!(
            std::fs::read(&existing_dst).unwrap(),
            b"precious-bytes",
            "failed cross-volume fallback must never delete a pre-existing destination file"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_file_title_is_not_overwritten_by_mpv_media_title() {
        let dir =
            std::env::temp_dir().join(format!("hybrid-local-title-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        let ep2 = PlaylistItem {
            id: "ep2".to_string(),
            path: "C:\\Videos\\[Judas] Boku no Hero Academia S2 - 02.mkv".to_string(),
            title: "[Judas] Boku no Hero Academia S2 - 02.mkv".to_string(),
            duration: None,
            is_url: false,
            thumbnail: None,
        };
        bridge.load_media_item(&ep2);
        assert_eq!(
            bridge.ui.window_title,
            "[Judas] Boku no Hero Academia S2 - 02.mkv — Hybrid Player"
        );

        // Embedded MKV metadata or stale mpv media-title from episode 00 must NOT overwrite local filename
        bridge.handle_mpv_property(
            "media-title",
            &serde_json::Value::String("My Hero Academia S2 - 00 - Hero Note".to_string()),
        );
        assert_eq!(
            bridge.ui.window_title,
            "[Judas] Boku no Hero Academia S2 - 02.mkv — Hybrid Player"
        );
        assert_eq!(
            bridge.current_title.as_deref(),
            Some("[Judas] Boku no Hero Academia S2 - 02.mkv")
        );

        // Network streams should still accept mpv media-title updates
        let stream = PlaylistItem {
            id: "stream".to_string(),
            path: "https://example.com/live/stream.m3u8".to_string(),
            title: "Network Stream".to_string(),
            duration: None,
            is_url: true,
            thumbnail: None,
        };
        bridge.load_media_item(&stream);
        bridge.handle_mpv_property(
            "media-title",
            &serde_json::Value::String("Live Channel HD".to_string()),
        );
        assert_eq!(bridge.ui.window_title, "Live Channel HD — Hybrid Player");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_screenshot_captured_pre_decodes_latest_rgba_immediately() {
        let dir = std::env::temp_dir().join(format!(
            "hybrid-screenshot-predecode-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        let session_id = bridge.playback_session_id;

        let p1 = dir.join("shot1.png");
        let p2 = dir.join("shot2.png");
        let rgba1 = vec![255, 0, 0, 255];
        let rgba2 = vec![0, 255, 0, 255];

        bridge.handle_async_msg(BridgeAsyncMsg::SingleScreenshotCaptured {
            session_id,
            result: Ok(p1.clone()),
            decoded: Some((1, 1, rgba1.clone())),
        });
        assert_eq!(bridge.ui.carousel_index, 0);
        assert_eq!(
            bridge.resolve_or_request_screenshot_rgba("screenshot:0", 0, false),
            Some((1, 1, rgba1))
        );

        // Second capture must immediately resolve its own pixels (never stale shot1)
        bridge.handle_async_msg(BridgeAsyncMsg::SingleScreenshotCaptured {
            session_id,
            result: Ok(p2.clone()),
            decoded: Some((1, 1, rgba2.clone())),
        });
        assert_eq!(bridge.ui.carousel_index, 1);
        assert_eq!(
            bridge.resolve_or_request_screenshot_rgba("screenshot:1", 1, false),
            Some((1, 1, rgba2))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn smtc_timeline_throttle_respects_interval_duration_jump_and_extremes() {
        let t0 = Instant::now();
        // Initial update always fires.
        assert!(should_update_smtc_timeline(None, -1, -1, 0, 120_000, t0));
        // Steady 24 Hz updates within 1 s are suppressed.
        assert!(!should_update_smtc_timeline(
            Some(t0),
            1_000,
            120_000,
            1_042,
            120_000,
            t0 + Duration::from_millis(42),
        ));
        assert!(!should_update_smtc_timeline(
            Some(t0),
            1_000,
            120_000,
            1_958,
            120_000,
            t0 + Duration::from_millis(958),
        ));
        // Fires once 1 s elapses.
        assert!(should_update_smtc_timeline(
            Some(t0),
            1_000,
            120_000,
            2_000,
            120_000,
            t0 + Duration::from_secs(1),
        ));
        // Fires immediately on duration change.
        assert!(should_update_smtc_timeline(
            Some(t0),
            1_000,
            120_000,
            1_042,
            240_000,
            t0 + Duration::from_millis(42),
        ));
        // Fires immediately on seek jump >= 1500 ms.
        assert!(should_update_smtc_timeline(
            Some(t0),
            10_000,
            120_000,
            11_500,
            120_000,
            t0 + Duration::from_millis(50),
        ));
        assert!(should_update_smtc_timeline(
            Some(t0),
            10_000,
            120_000,
            8_500,
            120_000,
            t0 + Duration::from_millis(50),
        ));
        // Extreme i64 values must not overflow/panic.
        assert!(should_update_smtc_timeline(
            Some(t0),
            -1,
            0,
            i64::MAX,
            i64::MAX,
            t0 + Duration::from_millis(1),
        ));
        assert!(should_update_smtc_timeline(
            Some(t0),
            i64::MAX,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            t0 + Duration::from_millis(1),
        ));
    }

    #[test]
    fn save_db_async_skips_stale_snapshot_after_sync_save_db() {
        let dir = std::env::temp_dir().join(format!("hybrid-save-db-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);

        // Hold db_write_lock so save_db_async queues behind us.
        let guard = bridge
            .db_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let before_completed = bridge.db_async_completed.load(Ordering::Acquire);
        bridge.db.save_resume_position("C:\\v.mkv", 10.0);
        bridge.save_db_async();
        // Bump generation and write a newer state synchronously once lock is released.
        bridge.db.save_resume_position("C:\\v.mkv", 55.0);
        let newer_gen = bridge.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
        hybrid_core::db::save_database_atomic(&bridge.db, &bridge.db_path).unwrap();
        drop(guard);

        // Wait deterministically for the queued async save task to actually finish running.
        let deadline = Instant::now() + Duration::from_secs(2);
        while bridge.db_async_completed.load(Ordering::Acquire) <= before_completed {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for queued save_db_async task to run"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let _guard = bridge
            .db_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(bridge.db_save_gen.load(Ordering::Acquire), newer_gen);
        let persisted = hybrid_core::db::load_database(&bridge.db_path);
        assert_eq!(persisted.db.get_resume_position("C:\\v.mkv"), 55.0);
        drop(_guard);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_for_exit_cancels_in_flight_clip_export_and_removes_partial_output() {
        let dir = std::env::temp_dir().join(format!("hybrid-clip-shutdown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_dir = dir.join("clips");
        std::fs::create_dir_all(&out_dir).unwrap();

        let src = dir.join("sample.mp4");
        std::fs::write(&src, b"fake video bytes").unwrap();

        let mock_ffmpeg = dir.join("mock-ffmpeg-slow.cmd");
        std::fs::write(
            &mock_ffmpeg,
            "@echo off\r\nfor %%A in (%*) do set last=%%~A\r\necho partial > \"%last%\"\r\nping -n 30 127.0.0.1 > nul\r\nexit /b 0\r\n",
        )
        .unwrap();

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.ffmpeg_bin_override = Some(mock_ffmpeg);
        bridge.db.preferences.screenshot_dir = out_dir.to_string_lossy().into_owned();
        bridge.db.preferences.auto_organize_screenshots = false;
        bridge.current_file = Some(src.to_string_lossy().into_owned());
        bridge.ui.current_secs = 2.0;

        bridge.toggle_clip_recording();
        assert!(bridge.clip_start_secs.is_some());
        bridge.ui.current_secs = 6.0;
        bridge.toggle_clip_recording();
        assert!(bridge.active_clip_export.is_some());
        assert_eq!(
            bridge.ui.recording_indicator,
            RecordingIndicatorMode::ClipSaving
        );

        // Give the mock ffmpeg process a moment to spawn and create its temp output file.
        std::thread::sleep(Duration::from_millis(200));

        // Attempting to start a second clip while the first is still saving must be blocked
        // without clobbering or orphaning the active export.
        let active_id = bridge.active_clip_export.as_ref().unwrap().export_id;
        bridge.toggle_clip_recording();
        assert!(bridge.clip_start_secs.is_none());
        assert_eq!(
            bridge.active_clip_export.as_ref().map(|e| e.export_id),
            Some(active_id)
        );
        assert!(bridge
            .ui
            .toasts
            .iter()
            .any(|t| t.message.contains("finish saving")));

        let started = Instant::now();
        bridge.shutdown_for_exit();
        bridge.poll_events();
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "shutdown_for_exit should cancel and drain clip export promptly"
        );
        assert!(bridge.active_clip_export.is_none());
        assert_eq!(
            bridge.ui.recording_indicator,
            RecordingIndicatorMode::Hidden
        );
        assert!(
            !bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error),
            "cancelling an in-flight clip on exit must not emit an error toast"
        );
        assert_eq!(
            std::fs::read_dir(&out_dir).unwrap().count(),
            0,
            "shutdown_for_exit must not leave partial clip outputs on disk"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mpv_exit_fullscreen_message_triggers_exit_in_mini_player() {
        let dir =
            std::env::temp_dir().join(format!("hybrid-mpv-exit-fs-mini-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let mut bridge = MediaBridge::new(dir.clone(), rt);
        bridge.ui.mini_player = true;
        bridge.pending_fullscreen_exit = false;

        bridge.handle_mpv_client_message(&["hybrid-exit-fullscreen".to_string()]);
        assert!(
            bridge.pending_fullscreen_exit,
            "hybrid-exit-fullscreen must signal pending_fullscreen_exit while in mini-player"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
