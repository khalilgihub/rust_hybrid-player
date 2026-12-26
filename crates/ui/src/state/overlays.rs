use super::*;

pub const MAX_VISIBLE_TOASTS: usize = 3;
pub const HOVER_TOOLTIP_DELAY_SECS: f32 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordingIndicatorMode {
    Hidden,
    BurstActive { count: usize },
    ClipActive { elapsed_ds: u64 },
    ClipSaving,
    Saved { label_frames: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CarouselMode {
    Hidden,
    SinglePreview,
    DeleteCarousel,
    RestoreCarousel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastKind {
    Info,
    Error,
    UpdateAvailable,
    UpdateSuccess,
}

/// Generic error-toast action. The app resolves `id` through `ToastDismiss` /
/// `ToastAction` hit targets; the UI model deliberately owns no callbacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastAction {
    pub id: String,
    pub label: String,
}

impl ToastAction {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToastItem {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub version_tag: Option<String>,
    /// Generic error actions, capped at Electron's two buttons by `push_toast`.
    pub actions: Vec<ToastAction>,
    pub downloading: bool,
    /// Remaining display lifetime in seconds (`toast.js`: Info `2.0s`, Error `12.0s`,
    /// UpdateAvailable `14.0s`, UpdateSuccess `3.0s`).
    pub remaining_secs: f32,
    /// Per-toast entrance fade/slide progress (`0.0..=1.0`).
    pub enter_t: f32,
    /// `true` once TTL expires and `.hiding` (`250ms`) exit animation is playing.
    pub closing: bool,
    /// Per-toast exit fade/slide progress (`0.0..=1.0`).
    pub exit_t: f32,
}

impl Default for ToastItem {
    fn default() -> Self {
        Self {
            id: 0,
            kind: ToastKind::Info,
            message: String::new(),
            version_tag: None,
            actions: Vec::new(),
            downloading: false,
            remaining_secs: 2.0,
            enter_t: 1.0,
            closing: false,
            exit_t: 0.0,
        }
    }
}

impl ToastItem {
    pub fn default_ttl_secs(kind: ToastKind) -> f32 {
        match kind {
            ToastKind::Info => 2.0,
            ToastKind::Error => 12.0,
            ToastKind::UpdateAvailable => 14.0,
            ToastKind::UpdateSuccess => 3.0,
        }
    }

    pub fn new(id: u64, kind: ToastKind, message: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            message: message.into(),
            version_tag: None,
            actions: Vec::new(),
            downloading: false,
            remaining_secs: Self::default_ttl_secs(kind),
            enter_t: 0.0,
            closing: false,
            exit_t: 0.0,
        }
    }

    pub fn with_actions(mut self, actions: impl IntoIterator<Item = ToastAction>) -> Self {
        self.actions = actions.into_iter().take(2).collect();
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkipIndicatorState {
    pub visible: bool,
    pub forward: bool,
    pub accumulated_secs: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeekIndicatorState {
    pub visible: bool,
    pub target_secs: f64,
    pub duration_secs: f64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatsOverlayState {
    pub visible: bool,
    pub codec: String,
    pub resolution: String,
    pub fps: String,
    pub bitrate: String,
    pub hwdec: String,
    pub dropped_frames: u64,
    pub cache_secs: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VolumeOsdState {
    pub visible: bool,
    pub percent: u32,
}

impl UiState {
    /// Call on pointer/keyboard activity. Locking never shows the pill until activity occurs.
    pub fn notify_activity(&mut self) {
        if self.locked && self.show_unlock_button {
            if self.anim.unlock_t == 0.0 {
                self.anim.trigger_unlock_in();
            } else {
                self.anim.unlock_ttl_secs = 2.0;
            }
        }
    }

    /// Synchronizes lock state and removes stale unlock activity on either transition.
    pub fn set_locked_ui(&mut self, locked: bool) {
        self.locked = locked;
        self.unlock_hovered = false;
        self.anim.unlock_t = 0.0;
        self.anim.unlock_ttl_secs = 0.0;
    }

    /// Hover entry cancels the hide countdown; leaving grants a fresh two seconds.
    pub fn set_unlock_hovered(&mut self, hovered: bool) {
        if !self.locked || !self.show_unlock_button {
            self.unlock_hovered = false;
            self.anim.unlock_t = 0.0;
            self.anim.unlock_ttl_secs = 0.0;
            return;
        }
        self.unlock_hovered = hovered;
        self.anim.unlock_ttl_secs = 2.0;
        if hovered && self.anim.unlock_t == 0.0 {
            self.anim.trigger_unlock_in();
        }
    }

    /// Updates burst state and starts the 180ms flash only when the count changes.
    pub fn set_burst_capture(&mut self, count: usize, pts: Option<String>) {
        let count_changed = !matches!(
            self.recording_indicator,
            RecordingIndicatorMode::BurstActive { count: old } if old == count
        );
        self.recording_indicator = RecordingIndicatorMode::BurstActive { count };
        self.recording_pts = pts.filter(|p| !p.trim().is_empty());
        if count_changed {
            self.anim.trigger_recording_digit_flash();
        }
    }

    /// Starts stop-pop, square-to-folder, 1s hold, then 350ms bezel-exit sequencing.
    pub fn begin_clip_stop_save(&mut self, _elapsed_ds: u64) {
        self.recording_indicator = RecordingIndicatorMode::ClipSaving;
        self.clip_stop_elapsed_secs = 0.0;
        self.anim.trigger_clip_stop_save();
    }

    /// Advances all active UI animations, OSD countdowns, and `volume_spring` by `dt_secs`.
    /// Returns `true` if any animation or timer remains active and needs another redraw.
    pub fn step_animations(&mut self, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.0, 0.1);
        let mut active = false;

        if self.volume_spring.step_dt(dt) {
            active = true;
        }

        let fast_s = (self.motion_profile.fast_ms() / 1000.0).max(0.01);
        let med_s = (self.motion_profile.medium_ms() / 1000.0).max(0.01);
        let slow_s = (self.motion_profile.slow_ms() / 1000.0).max(0.01);

        if self.anim.modal_t < 1.0 {
            self.anim.modal_t = (self.anim.modal_t + dt / med_s).min(1.0);
            if self.anim.modal_t >= 1.0 && self.anim.modal_closing {
                self.anim.modal_closing = false;
                self.closing_modal = None;
            }
            active = true;
        } else if self.anim.modal_closing {
            self.anim.modal_closing = false;
            self.closing_modal = None;
        }

        if self.anim.playlist_t < 1.0 {
            self.anim.playlist_t = (self.anim.playlist_t + dt / 0.35).min(1.0);
            if self.anim.playlist_t >= 1.0 && self.anim.playlist_closing {
                self.anim.playlist_closing = false;
            }
            active = true;
        } else if self.anim.playlist_closing {
            self.anim.playlist_closing = false;
        }

        if self.anim.bg_accordion_t < 1.0 {
            self.anim.bg_accordion_t = (self.anim.bg_accordion_t + dt / med_s).min(1.0);
            if self.anim.bg_accordion_t >= 1.0 && self.anim.bg_accordion_closing {
                self.anim.bg_accordion_closing = false;
            }
            active = true;
        } else if self.anim.bg_accordion_closing {
            self.anim.bg_accordion_closing = false;
        }

        let controls_target = if self.auto_hide_controls || self.locked {
            0.0
        } else {
            1.0
        };
        if (self.anim.controls_t - controls_target).abs() > 0.002 {
            let step = dt / 0.35;
            if self.anim.controls_t < controls_target {
                self.anim.controls_t = (self.anim.controls_t + step).min(controls_target);
            } else {
                self.anim.controls_t = (self.anim.controls_t - step).max(controls_target);
            }
            active = true;
        } else {
            self.anim.controls_t = controls_target;
        }

        if !self.locked || !self.show_unlock_button {
            self.unlock_hovered = false;
            self.anim.unlock_t = 0.0;
            self.anim.unlock_ttl_secs = 0.0;
        } else {
            if self.anim.unlock_ttl_secs > 0.0 && !self.unlock_hovered {
                self.anim.unlock_ttl_secs = (self.anim.unlock_ttl_secs - dt).max(0.0);
                active = true;
            }
            let unlock_target = if self.anim.unlock_ttl_secs > 0.0 || self.unlock_hovered {
                1.0
            } else {
                0.0
            };
            if (self.anim.unlock_t - unlock_target).abs() > 0.002 {
                let step = dt / 0.22;
                self.anim.unlock_t = if self.anim.unlock_t < unlock_target {
                    (self.anim.unlock_t + step).min(unlock_target)
                } else {
                    (self.anim.unlock_t - step).max(unlock_target)
                };
                active = true;
            } else {
                self.anim.unlock_t = unlock_target;
            }
        }

        if self.welcome_active || self.locked {
            self.anim.progress_fill_ratio = if self.is_live_stream {
                1.0
            } else {
                (self.current_secs / self.duration_secs.max(0.001)).clamp(0.0, 1.0) as f32
            };
            self.anim.progress_fill_target = self.anim.progress_fill_ratio;
            self.anim.progress_fill_speed = 0.0;
            self.anim.progress_buffer_ratio =
                (self.buffered_secs / self.duration_secs.max(0.001)).clamp(0.0, 1.0) as f32;
            self.anim.progress_buffer_target = self.anim.progress_buffer_ratio;
            self.anim.progress_buffer_speed = 0.0;
        } else {
            // CSS width transitions: linear 50ms played fill / 100ms buffer. A seek or drag snaps
            // immediately instead of interpolating from the stale pre-seek position.
            let progress_duration = self.duration_secs.max(0.001);
            let fill_target = if self.is_live_stream {
                1.0
            } else {
                (self.current_secs / progress_duration).clamp(0.0, 1.0) as f32
            };
            let buffer_target = (self.buffered_secs / progress_duration).clamp(0.0, 1.0) as f32;
            for (current, old_target, speed, target, duration) in [
                (
                    &mut self.anim.progress_fill_ratio,
                    &mut self.anim.progress_fill_target,
                    &mut self.anim.progress_fill_speed,
                    fill_target,
                    0.05,
                ),
                (
                    &mut self.anim.progress_buffer_ratio,
                    &mut self.anim.progress_buffer_target,
                    &mut self.anim.progress_buffer_speed,
                    buffer_target,
                    0.10,
                ),
            ] {
                if (*old_target - target).abs() > 1e-5 {
                    let delta = (target - *old_target).abs();
                    if self.is_dragging_progress || delta > 0.25 {
                        *current = target;
                        *speed = 0.0;
                    } else {
                        *speed = (target - *current).abs() / duration;
                    }
                    *old_target = target;
                }
                if dt > 0.0 && (*current - target).abs() > 0.0005 {
                    let step = (*speed * dt).max(0.0);
                    *current = if *current < target {
                        (*current + step).min(target)
                    } else {
                        (*current - step).max(target)
                    };
                    active = true;
                } else if dt > 0.0 {
                    *current = target;
                    *speed = 0.0;
                }
            }
        }

        if self.anim.recording_digit_t > 0.0 {
            self.anim.recording_digit_t = (self.anim.recording_digit_t - dt).max(0.0);
            active = true;
        }
        if self.anim.clip_stop_pop_t > 0.0 {
            self.anim.clip_stop_pop_t = (self.anim.clip_stop_pop_t - dt).max(0.0);
            active = true;
        }
        if self.anim.clip_folder_t > 0.0 {
            self.anim.clip_folder_t = (self.anim.clip_folder_t - dt).max(0.0);
            active = true;
        }
        if self.recording_indicator == RecordingIndicatorMode::ClipSaving {
            if self.clip_export_in_flight {
                // Keep ClipSaving spinner alive while FFmpeg is still exporting instead of auto-hiding at 1.35s.
                self.anim.spinner_phase = (self.anim.spinner_phase + dt / 0.8).fract();
                active = true;
            } else {
                self.clip_stop_elapsed_secs += dt;
                if self.clip_stop_elapsed_secs >= 1.0 && self.anim.clip_exit_t == 0.0 {
                    self.anim.trigger_clip_exit();
                }
                if self.anim.clip_exit_t > 0.0 {
                    self.anim.clip_exit_t = (self.anim.clip_exit_t - dt).max(0.0);
                    if self.anim.clip_exit_t == 0.0 {
                        self.recording_indicator = RecordingIndicatorMode::Hidden;
                    }
                    active = true;
                } else if self.recording_indicator == RecordingIndicatorMode::ClipSaving {
                    active = true;
                }
            }
        } else if self.anim.clip_exit_t > 0.0 {
            self.anim.clip_exit_t = (self.anim.clip_exit_t - dt).max(0.0);
            active = true;
        }

        if self.bg_accordion_open || self.anim.bg_accordion_closing {
            let kinds = [
                WelcomeBackgroundKind::Dither,
                WelcomeBackgroundKind::Particles,
                WelcomeBackgroundKind::Faulty,
                WelcomeBackgroundKind::Gridmotion,
                WelcomeBackgroundKind::None,
            ];
            let mut target_w = [1.0_f32; 5];
            let mut target_r = [0.0_f32; 5];
            let hovered_card = match &self.hovered_target {
                Some(HitTarget::BgAccordionCard(k)) => Some(*k),
                _ => None,
            };
            for (i, kind) in kinds.iter().enumerate() {
                if *kind == self.welcome_background {
                    target_w[i] = 3.8;
                    target_r[i] = 1.0;
                } else if hovered_card == Some(*kind) {
                    target_w[i] = 2.0;
                    target_r[i] = 1.0;
                }
            }
            let reduced = self.motion_profile == MotionProfile::Reduced;
            if self
                .anim
                .step_accordion_cards(dt, target_w, target_r, reduced)
            {
                active = true;
            }
        } else {
            self.anim.accordion_weights_initialized = false;
        }

        if self.anim.hover_thumb_t < 1.0 {
            self.anim.hover_thumb_t = (self.anim.hover_thumb_t + dt / fast_s).min(1.0);
            active = true;
        }
        if self.anim.toast_t < 1.0 {
            self.anim.toast_t = (self.anim.toast_t + dt / med_s).min(1.0);
            active = true;
        }
        if !self.toasts.is_empty() {
            let reduced = self.motion_profile == MotionProfile::Reduced;
            for toast in &mut self.toasts {
                if toast.enter_t < 1.0 {
                    toast.enter_t = if reduced {
                        1.0
                    } else {
                        (toast.enter_t + dt / fast_s).min(1.0)
                    };
                    active = true;
                }
                if !toast.closing {
                    if !toast.downloading {
                        toast.remaining_secs = (toast.remaining_secs - dt).max(0.0);
                        if toast.remaining_secs == 0.0 {
                            toast.closing = true;
                        }
                        active = true;
                    }
                } else {
                    toast.exit_t = if reduced {
                        1.0
                    } else {
                        (toast.exit_t + dt / 0.25).min(1.0)
                    };
                    active = true;
                }
            }
            self.toasts.retain(|t| !(t.closing && t.exit_t >= 1.0));
        }
        if self.anim.skip_t < 1.0 {
            self.anim.skip_t = (self.anim.skip_t + dt / slow_s).min(1.0);
            active = true;
        }
        if self.anim.screenshot_t < 1.0 {
            let dur = if self.anim.screenshot_deleting {
                0.45 // previewDeletePop: 0.45s
            } else if self.screenshot_badge.is_some() {
                0.40 // previewRestorePop: 0.40s
            } else {
                0.30 // .screenshot-preview entrance: 0.30s
            };
            let dur = if self.motion_profile == MotionProfile::Reduced {
                dur * 0.75
            } else {
                dur
            };
            self.anim.screenshot_t = (self.anim.screenshot_t + dt / dur).min(1.0);
            active = true;
        }

        if self.skip_indicator.visible && self.anim.skip_ttl_secs > 0.0 {
            self.anim.skip_ttl_secs = (self.anim.skip_ttl_secs - dt).max(0.0);
            if self.anim.skip_ttl_secs == 0.0 {
                self.skip_indicator.visible = false;
                self.skip_indicator.accumulated_secs = 0;
            }
            active = true;
        }

        if self.volume_osd.visible && self.anim.volume_osd_ttl_secs > 0.0 {
            self.anim.volume_osd_ttl_secs = (self.anim.volume_osd_ttl_secs - dt).max(0.0);
            if self.anim.volume_osd_ttl_secs == 0.0 {
                self.volume_osd.visible = false;
            }
            active = true;
        }

        if self.carousel_mode != CarouselMode::Hidden {
            if self.anim.screenshot_ttl_secs > 0.0 {
                self.anim.screenshot_ttl_secs = (self.anim.screenshot_ttl_secs - dt).max(0.0);
                if self.anim.screenshot_ttl_secs == 0.0 {
                    if self.anim.screenshot_deleting {
                        self.carousel_mode = CarouselMode::Hidden;
                        self.screenshot_badge = None;
                        self.anim.screenshot_deleting = false;
                    } else {
                        // Start 0.3s hiding exit transition matching CSS .screenshot-preview.hiding
                        self.anim.screenshot_hiding = true;
                        self.anim.screenshot_exit_t = 0.0;
                    }
                }
                active = true;
            } else if self.anim.screenshot_hiding {
                let hide_dur = if self.motion_profile == MotionProfile::Reduced {
                    0.20
                } else {
                    0.30 // transition: opacity 0.3s, transform 0.3s
                };
                self.anim.screenshot_exit_t =
                    (self.anim.screenshot_exit_t + dt / hide_dur).min(1.0);
                if self.anim.screenshot_exit_t >= 1.0 {
                    self.carousel_mode = CarouselMode::Hidden;
                    self.screenshot_badge = None;
                    self.anim.screenshot_hiding = false;
                    self.anim.screenshot_exit_t = 0.0;
                }
                active = true;
            }
        }

        if self.screenshot_notice.is_some() {
            if self.anim.screenshot_notice_t < 1.0 {
                let in_dur = if self.motion_profile == MotionProfile::Reduced {
                    0.15
                } else {
                    0.22 // screenshotNoticeIn: 0.22s
                };
                self.anim.screenshot_notice_t =
                    (self.anim.screenshot_notice_t + dt / in_dur).min(1.0);
                active = true;
            }
            if self.anim.screenshot_notice_ttl_secs > 0.0 {
                self.anim.screenshot_notice_ttl_secs =
                    (self.anim.screenshot_notice_ttl_secs - dt).max(0.0);
                if self.anim.screenshot_notice_ttl_secs == 0.0 {
                    self.anim.screenshot_notice_hiding = true;
                    self.anim.screenshot_notice_exit_t = 0.0;
                }
                active = true;
            } else if self.anim.screenshot_notice_hiding {
                let out_dur = if self.motion_profile == MotionProfile::Reduced {
                    0.15
                } else {
                    0.20 // transition: opacity 0.2s, transform 0.2s
                };
                self.anim.screenshot_notice_exit_t =
                    (self.anim.screenshot_notice_exit_t + dt / out_dur).min(1.0);
                if self.anim.screenshot_notice_exit_t >= 1.0 {
                    self.screenshot_notice = None;
                    self.anim.screenshot_notice_hiding = false;
                    self.anim.screenshot_notice_exit_t = 0.0;
                }
                active = true;
            }
        }

        if matches!(
            self.recording_indicator,
            RecordingIndicatorMode::Saved { .. }
        ) && self.anim.recording_saved_ttl_secs > 0.0
        {
            self.anim.recording_saved_ttl_secs = (self.anim.recording_saved_ttl_secs - dt).max(0.0);
            if self.anim.recording_saved_ttl_secs == 0.0 {
                self.recording_indicator = RecordingIndicatorMode::Hidden;
            }
            active = true;
        }

        self.anim.elapsed_secs += dt;

        // Recording pill entrance (`.recording-indicator` unhide -> recordingPillIn).
        let rec_hidden = matches!(self.recording_indicator, RecordingIndicatorMode::Hidden);
        if self.anim.recording_was_hidden && !rec_hidden {
            self.anim.recording_pill_t = 0.0;
        }
        self.anim.recording_was_hidden = rec_hidden;
        if self.anim.recording_pill_t < 1.0 {
            self.anim.recording_pill_t = (self.anim.recording_pill_t + dt / 0.3).min(1.0);
            active = true;
        }

        // Welcome entrance (welcomeTitlebarIn / welcomeControlIn).
        if self.anim.welcome_was_inactive && self.welcome_active {
            self.anim.welcome_t = 0.0;
        }
        self.anim.welcome_was_inactive = !self.welcome_active;
        if self.anim.welcome_t < 1.0 {
            self.anim.welcome_t = (self.anim.welcome_t + dt / 0.6).min(1.0);
            active = true;
        }

        // Custom-select dropdown fade (`.custom-select-dropdown` -> dropdownFadeIn).
        let dropdown_open = self.active_dropdown.is_some();
        if dropdown_open && !self.anim.dropdown_was_open {
            self.anim.dropdown_t = 0.0;
        }
        // A dropdown can be dismissed before its 180ms fade-in finishes. Without
        // completing the progress here, `dropdown_t` would stay < 1.0 forever and
        // `has_active_ui_animations` would keep the frame loop awake permanently.
        if !dropdown_open && self.anim.dropdown_was_open {
            self.anim.dropdown_t = 1.0;
        }
        self.anim.dropdown_was_open = dropdown_open;
        if dropdown_open && self.anim.dropdown_t < 1.0 {
            self.anim.dropdown_t = (self.anim.dropdown_t + dt / 0.18).min(1.0);
            active = true;
        }

        // Background settings section switch (`.bg-settings-group` -> bgSectionIn).
        let bg_kind = self.welcome_background as u8;
        if self.anim.bg_section_prev != Some(bg_kind) {
            self.anim.bg_section_prev = Some(bg_kind);
            self.anim.bg_section_t = 0.0;
        }
        if self.anim.bg_section_t < 1.0 {
            self.anim.bg_section_t = (self.anim.bg_section_t + dt / 0.25).min(1.0);
            active = true;
        }

        if self.hover_thumb_loading && self.hover_thumb_norm.is_some() {
            self.hover_thumb_shimmer_phase = (self.hover_thumb_shimmer_phase + dt / 0.8).fract();
            active = true;
        }
        let update_spinning = self
            .toasts
            .iter()
            .any(|t| t.kind == ToastKind::UpdateAvailable && t.downloading);
        if self.loading_visible || self.network_loading_visible || update_spinning {
            let period = if update_spinning { 0.7 } else { 0.8 };
            self.anim.spinner_phase = (self.anim.spinner_phase + dt / period).fract();
            active = true;
        }
        if matches!(
            self.recording_indicator,
            RecordingIndicatorMode::BurstActive { .. } | RecordingIndicatorMode::ClipActive { .. }
        ) && self.motion_profile != MotionProfile::Reduced
        {
            self.anim.recording_pulse_phase = (self.anim.recording_pulse_phase + dt / 1.8).fract();
            active = true;
        }
        if self.ab_loop != AbLoopState::Off {
            if self.motion_profile != MotionProfile::Reduced {
                self.anim.ab_pulse_phase = (self.anim.ab_pulse_phase + dt / 1.5).fract();
                active = true;
            } else {
                self.anim.ab_pulse_phase = 0.0;
            }
        } else {
            // Electron hides the indicator with `[hidden] { display: none }`, which restarts its
            // CSS animation the next time it is shown. Keep the next A-B badge fading in from
            // opacity 1 rather than resuming a stale phase.
            self.anim.ab_pulse_phase = 0.0;
        }
        if self.playlist.open
            && self.playing
            && self.playlist.current_index.is_some()
            && self.motion_profile != MotionProfile::Reduced
        {
            self.anim.playlist_eq_phase = (self.anim.playlist_eq_phase + dt / 0.9).fract();
            active = true;
        }
        if self.playlist.step_row_animations(dt) {
            active = true;
        }

        if self.hovered_target.is_some()
            && self.hover_tooltip_elapsed_secs < HOVER_TOOLTIP_DELAY_SECS
        {
            self.hover_tooltip_elapsed_secs =
                (self.hover_tooltip_elapsed_secs + dt).min(HOVER_TOOLTIP_DELAY_SECS);
            if self.hover_tooltip_elapsed_secs < HOVER_TOOLTIP_DELAY_SECS {
                active = true;
            }
        }

        active
    }

    pub fn push_toast(&mut self, mut toast: ToastItem) {
        if toast.kind == ToastKind::UpdateAvailable {
            self.toasts.retain(|t| t.kind != ToastKind::UpdateAvailable);
        }
        toast.actions.truncate(2);
        if toast.remaining_secs <= 0.0 {
            toast.remaining_secs = ToastItem::default_ttl_secs(toast.kind);
        }
        toast.enter_t = 0.0;
        toast.closing = false;
        toast.exit_t = 0.0;
        self.toasts.push(toast);
        if self.toasts.len() > MAX_VISIBLE_TOASTS {
            let drain_count = self.toasts.len() - MAX_VISIBLE_TOASTS;
            self.toasts.drain(0..drain_count);
        }
        self.anim.trigger_toast_in();
    }
}
