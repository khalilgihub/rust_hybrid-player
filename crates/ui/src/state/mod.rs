//! Full interactive UI state model for Hybrid Player.
//! Covers Titlebar, Welcome Screen, Control Bar, Playlist virtualization (>80 items),
//! all OSDs & Clip Bezel Tab, Screenshot Preview/Carousel, and all 7 Modals + #bgAccordionPopover.

use std::collections::BTreeMap;

use hybrid_core::db::{HistoryEntry, PlaylistItemEntry};
use hybrid_core::equalizer::{EqualizerPreset, EqualizerState, EQ_BAND_COUNT};
use hybrid_core::shortcuts::{
    format_combo_for_display, SHORTCUT_CATALOG, SHORTCUT_CATEGORIES, VALID_SCREENSHOT_MOUSE_BUTTONS,
};
use hybrid_shaders::{
    ClearContext, DitherWavesConfig, FaultyTerminalConfig, GridMotionConfig, ParticlesConfig,
    QualityTier, ThemeMode, WelcomeBackgroundKind,
};

use crate::motion::{ElasticVolumeSpring, MotionProfile, UiAnimationState, WindowMotionState};
use crate::primitives::{HitTarget, VirtualSlice};
use crate::tokens::{FontConfig, ThemeTokens};

mod modals;
mod overlays;
mod playback;
mod playlist;
mod settings;
mod text_input;

pub use modals::*;
pub use overlays::*;
pub use playback::*;
pub use playlist::*;
pub use settings::*;
pub use text_input::*;

/// Interactive UI state for all Hybrid Player views, modals, overlays, and settings.
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub dpr: f32,
    pub window_title: String,
    pub window_maximize_state: WindowMaximizeState,
    pub mini_player: bool,
    pub theme: ThemeMode,
    pub accent_hex: String,
    pub font_config: FontConfig,
    pub motion_profile: MotionProfile,
    pub window_motion: WindowMotionState,
    pub welcome_active: bool,
    pub welcome_background: WelcomeBackgroundKind,
    pub welcome_quality: QualityTier,
    pub dither_cfg: DitherWavesConfig,
    pub particles_cfg: ParticlesConfig,
    pub faulty_cfg: FaultyTerminalConfig,
    pub gridmotion_cfg: GridMotionConfig,
    pub bg_accordion_open: bool,
    pub active_modal: Option<ModalId>,
    pub closing_modal: Option<ModalId>,
    pub active_dropdown: Option<DropdownKind>,
    pub dropdown_scroll_y: f32,
    pub active_color_picker: Option<ColorPickerTarget>,
    pub color_picker_hue: f32,

    // Playback & Control Bar
    pub playing: bool,
    pub is_audio_only: bool,
    pub is_youtube: bool,
    pub is_live_stream: bool,
    pub youtube_qualities_loading: bool,
    pub youtube_quality_label: String,
    pub youtube_quality_options: Vec<String>,
    pub current_secs: f64,
    pub duration_secs: f64,
    pub buffered_secs: f64,
    pub speed: f64,
    pub video_aspect_ratio: f32,
    pub volume_pct: u32,
    pub muted: bool,
    pub volume_boost_enabled: bool,
    pub volume_spring: ElasticVolumeSpring,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub ab_loop: AbLoopState,
    pub locked: bool,
    pub show_unlock_button: bool,
    /// Pointer hover persists the unlock pill until `set_unlock_hovered(false)`.
    pub unlock_hovered: bool,
    /// Playlist open state preserved while CSS-equivalent lock hiding is active.
    pub playlist_was_open_before_lock: bool,
    pub auto_hide_controls: bool,
    pub time_remaining_mode: bool,
    pub chapter_positions_norm: Vec<f32>,
    pub chapter_times_secs: Vec<f64>,
    pub chapter_titles: Vec<String>,
    pub current_chapter: Option<usize>,
    pub hover_thumb_norm: Option<f32>,
    pub hover_thumb_has_frame: bool,
    pub hover_thumb_loading: bool,
    pub hover_thumb_shimmer_phase: f32,
    pub is_dragging_progress: bool,

    // Recent files on welcome screen (max 5 rendered)
    pub recent_files: Vec<HistoryEntry>,

    // Playlist Drawer
    pub playlist: PlaylistUiState,

    // OSDs & Overlays
    pub volume_osd: VolumeOsdState,
    pub skip_indicator: SkipIndicatorState,
    pub seek_indicator: SeekIndicatorState,
    pub loading_visible: bool,
    pub network_loading_visible: bool,
    pub video_curtain_visible: bool,
    pub paused_frame_generation: u64,
    pub paused_frame_visible: bool,
    pub stats_overlay: StatsOverlayState,
    pub recording_indicator: RecordingIndicatorMode,
    pub recording_saved_frame_count: usize,
    /// Optional parenthesized presentation timestamp displayed beside the burst count.
    pub recording_pts: Option<String>,
    /// Elapsed clip-stop/save morph time; the app calls `begin_clip_stop_save`.
    pub clip_stop_elapsed_secs: f32,
    /// True while FFmpeg clip export is actively running (holds `ClipSaving` open until finished).
    pub clip_export_in_flight: bool,
    pub carousel_mode: CarouselMode,
    pub carousel_index: usize,
    pub carousel_total: usize,
    pub screenshot_notice: Option<String>,
    /// Optional single-shot status badge `(label, is_deleted)` shown on `SinglePreview`.
    pub screenshot_badge: Option<(String, bool)>,
    pub drop_overlay_active: bool,
    pub toasts: Vec<ToastItem>,

    // Equalizer, Subtitles, Audio, Stream & Settings UI state
    pub equalizer: EqualizerState,
    pub subtitle_tracks: Vec<TrackOption>,
    pub subtitle_delay_secs: f64,
    pub subtitle_font_size: u32,
    pub subtitle_bg_opacity_pct: u32,
    pub subtitle_font_color: String,
    pub subtitle_bg_color: String,
    pub audio_tracks: Vec<TrackOption>,
    pub audio_delay_secs: f64,
    pub network_stream_url: String,

    // Settings & Shortcuts
    pub auto_resume: bool,
    pub double_click_fullscreen: bool,
    pub seek_step_secs: u32,
    pub screenshot_dir: String,
    pub default_screenshot_dir: String,
    pub screenshot_format: String,
    pub auto_organize_screenshots: bool,
    pub screenshot_mouse_button: i32,
    pub shortcut_search_query: String,
    pub recording_shortcut_id: Option<String>,
    pub recording_shortcut_preview: Option<String>,
    pub custom_shortcuts: BTreeMap<String, String>,
    pub youtube_signed_in: bool,
    pub youtube_pot_active: bool,
    /// Opt-in gate for Rust-only YouTube extras (POT provider/badge and cookie-import
    /// buttons). Disabled by default so the default UI matches the Electron oracle.
    pub youtube_extras_enabled: bool,
    pub youtube_import_in_flight: bool,
    pub youtube_auth_in_flight: bool,
    pub ytdlp_status_text: String,
    pub ytdlp_version: String,
    pub ytdlp_update_available: bool,
    pub ytdlp_checking: bool,
    pub ytdlp_updating: bool,
    pub ytdlp_latest_version: Option<String>,
    pub gridmotion_custom_pictures: Vec<String>,
    /// Scroll offset (px) in Settings modal; 0.0 shows Appearance/Behavior/Screenshots at top.
    pub settings_scroll_y: f32,
    /// Scroll offset (px) in Background Settings modal (`ModalId::BgSettings`).
    pub bg_settings_scroll_y: f32,
    /// Scroll offset (px) in compact modals (`Equalizer`, `Subtitles`, `Audio`) on short viewports.
    pub modal_scroll_y: f32,
    /// Independent scroll offset (px) inside Settings keyboard shortcut categories list (`max-height: 290px`).
    pub shortcut_scroll_y: f32,
    /// Currently hovered hit target (updated on `CursorMoved` for `:hover` & tooltips).
    pub hovered_target: Option<HitTarget>,
    /// Elapsed hover dwell time on `hovered_target` for delayed tooltip pill visibility.
    pub hover_tooltip_elapsed_secs: f32,
    /// Currently focused text input (`PlaylistSearch`, `NetworkStreamUrl`, `ShortcutSearch`).
    pub focused_text_field: Option<FocusedTextField>,
    /// Per-field caret/selection/scroll offsets.
    /// Active IME preedit composition string `(text, optional byte selection range)` for `focused_text_field`.
    pub ime_preedit: Option<(String, Option<(usize, usize)>)>,
    pub text_cursors: TextFieldCursors,
    /// Keyboard/AccessKit focused hit target (for modal Tab trap and `:focus-visible` outlines).
    pub focused_target: Option<HitTarget>,
    /// Whether `:focus-visible` outline should render around `focused_target` (`true` on keyboard/Tab).
    pub focus_visible: bool,
    /// Focus target saved on modal open and restored on modal close.
    pub saved_focus_before_modal: Option<HitTarget>,
    /// Frame-timed UI animation & OSD countdown state.
    pub anim: UiAnimationState,
}

fn default_dither_medium() -> DitherWavesConfig {
    DitherWavesConfig::for_quality(QualityTier::Medium)
}

fn default_particles_medium() -> ParticlesConfig {
    ParticlesConfig::for_quality(QualityTier::Medium)
}

fn default_faulty_medium() -> FaultyTerminalConfig {
    FaultyTerminalConfig::for_quality(QualityTier::Medium)
}

fn default_gridmotion_medium() -> GridMotionConfig {
    GridMotionConfig::for_quality(QualityTier::Medium)
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            viewport_w: 1280.0,
            viewport_h: 720.0,
            dpr: 1.0,
            window_title: "Hybrid Player".to_string(),
            window_maximize_state: WindowMaximizeState::Restored,
            mini_player: false,
            theme: ThemeMode::Dark,
            accent_hex: "#e50914".to_string(),
            font_config: FontConfig::default(),
            motion_profile: MotionProfile::Balanced,
            window_motion: WindowMotionState::default(),
            welcome_active: true,
            welcome_background: WelcomeBackgroundKind::Dither,
            welcome_quality: QualityTier::Medium,
            dither_cfg: default_dither_medium(),
            particles_cfg: default_particles_medium(),
            faulty_cfg: default_faulty_medium(),
            gridmotion_cfg: default_gridmotion_medium(),
            bg_accordion_open: false,
            active_modal: None,
            closing_modal: None,
            active_dropdown: None,
            dropdown_scroll_y: 0.0,
            active_color_picker: None,
            color_picker_hue: 217.0,
            playing: false,
            is_audio_only: false,
            is_youtube: false,
            is_live_stream: false,
            youtube_qualities_loading: false,
            youtube_quality_label: "Auto".to_string(),
            youtube_quality_options: vec![
                "auto".to_string(),
                "1080p".to_string(),
                "720p".to_string(),
                "480p".to_string(),
                "360p".to_string(),
                "audio".to_string(),
            ],
            current_secs: 0.0,
            duration_secs: 0.0,
            buffered_secs: 0.0,
            speed: 1.0,
            video_aspect_ratio: 16.0 / 9.0,
            volume_pct: 100,
            muted: false,
            volume_boost_enabled: false,
            volume_spring: ElasticVolumeSpring::default(),
            repeat: RepeatMode::None,
            shuffle: false,
            ab_loop: AbLoopState::Off,
            locked: false,
            show_unlock_button: true,
            unlock_hovered: false,
            playlist_was_open_before_lock: false,
            auto_hide_controls: false,
            time_remaining_mode: false,
            chapter_positions_norm: Vec::new(),
            chapter_times_secs: Vec::new(),
            chapter_titles: Vec::new(),
            current_chapter: None,
            hover_thumb_norm: None,
            hover_thumb_has_frame: false,
            hover_thumb_loading: false,
            hover_thumb_shimmer_phase: 0.0,
            is_dragging_progress: false,
            recent_files: Vec::new(),
            playlist: PlaylistUiState::default(),
            volume_osd: VolumeOsdState {
                visible: false,
                percent: 100,
            },
            skip_indicator: SkipIndicatorState {
                visible: false,
                forward: true,
                accumulated_secs: 5,
            },
            seek_indicator: SeekIndicatorState {
                visible: false,
                target_secs: 0.0,
                duration_secs: 0.0,
                label: String::new(),
            },
            loading_visible: false,
            network_loading_visible: false,
            video_curtain_visible: false,
            paused_frame_generation: 0,
            paused_frame_visible: false,
            stats_overlay: StatsOverlayState {
                visible: false,
                codec: String::new(),
                resolution: String::new(),
                fps: String::new(),
                bitrate: String::new(),
                hwdec: String::new(),
                dropped_frames: 0,
                cache_secs: 0.0,
            },
            recording_indicator: RecordingIndicatorMode::Hidden,
            recording_saved_frame_count: 0,
            recording_pts: None,
            clip_stop_elapsed_secs: 0.0,
            clip_export_in_flight: false,
            carousel_mode: CarouselMode::Hidden,
            carousel_index: 0,
            carousel_total: 0,
            screenshot_notice: None,
            screenshot_badge: None,
            drop_overlay_active: false,
            toasts: Vec::new(),
            equalizer: EqualizerState::default(),
            subtitle_tracks: Vec::new(),
            subtitle_delay_secs: 0.0,
            subtitle_font_size: 28,
            subtitle_bg_opacity_pct: 60,
            subtitle_font_color: "#ffffff".to_string(),
            subtitle_bg_color: "#000000".to_string(),
            audio_tracks: Vec::new(),
            audio_delay_secs: 0.0,
            network_stream_url: String::new(),
            auto_resume: true,
            double_click_fullscreen: true,
            seek_step_secs: 5,
            screenshot_dir: String::new(),
            default_screenshot_dir: String::new(),
            screenshot_format: "jpg".to_string(),
            auto_organize_screenshots: true,
            screenshot_mouse_button: 3,
            shortcut_search_query: String::new(),
            recording_shortcut_id: None,
            recording_shortcut_preview: None,
            custom_shortcuts: BTreeMap::new(),
            youtube_signed_in: false,
            youtube_pot_active: false,
            youtube_extras_enabled: false,
            youtube_import_in_flight: false,
            youtube_auth_in_flight: false,
            ytdlp_status_text: "Ready".to_string(),
            ytdlp_version: "Bundled".to_string(),
            ytdlp_update_available: false,
            ytdlp_checking: false,
            ytdlp_updating: false,
            ytdlp_latest_version: None,
            gridmotion_custom_pictures: Vec::new(),
            settings_scroll_y: 0.0,
            bg_settings_scroll_y: 0.0,
            modal_scroll_y: 0.0,
            shortcut_scroll_y: 0.0,
            hovered_target: None,
            hover_tooltip_elapsed_secs: 0.0,
            focused_text_field: None,
            ime_preedit: None,
            text_cursors: TextFieldCursors::default(),
            focused_target: None,
            focus_visible: false,
            saved_focus_before_modal: None,
            anim: UiAnimationState::default(),
        }
    }
}

impl UiState {
    pub fn theme_tokens(&self) -> ThemeTokens {
        ThemeTokens::for_mode(self.theme).with_accent_hex(&self.accent_hex)
    }

    pub fn clear_context(&self) -> ClearContext {
        ClearContext {
            welcome_active: self.welcome_active,
            app_cold_start: self.window_motion.cold_start,
            max_transition: self.window_motion.max_transition,
        }
    }
}
