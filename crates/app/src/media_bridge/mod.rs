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
    atomic_write_cookie_file, find_installed_chromium_browser, get_cookie_file_session_state,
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
use hybrid_ui::tokens::{SUBTITLE_FONT_SIZE_MAX, SUBTITLE_FONT_SIZE_MIN};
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

mod file_dialogs;
mod input_dispatch;
#[cfg(windows)]
mod picker;
mod playback;
mod playlist_sync;
mod screenshots_clips;
mod settings_persistence;
mod subtitles;
mod tracks_audio;
mod youtube;

#[cfg(test)]
mod tests;

pub use file_dialogs::{build_file_dialog_filters, FileDialogKind};
pub use playback::normalize_network_media_url;
pub use youtube::youtube_extras_opt_in_enabled;
#[allow(unused_imports)]
pub(crate) use youtube::{resolve_youtube_sign_in_route, YoutubeSignInRoute};

#[cfg(all(windows, test))]
use file_dialogs::pick_native_paths_shell;
use file_dialogs::pick_native_paths;
#[cfg(test)]
use playback::resolve_pause_ui_state;
use playback::should_update_smtc_timeline;
#[cfg(test)]
use youtube::build_ytdl_format;
use youtube::build_ytdl_format_with_hdr;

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
    /// True when `hybrid-player-db.json` was locked (`DATABASE_LOCKED`) at startup so disk
    /// writes stay disabled instead of clobbering the user's real DB with empty defaults (`AUD-03`).
    pub db_read_only: bool,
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
        let db_read_only = loaded
            .diagnostic
            .as_ref()
            .is_some_and(|d| d.code == "DATABASE_LOCKED");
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
            db_read_only,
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
            let toast_kind = if diag.code == "DATABASE_LOCKED" {
                ToastKind::Error
            } else {
                ToastKind::Info
            };
            bridge.push_toast(toast_kind, msg);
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
        self.db_save_deadline = None;
        self.save_db();
        if let Some(mpv) = &self.mpv {
            mpv.shutdown();
        }
        self.quit_requested = true;
    }

}
