//! AccessKit accessibility tree builder for Hybrid Player.
//! Enforces modal inertness (background controls excluded when a modal is open),
//! ARIA roles, slider ranges, toggle states, live OSD announcements, and hit bounds.

use std::collections::HashSet;

use accesskit::{Action, Live, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate};
use hybrid_shaders::parse_hex_rgb;

use crate::layout::dropdown_option_labels;
use crate::primitives::{HitRegion, HitTarget, RectPx, VirtualSlice};
use crate::state::{
    BgControlInputType, ColorPickerTarget, ModalId, RecordingIndicatorMode, RepeatMode, UiState,
    BG_CONTROLS_CATALOG,
};

pub const A11Y_ROOT_ID: NodeId = NodeId(1);
pub const A11Y_TITLEBAR_ID: NodeId = NodeId(2);
pub const A11Y_WELCOME_ID: NodeId = NodeId(3);
pub const A11Y_CONTROLS_ID: NodeId = NodeId(4);
pub const A11Y_PLAYLIST_ID: NodeId = NodeId(5);
pub const A11Y_MODAL_ID: NodeId = NodeId(6);
pub const A11Y_LIVE_OSD_ID: NodeId = NodeId(7);

fn to_ak_rect(r: RectPx) -> Rect {
    Rect {
        x0: r.x as f64,
        y0: r.y as f64,
        x1: (r.x + r.width) as f64,
        y1: (r.y + r.height) as f64,
    }
}

fn find_bounds(hit_regions: &[HitRegion], target: &HitTarget) -> Option<RectPx> {
    hit_regions
        .iter()
        .find(|h| &h.target == target)
        .and_then(HitRegion::clipped_rect)
}

struct TreeBuilder<'a> {
    nodes: Vec<(NodeId, Node)>,
    used_ids: HashSet<u64>,
    hit_regions: &'a [HitRegion],
    focused_target: Option<&'a HitTarget>,
    focused_node: Option<NodeId>,
}

fn stable_node_hash(tag: &str) -> u64 {
    // Deterministic FNV-1a 64-bit hash kept >= 1000 so it never collides with reserved root/container IDs (1..=99).
    let mut h: u64 = 0xcbf29ce484222325;
    for b in tag.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    if h < 1000 {
        h + 1000
    } else {
        h
    }
}

impl<'a> TreeBuilder<'a> {
    fn new(hit_regions: &'a [HitRegion], focused_target: Option<&'a HitTarget>) -> Self {
        Self {
            nodes: Vec::new(),
            used_ids: HashSet::new(),
            hit_regions,
            focused_target,
            focused_node: None,
        }
    }

    fn alloc_id_for_key(&mut self, key: &str) -> NodeId {
        let mut raw = stable_node_hash(key);
        while !self.used_ids.insert(raw) {
            raw = raw.wrapping_add(1).max(1000);
        }
        NodeId(raw)
    }

    fn alloc_id_for_target(&mut self, target: &HitTarget) -> NodeId {
        self.alloc_id_for_key(&format!("{target:?}"))
    }

    fn track_focus(&mut self, id: NodeId, target: &HitTarget) {
        if self.focused_target == Some(target) {
            self.focused_node = Some(id);
        }
    }

    fn push_button(&mut self, parent_children: &mut Vec<NodeId>, label: &str, target: &HitTarget) {
        if let Some(bounds) = find_bounds(self.hit_regions, target) {
            let id = self.alloc_id_for_target(target);
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            node.set_bounds(to_ak_rect(bounds));
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
            self.nodes.push((id, node));
            parent_children.push(id);
            self.track_focus(id, target);
        }
    }

    fn push_toggle_button(
        &mut self,
        parent_children: &mut Vec<NodeId>,
        label: &str,
        pressed: bool,
        target: &HitTarget,
    ) {
        if let Some(bounds) = find_bounds(self.hit_regions, target) {
            let id = self.alloc_id_for_target(target);
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            node.set_toggled(Toggled::from(pressed));
            node.set_bounds(to_ak_rect(bounds));
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
            self.nodes.push((id, node));
            parent_children.push(id);
            self.track_focus(id, target);
        }
    }

    fn push_checkbox(
        &mut self,
        parent_children: &mut Vec<NodeId>,
        label: &str,
        checked: bool,
        target: &HitTarget,
    ) {
        if let Some(bounds) = find_bounds(self.hit_regions, target) {
            let id = self.alloc_id_for_target(target);
            let mut node = Node::new(Role::CheckBox);
            node.set_label(label);
            node.set_toggled(Toggled::from(checked));
            node.set_bounds(to_ak_rect(bounds));
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
            self.nodes.push((id, node));
            parent_children.push(id);
            self.track_focus(id, target);
        }
    }

    fn push_slider(
        &mut self,
        parent_children: &mut Vec<NodeId>,
        label: &str,
        min: f64,
        max: f64,
        value: f64,
        target: &HitTarget,
    ) {
        if let Some(bounds) = find_bounds(self.hit_regions, target) {
            let id = self.alloc_id_for_target(target);
            let mut node = Node::new(Role::Slider);
            node.set_label(label);
            node.set_min_numeric_value(min);
            node.set_max_numeric_value(max.max(min));
            node.set_numeric_value(value.clamp(min, max.max(min)));
            node.set_bounds(to_ak_rect(bounds));
            node.add_action(Action::Focus);
            node.add_action(Action::SetValue);
            node.add_action(Action::Increment);
            node.add_action(Action::Decrement);
            self.nodes.push((id, node));
            parent_children.push(id);
            self.track_focus(id, target);
        }
    }

    fn push_dropdown_and_color_picker(
        &mut self,
        parent_children: &mut Vec<NodeId>,
        state: &UiState,
    ) {
        if let Some(kind) = state.active_dropdown {
            let labels = dropdown_option_labels(state, kind);
            for h in self.hit_regions {
                if let HitTarget::DropdownOption(idx) = &h.target {
                    if let Some(bounds) = h.clipped_rect() {
                        let id = self.alloc_id_for_target(&h.target);
                        let mut node = Node::new(Role::ListBoxOption);
                        let lbl = labels
                            .get(*idx)
                            .cloned()
                            .unwrap_or_else(|| format!("Option {}", idx + 1));
                        node.set_label(lbl);
                        node.set_bounds(to_ak_rect(bounds));
                        node.add_action(Action::Click);
                        node.add_action(Action::Focus);
                        self.nodes.push((id, node));
                        parent_children.push(id);
                        self.track_focus(id, &h.target);
                    }
                }
            }
        }
        if let Some(picker_target) = &state.active_color_picker {
            self.push_button(
                parent_children,
                "Color Spectrum",
                &HitTarget::ColorPickerSpectrum,
            );
            let rgb = active_color_picker_rgb(state, picker_target);
            self.push_slider(
                parent_children,
                "Hue",
                0.0,
                360.0,
                state.color_picker_hue.clamp(0.0, 360.0) as f64,
                &HitTarget::ColorPickerChannel(0),
            );
            for (ch, lbl, comp) in [
                (1u8, "Red Channel", rgb[0]),
                (2u8, "Green Channel", rgb[1]),
                (3u8, "Blue Channel", rgb[2]),
            ] {
                self.push_slider(
                    parent_children,
                    lbl,
                    0.0,
                    255.0,
                    (comp.clamp(0.0, 1.0) * 255.0).round() as f64,
                    &HitTarget::ColorPickerChannel(ch),
                );
            }
            for h in self.hit_regions {
                if let HitTarget::ColorPickerSwatch(idx) = &h.target {
                    self.push_button(
                        parent_children,
                        &format!("Color Swatch {}", idx + 1),
                        &h.target,
                    );
                }
            }
            self.push_button(
                parent_children,
                "Close Color Picker",
                &HitTarget::ColorPickerClose,
            );
        }
    }
}

fn active_color_picker_rgb(state: &UiState, target: &ColorPickerTarget) -> [f32; 3] {
    match target {
        ColorPickerTarget::Accent => {
            parse_hex_rgb(&state.accent_hex).unwrap_or([0.231, 0.510, 0.965])
        }
        ColorPickerTarget::SubtitleFontColor => {
            parse_hex_rgb(&state.subtitle_font_color).unwrap_or([1.0, 1.0, 1.0])
        }
        ColorPickerTarget::SubtitleBgColor => {
            parse_hex_rgb(&state.subtitle_bg_color).unwrap_or([0.0, 0.0, 0.0])
        }
        ColorPickerTarget::BgControl(id) => match id.as_str() {
            "bgDitherColor" => state.dither_cfg.wave_color,
            "bgDitherBgColor" => state.dither_cfg.bg_color,
            "bgParticlesColor" => state
                .particles_cfg
                .particle_colors
                .first()
                .copied()
                .unwrap_or([1.0, 1.0, 1.0]),
            "bgFaultyTint" => state.faulty_cfg.tint,
            "bgGridmotionGradientColor" => state.gridmotion_cfg.gradient_color,
            _ => [1.0, 1.0, 1.0],
        },
    }
}

fn bg_control_range_value(state: &UiState, id: &str, default_display: &str) -> f64 {
    match id {
        "bgDitherSpeed" => state.dither_cfg.wave_speed as f64,
        "bgDitherFrequency" => state.dither_cfg.wave_frequency as f64,
        "bgDitherAmplitude" => state.dither_cfg.wave_amplitude as f64,
        "bgDitherPixelSize" => state.dither_cfg.pixel_size as f64,
        "bgDitherColorNum" => state.dither_cfg.color_num as f64,
        "bgParticlesCount" => state.particles_cfg.particle_count as f64,
        "bgParticlesSpeed" => state.particles_cfg.speed as f64,
        "bgParticlesSpread" => state.particles_cfg.particle_spread as f64,
        "bgParticlesSize" => state.particles_cfg.particle_base_size as f64,
        "bgFaultyScale" => state.faulty_cfg.scale as f64,
        "bgFaultyGlitch" => state.faulty_cfg.glitch_amount as f64,
        "bgFaultyScanlines" => state.faulty_cfg.scanline_intensity as f64,
        "bgFaultyFlicker" => state.faulty_cfg.flicker_amount as f64,
        "bgFaultyAberration" => state.faulty_cfg.chromatic_aberration as f64,
        "bgFaultyCurvature" => state.faulty_cfg.curvature as f64,
        "bgFaultyBrightness" => state.faulty_cfg.brightness as f64,
        "bgGridmotionScale" => state.gridmotion_cfg.scale as f64,
        "bgGridmotionSpeed" => state.gridmotion_cfg.speed as f64,
        "bgGridmotionMaxMove" => state.gridmotion_cfg.max_move as f64,
        _ => default_display.parse().unwrap_or(0.0),
    }
}

fn bg_control_checkbox_state(state: &UiState, id: &str) -> bool {
    match id {
        "bgDitherMouse" => state.dither_cfg.enable_mouse_interaction,
        "bgParticlesHover" => state.particles_cfg.move_particles_on_hover,
        "bgParticlesAlpha" => state.particles_cfg.alpha_particles,
        "bgFaultyMouse" => state.faulty_cfg.mouse_react,
        "bgGridmotionAutoMove" => state.gridmotion_cfg.auto_move,
        _ => false,
    }
}

/// Builds a full `accesskit::TreeUpdate` matching the current `UiState` and emitted hit regions.
/// When `state.active_modal.is_some()`, background regions (titlebar, welcome, control bar, playlist)
/// are inert and excluded from the interactive tree so assistive tech stays confined to the modal dialog.
pub fn build_accessibility_tree(
    state: &UiState,
    hit_regions: &[HitRegion],
    playlist_slice: &VirtualSlice,
) -> TreeUpdate {
    let mut b = TreeBuilder::new(hit_regions, state.focused_target.as_ref());
    let mut root_children = Vec::new();
    let mut focus = A11Y_ROOT_ID;

    if let Some(modal) = state.active_modal {
        let mut modal_children = Vec::new();
        b.push_button(&mut modal_children, "Close Modal", &HitTarget::ModalClose);

        match modal {
            ModalId::Equalizer => {
                b.push_button(
                    &mut modal_children,
                    "Equalizer Preset",
                    &HitTarget::EqPresetSelect,
                );
                b.push_button(&mut modal_children, "Reset Equalizer", &HitTarget::EqReset);
                for (idx, &band) in state.equalizer.bands.iter().enumerate() {
                    b.push_slider(
                        &mut modal_children,
                        &format!("EQ Band {}", idx + 1),
                        -12.0,
                        12.0,
                        band,
                        &HitTarget::EqBandSlider(idx),
                    );
                }
            }
            ModalId::Speed => {
                for (i, label) in [
                    "0.25x", "0.5x", "0.75x", "1x", "1.25x", "1.5x", "1.75x", "2x", "3x", "4x",
                ]
                .iter()
                .enumerate()
                {
                    b.push_button(
                        &mut modal_children,
                        &format!("Speed {label}"),
                        &HitTarget::SpeedPreset(i),
                    );
                }
                b.push_slider(
                    &mut modal_children,
                    "Playback Speed",
                    0.1,
                    4.0,
                    state.speed,
                    &HitTarget::SpeedSlider,
                );
            }
            ModalId::Subtitles => {
                for trk in &state.subtitle_tracks {
                    let lbl = if trk.label.is_empty() {
                        format!("Subtitle Track {}", trk.id)
                    } else {
                        trk.label.clone()
                    };
                    b.push_toggle_button(
                        &mut modal_children,
                        &lbl,
                        trk.selected,
                        &HitTarget::SubtitleTrackSelect(trk.id),
                    );
                }
                b.push_button(
                    &mut modal_children,
                    "Load External Subtitle",
                    &HitTarget::SubtitleLoadExternal,
                );
                b.push_button(
                    &mut modal_children,
                    "Subtitle Delay -0.5s",
                    &HitTarget::SubDelayStep(-500),
                );
                b.push_button(
                    &mut modal_children,
                    "Subtitle Delay +0.5s",
                    &HitTarget::SubDelayStep(500),
                );
                b.push_slider(
                    &mut modal_children,
                    "Subtitle Delay",
                    -10.0,
                    10.0,
                    state.subtitle_delay_secs,
                    &HitTarget::SubDelaySlider,
                );
                b.push_slider(
                    &mut modal_children,
                    "Subtitle Font Size",
                    12.0,
                    96.0,
                    state.subtitle_font_size as f64,
                    &HitTarget::SubtitleFontSizeSlider,
                );
                b.push_button(
                    &mut modal_children,
                    "Subtitle Font Color",
                    &HitTarget::SubtitleFontColorPicker,
                );
                b.push_button(
                    &mut modal_children,
                    "Subtitle Background Color",
                    &HitTarget::SubtitleBgColorPicker,
                );
                b.push_slider(
                    &mut modal_children,
                    "Subtitle Background Opacity",
                    0.0,
                    100.0,
                    state.subtitle_bg_opacity_pct as f64,
                    &HitTarget::SubtitleBgOpacitySlider,
                );
            }
            ModalId::Audio => {
                b.push_button(
                    &mut modal_children,
                    "Subs Mode Preset",
                    &HitTarget::AudioPresetSubs,
                );
                b.push_button(
                    &mut modal_children,
                    "Dubs Mode Preset",
                    &HitTarget::AudioPresetDubs,
                );
                for trk in &state.audio_tracks {
                    let lbl = if trk.label.is_empty() {
                        format!("Audio Track {}", trk.id)
                    } else {
                        trk.label.clone()
                    };
                    b.push_toggle_button(
                        &mut modal_children,
                        &lbl,
                        trk.selected,
                        &HitTarget::AudioTrackSelect(trk.id),
                    );
                }
                b.push_button(
                    &mut modal_children,
                    "Audio Delay -100ms",
                    &HitTarget::AudioDelayStep(-100),
                );
                b.push_button(
                    &mut modal_children,
                    "Audio Delay +100ms",
                    &HitTarget::AudioDelayStep(100),
                );
            }
            ModalId::Settings => {
                b.push_button(
                    &mut modal_children,
                    "Theme",
                    &HitTarget::SettingsThemeSelect,
                );
                b.push_toggle_button(
                    &mut modal_children,
                    "Brand Fonts",
                    state.font_config.brand_font_enabled,
                    &HitTarget::SettingsBrandFontsToggle,
                );
                b.push_toggle_button(
                    &mut modal_children,
                    "Auto Resume Playback",
                    state.auto_resume,
                    &HitTarget::SettingsAutoResumeToggle,
                );
                b.push_button(
                    &mut modal_children,
                    "Motion Profile",
                    &HitTarget::SettingsMotionSelect,
                );
                b.push_button(
                    &mut modal_children,
                    "Seek Step",
                    &HitTarget::SettingsSeekStepSelect,
                );
                b.push_toggle_button(
                    &mut modal_children,
                    "Double-Click to Fullscreen",
                    state.double_click_fullscreen,
                    &HitTarget::SettingsDoubleClickToggle,
                );
                b.push_toggle_button(
                    &mut modal_children,
                    "Show Unlock Button When Locked",
                    state.show_unlock_button,
                    &HitTarget::SettingsUnlockVisToggle,
                );
                b.push_button(
                    &mut modal_children,
                    "Choose Screenshot Folder",
                    &HitTarget::SettingsScreenshotDirPick,
                );
                b.push_button(
                    &mut modal_children,
                    "Open Screenshot Folder",
                    &HitTarget::SettingsScreenshotDirOpen,
                );
                b.push_button(
                    &mut modal_children,
                    "Reset Screenshot Folder",
                    &HitTarget::SettingsScreenshotDirReset,
                );
                b.push_button(
                    &mut modal_children,
                    "Image Format",
                    &HitTarget::SettingsScreenshotFormatSelect,
                );
                b.push_toggle_button(
                    &mut modal_children,
                    "Auto-Organize Folders",
                    state.auto_organize_screenshots,
                    &HitTarget::SettingsAutoOrganizeToggle,
                );
                b.push_button(
                    &mut modal_children,
                    "Mouse Screenshot Button",
                    &HitTarget::SettingsMouseScreenshotSelect,
                );
                if let Some(bounds) = find_bounds(hit_regions, &HitTarget::ShortcutSearch) {
                    let id = b.alloc_id_for_target(&HitTarget::ShortcutSearch);
                    let mut input = Node::new(Role::TextInput);
                    input.set_label("Search Shortcuts");
                    input.set_value(state.shortcut_search_query.as_str());
                    input.set_bounds(to_ak_rect(bounds));
                    input.add_action(Action::Focus);
                    input.add_action(Action::SetValue);
                    b.nodes.push((id, input));
                    modal_children.push(id);
                    b.track_focus(id, &HitTarget::ShortcutSearch);
                }
                b.push_button(
                    &mut modal_children,
                    "Accent Color",
                    &HitTarget::SettingsAccentPicker,
                );
                for (id_str, _cat, label, combo) in state.filtered_shortcuts() {
                    let target = HitTarget::ShortcutRebind(id_str.to_string());
                    b.push_button(&mut modal_children, &format!("{label} ({combo})"), &target);
                    let reset_target = HitTarget::ShortcutResetOne(id_str.to_string());
                    b.push_button(
                        &mut modal_children,
                        &format!("Reset {label}"),
                        &reset_target,
                    );
                }
                b.push_button(
                    &mut modal_children,
                    "Reset All Shortcuts",
                    &HitTarget::ShortcutResetAll,
                );
                b.push_button(
                    &mut modal_children,
                    "Check yt-dlp Update",
                    &HitTarget::YtdlpCheckUpdate,
                );
                b.push_button(
                    &mut modal_children,
                    "Update yt-dlp Now",
                    &HitTarget::YtdlpPerformUpdate,
                );
                b.push_button(
                    &mut modal_children,
                    "Sign in to YouTube",
                    &HitTarget::YoutubeSignIn,
                );
                b.push_button(
                    &mut modal_children,
                    "Switch YouTube Account",
                    &HitTarget::YoutubeSwitchAccount,
                );
                b.push_button(
                    &mut modal_children,
                    "Sign Out of YouTube",
                    &HitTarget::YoutubeSignOut,
                );
                if state.youtube_extras_enabled {
                    b.push_button(
                        &mut modal_children,
                        "Import Browser Cookies",
                        &HitTarget::YoutubeImportBrowserCookies,
                    );
                    b.push_button(
                        &mut modal_children,
                        "Import cookies.txt",
                        &HitTarget::YoutubeImportCookiesFile,
                    );
                }
                b.push_button(
                    &mut modal_children,
                    "Open Multiple Files",
                    &HitTarget::SettingsOpenMultiple,
                );
                b.push_button(
                    &mut modal_children,
                    "Open Folder",
                    &HitTarget::SettingsOpenFolder,
                );
                b.push_button(&mut modal_children, "Quit Player", &HitTarget::SettingsQuit);
            }
            ModalId::NetworkStream => {
                if let Some(bounds) = find_bounds(hit_regions, &HitTarget::NetworkStreamInput) {
                    let id = b.alloc_id_for_target(&HitTarget::NetworkStreamInput);
                    let mut input = Node::new(Role::TextInput);
                    input.set_label("Network Stream URL");
                    input.set_value(state.network_stream_url.as_str());
                    input.set_bounds(to_ak_rect(bounds));
                    input.add_action(Action::Focus);
                    input.add_action(Action::SetValue);
                    b.nodes.push((id, input));
                    modal_children.push(id);
                    b.track_focus(id, &HitTarget::NetworkStreamInput);
                }
                b.push_button(
                    &mut modal_children,
                    "Play Stream",
                    &HitTarget::NetworkStreamOpen,
                );
            }
            ModalId::NetworkConfirmation => {
                b.push_button(
                    &mut modal_children,
                    "Open Private Stream",
                    &HitTarget::NetworkConfirmOpen,
                );
                b.push_button(
                    &mut modal_children,
                    "Cancel",
                    &HitTarget::NetworkConfirmCancel,
                );
            }
            ModalId::BgSettings => {
                b.push_button(
                    &mut modal_children,
                    "Choose Welcome Effect",
                    &HitTarget::BgEffectPickerToggle,
                );
                b.push_button(
                    &mut modal_children,
                    "Reset Current Effect",
                    &HitTarget::BgResetCurrent,
                );
                for ctrl in BG_CONTROLS_CATALOG
                    .iter()
                    .filter(|c| c.bg == state.welcome_background)
                {
                    let target = HitTarget::BgControlInput(ctrl.id.to_string());
                    match ctrl.input_type {
                        BgControlInputType::Range { min, max, .. } => {
                            let min_f = min.parse::<f64>().unwrap_or(0.0);
                            let max_f = max.parse::<f64>().unwrap_or(1.0);
                            let val = bg_control_range_value(state, ctrl.id, ctrl.default_display);
                            b.push_slider(
                                &mut modal_children,
                                ctrl.label,
                                min_f,
                                max_f,
                                val,
                                &target,
                            );
                        }
                        BgControlInputType::Checkbox => {
                            let checked = bg_control_checkbox_state(state, ctrl.id);
                            b.push_checkbox(&mut modal_children, ctrl.label, checked, &target);
                        }
                        BgControlInputType::Color | BgControlInputType::Select => {
                            b.push_button(&mut modal_children, ctrl.label, &target);
                        }
                    }
                }
                b.push_button(
                    &mut modal_children,
                    "Add Custom Images",
                    &HitTarget::BgGridmotionAddImages,
                );
                b.push_button(
                    &mut modal_children,
                    "Clear Custom Images",
                    &HitTarget::BgGridmotionClearImages,
                );
                for idx in 0..state.gridmotion_custom_pictures.len() {
                    b.push_button(
                        &mut modal_children,
                        &format!("Remove Custom Image {}", idx + 1),
                        &HitTarget::BgGridmotionRemoveImage(idx),
                    );
                }
                if state.bg_accordion_open {
                    for bg in [
                        hybrid_shaders::WelcomeBackgroundKind::None,
                        hybrid_shaders::WelcomeBackgroundKind::Dither,
                        hybrid_shaders::WelcomeBackgroundKind::Particles,
                        hybrid_shaders::WelcomeBackgroundKind::Faulty,
                        hybrid_shaders::WelcomeBackgroundKind::Gridmotion,
                    ] {
                        b.push_button(
                            &mut modal_children,
                            &format!("Effect {bg:?}"),
                            &HitTarget::BgAccordionCard(bg),
                        );
                    }
                }
            }
        }
        b.push_dropdown_and_color_picker(&mut modal_children, state);

        let mut modal_node = Node::new(Role::Dialog);
        modal_node.set_label(match modal {
            ModalId::Equalizer => "Audio Equalizer",
            ModalId::Speed => "Playback Speed",
            ModalId::Subtitles => "Subtitles",
            ModalId::Audio => "Audio Tracks & Sync",
            ModalId::Settings => "Settings",
            ModalId::NetworkStream => "Open Network Stream",
            ModalId::NetworkConfirmation => "Confirm Private Network Stream",
            ModalId::BgSettings => "Welcome Effects",
        });
        modal_node.set_modal();
        modal_node.set_children(modal_children);
        b.nodes.push((A11Y_MODAL_ID, modal_node));
        root_children.push(A11Y_MODAL_ID);
        focus = A11Y_MODAL_ID;
    } else {
        if state.mini_player && !state.welcome_active {
            // Mini Player titlebar landmark
            let mut titlebar_children = Vec::new();
            b.push_button(
                &mut titlebar_children,
                "Minimize",
                &HitTarget::TitlebarMinimize,
            );
            b.push_button(
                &mut titlebar_children,
                "Exit Mini Player",
                &HitTarget::MiniPlayerToggle,
            );
            b.push_button(&mut titlebar_children, "Close", &HitTarget::TitlebarClose);
            if !titlebar_children.is_empty() {
                let mut tb = Node::new(Role::Region);
                tb.set_label("Mini Player Titlebar");
                tb.set_children(titlebar_children);
                b.nodes.push((A11Y_TITLEBAR_ID, tb));
                root_children.push(A11Y_TITLEBAR_ID);
            }

            // Mini Player playback controls landmark
            let mut ctrl_children = Vec::new();
            b.push_slider(
                &mut ctrl_children,
                "Seek Progress",
                0.0,
                state.duration_secs.max(1.0),
                state.current_secs,
                &HitTarget::ProgressSeek,
            );
            b.push_button(
                &mut ctrl_children,
                &format!("Rewind {}s", state.seek_step_secs),
                &HitTarget::MiniPlayerRewind10,
            );
            b.push_toggle_button(
                &mut ctrl_children,
                if state.playing { "Pause" } else { "Play" },
                state.playing,
                &HitTarget::PlayPause,
            );
            b.push_button(
                &mut ctrl_children,
                &format!("Forward {}s", state.seek_step_secs),
                &HitTarget::MiniPlayerForward10,
            );
            b.push_button(
                &mut ctrl_children,
                "Take Screenshot",
                &HitTarget::MiniPlayerScreenshot,
            );
            b.push_button(
                &mut ctrl_children,
                "Delete Latest Screenshot",
                &HitTarget::MiniPlayerDeleteScreenshot,
            );
            b.push_button(
                &mut ctrl_children,
                "Restore Latest Screenshot",
                &HitTarget::MiniPlayerRestoreScreenshot,
            );
            b.push_toggle_button(
                &mut ctrl_children,
                "Mute",
                state.muted,
                &HitTarget::MuteToggle,
            );
            b.push_button(&mut ctrl_children, "Subtitles", &HitTarget::SubtitlesButton);
            if !ctrl_children.is_empty() {
                let mut c = Node::new(Role::Region);
                c.set_label("Mini Player Controls");
                c.set_children(ctrl_children);
                b.nodes.push((A11Y_CONTROLS_ID, c));
                root_children.push(A11Y_CONTROLS_ID);
            }
        } else {
            // Titlebar landmark
            let mut titlebar_children = Vec::new();
            b.push_button(
                &mut titlebar_children,
                "Minimize",
                &HitTarget::TitlebarMinimize,
            );
            b.push_button(
                &mut titlebar_children,
                "Maximize",
                &HitTarget::TitlebarMaximize,
            );
            b.push_button(&mut titlebar_children, "Close", &HitTarget::TitlebarClose);
            let mut tb = Node::new(Role::Region);
            tb.set_label("Titlebar");
            tb.set_children(titlebar_children);
            b.nodes.push((A11Y_TITLEBAR_ID, tb));
            root_children.push(A11Y_TITLEBAR_ID);

            // Welcome screen landmark
            if state.welcome_active {
                let mut welcome_children = Vec::new();
                b.push_button(&mut welcome_children, "Open File", &HitTarget::OpenFile);
                b.push_button(&mut welcome_children, "Open Link", &HitTarget::OpenLink);
                for (idx, file) in state.recent_files.iter().take(5).enumerate() {
                    let title = &file.name;
                    b.push_button(
                        &mut welcome_children,
                        &format!("Recent: {title}"),
                        &HitTarget::RecentFile(idx),
                    );
                }
                let mut w = Node::new(Role::Region);
                w.set_label("Welcome Screen");
                w.set_children(welcome_children);
                b.nodes.push((A11Y_WELCOME_ID, w));
                root_children.push(A11Y_WELCOME_ID);
            }

            // Playback controls landmark (hidden #btnScreenshot intentionally omitted!)
            {
                let mut ctrl_children = Vec::new();
                b.push_slider(
                    &mut ctrl_children,
                    "Seek Progress",
                    0.0,
                    state.duration_secs.max(1.0),
                    state.current_secs,
                    &HitTarget::ProgressSeek,
                );
                b.push_button(&mut ctrl_children, "Previous Track", &HitTarget::PrevTrack);
                b.push_toggle_button(
                    &mut ctrl_children,
                    if state.playing { "Pause" } else { "Play" },
                    state.playing,
                    &HitTarget::PlayPause,
                );
                b.push_button(&mut ctrl_children, "Next Track", &HitTarget::NextTrack);
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Mute",
                    state.muted,
                    &HitTarget::MuteToggle,
                );
                b.push_slider(
                    &mut ctrl_children,
                    "Volume",
                    0.0,
                    if state.volume_boost_enabled {
                        200.0
                    } else {
                        100.0
                    },
                    state.volume_pct as f64,
                    &HitTarget::VolumeSlider,
                );
                b.push_button(
                    &mut ctrl_children,
                    "Welcome Effects",
                    &HitTarget::BgSettingsToggle,
                );
                b.push_button(
                    &mut ctrl_children,
                    "Playback Speed",
                    &HitTarget::SpeedButton,
                );
                b.push_button(&mut ctrl_children, "Equalizer", &HitTarget::EqualizerButton);
                b.push_button(
                    &mut ctrl_children,
                    "Audio Track",
                    &HitTarget::AudioTrackButton,
                );
                b.push_button(&mut ctrl_children, "Subtitles", &HitTarget::SubtitlesButton);
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Playlist",
                    state.playlist.open,
                    &HitTarget::PlaylistToggle,
                );
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Repeat",
                    state.repeat != RepeatMode::None,
                    &HitTarget::RepeatToggle,
                );
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Shuffle",
                    state.shuffle,
                    &HitTarget::ShuffleToggle,
                );
                b.push_button(&mut ctrl_children, "A-B Loop", &HitTarget::AbLoopToggle);
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Lock Controls",
                    state.locked,
                    &HitTarget::LockToggle,
                );
                b.push_button(
                    &mut ctrl_children,
                    "Video Quality",
                    &HitTarget::YoutubeQualityButton,
                );
                b.push_button(&mut ctrl_children, "Settings", &HitTarget::SettingsButton);
                b.push_toggle_button(
                    &mut ctrl_children,
                    "Mini Player",
                    state.mini_player,
                    &HitTarget::MiniPlayerToggle,
                );
                b.push_button(
                    &mut ctrl_children,
                    "Fullscreen",
                    &HitTarget::FullscreenToggle,
                );

                let mut c = Node::new(Role::Region);
                c.set_label("Playback Controls");
                c.set_children(ctrl_children);
                b.nodes.push((A11Y_CONTROLS_ID, c));
                root_children.push(A11Y_CONTROLS_ID);
            }
        }

        // Playlist sidebar landmark (suppressed in mini-player mode, matching layout.rs)
        if !state.mini_player && state.playlist.open {
            let mut pl_children = Vec::new();
            b.push_button(
                &mut pl_children,
                "Close Playlist",
                &HitTarget::PlaylistClose,
            );
            b.push_button(&mut pl_children, "Add Files", &HitTarget::PlaylistAddFiles);
            b.push_toggle_button(
                &mut pl_children,
                "Shuffle Playlist",
                state.shuffle,
                &HitTarget::PlaylistShuffle,
            );
            b.push_toggle_button(
                &mut pl_children,
                "Repeat Playlist",
                state.repeat != RepeatMode::None,
                &HitTarget::PlaylistRepeat,
            );
            b.push_button(
                &mut pl_children,
                "Clear Playlist",
                &HitTarget::PlaylistClear,
            );

            if let Some(bounds) = find_bounds(hit_regions, &HitTarget::PlaylistSearch) {
                let id = b.alloc_id_for_target(&HitTarget::PlaylistSearch);
                let mut search = Node::new(Role::TextInput);
                search.set_label("Search Playlist");
                search.set_value(state.playlist.search_query.as_str());
                search.set_bounds(to_ak_rect(bounds));
                search.add_action(Action::Focus);
                search.add_action(Action::SetValue);
                b.nodes.push((id, search));
                pl_children.push(id);
                b.track_focus(id, &HitTarget::PlaylistSearch);
            }

            let filtered = state.playlist.filtered_items();
            let mut list_children = Vec::new();
            for row_pos in playlist_slice.start_index..playlist_slice.end_index {
                if let Some((orig_idx, item)) = filtered.get(row_pos) {
                    let row_target = HitTarget::PlaylistRow(*orig_idx);
                    if let Some(bounds) = find_bounds(hit_regions, &row_target) {
                        let row_id = b.alloc_id_for_target(&row_target);
                        let mut row = Node::new(Role::ListItem);
                        row.set_label(item.name.as_str());
                        row.set_bounds(to_ak_rect(bounds));
                        row.add_action(Action::Click);
                        row.add_action(Action::Focus);
                        let mut row_kids = Vec::new();
                        b.push_button(
                            &mut row_kids,
                            &format!("Remove {}", item.name),
                            &HitTarget::PlaylistRowRemove(*orig_idx),
                        );
                        if !row_kids.is_empty() {
                            row.set_children(row_kids);
                        }
                        b.nodes.push((row_id, row));
                        list_children.push(row_id);
                        b.track_focus(row_id, &row_target);
                    }
                }
            }
            let list_id = b.alloc_id_for_key("PlaylistItemsList");
            let mut list = Node::new(Role::List);
            list.set_label("Playlist Items");
            list.set_children(list_children);
            b.nodes.push((list_id, list));
            pl_children.push(list_id);

            let mut pl = Node::new(Role::Region);
            pl.set_label("Playlist Drawer");
            pl.set_children(pl_children);
            b.nodes.push((A11Y_PLAYLIST_ID, pl));
            root_children.push(A11Y_PLAYLIST_ID);
        }

        // Interactive overlays (Unlock button, Screenshot carousel, Recording actions, Dropdowns, Toasts)
        b.push_button(
            &mut root_children,
            "Unlock Controls",
            &HitTarget::UnlockControls,
        );
        b.push_button(
            &mut root_children,
            "Stop Clip Recording",
            &HitTarget::RecordingStopClip,
        );
        b.push_button(
            &mut root_children,
            "Open Captures Folder",
            &HitTarget::RecordingOpenFolder,
        );
        b.push_button(
            &mut root_children,
            "Previous Screenshot",
            &HitTarget::CarouselPrev,
        );
        b.push_button(
            &mut root_children,
            "Next Screenshot",
            &HitTarget::CarouselNext,
        );
        b.push_button(
            &mut root_children,
            "Confirm Screenshot Action",
            &HitTarget::CarouselConfirm,
        );
        b.push_button(
            &mut root_children,
            "Close Screenshot Preview",
            &HitTarget::CarouselClose,
        );
        b.push_button(
            &mut root_children,
            "Open Screenshot Folder",
            &HitTarget::SinglePreviewOpenFolder,
        );
        b.push_dropdown_and_color_picker(&mut root_children, state);
        b.push_button(
            &mut root_children,
            "Update yt-dlp Now",
            &HitTarget::ToastUpdateNow,
        );
        for toast in &state.toasts {
            for (idx, act) in toast.actions.iter().enumerate() {
                b.push_button(
                    &mut root_children,
                    act.label.as_str(),
                    &HitTarget::ToastAction(toast.id, idx),
                );
            }
            b.push_button(
                &mut root_children,
                "Dismiss Notification",
                &HitTarget::ToastDismiss(toast.id),
            );
        }
    }

    // Live OSD announcements (Volume OSD, Recording Indicator, Toasts)
    let mut live_messages = Vec::new();
    if state.volume_osd.visible {
        live_messages.push(format!("Volume {}%", state.volume_osd.percent));
    }
    match state.recording_indicator {
        RecordingIndicatorMode::BurstActive { count } => {
            live_messages.push(format!("Burst capture {count} frames"));
        }
        RecordingIndicatorMode::ClipActive { elapsed_ds } => {
            live_messages.push(format!("Recording clip {:.1}s", elapsed_ds as f32 / 10.0));
        }
        RecordingIndicatorMode::ClipSaving => {
            live_messages.push("Saving clip".to_string());
        }
        RecordingIndicatorMode::Saved { label_frames } => {
            live_messages.push(if label_frames {
                "Burst saved".to_string()
            } else {
                "Clip saved".to_string()
            });
        }
        RecordingIndicatorMode::Hidden => {}
    }
    if let Some(last_toast) = state.toasts.last() {
        live_messages.push(last_toast.message.clone());
    }
    if !live_messages.is_empty() {
        let mut status = Node::new(Role::Status);
        status.set_live(Live::Polite);
        status.set_label(live_messages.join("; "));
        b.nodes.push((A11Y_LIVE_OSD_ID, status));
        root_children.push(A11Y_LIVE_OSD_ID);
    }

    let (root_w, root_h) = if state.mini_player {
        (state.viewport_w.max(300.0), state.viewport_h.max(170.0))
    } else {
        (state.viewport_w.max(320.0), state.viewport_h.max(240.0))
    };
    let mut root = Node::new(Role::Window);
    root.set_label(state.window_title.as_str());
    root.set_bounds(to_ak_rect(RectPx::new(0.0, 0.0, root_w, root_h)));
    root.set_children(root_children);
    b.nodes.insert(0, (A11Y_ROOT_ID, root));

    let final_focus = b.focused_node.unwrap_or(focus);
    TreeUpdate {
        nodes: b.nodes,
        tree: Some(TreeInfo {
            root: A11Y_ROOT_ID,
            toolkit_name: Some("hybrid-ui".to_string()),
            toolkit_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
        tree_id: TreeId::ROOT,
        focus: final_focus,
    }
}
