//! `winit` desktop window + `wgpu`/`FrameCompositor` UI/video/shader compositing,
//! AccessKit tree bridging, Win32 subclass hit-test sync, and `--headless-snapshot` PNG export.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accesskit::{Action, ActionData, ActionRequest};
use accesskit_winit::Adapter as AccessKitAdapter;
use hybrid_core::binary_resolver::BinarySearchPaths;
use hybrid_shaders::{
    BlurRequests, EffectInstanceConfig, FrameCompositor, GpuContext, OutputColorMode, SceneSource,
    SdfGlassRect, ThemeMode, UiSampleMode, UiTextureId, UiTexturedQuad, VideoFitMode,
    VideoFrameTransform, WelcomeBackgroundKind,
};
use hybrid_ui::fonts::{FontRole, TextEngine};
use hybrid_ui::icons::{SvgRasterizer, SvgVariant};
use hybrid_ui::primitives::{
    CursorHint, HitRegion, HitTarget, RectPx, TextAlign, UiFrameOutput, UiTextRun,
};
use hybrid_ui::state::{
    BgControlInputType, CarouselMode, DropdownKind, ModalId, RecordingIndicatorMode, ToastItem,
    ToastKind, UiState, WindowMaximizeState, BG_CONTROLS_CATALOG, PLAYLIST_ITEM_HEIGHT,
};
use hybrid_ui::svg_catalog::SvgId;
use hybrid_ui::tokens::{ZIndex, SUBTITLE_FONT_SIZE_MAX, SUBTITLE_FONT_SIZE_MIN};
use hybrid_ui::HybridUi;
use hybrid_win32_shell::{
    apply_null_brush, extract_hwnd_from_winit, DipRect, DisplaySleepInhibitor, ShellWindowEvent,
    SingleInstanceServer, ThemeMode as ShellThemeMode, WindowSubclass,
};
use tokio::runtime::Runtime;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use crate::cli::{AppCliArgs, HeadlessSnapshotOptions, SnapshotOverlayKind};
use crate::input::{
    build_combo_string, classify_dropped_files, DroppedFilesPlan, InputAction, InputContext,
    InputController, KeyModifiers,
};
use crate::media_bridge::{FocusedTextField, MediaBridge};
use crate::network_monitor::{
    has_online_network_adapter, spawn_network_change_listener_with_wake, NetworkChangeListener,
};
use crate::perf_probe;

mod a11y_input;
mod desktop_app;
mod event_loop;
mod gpu_resources;
mod snapshot;
mod ui_pass;

#[cfg(test)]
mod tests;

pub use a11y_input::{
    dispatch_accesskit_request, find_hit_target_for_accesskit_node, map_key_code,
    scale_a11y_tree_for_window,
};
pub use snapshot::render_headless_snapshot;
pub use ui_pass::UiGpuBridge;

use a11y_input::{
    advance_focus_tab, collect_modal_focusables, is_interactive_control_for_space,
    map_mouse_button, sync_hit_test_regions,
};
use desktop_app::{
    clamp_dropdown_scroll_to_focus, dropdown_meta, dropdown_total_items, is_network_media_arg,
    load_app_window_icon, log_fullscreen_event, show_startup_error_dialog,
};
#[cfg(test)]
use event_loop::has_active_ui_animations;
#[cfg(test)]
use gpu_resources::mpv_hdr_property_pairs;
use gpu_resources::{
    negotiate_surface_color_config, refresh_surface_hdr_if_needed, resize_idle_dx_bridge,
    sync_mpv_hdr_options, SurfaceHdrNegotiation,
};
use ui_pass::{to_shell_theme, upload_rgba_texture};

/// Custom event loop messages routed through `winit::event_loop::EventLoopProxy`.
#[derive(Debug)]
pub enum AppUserEvent {
    Wake,
    SingleInstanceArgs(Vec<String>),
    Shell(ShellWindowEvent),
    AccessKit(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for AppUserEvent {
    fn from(ev: accesskit_winit::Event) -> Self {
        Self::AccessKit(ev)
    }
}

struct DesktopSurfaceState {
    // Drop dx_bridge (which holds Arc<Window> in its callback) and GPU resources
    // before subclass and window teardown.
    dx_bridge: Option<hybrid_mpv_engine::DxBridge>,
    last_dx_video_dims: Option<(u32, u32)>,
    last_dx_10bit: bool,
    hdr_negotiation: SurfaceHdrNegotiation,
    last_frame_output: Option<UiFrameOutput>,
    uploaded_image_sources: HashMap<String, String>,
    gpu_bridge: UiGpuBridge,
    accesskit: AccessKitAdapter,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    adapter: wgpu::Adapter,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    subclass: WindowSubclass,
    window: Arc<Window>,
}

#[derive(Debug, Clone, Copy)]
struct PlaylistRowDragState {
    orig_idx: usize,
    start_x: f32,
    start_y: f32,
    grab_offset_y: f32,
    from_handle: bool,
    active: bool,
}

struct DesktopApp {
    rt: Arc<Runtime>,
    cli: AppCliArgs,
    bridge: MediaBridge,
    input: InputController,
    ui_engine: HybridUi,
    proxy: EventLoopProxy<AppUserEvent>,
    single_instance: Option<SingleInstanceServer>,
    sleep_inhibitor: DisplaySleepInhibitor,
    state: Option<DesktopSurfaceState>,
    network_rx: NetworkChangeListener,
    last_network_online: bool,
    mods: ModifiersState,
    cursor_dip: (f32, f32),
    mouse_down: bool,
    active_slider_drag: Option<(HitTarget, RectPx)>,
    playlist_resize_drag: Option<(f32, f32)>,
    playlist_row_drag: Option<PlaylistRowDragState>,
    last_left_release: Option<(Instant, (f32, f32))>,
    last_mini_drag_press: Option<(Instant, (f32, f32))>,
    suppress_next_left_release: bool,
    pending_video_click: Option<Instant>,
    pending_drop_paths: Vec<PathBuf>,
    drop_flush_at: Option<Instant>,
    pending_companion_subtitles: Vec<PathBuf>,
    companion_subtitle_flush_at: Option<Instant>,
    started_at: Instant,
    last_tick: Instant,
    last_shell_theme: ThemeMode,
    last_window_title: String,
    last_gridmotion_gen: u64,
    last_auto_hide: bool,
    window_focused: bool,
    last_ime_allowed: bool,
    last_ime_cursor_area: Option<RectPx>,
    fatal_tdr_notified: bool,
    ui_dirty: bool,
}

/// Launches the live `winit` desktop player event loop.
pub fn run_desktop_app(
    cli: AppCliArgs,
    single_instance: SingleInstanceServer,
    user_data_dir: PathBuf,
) -> Result<(), String> {
    let rt = Arc::new(Runtime::new().map_err(|e| format!("tokio runtime failed: {e}"))?);
    run_desktop_app_with_runtime(cli, single_instance, user_data_dir, rt)
}

/// Launches the live `winit` desktop player event loop using a caller-owned shared Tokio runtime.
pub fn run_desktop_app_with_runtime(
    cli: AppCliArgs,
    single_instance: SingleInstanceServer,
    user_data_dir: PathBuf,
    rt: Arc<Runtime>,
) -> Result<(), String> {
    let mut bridge = MediaBridge::new(user_data_dir, Arc::clone(&rt));
    if let Err(err) = bridge.init_mpv_engine() {
        eprintln!("[hybrid-app] mpv init deferred/unavailable: {err}");
    }

    let input = InputController::new(
        bridge.db.preferences.custom_shortcuts.clone(),
        bridge.db.preferences.screenshot_mouse_button,
    );

    let event_loop = EventLoop::<AppUserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("winit EventLoop::build: {e}"))?;
    let proxy = event_loop.create_proxy();
    let wake_proxy = proxy.clone();
    bridge.set_wake_callback(Arc::new(move || {
        let _ = wake_proxy.send_event(AppUserEvent::Wake);
    }));
    let net_wake_proxy = proxy.clone();

    let initial_theme = bridge.ui.theme;
    let initial_title = bridge.ui.window_title.clone();
    let mut app = DesktopApp {
        rt,
        cli,
        bridge,
        input,
        ui_engine: HybridUi::new(),
        proxy,
        single_instance: Some(single_instance),
        sleep_inhibitor: DisplaySleepInhibitor::new(),
        state: None,
        network_rx: spawn_network_change_listener_with_wake(Some(Arc::new(move || {
            let _ = net_wake_proxy.send_event(AppUserEvent::Wake);
        }))),
        last_network_online: has_online_network_adapter(),
        mods: ModifiersState::default(),
        cursor_dip: (0.0, 0.0),
        mouse_down: false,
        active_slider_drag: None,
        playlist_resize_drag: None,
        playlist_row_drag: None,
        last_left_release: None,
        last_mini_drag_press: None,
        suppress_next_left_release: false,
        pending_video_click: None,
        pending_drop_paths: Vec::new(),
        drop_flush_at: None,
        pending_companion_subtitles: Vec::new(),
        companion_subtitle_flush_at: None,
        started_at: Instant::now(),
        last_tick: Instant::now(),
        last_shell_theme: initial_theme,
        last_window_title: initial_title,
        last_gridmotion_gen: 0,
        last_auto_hide: false,
        window_focused: true,
        last_ime_allowed: false,
        last_ime_cursor_area: None,
        fatal_tdr_notified: false,
        ui_dirty: true,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("winit run_app: {e}"))
}
