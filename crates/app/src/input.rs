//! Input routing, shortcuts, hold-to-burst, cursor idle auto-hide,
//! chrome auto-hide, mouse-wheel volume gestures, and drag-and-drop file routing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hybrid_core::media_scanner::is_media_extension;
use hybrid_core::shortcuts::ShortcutManager;

/// Modifier state for building canonical shortcut combo strings (`Ctrl+Shift+KeyS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// Formats modifier flags and a Web-style key code (`"Space"`, `"KeyS"`, `"ArrowLeft"`) into a combo string.
pub fn build_combo_string(code: &str, mods: KeyModifiers) -> String {
    let mut parts = Vec::with_capacity(5);
    if mods.ctrl {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if mods.meta {
        parts.push("Meta");
    }
    parts.push(code);
    parts.join("+")
}

pub const CURSOR_IDLE_TIMEOUT: Duration = Duration::from_millis(2000);
pub const CHROME_AUTO_HIDE_TIMEOUT: Duration = Duration::from_millis(2500);
pub const BURST_HOLD_THRESHOLD: Duration = Duration::from_millis(200);
pub const BURST_FRAME_INTERVAL: Duration = Duration::from_millis(250);

/// External subtitle file extensions supported for drag-and-drop (`controls.js:776`).
pub const SUBTITLE_EXTENSIONS: [&str; 9] =
    ["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi", "rt"];

/// Returns `true` when `path` has a supported subtitle file extension.
pub fn is_subtitle_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| SUBTITLE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Partitioned drag-and-drop payload matching `controls.js:765-816`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DroppedFilesPlan {
    Empty,
    /// Only subtitle files dropped while media is active -> load external tracks.
    LoadSubtitlesOnly(Vec<PathBuf>),
    /// Only subtitle files dropped while no media is open -> show toast error.
    SubtitlesWithoutMedia,
    /// Media files (optionally with companion subtitles loaded right after).
    OpenMedia {
        media_files: Vec<PathBuf>,
        companion_subtitles: Vec<PathBuf>,
        replace_playlist: bool,
    },
}

/// Classifies dropped paths into media vs subtitle actions (`controls.js:765-816`).
pub fn classify_dropped_files(paths: &[PathBuf], has_active_media: bool) -> DroppedFilesPlan {
    if paths.is_empty() {
        return DroppedFilesPlan::Empty;
    }

    let mut media_files = Vec::new();
    let mut subtitle_files = Vec::new();

    for path in paths {
        if is_subtitle_file(path) {
            subtitle_files.push(path.clone());
        } else if is_media_extension(path) || path.is_dir() {
            media_files.push(path.clone());
        }
    }

    if media_files.is_empty() && !subtitle_files.is_empty() {
        if has_active_media {
            return DroppedFilesPlan::LoadSubtitlesOnly(subtitle_files);
        } else {
            return DroppedFilesPlan::SubtitlesWithoutMedia;
        }
    }

    if !media_files.is_empty() {
        let replace_playlist = !subtitle_files.is_empty();
        return DroppedFilesPlan::OpenMedia {
            media_files,
            companion_subtitles: subtitle_files,
            replace_playlist,
        };
    }

    DroppedFilesPlan::Empty
}

/// High-level commands emitted by `InputController` for `MediaBridge` / window dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum InputAction {
    ShortcutAction(String),
    TakeSingleScreenshot,
    TakePngScreenshot,
    StartBurstCapture,
    StopBurstCapture,
    BurstTickCapture,
    CarouselNavigate(i32),
    CarouselClose,
    CarouselConfirmAction,
    DismissModalOrPopover,
    TogglePlaylistDrawer,
    ExitMiniPlayer,
    ExitFullscreen,
    AdjustVolumeDelta(i32),
}

/// Context needed to evaluate keyboard, mouse, wheel, idle cursor, and chrome auto-hide rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputContext {
    pub has_active_media: bool,
    pub is_playing: bool,
    pub is_fullscreen: bool,
    pub mini_player: bool,
    pub prevent_exit_fullscreen: bool,
    pub is_locked: bool,
    pub modal_open: bool,
    pub bg_accordion_open: bool,
    pub dropdown_open: bool,
    pub playlist_open: bool,
    pub text_input_focused: bool,
    pub recording_shortcut: bool,
    pub carousel_open: bool,
    pub carousel_restore_mode: bool,
    pub hovering_controls: bool,
    pub dragging_slider: bool,
    pub in_wheel_exclusion_zone: bool,
    pub mouse_button_down: bool,
    pub interactive_control_focused: bool,
}

/// Idle cursor tracker (`CursorManager`, `2000ms` threshold).
#[derive(Debug, Clone)]
pub struct CursorIdleTracker {
    last_activity: Instant,
    hidden: bool,
}

impl Default for CursorIdleTracker {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl CursorIdleTracker {
    pub fn new(now: Instant) -> Self {
        Self {
            last_activity: now,
            hidden: false,
        }
    }

    pub fn record_activity(&mut self, now: Instant) -> bool {
        self.last_activity = now;
        let changed = self.hidden;
        self.hidden = false;
        changed
    }

    /// Evaluates whether cursor should currently be hidden (`isPlaying && idle >= 2000ms && !modalOpen && !carousel && !editable && !hoveringControls && !mouseDown`).
    pub fn evaluate(&mut self, now: Instant, ctx: &InputContext) -> bool {
        let can_hide = ctx.is_playing
            && ctx.has_active_media
            && !ctx.modal_open
            && !ctx.bg_accordion_open
            && !ctx.dropdown_open
            && !ctx.carousel_open
            && !ctx.text_input_focused
            && !ctx.hovering_controls
            && !ctx.dragging_slider
            && !ctx.mouse_button_down;
        let next_hidden =
            can_hide && now.saturating_duration_since(self.last_activity) >= CURSOR_IDLE_TIMEOUT;
        self.hidden = next_hidden;
        self.hidden
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
}

/// Chrome auto-hide tracker (`controls.js:818-860`, `2500ms` threshold).
#[derive(Debug, Clone)]
pub struct ChromeAutoHide {
    last_activity: Instant,
    hidden: bool,
}

impl Default for ChromeAutoHide {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl ChromeAutoHide {
    pub fn new(now: Instant) -> Self {
        Self {
            last_activity: now,
            hidden: false,
        }
    }

    pub fn record_activity(&mut self, now: Instant) {
        self.last_activity = now;
        self.hidden = false;
    }

    /// Returns `true` when bottom chrome auto-hide is currently suppressed by UI/playback state.
    pub fn is_blocked(ctx: &InputContext) -> bool {
        !ctx.has_active_media
            || ctx.hovering_controls
            || ctx.dragging_slider
            || ctx.modal_open
            || ctx.bg_accordion_open
            || ctx.dropdown_open
            || ctx.text_input_focused
    }

    /// Returns `true` when bottom chrome should be auto-hidden.
    pub fn evaluate(&mut self, now: Instant, ctx: &InputContext) -> bool {
        if Self::is_blocked(ctx) {
            self.hidden = false;
            return false;
        }

        let elapsed = now.saturating_duration_since(self.last_activity);
        self.hidden = elapsed >= CHROME_AUTO_HIDE_TIMEOUT;
        self.hidden
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
}

fn is_pure_modifier_or_unmapped_code(code: &str) -> bool {
    code.is_empty()
        || matches!(
            code,
            "ControlLeft"
                | "ControlRight"
                | "ShiftLeft"
                | "ShiftRight"
                | "AltLeft"
                | "AltRight"
                | "MetaLeft"
                | "MetaRight"
                | "SuperLeft"
                | "SuperRight"
        )
}

fn is_silent_chrome_action(action: Option<&str>) -> bool {
    matches!(
        action,
        Some(
            "toggle-play"
                | "screenshot"
                | "screenshot-png"
                | "delete-latest-screenshot"
                | "restore-latest-screenshot"
                | "toggle-screenshot-carousel"
                | "toggle-restore-carousel"
        )
    )
}

/// Hold-to-burst screenshot state machine (`shortcuts.js:642-813`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BurstTrigger {
    Key(u32),
    Mouse(i32),
}

/// Stateful keyboard, screenshot-burst, mouse-button, wheel, and idle-timer controller.
pub struct InputController {
    pub shortcuts: ShortcutManager,
    pub cursor_tracker: CursorIdleTracker,
    pub chrome_hide: ChromeAutoHide,
    active_hold: Option<(BurstTrigger, Instant)>,
    burst_active: bool,
    last_burst_tick: Option<Instant>,
    pub burst_interval: Duration,
    pub burst_in_flight: bool,
    pub burst_seq: usize,
}

impl InputController {
    pub fn new(custom_bindings: BTreeMap<String, String>, screenshot_mouse_button: i32) -> Self {
        let now = Instant::now();
        let mut shortcuts = ShortcutManager::default();
        shortcuts.apply_custom_shortcuts(&custom_bindings);
        shortcuts.set_screenshot_mouse_button(screenshot_mouse_button);
        Self {
            shortcuts,
            cursor_tracker: CursorIdleTracker::new(now),
            chrome_hide: ChromeAutoHide::new(now),
            active_hold: None,
            burst_active: false,
            last_burst_tick: None,
            burst_interval: BURST_FRAME_INTERVAL,
            burst_in_flight: false,
            burst_seq: 0,
        }
    }

    pub fn set_burst_fps(&mut self, fps: f64) {
        let ms = (1000.0 / fps.clamp(1.0, 240.0)).floor().max(16.0) as u64;
        self.burst_interval = Duration::from_millis(ms);
    }

    pub fn is_burst_active(&self) -> bool {
        self.burst_active
    }

    /// Handles a key-down event (`code` matches Web `KeyboardEvent.code`, e.g. `"Space"`, `"KeyS"`).
    pub fn on_key_down(
        &mut self,
        now: Instant,
        code: &str,
        key_id: u32,
        mods: KeyModifiers,
        is_repeat: bool,
        ctx: &InputContext,
    ) -> Vec<InputAction> {
        if ctx.recording_shortcut || ctx.text_input_focused {
            self.chrome_hide.record_activity(now);
            if self.burst_active {
                self.cancel_burst();
                return vec![InputAction::StopBurstCapture];
            }
            self.active_hold = None;
            return Vec::new();
        }

        let combo = build_combo_string(code, mods);
        let action = self.shortcuts.resolve_action(&combo).map(str::to_string);

        // Play/pause, screenshot capture, delete, restore, and carousel navigation should not
        // wake the hidden control bar or titlebar.
        let suppress_chrome_wake = is_pure_modifier_or_unmapped_code(code)
            || is_silent_chrome_action(action.as_deref())
            || (ctx.carousel_open
                && matches!(
                    code,
                    "ArrowLeft" | "ArrowRight" | "Escape" | "Enter" | "KeyZ" | "KeyD"
                ));
        if !suppress_chrome_wake {
            self.chrome_hide.record_activity(now);
        }

        // Screenshot carousel keyboard interception (`shortcuts.js:571-606`)
        if ctx.carousel_open {
            match code {
                "ArrowLeft" => return vec![InputAction::CarouselNavigate(-1)],
                "ArrowRight" => return vec![InputAction::CarouselNavigate(1)],
                "Escape" => return vec![InputAction::CarouselClose],
                "Enter" => return vec![InputAction::CarouselConfirmAction],
                "KeyZ" if ctx.carousel_restore_mode => {
                    return vec![InputAction::CarouselConfirmAction]
                }
                "KeyD" if !ctx.carousel_restore_mode => {
                    return vec![InputAction::CarouselConfirmAction]
                }
                _ => {}
            }
            if ctx.carousel_restore_mode && action.as_deref() == Some("restore-latest-screenshot") {
                return vec![InputAction::CarouselConfirmAction];
            }
            if !ctx.carousel_restore_mode && action.as_deref() == Some("delete-latest-screenshot") {
                return vec![InputAction::CarouselConfirmAction];
            }
        }

        // UI lock guard (`shortcuts.js:619-629`) MUST run before Escape / exit-fullscreen
        // so pressing Escape cannot bypass UI Lock, while allowed actions still pass through
        // subsequent modal/media/repeat guards.
        if ctx.is_locked {
            let allowed = action
                .as_deref()
                .is_some_and(ShortcutManager::is_action_allowed_when_locked);
            if !allowed {
                return Vec::new();
            }
        }

        // Escape priority cascade (`shortcuts.js:932-964`):
        // - Always allow Escape to dismiss open overlays/modals/playlist.
        // - Only trigger exit-fullscreen via the resolved `exit-fullscreen` shortcut binding
        //   (so users can rebind or unbind `exit-fullscreen`), and respect `prevent_exit_fullscreen`.
        if action.as_deref() == Some("exit-fullscreen") {
            let resolved = self.resolve_escape_action(ctx);
            if resolved == InputAction::ExitFullscreen && ctx.prevent_exit_fullscreen {
                return Vec::new();
            }
            return vec![resolved];
        }
        if code == "Escape"
            && (ctx.carousel_open
                || ctx.dropdown_open
                || ctx.modal_open
                || ctx.bg_accordion_open
                || ctx.playlist_open
                || ctx.mini_player)
        {
            return vec![self.resolve_escape_action(ctx)];
        }

        let Some(action_id) = action else {
            return Vec::new();
        };

        // Modal guard (`shortcuts.js:635-640`)
        if ctx.modal_open
            && action_id != "toggle-mini-player"
            && (action_id != "toggle-play" || ctx.interactive_control_focused)
        {
            if self.burst_active {
                self.cancel_burst();
                return vec![InputAction::StopBurstCapture];
            }
            return Vec::new();
        }

        // Active-media guard (`shortcuts.js:846-876`). Keep this after carousel/Escape handling
        // and before screenshot hold processing so only resolved shortcut actions are gated.
        if !ctx.has_active_media && ShortcutManager::requires_media(&action_id) {
            return Vec::new();
        }

        if action_id == "screenshot" {
            if !ctx.has_active_media {
                return Vec::new();
            }
            if !is_repeat {
                self.active_hold = Some((BurstTrigger::Key(key_id), now));
            } else if !self.burst_active {
                if self.active_hold.is_none() {
                    self.active_hold = Some((BurstTrigger::Key(key_id), now));
                }
                self.burst_active = true;
                self.burst_seq = 0;
                self.last_burst_tick = Some(now);
                return vec![InputAction::StartBurstCapture];
            }
            return Vec::new();
        }

        if action_id == "screenshot-png" {
            if !ctx.has_active_media || is_repeat {
                return Vec::new();
            }
            return vec![InputAction::TakePngScreenshot];
        }

        let repeatable = ShortcutManager::is_repeatable_action(&action_id);
        if is_repeat && !repeatable {
            return Vec::new();
        }

        vec![InputAction::ShortcutAction(action_id)]
    }

    /// Handles a key-up event (resolves short tap screenshot vs ending burst hold).
    pub fn on_key_up(
        &mut self,
        code: &str,
        key_id: u32,
        mods: KeyModifiers,
        ctx: &InputContext,
    ) -> Vec<InputAction> {
        if ctx.recording_shortcut || ctx.text_input_focused {
            self.active_hold = None;
            if self.burst_active {
                self.cancel_burst();
                return vec![InputAction::StopBurstCapture];
            }
            return Vec::new();
        }

        let combo = build_combo_string(code, mods);
        let matches_active =
            matches!(self.active_hold, Some((BurstTrigger::Key(k), _)) if k == key_id);
        let matches_action = self.shortcuts.resolve_action(&combo) == Some("screenshot");
        if matches_active || matches_action {
            let was_burst = self.burst_active;
            let was_pressed = matches_active;
            self.active_hold = None;
            self.burst_active = false;
            self.burst_seq = 0;
            self.last_burst_tick = None;
            if was_burst {
                return vec![InputAction::StopBurstCapture];
            } else if was_pressed {
                return vec![InputAction::TakeSingleScreenshot];
            }
        }
        Vec::new()
    }

    /// Handles mouse button down mapped to Chromium button indices (`1=Middle, 3=Back/X1, 4=Forward/X2`).
    pub fn on_mouse_button_down(
        &mut self,
        now: Instant,
        mouse_btn: i32,
        ctx: &InputContext,
    ) -> Vec<InputAction> {
        let target = self.shortcuts.screenshot_mouse_button();
        let is_screenshot_trigger = target >= 0
            && mouse_btn == target
            && !ctx.text_input_focused
            && !ctx.modal_open
            && ctx.has_active_media
            && !ctx.carousel_open;

        if !is_screenshot_trigger {
            self.cursor_tracker.record_activity(now);
            let is_bare_video_left_click = mouse_btn == 0
                && ctx.has_active_media
                && !ctx.hovering_controls
                && !ctx.modal_open
                && !ctx.bg_accordion_open
                && !ctx.dropdown_open
                && !ctx.playlist_open
                && !ctx.text_input_focused
                && !ctx.is_locked;
            if !is_bare_video_left_click {
                self.chrome_hide.record_activity(now);
            }
            return Vec::new();
        }

        if self.active_hold.is_none() {
            self.active_hold = Some((BurstTrigger::Mouse(mouse_btn), now));
        }
        Vec::new()
    }

    /// Handles mouse button release for `screenshotMouseButton`.
    pub fn on_mouse_button_up(&mut self, mouse_btn: i32) -> Vec<InputAction> {
        let target = self.shortcuts.screenshot_mouse_button();
        if target < 0 || mouse_btn != target {
            return Vec::new();
        }
        if matches!(self.active_hold, Some((BurstTrigger::Mouse(b), _)) if b == mouse_btn) {
            let was_burst = self.burst_active;
            self.active_hold = None;
            self.burst_active = false;
            self.last_burst_tick = None;
            if was_burst {
                return vec![InputAction::StopBurstCapture];
            }
            return vec![InputAction::TakeSingleScreenshot];
        }
        Vec::new()
    }

    /// Handles vertical scroll wheel delta on the video viewport (`gestures.js:12-50`).
    pub fn on_mouse_wheel(
        &mut self,
        now: Instant,
        delta_x: f32,
        delta_y: f32,
        ctx: &InputContext,
    ) -> Option<InputAction> {
        self.cursor_tracker.record_activity(now);
        self.chrome_hide.record_activity(now);

        if ctx.is_locked
            || !ctx.has_active_media
            || ctx.carousel_open
            || ctx.modal_open
            || ctx.bg_accordion_open
            || ctx.in_wheel_exclusion_zone
        {
            return None;
        }
        if delta_y.abs() < 1.0 || delta_x.abs() > delta_y.abs() {
            return None;
        }
        // Scroll up (`delta_y > 0` in winit LineDelta / PixelDelta) -> +5%, scroll down -> -5%
        let step = if delta_y > 0.0 { 5 } else { -5 };
        Some(InputAction::AdjustVolumeDelta(step))
    }

    /// Periodic tick (`~30-60Hz`): promotes 200ms holds into burst capture and ticks burst frames,
    /// plus updates cursor/chrome idle timers.
    pub fn tick(&mut self, now: Instant, ctx: &InputContext) -> (Vec<InputAction>, bool, bool) {
        let mut actions = Vec::new();

        if let Some((_, started_at)) = self.active_hold {
            if !self.burst_active
                && now.saturating_duration_since(started_at) >= BURST_HOLD_THRESHOLD
            {
                self.burst_active = true;
                self.burst_seq = 0;
                self.last_burst_tick = Some(now);
                actions.push(InputAction::StartBurstCapture);
            } else if self.burst_active {
                let due = !self.burst_in_flight
                    && self
                        .last_burst_tick
                        .map(|t| now.saturating_duration_since(t) >= self.burst_interval)
                        .unwrap_or(true);
                // Electron pauses the burst after frame 1 while mpv is paused; avoid writing
                // duplicate static frames and matching disk churn.
                if due && (self.burst_seq == 0 || ctx.is_playing) {
                    self.burst_seq += 1;
                    self.last_burst_tick = Some(now);
                    actions.push(InputAction::BurstTickCapture);
                }
            }
        }

        let hide_cursor = self.cursor_tracker.evaluate(now, ctx);
        let hide_chrome = self.chrome_hide.evaluate(now, ctx);
        (actions, hide_cursor, hide_chrome)
    }

    /// Cancels any active screenshot hold/burst on window focus loss (`shortcuts.js:794-826`).
    pub fn on_focus_lost(&mut self) -> Vec<InputAction> {
        self.active_hold = None;
        if self.burst_active {
            self.burst_active = false;
            self.burst_seq = 0;
            self.last_burst_tick = None;
            return vec![InputAction::StopBurstCapture];
        }
        Vec::new()
    }

    fn cancel_burst(&mut self) {
        self.active_hold = None;
        self.burst_active = false;
        self.burst_seq = 0;
        self.last_burst_tick = None;
    }

    /// Escape priority: mini-player (dropdown -> exit mini player) -> carousel -> dropdown/modal/bgPopover -> playlist -> exit fullscreen.
    pub fn resolve_escape_action(&self, ctx: &InputContext) -> InputAction {
        if ctx.mini_player {
            return if ctx.dropdown_open {
                InputAction::DismissModalOrPopover
            } else {
                InputAction::ExitMiniPlayer
            };
        }
        if ctx.carousel_open {
            InputAction::CarouselClose
        } else if ctx.dropdown_open || ctx.modal_open || ctx.bg_accordion_open {
            InputAction::DismissModalOrPopover
        } else if ctx.playlist_open {
            InputAction::TogglePlaylistDrawer
        } else {
            InputAction::ExitFullscreen
        }
    }

    /// Time until the next burst/idle state transition so the event loop can use `WaitUntil`.
    pub fn next_wake_deadline(&self, now: Instant, ctx: &InputContext) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut push_candidate = |t: Instant| {
            earliest = Some(match earliest {
                Some(cur) if cur <= t => cur,
                _ => t,
            });
        };

        if let Some((_, started_at)) = self.active_hold {
            if !self.burst_active {
                push_candidate(started_at + BURST_HOLD_THRESHOLD);
            } else if !self.burst_in_flight && (self.burst_seq == 0 || ctx.is_playing) {
                if let Some(last) = self.last_burst_tick {
                    push_candidate(last + self.burst_interval);
                } else {
                    push_candidate(now);
                }
            }
        }
        if ctx.is_playing
            && ctx.has_active_media
            && !ctx.modal_open
            && !ctx.bg_accordion_open
            && !ctx.dropdown_open
            && !ctx.carousel_open
            && !ctx.text_input_focused
            && !ctx.hovering_controls
            && !ctx.dragging_slider
            && !ctx.mouse_button_down
            && !self.cursor_tracker.is_hidden()
        {
            push_candidate(self.cursor_tracker.last_activity + CURSOR_IDLE_TIMEOUT);
        }
        if !ChromeAutoHide::is_blocked(ctx) && !self.chrome_hide.is_hidden() {
            push_candidate(self.chrome_hide.last_activity + CHROME_AUTO_HIDE_TIMEOUT);
        }
        earliest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn next_wake_deadline_is_none_when_chrome_auto_hide_is_blocked() {
        let mut ctrl = InputController::new(BTreeMap::new(), 3);
        let past = Instant::now() - Duration::from_secs(10);
        ctrl.chrome_hide.last_activity = past;
        let now = Instant::now();

        // Welcome / no active media: auto-hide is blocked -> must NOT return a stale past deadline
        let idle_ctx = InputContext {
            has_active_media: false,
            is_playing: false,
            is_fullscreen: false,
            ..Default::default()
        };
        assert!(ctrl.next_wake_deadline(now, &idle_ctx).is_none());

        // Playing but hovering controls: blocked -> must NOT spin
        let hovering_ctx = InputContext {
            has_active_media: true,
            is_playing: true,
            hovering_controls: true,
            ..Default::default()
        };
        assert!(ctrl.next_wake_deadline(now, &hovering_ctx).is_none());

        // Playing with modal open: blocked -> must NOT spin
        let modal_ctx = InputContext {
            has_active_media: true,
            is_playing: true,
            modal_open: true,
            ..Default::default()
        };
        assert!(ctrl.next_wake_deadline(now, &modal_ctx).is_none());
    }

    #[test]
    fn mini_player_escape_and_modal_guards() {
        let mut ctrl = InputController::new(BTreeMap::new(), 3);
        let now = Instant::now();

        // Escape exits mini player even when prevent_exit_fullscreen is true
        let mini_prevent_ctx = InputContext {
            has_active_media: true,
            mini_player: true,
            prevent_exit_fullscreen: true,
            ..Default::default()
        };
        let actions = ctrl.on_key_down(
            now,
            "Escape",
            0,
            KeyModifiers::default(),
            false,
            &mini_prevent_ctx,
        );
        assert_eq!(actions, vec![InputAction::ExitMiniPlayer]);

        // Escape dismisses open dropdown before exiting mini player
        let mini_dropdown_ctx = InputContext {
            has_active_media: true,
            mini_player: true,
            dropdown_open: true,
            ..Default::default()
        };
        let actions = ctrl.on_key_down(
            now,
            "Escape",
            0,
            KeyModifiers::default(),
            false,
            &mini_dropdown_ctx,
        );
        assert_eq!(actions, vec![InputAction::DismissModalOrPopover]);

        // toggle-mini-player shortcut is not blocked when a modal is open
        let mut bindings = BTreeMap::new();
        bindings.insert("toggle-mini-player".to_string(), "KeyI".to_string());
        let mut ctrl_with_binding = InputController::new(bindings, 3);
        let modal_ctx = InputContext {
            has_active_media: true,
            modal_open: true,
            ..Default::default()
        };
        let actions = ctrl_with_binding.on_key_down(
            now,
            "KeyI",
            0,
            KeyModifiers::default(),
            false,
            &modal_ctx,
        );
        assert_eq!(
            actions,
            vec![InputAction::ShortcutAction(
                "toggle-mini-player".to_string()
            )]
        );
    }
}
