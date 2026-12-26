use super::*;

mod audio;
mod bg_settings;
mod equalizer;
mod network_stream;
mod settings;
mod speed;
mod subtitle;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
    playlist_w: f32,
    modal: ModalId,
) {
    // Modal backdrop (`z: 2000`, `rgba(0,0,0,0.85)` per `main.css:2666`, `0.2` for BgSettings per `main.css:2978`)
    let pre_modal_hit_cp = b.checkpoint().hit;
    let backdrop_fade = if state.anim.modal_closing {
        evaluate_keyframe(
            KeyframeId::FadeOut,
            state.anim.modal_t,
            state.motion_profile,
        )
        .opacity
    } else if state.anim.modal_t < 0.999 {
        evaluate_keyframe(KeyframeId::FadeIn, state.anim.modal_t, state.motion_profile).opacity
    } else {
        1.0
    };
    let backdrop_alpha = (if modal == ModalId::BgSettings {
        0.2
    } else {
        0.85
    }) * backdrop_fade;
    let is_light = state.theme == ThemeMode::Light;
    let over_video_chrome = !state.welcome_active && !state.is_audio_only;
    // In Light Welcome mode the titlebar has an opaque `#f5f7fc` strip, so the visual scrim
    // starts below `TITLEBAR_HEIGHT`; in Dark/OLED (and over video) the visual scrim covers
    // the full viewport seamlessly from `y = 0` without a bright 36px horizontal cutoff band,
    // while `HitTarget::ModalBackdrop` excludes the 3 window buttons across all themes so
    // Minimize/Maximize/Close remain consistently clickable (`AUD-09`).
    let visual_backdrop_y = if is_light && !over_video_chrome {
        TITLEBAR_HEIGHT
    } else {
        0.0
    };
    let visual_backdrop_rect =
        RectPx::new(0.0, visual_backdrop_y, w, (h - visual_backdrop_y).max(0.0));
    b.push_solid(
        "modal-backdrop",
        ZIndex::MODAL_OVERLAY,
        visual_backdrop_rect,
        rgba(0, 0, 0, backdrop_alpha),
        [0.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    b.push_hit(
        HitTarget::ModalBackdrop,
        ZIndex::MODAL_OVERLAY,
        RectPx::new(0.0, TITLEBAR_HEIGHT, w, (h - TITLEBAR_HEIGHT).max(0.0)),
        CursorHint::Default,
    );
    let titlebar_btns_w = bp.titlebar_btn_width() * 3.0;
    let titlebar_backdrop_w = (w - titlebar_btns_w).max(0.0);
    if titlebar_backdrop_w > 0.0 {
        b.push_hit(
            HitTarget::ModalBackdrop,
            ZIndex::MODAL_OVERLAY,
            RectPx::new(0.0, 0.0, titlebar_backdrop_w, TITLEBAR_HEIGHT),
            CursorHint::Default,
        );
    }
    let modal_panel_cp = b.checkpoint();
    let card_bg = if is_light {
        rgba(0, 0, 0, 0.025)
    } else {
        rgba(255, 255, 255, 0.025)
    };
    let card_border = if is_light {
        theme.border_color
    } else {
        rgba(255, 255, 255, 0.05)
    };
    let pill_idle_bg = if is_light {
        rgba(0, 0, 0, 0.04)
    } else {
        rgba(255, 255, 255, 0.045)
    };
    let pill_idle_border = if is_light {
        theme.border_color
    } else {
        rgba(255, 255, 255, 0.08)
    };

    let sub_extra_h = compute_sub_modal_extra_h(state, w);
    let audio_extra_h = compute_audio_modal_extra_h(state, w);

    let z = ZIndex::MODAL_OVERLAY + 1;
    let panel_rect = compute_modal_panel_rect(state, modal, bp, w, h, playlist_w);

    let (backdrop_rule, skin) = match modal {
        ModalId::Settings => (Some(CssBackdropRule::SettingsModal), ChameleonSkin::None),
        ModalId::BgSettings => (
            Some(CssBackdropRule::BgSettingsPanel),
            ChameleonSkin::from(state.welcome_background),
        ),
        _ => (Some(CssBackdropRule::ModalPanel), ChameleonSkin::None),
    };
    let panel_radius = match modal {
        ModalId::Speed | ModalId::Subtitles | ModalId::Audio | ModalId::Settings => 20.0,
        _ => RootTokens::RADIUS_LG,
    };

    b.push_glass(
        format!("modal-{modal:?}"),
        z,
        panel_rect,
        panel_radius,
        backdrop_rule,
        skin,
        theme,
        None,
    );
    if modal == ModalId::BgSettings {
        if let Some(last) = b.glass_panels.last_mut() {
            if let Some((bg, border, _)) = theme.bg_panel_light_override() {
                last.glass.fill_color_0 = bg;
                last.glass.fill_color_1 = bg;
                last.glass.border_color_0 = border;
                last.glass.border_color_1 = border;
                last.glass.border_color_2 = border;
                last.glass.border_width = 1.0;
                last.glass.inset_highlight = [0.0; 4];
            }
            last.glass.apply_backdrop_dim(backdrop_alpha);
        }
    }
    b.push_hit(
        HitTarget::ModalPanelSurface,
        z,
        panel_rect,
        CursorHint::Default,
    );

    let close_svg = match modal {
        ModalId::Equalizer => SvgId::ModalCloseEqualizer,
        ModalId::Speed => SvgId::ModalCloseSpeed,
        ModalId::Subtitles => SvgId::ModalCloseSubtitle,
        ModalId::Settings => SvgId::ModalCloseSettings,
        ModalId::NetworkStream => SvgId::ModalCloseNetworkStream,
        ModalId::NetworkConfirmation => SvgId::ModalCloseNetworkStream,
        ModalId::BgSettings => SvgId::ModalCloseBgSettings,
        ModalId::Audio => SvgId::ModalCloseSubtitle,
    };
    let modal_title = match modal {
        ModalId::Equalizer => "Audio Equalizer",
        ModalId::Speed => "Playback Speed",
        ModalId::Subtitles => "Subtitles",
        ModalId::Audio => "Audio & Voice",
        ModalId::Settings => "Settings",
        ModalId::NetworkStream => "Open Link",
        ModalId::NetworkConfirmation => "Open Private Stream?",
        ModalId::BgSettings => "Background",
    };
    let compact_net_modal = matches!(modal, ModalId::NetworkStream | ModalId::NetworkConfirmation)
        && panel_rect.height < 215.0;
    let title_x = if modal == ModalId::BgSettings {
        34.0
    } else if compact_net_modal {
        16.0
    } else {
        23.0
    };
    let title_y = if modal == ModalId::BgSettings {
        28.0
    } else if compact_net_modal {
        13.0
    } else {
        24.0
    };
    let title_right_pad = if modal == ModalId::BgSettings {
        100.0
    } else if compact_net_modal {
        60.0
    } else {
        77.0
    };
    b.push_text(
        "modal-title",
        z,
        RectPx::new(
            panel_rect.x + title_x,
            panel_rect.y + title_y,
            panel_rect.width - title_right_pad,
            22.0,
        ),
        modal_title,
        FontRole::Display,
        if compact_net_modal { 14.5 } else { 16.0 },
        700,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    if modal == ModalId::BgSettings {
        let sub = match state.welcome_background {
            WelcomeBackgroundKind::Dither => "Dither Waves · animated bayer dither",
            WelcomeBackgroundKind::Particles => "Particles · drifting particle field",
            WelcomeBackgroundKind::Faulty => "Faulty Terminal · CRT glitch & scanlines",
            WelcomeBackgroundKind::Gridmotion => "Grid Motion · interactive gliding item lattice",
            WelcomeBackgroundKind::None => "Default · pure black backdrop",
        };
        b.push_text(
            "modal-subtitle",
            z,
            RectPx::new(
                panel_rect.x + 34.0,
                panel_rect.y + 54.0,
                panel_rect.width - 100.0,
                16.0,
            ),
            sub,
            FontRole::Ui,
            11.0,
            500,
            theme.text_secondary,
            TextAlign::Left,
            Some(panel_rect),
        );
    }
    let header_h = if modal == ModalId::BgSettings {
        89.0
    } else if compact_net_modal {
        46.0
    } else {
        69.0
    };
    let close_sz = if compact_net_modal { 28.0 } else { 32.0 };
    let close_rect = RectPx::new(
        panel_rect.x + panel_rect.width
            - if modal == ModalId::BgSettings {
                66.0
            } else if compact_net_modal {
                42.0
            } else {
                54.0
            },
        panel_rect.y
            + if modal == ModalId::BgSettings {
                34.0
            } else if compact_net_modal {
                9.0
            } else {
                19.0
            },
        close_sz,
        close_sz,
    );
    let close_hovered = b.is_hovered(HitTarget::ModalClose);
    let (close_idle_bg, close_hover_bg, close_border) = theme.modal_close_colors();
    b.push_solid(
        "modal-close-bg",
        z,
        close_rect,
        if close_hovered {
            close_hover_bg
        } else {
            close_idle_bg
        },
        [9.0; 4],
        1.0,
        close_border,
        Some(panel_rect),
    );
    b.push_svg(
        "modal-close",
        z,
        close_svg,
        SvgVariant::Default,
        RectPx::new(
            close_rect.x + (close_sz - 16.0) * 0.5,
            close_rect.y + (close_sz - 16.0) * 0.5,
            16.0,
            16.0,
        ),
        rgba_f32_to_u8(if close_hovered {
            theme.text_primary
        } else {
            theme.text_secondary
        }),
        Some(panel_rect),
    );
    b.push_hit(HitTarget::ModalClose, z, close_rect, CursorHint::Pointer);
    let div_inset = if modal == ModalId::BgSettings {
        12.0
    } else {
        1.0
    };
    b.push_solid(
        "modal-header-divider",
        z,
        RectPx::new(
            panel_rect.x + div_inset,
            panel_rect.y + header_h,
            panel_rect.width - div_inset * 2.0,
            1.0,
        ),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );

    let mut bg_section_cp = None;
    let compact_modal_body_cp = b.checkpoint();
    match modal {
        ModalId::Equalizer => equalizer::build_equalizer_modal(
            b,
            state,
            bp,
            theme,
            is_light,
            pill_idle_bg,
            pill_idle_border,
            z,
            panel_rect,
            header_h,
            compact_modal_body_cp,
        ),
        ModalId::Speed => speed::build_speed_modal(
            b,
            state,
            theme,
            is_light,
            card_bg,
            card_border,
            pill_idle_bg,
            pill_idle_border,
            z,
            panel_rect,
            header_h,
            compact_modal_body_cp,
        ),
        ModalId::Subtitles => subtitle::build_subtitle_modal(
            b,
            state,
            theme,
            is_light,
            card_bg,
            card_border,
            pill_idle_bg,
            pill_idle_border,
            sub_extra_h,
            z,
            panel_rect,
            header_h,
            compact_modal_body_cp,
        ),
        ModalId::Audio => audio::build_audio_modal(
            b,
            state,
            theme,
            is_light,
            card_bg,
            card_border,
            pill_idle_bg,
            pill_idle_border,
            audio_extra_h,
            z,
            panel_rect,
            header_h,
            compact_modal_body_cp,
        ),
        ModalId::Settings => settings::build_settings_modal(
            b,
            state,
            theme,
            is_light,
            pill_idle_bg,
            pill_idle_border,
            z,
            panel_rect,
        ),
        ModalId::NetworkStream => network_stream::build_network_stream_modal(
            b,
            state,
            theme,
            is_light,
            z,
            panel_rect,
            compact_net_modal,
            header_h,
        ),
        ModalId::NetworkConfirmation => network_stream::build_network_confirmation_modal(
            b,
            theme,
            is_light,
            z,
            panel_rect,
            compact_net_modal,
            header_h,
        ),
        ModalId::BgSettings => bg_settings::build_bg_settings_modal(
            b,
            state,
            bp,
            theme,
            w,
            h,
            playlist_w,
            backdrop_alpha,
            is_light,
            pill_idle_bg,
            pill_idle_border,
            z,
            panel_rect,
            &mut bg_section_cp,
        ),
    }
    let _ = bg_section_cp;
    if state.anim.modal_closing {
        let eased = MotionProfile::ease_standard(state.anim.modal_t);
        let kf = evaluate_keyframe(KeyframeId::ModalSlideOut, eased, state.motion_profile);
        b.apply_subtree_anim(
            modal_panel_cp,
            panel_rect.x + panel_rect.width * 0.5,
            panel_rect.y + panel_rect.height * 0.5,
            kf,
            false,
        );
        b.hit_regions.truncate(pre_modal_hit_cp);
    } else if state.anim.modal_t < 0.999 {
        let eased = MotionProfile::ease_emphasized(state.anim.modal_t);
        let kf = evaluate_keyframe(KeyframeId::ModalSlideIn, eased, state.motion_profile);
        b.apply_subtree_anim(
            modal_panel_cp,
            panel_rect.x + panel_rect.width * 0.5,
            panel_rect.y + panel_rect.height * 0.5,
            kf,
            false,
        );
    }
}

fn eq_preset_label(preset: EqualizerPreset) -> &'static str {
    match preset {
        EqualizerPreset::Flat => "Flat",
        EqualizerPreset::BassBoost => "Bass Boost",
        EqualizerPreset::TrebleBoost => "Treble Boost",
        EqualizerPreset::Vocal => "Vocal",
        EqualizerPreset::Rock => "Rock",
        EqualizerPreset::Pop => "Pop",
        EqualizerPreset::Jazz => "Jazz",
        EqualizerPreset::Classical => "Classical",
        EqualizerPreset::Electronic => "Electronic",
        EqualizerPreset::Custom => "Custom",
    }
}

fn hsv_pure_hue(h_deg: f32) -> [f32; 4] {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h.rem_euclid(2.0) - 1.0).abs();
    let (r, g, b) = if h < 1.0 {
        (1.0, x, 0.0)
    } else if h < 2.0 {
        (x, 1.0, 0.0)
    } else if h < 3.0 {
        (0.0, 1.0, x)
    } else if h < 4.0 {
        (0.0, x, 1.0)
    } else if h < 5.0 {
        (x, 0.0, 1.0)
    } else {
        (1.0, 0.0, x)
    };
    [r, g, b, 1.0]
}

fn rgb_to_sv_local(rgb: [f32; 3]) -> (f32, f32) {
    let max = rgb[0].max(rgb[1]).max(rgb[2]).clamp(0.0, 1.0);
    let min = rgb[0].min(rgb[1]).min(rgb[2]).clamp(0.0, 1.0);
    let s = if max < 1e-6 { 0.0 } else { (max - min) / max };
    (s, max)
}

/// Returns the user-visible option labels for a dropdown (shared between layout and AccessKit).
pub(crate) fn dropdown_option_labels(state: &UiState, kind: DropdownKind) -> Vec<String> {
    match kind {
        DropdownKind::SettingsTheme => vec!["Dark".into(), "OLED Black".into(), "Light".into()],
        DropdownKind::SettingsMotion => {
            vec!["Reduced".into(), "Balanced".into(), "Showcase".into()]
        }
        DropdownKind::SettingsSeekStep => vec![
            "3 seconds".into(),
            "5 seconds (Default)".into(),
            "10 seconds".into(),
        ],
        DropdownKind::SettingsScreenshotFormat => vec![
            "JPEG (.jpg)".into(),
            "PNG (.png)".into(),
            "WebP (.webp)".into(),
        ],
        DropdownKind::SettingsMouseScreenshot => vec![
            "Mouse 4 (Back Button)".into(),
            "Mouse 5 (Forward Button)".into(),
            "Middle Click".into(),
            "Off".into(),
        ],
        DropdownKind::EqPreset => EqualizerPreset::BUILTIN_PRESETS
            .iter()
            .copied()
            .chain(std::iter::once(EqualizerPreset::Custom))
            .map(|p| eq_preset_label(p).to_string())
            .collect(),
        DropdownKind::YoutubeQuality => state
            .youtube_quality_options
            .iter()
            .map(|q| {
                if q.eq_ignore_ascii_case("auto") {
                    "Auto".to_string()
                } else if q.eq_ignore_ascii_case("loading...") || q.eq_ignore_ascii_case("loading")
                {
                    "Loading...".to_string()
                } else if q.eq_ignore_ascii_case("audio") || q.eq_ignore_ascii_case("audio only") {
                    "Audio only".to_string()
                } else {
                    let mapped = hybrid_core::network::map_quality_label(q);
                    if mapped != "Auto" {
                        mapped.to_string()
                    } else if let Ok(stripped) = q.trim_end_matches(['p', 'P']).parse::<f64>() {
                        hybrid_core::network::map_quality_label(&stripped.to_string()).to_string()
                    } else {
                        q.clone()
                    }
                }
            })
            .collect(),
        DropdownKind::MiniPlayerSubtitles => {
            let mut labels = Vec::with_capacity(state.subtitle_tracks.len() + 1);
            labels.push("Off".to_string());
            for trk in &state.subtitle_tracks {
                labels.push(trk.label.clone());
            }
            labels
        }
        DropdownKind::BgGridmotionAspectRatio => vec![
            "16:9 (Widescreen)".into(),
            "1:1 (Square)".into(),
            "3:4 (Portrait)".into(),
            "4:3 (Standard)".into(),
            "Auto".into(),
        ],
    }
}

pub(super) fn build_floating_popovers(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
) {
    if state.active_dropdown.is_none() && state.active_color_picker.is_none() {
        return;
    }

    let z = if matches!(
        state.active_dropdown,
        Some(DropdownKind::YoutubeQuality | DropdownKind::MiniPlayerSubtitles)
    ) {
        ZIndex::CONTROLS_WRAPPER + ZIndex::QUALITY_DROPDOWN
    } else {
        ZIndex::BG_ACCORDION_POPOVER + 50
    };
    let is_light = state.theme == ThemeMode::Light;
    fn find_trigger(regions: &[HitRegion], tgt: &HitTarget) -> Option<RectPx> {
        regions
            .iter()
            .rev()
            .find(|r| &r.target == tgt)
            .map(|r| r.rect)
    }

    // Transparent full-screen dismissal backdrop beneath floating popover
    b.push_hit(
        HitTarget::DropdownBackdrop,
        z - 1,
        RectPx::new(0.0, 0.0, w, h),
        CursorHint::Default,
    );

    let pop_bg = match state.theme {
        ThemeMode::Oled => rgba8(0x0a, 0x0a, 0x0e, 248),
        ThemeMode::Light => rgba(255, 255, 255, 0.98),
        ThemeMode::Dark => rgba8(0x16, 0x18, 0x22, 248),
    };
    let pop_br = if is_light {
        rgba(0, 0, 0, 0.14)
    } else {
        rgba(255, 255, 255, 0.14)
    };

    let mut dropdown_origin = (0.0_f32, 0.0_f32);
    if let Some(kind) = state.active_dropdown {
        let dropdown_cp = b.checkpoint();
        let (trigger_target, items, selected_idx): (HitTarget, Vec<String>, usize) = match kind {
            DropdownKind::SettingsTheme => (
                HitTarget::SettingsThemeSelect,
                vec!["Dark".into(), "OLED Black".into(), "Light".into()],
                match state.theme {
                    ThemeMode::Dark => 0,
                    ThemeMode::Oled => 1,
                    ThemeMode::Light => 2,
                },
            ),
            DropdownKind::SettingsMotion => (
                HitTarget::SettingsMotionSelect,
                vec!["Reduced".into(), "Balanced".into(), "Showcase".into()],
                match state.motion_profile {
                    MotionProfile::Reduced => 0,
                    MotionProfile::Balanced => 1,
                    MotionProfile::Showcase => 2,
                },
            ),
            DropdownKind::SettingsSeekStep => (
                HitTarget::SettingsSeekStepSelect,
                vec![
                    "3 seconds".into(),
                    "5 seconds (Default)".into(),
                    "10 seconds".into(),
                ],
                match state.seek_step_secs {
                    3 => 0,
                    10 => 2,
                    _ => 1,
                },
            ),
            DropdownKind::SettingsScreenshotFormat => (
                HitTarget::SettingsScreenshotFormatSelect,
                vec![
                    "JPEG (.jpg)".into(),
                    "PNG (.png)".into(),
                    "WebP (.webp)".into(),
                ],
                match state.screenshot_format.to_ascii_lowercase().as_str() {
                    "png" => 1,
                    "webp" => 2,
                    _ => 0,
                },
            ),
            DropdownKind::SettingsMouseScreenshot => (
                HitTarget::SettingsMouseScreenshotSelect,
                vec![
                    "Mouse 4 (Back Button)".into(),
                    "Mouse 5 (Forward Button)".into(),
                    "Middle Click".into(),
                    "Off".into(),
                ],
                match state.screenshot_mouse_button {
                    3 => 0,
                    4 => 1,
                    1 => 2,
                    _ => 3,
                },
            ),
            DropdownKind::EqPreset => {
                let presets: Vec<EqualizerPreset> = EqualizerPreset::BUILTIN_PRESETS
                    .iter()
                    .copied()
                    .chain(std::iter::once(EqualizerPreset::Custom))
                    .collect();
                (
                    HitTarget::EqPresetSelect,
                    presets
                        .iter()
                        .map(|p| eq_preset_label(*p).to_string())
                        .collect(),
                    presets
                        .iter()
                        .position(|p| *p == state.equalizer.preset)
                        .unwrap_or(0),
                )
            }
            DropdownKind::YoutubeQuality => {
                let labels: Vec<String> = state
                    .youtube_quality_options
                    .iter()
                    .map(|q| {
                        if q.eq_ignore_ascii_case("auto") {
                            "Auto".to_string()
                        } else if q.eq_ignore_ascii_case("loading...")
                            || q.eq_ignore_ascii_case("loading")
                        {
                            "Loading...".to_string()
                        } else if q.eq_ignore_ascii_case("audio")
                            || q.eq_ignore_ascii_case("audio only")
                        {
                            "Audio only".to_string()
                        } else {
                            let mapped = hybrid_core::network::map_quality_label(q);
                            if mapped != "Auto" {
                                mapped.to_string()
                            } else if let Ok(stripped) =
                                q.trim_end_matches(['p', 'P']).parse::<f64>()
                            {
                                hybrid_core::network::map_quality_label(&stripped.to_string())
                                    .to_string()
                            } else {
                                q.clone()
                            }
                        }
                    })
                    .collect();
                let sel = labels
                    .iter()
                    .position(|l| {
                        l.eq_ignore_ascii_case(&state.youtube_quality_label)
                            || (state.youtube_quality_label.eq_ignore_ascii_case("audio")
                                && l == "Audio only")
                    })
                    .unwrap_or(0);
                (HitTarget::YoutubeQualityButton, labels, sel)
            }
            DropdownKind::MiniPlayerSubtitles => {
                let mut labels = Vec::with_capacity(state.subtitle_tracks.len() + 1);
                labels.push("Off".to_string());
                let mut sel = 0usize;
                for (i, trk) in state.subtitle_tracks.iter().enumerate() {
                    labels.push(trk.label.clone());
                    if trk.selected {
                        sel = i + 1;
                    }
                }
                (HitTarget::SubtitlesButton, labels, sel)
            }
            DropdownKind::BgGridmotionAspectRatio => (
                HitTarget::BgControlInput("bgGridmotionAspectRatio".to_string()),
                dropdown_option_labels(state, DropdownKind::BgGridmotionAspectRatio),
                match state.gridmotion_cfg.aspect_ratio {
                    GridAspectRatio::Ratio16x9 => 0,
                    GridAspectRatio::Ratio1x1 => 1,
                    GridAspectRatio::Ratio3x4 => 2,
                    GridAspectRatio::Ratio4x3 => 3,
                    GridAspectRatio::Auto => 4,
                },
            ),
        };

        if !items.is_empty() {
            let trig = find_trigger(&b.hit_regions, &trigger_target)
                .unwrap_or_else(|| RectPx::new((w - 160.0) * 0.5, (h - 140.0) * 0.5, 160.0, 32.0));
            // Match Electron `.quality-dropdown` / `.custom-select-dropdown`:
            // 160px minimum width, 13px labels, 6px padding, no separate drop
            // shadow primitive (the CSS shadow is subtle and drawn by the
            // glass/border itself here).
            const DROPDOWN_FONT_PX: f32 = 13.0;
            let max_lbl_w = items
                .iter()
                .map(|s| {
                    measure_text_width(
                        s,
                        FontRole::Ui,
                        DROPDOWN_FONT_PX,
                        500,
                        0.0,
                        state.font_config,
                    )
                })
                .fold(0.0_f32, f32::max);
            let menu_w = trig
                .width
                .max(max_lbl_w + 48.0)
                .max(160.0)
                .min((w - 16.0).max(160.0));
            let row_h = 30.0_f32;
            let full_h = 12.0 + (items.len() as f32) * row_h;
            let menu_h = full_h.min(240.0).min((h - 48.0).max(96.0));
            let max_scroll = (full_h - menu_h).max(0.0);
            let scroll_y = state.dropdown_scroll_y.clamp(0.0, max_scroll);
            // Electron anchors the menu to the trigger's right edge and opens
            // above it (`right:0; bottom:calc(100% + 8px)`).
            let mx = (trig.x + trig.width - menu_w).clamp(8.0, (w - menu_w - 8.0).max(8.0));
            let above_y = trig.y - menu_h - 8.0;
            let below_y = trig.y + trig.height + 8.0;
            let my = if above_y >= 8.0 {
                above_y
            } else if below_y + menu_h <= h - 8.0 {
                below_y
            } else {
                (h - menu_h - 8.0).max(8.0)
            };
            let menu_rect = RectPx::new(mx, my, menu_w, menu_h);
            let inner_clip = RectPx::new(
                menu_rect.x + 2.0,
                menu_rect.y + 6.0,
                (menu_rect.width - 4.0).max(1.0),
                (menu_rect.height - 12.0).max(1.0),
            );
            dropdown_origin = (menu_rect.x + menu_rect.width * 0.5, menu_rect.y + 12.0);

            b.push_solid(
                "dropdown-menu-bg",
                z,
                menu_rect,
                pop_bg,
                [10.0; 4],
                1.0,
                pop_br,
                None,
            );
            b.push_hit(HitTarget::PopoverSurface, z, menu_rect, CursorHint::Default);

            let opt_w = if max_scroll > 0.5 {
                menu_w - 18.0
            } else {
                menu_w - 12.0
            };
            for (idx, lbl) in items.iter().enumerate() {
                let r = RectPx::new(
                    menu_rect.x + 6.0,
                    menu_rect.y + 6.0 + (idx as f32) * row_h - scroll_y,
                    opt_w,
                    row_h,
                );
                if r.y + r.height <= inner_clip.y || r.y >= inner_clip.y + inner_clip.height {
                    continue;
                }
                let is_dummy_loading =
                    lbl.eq_ignore_ascii_case("loading...") || lbl.eq_ignore_ascii_case("loading");
                let is_sel = !is_dummy_loading && idx == selected_idx;
                let is_hov = !is_dummy_loading && b.is_hovered(HitTarget::DropdownOption(idx));
                let is_foc = !is_dummy_loading
                    && state.focus_visible
                    && state.focused_target == Some(HitTarget::DropdownOption(idx));
                if is_sel || is_hov || is_foc {
                    b.push_solid(
                        format!("dropdown-opt-bg-{idx}"),
                        z,
                        r,
                        if is_sel {
                            theme.accent_dim
                        } else if is_foc {
                            if is_light {
                                rgba(0, 0, 0, 0.08)
                            } else {
                                rgba(255, 255, 255, 0.11)
                            }
                        } else if is_light {
                            rgba(0, 0, 0, 0.06)
                        } else {
                            rgba(255, 255, 255, 0.08)
                        },
                        [7.0; 4],
                        if is_foc { 1.0 } else { 0.0 },
                        if is_foc { theme.accent } else { [0.0; 4] },
                        Some(inner_clip),
                    );
                }
                b.push_text(
                    format!("dropdown-opt-lbl-{idx}"),
                    z,
                    RectPx::new(r.x + 10.0, r.y + 7.0, r.width - 20.0, 18.0),
                    lbl.clone(),
                    FontRole::Ui,
                    13.0,
                    if is_sel { 600 } else { 500 },
                    if is_dummy_loading {
                        theme.text_secondary
                    } else if is_sel {
                        theme.accent_text_on_dim()
                    } else {
                        theme.text_primary
                    },
                    TextAlign::Left,
                    Some(inner_clip),
                );
                if !is_dummy_loading {
                    let hit_top = r.y.max(inner_clip.y);
                    let hit_bot = (r.y + r.height).min(inner_clip.y + inner_clip.height);
                    if hit_bot - hit_top > 1.0 {
                        b.push_hit(
                            HitTarget::DropdownOption(idx),
                            z,
                            RectPx::new(r.x, hit_top, r.width, hit_bot - hit_top),
                            CursorHint::Pointer,
                        );
                    }
                }
            }
            if max_scroll > 0.5 {
                let track_h = inner_clip.height;
                let thumb_h = (track_h * (menu_h / full_h)).clamp(20.0, track_h);
                let thumb_y = inner_clip.y + (scroll_y / max_scroll) * (track_h - thumb_h);
                b.push_solid(
                    "dropdown-scroll-thumb",
                    z,
                    RectPx::new(menu_rect.x + menu_w - 7.0, thumb_y, 3.5, thumb_h),
                    if is_light {
                        rgba(0, 0, 0, 0.22)
                    } else {
                        rgba(255, 255, 255, 0.20)
                    },
                    [2.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(menu_rect),
                );
            }
        }
        if state.anim.dropdown_t < 0.999 {
            // Electron `.custom-select-dropdown` -> dropdownFadeIn.
            let kf = evaluate_keyframe(
                KeyframeId::DropdownFadeIn,
                state.anim.dropdown_t,
                state.motion_profile,
            );
            b.apply_subtree_anim(dropdown_cp, dropdown_origin.0, dropdown_origin.1, kf, false);
        }
    }

    if let Some(cp_target) = state.active_color_picker.as_ref() {
        let (trigger_target, rgb): (HitTarget, [f32; 3]) = match cp_target {
            ColorPickerTarget::Accent => (
                HitTarget::SettingsAccentPicker,
                parse_hex_rgb(&state.accent_hex).unwrap_or([0.231, 0.510, 0.965]),
            ),
            ColorPickerTarget::SubtitleFontColor => (
                HitTarget::SubtitleFontColorPicker,
                parse_hex_rgb(&state.subtitle_font_color).unwrap_or([1.0, 1.0, 1.0]),
            ),
            ColorPickerTarget::SubtitleBgColor => (
                HitTarget::SubtitleBgColorPicker,
                parse_hex_rgb(&state.subtitle_bg_color).unwrap_or([0.0, 0.0, 0.0]),
            ),
            ColorPickerTarget::BgControl(id) => {
                let c = match id.as_str() {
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
                };
                (HitTarget::BgControlInput(id.clone()), c)
            }
        };

        let trig = find_trigger(&b.hit_regions, &trigger_target)
            .unwrap_or_else(|| RectPx::new((w - 236.0) * 0.5, (h - 274.0) * 0.5, 28.0, 28.0));
        let pw = 236.0_f32;
        let ph = 276.0_f32;
        let px = (trig.x + trig.width - pw).clamp(8.0, (w - pw - 8.0).max(8.0));
        let below_y = trig.y + trig.height + 6.0;
        let above_y = trig.y - ph - 6.0;
        let py = if below_y + ph <= h - 8.0 {
            below_y
        } else if above_y >= 40.0 {
            above_y
        } else {
            (h - ph - 8.0).max(40.0)
        };
        let pop = RectPx::new(px, py, pw, ph);

        b.push_solid(
            "cp-shadow",
            z,
            RectPx::new(pop.x - 1.0, pop.y + 4.0, pop.width + 2.0, pop.height + 6.0),
            rgba(0, 0, 0, 0.40),
            [13.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        b.push_solid("cp-bg", z, pop, pop_bg, [12.0; 4], 1.0, pop_br, None);
        b.push_hit(HitTarget::PopoverSurface, z, pop, CursorHint::Default);

        // Header: live preview swatch + hex + Done
        let r8 = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        let g8 = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        let b8 = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        let hex = format!("#{:02X}{:02X}{:02X}", r8, g8, b8);
        b.push_solid(
            "cp-preview",
            z,
            RectPx::new(pop.x + 12.0, pop.y + 11.0, 22.0, 22.0),
            [rgb[0], rgb[1], rgb[2], 1.0],
            [6.0; 4],
            1.0,
            pop_br,
            Some(pop),
        );
        b.push_text(
            "cp-hex",
            z,
            RectPx::new(pop.x + 42.0, pop.y + 13.0, 96.0, 18.0),
            hex,
            FontRole::Mono,
            12.0,
            600,
            theme.text_primary,
            TextAlign::Left,
            Some(pop),
        );
        let done_r = RectPx::new(pop.x + pop.width - 58.0, pop.y + 10.0, 46.0, 24.0);
        b.push_solid(
            "cp-done-bg",
            z,
            done_r,
            if is_light {
                rgba(0, 0, 0, 0.06)
            } else {
                rgba(255, 255, 255, 0.08)
            },
            [6.0; 4],
            1.0,
            pop_br,
            Some(pop),
        );
        b.push_text(
            "cp-done-lbl",
            z,
            RectPx::new(done_r.x, done_r.y + 4.0, done_r.width, 16.0),
            "Done",
            FontRole::Ui,
            11.0,
            600,
            theme.text_primary,
            TextAlign::Center,
            Some(pop),
        );
        b.push_hit(HitTarget::ColorPickerClose, z, done_r, CursorHint::Pointer);

        // 2D SV Spectrum Box
        let spec = RectPx::new(pop.x + 12.0, pop.y + 42.0, pop.width - 24.0, 102.0);
        let pure = hsv_pure_hue(state.color_picker_hue);
        b.push_gradient(
            "cp-sv-horiz",
            z,
            spec,
            [1.0, 1.0, 1.0, 1.0],
            pure,
            90.0,
            [7.0; 4],
            0.0,
            [0.0; 4],
            Some(pop),
        );
        b.push_gradient(
            "cp-sv-vert",
            z,
            spec,
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            180.0,
            [7.0; 4],
            1.0,
            pop_br,
            Some(pop),
        );
        let (cur_s, cur_v) = rgb_to_sv_local(rgb);
        let cx = spec.x + cur_s * spec.width;
        let cy = spec.y + (1.0 - cur_v) * spec.height;
        b.push_solid(
            "cp-sv-cursor",
            z,
            RectPx::new(cx - 5.0, cy - 5.0, 10.0, 10.0),
            [rgb[0], rgb[1], rgb[2], 1.0],
            [5.0; 4],
            2.0,
            [1.0; 4],
            Some(spec),
        );
        b.push_hit(HitTarget::ColorPickerSpectrum, z, spec, CursorHint::Pointer);

        // Hue rainbow bar (6 stops)
        let hue_r = RectPx::new(pop.x + 12.0, pop.y + 154.0, pop.width - 24.0, 12.0);
        const HUE_STOPS: [[f32; 4]; 7] = [
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
        ];
        let seg_w = hue_r.width / 6.0;
        for i in 0..6 {
            let radii = match i {
                0 => [6.0, 0.0, 0.0, 6.0],
                5 => [0.0, 6.0, 6.0, 0.0],
                _ => [0.0; 4],
            };
            b.push_gradient(
                format!("cp-hue-seg-{i}"),
                z,
                RectPx::new(
                    hue_r.x + (i as f32) * seg_w,
                    hue_r.y,
                    seg_w + 0.5,
                    hue_r.height,
                ),
                HUE_STOPS[i],
                HUE_STOPS[i + 1],
                90.0,
                radii,
                0.0,
                [0.0; 4],
                Some(hue_r),
            );
        }
        let hue_norm = (state.color_picker_hue / 360.0).clamp(0.0, 1.0);
        b.push_solid(
            "cp-hue-thumb",
            z,
            RectPx::new(
                hue_r.x + (hue_r.width - 10.0) * hue_norm,
                hue_r.y - 1.0,
                10.0,
                14.0,
            ),
            [1.0; 4],
            [5.0; 4],
            1.0,
            rgba(0, 0, 0, 0.45),
            Some(pop),
        );
        b.push_hit(
            HitTarget::ColorPickerChannel(0),
            z,
            hue_r,
            CursorHint::Pointer,
        );

        // R, G, B channel sliders
        let ch_specs = [
            (1u8, "R", rgb[0], r8, [0.95, 0.25, 0.25, 1.0]),
            (2u8, "G", rgb[1], g8, [0.22, 0.85, 0.42, 1.0]),
            (3u8, "B", rgb[2], b8, [0.25, 0.55, 0.98, 1.0]),
        ];
        for (idx, (ch_id, ch_lbl, norm, byte_val, ch_col)) in ch_specs.into_iter().enumerate() {
            let ry = pop.y + 174.0 + (idx as f32) * 22.0;
            b.push_text(
                format!("cp-ch-lbl-{ch_id}"),
                z,
                RectPx::new(pop.x + 12.0, ry + 1.0, 14.0, 14.0),
                ch_lbl,
                FontRole::Mono,
                10.5,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(pop),
            );
            let tr = RectPx::new(pop.x + 28.0, ry + 1.0, pop.width - 72.0, 14.0);
            b.push_solid(
                format!("cp-ch-track-{ch_id}"),
                z,
                RectPx::new(tr.x, tr.y + 5.0, tr.width, 4.0),
                if is_light {
                    rgba(0, 0, 0, 0.14)
                } else {
                    rgba(255, 255, 255, 0.16)
                },
                [2.0; 4],
                0.0,
                [0.0; 4],
                Some(pop),
            );
            b.push_solid(
                format!("cp-ch-fill-{ch_id}"),
                z,
                RectPx::new(
                    tr.x,
                    tr.y + 5.0,
                    (tr.width * norm.clamp(0.0, 1.0)).max(2.0),
                    4.0,
                ),
                ch_col,
                [2.0; 4],
                0.0,
                [0.0; 4],
                Some(pop),
            );
            b.push_solid(
                format!("cp-ch-thumb-{ch_id}"),
                z,
                RectPx::new(
                    tr.x + (tr.width - 10.0) * norm.clamp(0.0, 1.0),
                    tr.y + 2.0,
                    10.0,
                    10.0,
                ),
                [1.0; 4],
                [5.0; 4],
                1.0,
                rgba(0, 0, 0, 0.45),
                Some(pop),
            );
            b.push_hit(
                HitTarget::ColorPickerChannel(ch_id),
                z,
                tr,
                CursorHint::Pointer,
            );
            b.push_text(
                format!("cp-ch-val-{ch_id}"),
                z,
                RectPx::new(pop.x + pop.width - 40.0, ry + 1.0, 28.0, 14.0),
                format!("{byte_val}"),
                FontRole::Mono,
                10.5,
                500,
                theme.text_secondary,
                TextAlign::Right,
                Some(pop),
            );
        }

        // Preset Swatches row (8 swatches)
        let sw_y = pop.y + 244.0;
        let sw_size = 20.0_f32;
        let sw_gap = ((pop.width - 24.0 - 8.0 * sw_size) / 7.0).max(2.0);
        for (i, swatch_hex) in COLOR_PICKER_SWATCHES.iter().enumerate() {
            let sr = RectPx::new(
                pop.x + 12.0 + (i as f32) * (sw_size + sw_gap),
                sw_y,
                sw_size,
                sw_size,
            );
            let sc = parse_hex_rgb(swatch_hex).unwrap_or([1.0, 1.0, 1.0]);
            let is_cur = (sc[0] - rgb[0]).abs() < 0.03
                && (sc[1] - rgb[1]).abs() < 0.03
                && (sc[2] - rgb[2]).abs() < 0.03;
            b.push_solid(
                format!("cp-swatch-{i}"),
                z,
                sr,
                [sc[0], sc[1], sc[2], 1.0],
                [5.0; 4],
                if is_cur { 2.0 } else { 1.0 },
                if is_cur { theme.accent } else { pop_br },
                Some(pop),
            );
            b.push_hit(
                HitTarget::ColorPickerSwatch(i as u8),
                z,
                sr,
                CursorHint::Pointer,
            );
        }
    }
}

pub(super) fn compute_modal_panel_rect(
    state: &UiState,
    modal: ModalId,
    bp: &BreakpointState,
    w: f32,
    h: f32,
    playlist_w: f32,
) -> RectPx {
    let sub_extra_h = compute_sub_modal_extra_h(state, w);
    let audio_extra_h = compute_audio_modal_extra_h(state, w);
    let centered_modal_rect = |mw: f32, raw_mh: f32| -> RectPx {
        let mh = clamp_modal_height(h, raw_mh);
        let y = ((h - mh) * 0.5).clamp(
            TITLEBAR_HEIGHT + 8.0,
            (h - mh - 8.0).max(TITLEBAR_HEIGHT + 8.0),
        );
        RectPx::new((w - mw) * 0.5, y, mw, mh)
    };
    match modal {
        ModalId::Equalizer => centered_modal_rect((w * 0.94).min(920.0), (h * 0.88).min(557.0)),
        ModalId::Speed => centered_modal_rect((w * 0.92).min(440.0), (h * 0.86).min(372.0)),
        ModalId::Subtitles => centered_modal_rect(
            (w * 0.92).min(470.0),
            (h * 0.88)
                .min(580.0 + sub_extra_h)
                .min((h - 24.0).max(320.0)),
        ),
        ModalId::Audio => centered_modal_rect(
            (w * 0.92).min(470.0),
            (h * 0.84)
                .min(367.0 + audio_extra_h)
                .min((h - 24.0).max(280.0)),
        ),
        ModalId::Settings => {
            centered_modal_rect((w * 0.92).min(520.0), settings_modal_panel_height(h))
        }
        ModalId::NetworkStream => centered_modal_rect(
            (w * 0.90).min(520.0),
            (h - TITLEBAR_HEIGHT - 16.0).min(234.0),
        ),
        ModalId::NetworkConfirmation => centered_modal_rect(
            (w * 0.90).min(520.0),
            (h - TITLEBAR_HEIGHT - 16.0).min(234.0),
        ),
        ModalId::BgSettings => {
            let mw = if bp.max_w_950 {
                (w - 32.0).min(340.0)
            } else {
                (w * 0.92).min(360.0)
            };
            let right_pad = 20.0 + playlist_w;
            let mh = bg_settings_panel_height(h);
            let y = (h - 80.0 - mh).max(TITLEBAR_HEIGHT + 8.0);
            RectPx::new((w - right_pad - mw).max(16.0), y, mw, mh)
        }
    }
}

fn clamp_modal_height(viewport_h: f32, raw_mh: f32) -> f32 {
    let max_h = (viewport_h - TITLEBAR_HEIGHT - 16.0).max(160.0);
    raw_mh.min(max_h)
}

fn settings_modal_panel_height(viewport_h: f32) -> f32 {
    clamp_modal_height(viewport_h, viewport_h * 0.88)
}

fn bg_settings_panel_height(viewport_h: f32) -> f32 {
    clamp_modal_height(viewport_h, (viewport_h - 124.0).clamp(160.0, 640.0))
}

fn settings_streaming_card_height(state: &UiState) -> f32 {
    let yt_card_h = if state.youtube_extras_enabled {
        188.0
    } else {
        153.0
    };
    144.0 + yt_card_h + 14.0
}

/// Computes the exact maximum vertical scroll offset (in DIP) for the Settings modal body.
pub fn settings_scroll_max(state: &UiState) -> f32 {
    let filtered = state.filtered_shortcuts();
    let mut sc_list_h = 0.0_f32;
    let mut first_cat = true;
    for cat in SHORTCUT_CATEGORIES {
        let count = filtered.iter().filter(|(_, c, _, _)| *c == cat).count();
        if count == 0 {
            continue;
        }
        if !first_cat {
            sc_list_h += 12.0;
        }
        first_cat = false;
        sc_list_h += 20.0 + (count as f32) * 38.0 - 4.0;
    }
    let sc_viewport_h = if filtered.is_empty() {
        54.0
    } else {
        sc_list_h.clamp(80.0, 290.0)
    };
    let sc_card_h = 104.0 + sc_viewport_h;
    let st_card_h = settings_streaming_card_height(state);
    let total_settings_h = 14.0
        + 173.0
        + 11.0
        + 251.0
        + 11.0
        + 264.0
        + 14.0
        + sc_card_h
        + 14.0
        + st_card_h
        + 14.0
        + 250.0
        + 20.0;
    let (_, h) = clamped_viewport(state);
    let panel_h = settings_modal_panel_height(h);
    let body_clip_h = (panel_h - 71.0).max(40.0);
    (total_settings_h - body_clip_h).max(0.0)
}

fn compute_sub_modal_extra_h(state: &UiState, w: f32) -> f32 {
    let mw = (w * 0.92).min(470.0);
    let cw = mw - 36.0;
    let max_inner_w = (cw - 28.0).max(60.0);
    let mut px = 50.0_f32;
    let mut rows = 1usize;
    for trk in &state.subtitle_tracks {
        let lbl = if trk.label.is_empty() {
            format!("Track {}", trk.id)
        } else {
            trk.label.clone()
        };
        let lbl_w = measure_text_width(&lbl, FontRole::Ui, 11.5, 600, 0.0, state.font_config);
        let pw = (lbl_w + 22.0).clamp(52.0, max_inner_w.min(180.0));
        if px > 0.0 && px + pw > max_inner_w {
            rows += 1;
            px = 0.0;
        }
        px += pw + 6.0;
    }
    ((rows.saturating_sub(1)) as f32) * 36.0
}

fn compute_audio_modal_extra_h(state: &UiState, w: f32) -> f32 {
    let mw = (w * 0.92).min(470.0);
    let cw = mw - 38.0;
    let max_inner_w = (cw - 28.0).max(70.0);
    let mut px = 0.0_f32;
    let mut rows = 1usize;
    for trk in &state.audio_tracks {
        let lbl = if trk.label.is_empty() {
            format!("Track {}", trk.id)
        } else {
            trk.label.clone()
        };
        let lbl_w = measure_text_width(&lbl, FontRole::Ui, 11.0, 600, 0.0, state.font_config);
        let tw = (lbl_w + 22.0).clamp(64.0, max_inner_w.min(190.0));
        if px > 0.0 && px + tw > max_inner_w {
            rows += 1;
            px = 0.0;
        }
        px += tw + 6.0;
    }
    ((rows.saturating_sub(1)) as f32) * 36.0
}

/// Computes the exact maximum vertical scroll offset for compact modals (`Equalizer`, `Speed`, `Subtitles`, `Audio`)
/// matching `build_modal` geometry identically on short viewports (e.g. `640x360`).
pub fn modal_scroll_max(state: &UiState) -> f32 {
    let (w, h) = clamped_viewport(state);
    let bp = BreakpointState::evaluate(w, h, state.playlist.open);
    match state.active_modal {
        Some(ModalId::Equalizer) => {
            let panel_h = clamp_modal_height(h, (h * 0.88).min(557.0));
            let track_h = if bp.max_h_620 {
                (panel_h - 259.0).clamp(80.0, 120.0)
            } else {
                (panel_h - 279.0).clamp(140.0, 264.0)
            };
            let content_bottom = (191.0 + track_h + 28.0).max(panel_h - 62.0) + 62.0;
            (content_bottom - panel_h).max(0.0)
        }
        Some(ModalId::Speed) => {
            let panel_h = clamp_modal_height(h, (h * 0.86).min(372.0));
            let custom_y = 304.0_f32.max(panel_h - 68.0);
            let content_bottom = custom_y + 50.0 + 18.0;
            (content_bottom - panel_h).max(0.0)
        }
        Some(ModalId::Subtitles) => {
            let sub_extra_h = compute_sub_modal_extra_h(state, w);
            let panel_h = clamp_modal_height(
                h,
                (h * 0.88)
                    .min(580.0 + sub_extra_h)
                    .min((h - 24.0).max(320.0)),
            );
            let c3_y = 366.0 + sub_extra_h;
            let c3_h = (panel_h - (386.0 + sub_extra_h)).max(176.0);
            let content_bottom = c3_y + c3_h + 16.0;
            (content_bottom - panel_h).max(0.0)
        }
        Some(ModalId::Audio) => {
            let audio_extra_h = compute_audio_modal_extra_h(state, w);
            let panel_h = clamp_modal_height(
                h,
                (h * 0.84)
                    .min(367.0 + audio_extra_h)
                    .min((h - 24.0).max(280.0)),
            );
            let content_bottom = 265.0 + audio_extra_h + 82.0 + 16.0;
            (content_bottom - panel_h).max(0.0)
        }
        _ => 0.0,
    }
}

/// Computes the exact maximum vertical scroll offset (in DIP) for the Background Settings modal body.
pub fn bg_settings_scroll_max(state: &UiState) -> f32 {
    let (_, h) = clamped_viewport(state);
    let panel_h = bg_settings_panel_height(h);
    let body_clip_h = (panel_h - 99.0).max(40.0);
    let content_h = match state.welcome_background {
        WelcomeBackgroundKind::Dither => 33.0 + 3.0 * 42.0 + 9.0 + 33.0 + 2.0 * 49.0 + 2.0 * 42.0,
        WelcomeBackgroundKind::Particles => 33.0 + 3.0 * 42.0 + 8.0 + 33.0 + 49.0 + 2.0 * 42.0,
        WelcomeBackgroundKind::Faulty => {
            33.0 + 3.0 * 42.0 + 8.0 + 33.0 + 3.0 * 42.0 + 8.0 + 33.0 + 49.0 + 42.0
        }
        WelcomeBackgroundKind::Gridmotion => {
            let thumb_rows = state.gridmotion_custom_pictures.len().div_ceil(4);
            let thumbs_h = if thumb_rows > 0 {
                6.0 + (thumb_rows as f32) * 50.0
            } else {
                0.0
            };
            33.0 + 4.0 * 38.0 + 8.0 + 33.0 + 38.0 + 44.0 + 42.0 + thumbs_h
        }
        WelcomeBackgroundKind::None => 36.0,
    };
    let total_h = 21.0 + 54.0 + 12.0 + 52.0 + content_h + 24.0;
    (total_h - body_clip_h).max(0.0)
}
