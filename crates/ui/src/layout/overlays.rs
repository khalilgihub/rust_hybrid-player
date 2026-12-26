use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InfoToastTone {
    Neutral,
    Success,
    Warning,
}

#[derive(Clone, Copy)]
struct InfoToastIcon {
    svg: SvgId,
    tint: [u8; 4],
    width: f32,
    height: f32,
}

struct ClassifiedInfoToast {
    message: String,
    icon: Option<InfoToastIcon>,
    tone: InfoToastTone,
}

fn classify_info_toast(raw_msg: &str) -> ClassifiedInfoToast {
    let trimmed = raw_msg
        .strip_prefix("🔇 ")
        .or_else(|| raw_msg.strip_prefix("🔇"))
        .or_else(|| raw_msg.strip_prefix("🔊 "))
        .or_else(|| raw_msg.strip_prefix("🔊"))
        .unwrap_or(raw_msg)
        .trim();
    let lower = trimmed.to_ascii_lowercase();
    let icon = |svg: SvgId, tint: [u8; 4], width: f32, height: f32| {
        Some(InfoToastIcon {
            svg,
            tint,
            width,
            height,
        })
    };
    let (toast_icon, tone) = if lower == "muted" {
        (
            icon(SvgId::CtrlVolumeMute, [0xf4, 0x3f, 0x5e, 255], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower == "unmuted" {
        (
            icon(SvgId::CtrlVolumeHigh, [255, 255, 255, 220], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("speed:") || lower.starts_with("speed ") {
        (
            icon(SvgId::ToastSpeedClock, [255, 255, 255, 200], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("controls locked") {
        (
            icon(SvgId::CtrlLock, [255, 255, 255, 200], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("controls unlocked") {
        (
            icon(SvgId::UnlockPadlock, [255, 255, 255, 200], 14.0, 14.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("frame →") || lower.contains("frame forward") {
        (
            icon(SvgId::SkipForwardArrows, [255, 255, 255, 200], 14.0, 14.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("← frame") || lower.contains("frame backward") {
        (
            icon(SvgId::SkipBackwardArrows, [255, 255, 255, 200], 14.0, 14.0),
            InfoToastTone::Neutral,
        )
    } else if lower.contains("subtitle") {
        (
            icon(SvgId::CtrlSubtitles, [255, 255, 255, 200], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.contains("audio track")
        || lower.contains("audio delay")
        || lower.contains("no audio")
    {
        (
            icon(SvgId::CtrlAudioTrack, [255, 255, 255, 200], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("repeat") {
        (
            icon(SvgId::CtrlRepeat, [255, 255, 255, 200], 16.0, 8.0),
            InfoToastTone::Neutral,
        )
    } else if lower.starts_with("shuffle") {
        (
            icon(SvgId::CtrlShuffle, [255, 255, 255, 200], 15.0, 15.0),
            InfoToastTone::Neutral,
        )
    } else if lower.contains("network disconnected") || lower.contains("offline") {
        (
            icon(
                SvgId::ToastWarningAlert,
                [0xfb, 0xbf, 0x24, 255],
                15.0,
                15.0,
            ),
            InfoToastTone::Warning,
        )
    } else if lower.contains("youtube account linked")
        || lower.contains("network reconnected")
        || lower.starts_with("clip saved")
        || lower.starts_with("saved ")
        || lower.starts_with("imported ")
    {
        (
            icon(
                SvgId::ToastSuccessCheck,
                [0x34, 0xd3, 0x99, 255],
                15.0,
                15.0,
            ),
            InfoToastTone::Success,
        )
    } else {
        (None, InfoToastTone::Neutral)
    };
    ClassifiedInfoToast {
        message: trimmed.to_string(),
        icon: toast_icon,
        tone,
    }
}

pub(super) fn build_overlays(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
    playlist_w: f32,
) {
    let main_w = (w - playlist_w).max(0.0);

    // Top-right Volume OSD (VLC-style): crisp white `Volume {pct}%` text with dark outline/shadow,
    // no pill background and no clashing cyan `%`.
    if state.volume_osd.visible {
        let top = if state.ab_loop != AbLoopState::Off {
            140.0
        } else if state.window_maximize_state == WindowMaximizeState::Fullscreen {
            28.0
        } else {
            48.0
        };
        let vol_str = format!("Volume {}%", state.volume_osd.percent);
        let font_sz = 28.0;
        let letter_sp = -0.28;
        let text_w = measure_text_width(
            &vol_str,
            FontRole::Ui,
            font_sz,
            500,
            letter_sp,
            state.font_config,
        );
        let right_offset = 28.0 + playlist_w;
        let base_x = (w - right_offset - text_w).max(8.0);
        let text_rect = RectPx::new(base_x, top, text_w + 4.0, 34.0);

        // Crisp 8-neighbor dark outline + soft drop shadow for legibility on dark or pure-white HDR scenes.
        for (suffix, dx, dy, alpha) in [
            ("shadow-tl", -1.0_f32, -1.0_f32, 0.52_f32),
            ("shadow-tr", 1.0, -1.0, 0.52),
            ("shadow-bl", -1.0, 1.0, 0.52),
            ("shadow-br", 1.0, 1.0, 0.52),
            ("shadow-top", 0.0, -1.0, 0.82),
            ("shadow-left", -1.0, 0.0, 0.82),
            ("shadow-right", 1.0, 0.0, 0.82),
            ("shadow-bottom", 0.0, 1.0, 0.82),
            ("shadow", 0.0, 2.0, 0.72),
        ] {
            b.push_text_spaced(
                format!("top-right-volume-osd-val-{suffix}"),
                ZIndex::TOP_RIGHT_VOLUME_OSD,
                RectPx::new(
                    text_rect.x + dx,
                    text_rect.y + dy,
                    text_rect.width,
                    text_rect.height,
                ),
                vol_str.clone(),
                FontRole::Ui,
                font_sz,
                500,
                letter_sp,
                [0.0, 0.0, 0.0, alpha],
                TextAlign::Left,
                None,
            );
        }
        b.push_text_spaced(
            "top-right-volume-osd-val",
            ZIndex::TOP_RIGHT_VOLUME_OSD,
            text_rect,
            vol_str,
            FontRole::Ui,
            font_sz,
            500,
            letter_sp,
            [1.0, 1.0, 1.0, 1.0],
            TextAlign::Left,
            None,
        );
    }

    // Loading Spinner (`main.css:482-517`: 48x48 ring + animated accent arc dots).
    // For network/YouTube loads the 58px network spinner replaces this one;
    // drawing both produces two concentric circles.
    if state.loading_visible && !state.network_loading_visible {
        let rect = RectPx::new((main_w - 48.0) * 0.5, (h - 48.0) * 0.5, 48.0, 48.0);
        b.push_solid(
            "loading-spinner",
            ZIndex::LOADING_SPINNER,
            rect,
            rgba(0, 0, 0, 0.45),
            [24.0; 4],
            3.0,
            rgba(255, 255, 255, 0.10),
            None,
        );
        let cx = rect.x + rect.width * 0.5;
        let cy = rect.y + rect.height * 0.5;
        let base_angle = state.anim.spinner_phase * std::f32::consts::TAU;
        // One single circle: the 3px ring above plus one short accent arc that
        // sits on the same radius, exactly like CSS `border-top-color` + spin.
        const ARC_STEPS: usize = 16;
        let arc_span = std::f32::consts::FRAC_PI_2;
        let arc_start = base_angle - std::f32::consts::FRAC_PI_2 - arc_span * 0.5;
        for step in 0..ARC_STEPS {
            let t = step as f32 / ARC_STEPS as f32;
            let angle = arc_start + t * arc_span;
            let dot_r = 18.0;
            let px = cx + angle.cos() * dot_r;
            let py = cy + angle.sin() * dot_r;
            b.push_solid(
                format!("loading-spinner-dot-{step}"),
                ZIndex::LOADING_SPINNER,
                RectPx::new(px - 1.5, py - 1.5, 3.0, 3.0),
                with_alpha(theme.accent, 1.0),
                [1.5; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
    }

    // Network Loading Ring (`main.css:380-425`: 58x58 ring + animated accent arc + contrast scrim)
    if state.network_loading_visible {
        let rect = RectPx::new((main_w - 58.0) * 0.5, (h - 58.0) * 0.5, 58.0, 58.0);
        b.push_solid(
            "network-loading-spinner",
            ZIndex::NETWORK_LOADING_SPINNER,
            rect,
            rgba(0, 0, 0, 0.45),
            [29.0; 4],
            3.0,
            rgba(255, 255, 255, 0.15),
            None,
        );
        let cx = rect.x + rect.width * 0.5;
        let cy = rect.y + rect.height * 0.5;
        let base_angle = state.anim.spinner_phase * std::f32::consts::TAU;
        // One single circle: a 3px translucent ring with a single 90° accent
        // arc on the same radius, exactly like Electron's CSS spinner.
        const ARC_STEPS: usize = 16;
        let arc_span = std::f32::consts::FRAC_PI_2;
        let arc_start = base_angle - std::f32::consts::FRAC_PI_2 - arc_span * 0.5;
        for step in 0..ARC_STEPS {
            let t = step as f32 / ARC_STEPS as f32;
            let angle = arc_start + t * arc_span;
            let dot_r = 26.0;
            let px = cx + angle.cos() * dot_r;
            let py = cy + angle.sin() * dot_r;
            b.push_solid(
                format!("network-loading-dot-{step}"),
                ZIndex::NETWORK_LOADING_SPINNER,
                RectPx::new(px - 1.5, py - 1.5, 3.0, 3.0),
                with_alpha(theme.accent, 1.0),
                [1.5; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
    }

    // Seek Indicator: compact content-hugging Frosted Cinema pill (no progress bar),
    // bright white current timestamp + dimmed `/ total` duration.
    if state.seek_indicator.visible {
        let split_parts = state.seek_indicator.label.split_once(" / ");
        let pill_h = 36.0;
        let (pill_w, cur_w, tot_w) = if let Some((cur, tot)) = split_parts {
            let tot_str = format!("/ {tot}");
            let cw = measure_text_width(cur, FontRole::Mono, 13.5, 600, 0.0, state.font_config);
            let tw =
                measure_text_width(&tot_str, FontRole::Mono, 13.5, 500, 0.0, state.font_config);
            ((16.0 + cw + 5.0 + tw + 16.0).max(96.0), cw, tw)
        } else {
            let lw = measure_text_width(
                &state.seek_indicator.label,
                FontRole::Mono,
                13.5,
                600,
                0.0,
                state.font_config,
            );
            ((lw + 32.0).max(96.0), lw, 0.0)
        };
        let rect = RectPx::new((main_w - pill_w) * 0.5, h * 0.25, pill_w, pill_h);
        let seek_glass = hud_frosted_glass(
            rect,
            [pill_h * 0.5; 4],
            rgba(14, 17, 24, 0.72),
            rgba(255, 255, 255, 0.12),
            false,
        );
        b.push_custom_glass(
            "seek-indicator",
            ZIndex::SEEK_INDICATOR,
            seek_glass,
            None,
            None,
        );
        if let Some((cur, tot)) = split_parts {
            let tot_str = format!("/ {tot}");
            let content_w = cur_w + 5.0 + tot_w;
            let start_x = rect.x + (rect.width - content_w) * 0.5;
            b.push_text(
                "seek-indicator-label",
                ZIndex::SEEK_INDICATOR,
                RectPx::new(start_x, rect.y + 9.0, cur_w + 2.0, 18.0),
                cur.to_string(),
                FontRole::Mono,
                13.5,
                600,
                rgba(255, 255, 255, 0.96),
                TextAlign::Left,
                None,
            );
            b.push_text(
                "seek-indicator-total",
                ZIndex::SEEK_INDICATOR,
                RectPx::new(start_x + cur_w + 5.0, rect.y + 9.0, tot_w + 2.0, 18.0),
                tot_str,
                FontRole::Mono,
                13.5,
                500,
                rgba(255, 255, 255, 0.48),
                TextAlign::Left,
                None,
            );
        } else {
            b.push_text(
                "seek-indicator-label",
                ZIndex::SEEK_INDICATOR,
                rect,
                state.seek_indicator.label.clone(),
                FontRole::Mono,
                13.5,
                600,
                rgba(255, 255, 255, 0.96),
                TextAlign::Center,
                None,
            );
        }
    }

    // Skip Indicator: compact content-hugging Frosted Cinema pill (`40px` height, `26px` badge, auto-width).
    if state.skip_indicator.visible && !state.mini_player {
        let skip_cp = b.checkpoint();
        let secs = state.skip_indicator.accumulated_secs.abs();
        let label = if state.skip_indicator.forward {
            format!("+{secs}s")
        } else {
            format!("-{secs}s")
        };
        let label_w =
            measure_text_width(&label, FontRole::Mono, 14.5, 700, -0.25, state.font_config);
        let pill_h = 40.0;
        let pill_w = (8.0 + 26.0 + 8.0 + label_w + 14.0).max(82.0);
        let rect = RectPx::new((main_w - pill_w) * 0.5, (h - pill_h) * 0.5, pill_w, pill_h);
        let skip_glass = hud_frosted_glass(
            rect,
            [pill_h * 0.5; 4],
            rgba(14, 17, 24, 0.72),
            rgba(255, 255, 255, 0.12),
            false,
        );
        b.push_custom_glass(
            "skip-indicator",
            ZIndex::SKIP_INDICATOR,
            skip_glass,
            None,
            None,
        );
        let badge_r = RectPx::new(rect.x + 8.0, rect.y + 7.0, 26.0, 26.0);
        b.push_solid(
            "skip-indicator-badge",
            ZIndex::SKIP_INDICATOR,
            badge_r,
            rgba(255, 255, 255, 0.10),
            [13.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        let arrows_r = RectPx::new(badge_r.x + 6.0, badge_r.y + 6.0, 14.0, 14.0);
        let arrows_cp = b.checkpoint();
        b.push_svg(
            "skip-indicator-arrows",
            ZIndex::SKIP_INDICATOR,
            if state.skip_indicator.forward {
                SvgId::SkipForwardArrows
            } else {
                SvgId::SkipBackwardArrows
            },
            SvgVariant::Default,
            arrows_r,
            [255; 4],
            None,
        );
        let wave_id = if state.skip_indicator.forward {
            KeyframeId::SkipArrowWaveForward
        } else {
            KeyframeId::SkipArrowWaveBackward
        };
        let wave = evaluate_keyframe(
            wave_id,
            (state.anim.elapsed_secs / 0.6).fract(),
            state.motion_profile,
        );
        b.apply_subtree_anim(
            arrows_cp,
            arrows_r.x + arrows_r.width * 0.5,
            arrows_r.y + arrows_r.height * 0.5,
            KeyframeSample {
                translate_x: wave.translate_x,
                opacity: wave.opacity,
                ..Default::default()
            },
            false,
        );
        b.push_text_spaced(
            "skip-indicator-label",
            ZIndex::SKIP_INDICATOR,
            RectPx::new(rect.x + 42.0, rect.y + 10.0, label_w + 2.0, 20.0),
            label,
            FontRole::Mono,
            14.5,
            700,
            -0.25,
            rgba(255, 255, 255, 0.96),
            TextAlign::Left,
            None,
        );
        if state.anim.skip_t < 0.999 {
            let kf_id = if state.skip_indicator.forward {
                KeyframeId::SkipIndicatorForwardPop
            } else {
                KeyframeId::SkipIndicatorBackwardPop
            };
            let kf = evaluate_keyframe(kf_id, state.anim.skip_t, state.motion_profile);
            b.apply_subtree_anim(
                skip_cp,
                rect.x + rect.width * 0.5,
                rect.y + rect.height * 0.5,
                kf,
                false,
            );
        }
    }

    // Stats Overlay (`top: 50, left: 15, z: 50`, 7 telemetry rows)
    if state.stats_overlay.visible && !state.mini_player {
        let fallback = |s: &str| {
            if s.trim().is_empty() {
                "-".to_string()
            } else {
                s.to_string()
            }
        };
        let speed_str = if (state.speed - state.speed.round()).abs() < 1e-4 {
            format!("{}x", state.speed.round() as i32)
        } else {
            format!(
                "{}x",
                format!("{:.2}", state.speed)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
            )
        };
        // Oracle renders exactly 7 telemetry rows (`index.html:342-350`); hwdec and
        // YouTube quality are not shown in the overlay.
        let stats_rows = [
            ("Resolution:", fallback(&state.stats_overlay.resolution)),
            ("Bitrate:", fallback(&state.stats_overlay.bitrate)),
            (
                "Dropped Frames:",
                state.stats_overlay.dropped_frames.to_string(),
            ),
            ("FPS:", fallback(&state.stats_overlay.fps)),
            ("Codec:", fallback(&state.stats_overlay.codec)),
            ("Speed:", speed_str),
            ("Buffer:", format!("{:.1}s", state.stats_overlay.cache_secs)),
        ];
        let max_val_w = stats_rows
            .iter()
            .map(|(_, v)| measure_text_width(v, FontRole::Mono, 12.0, 600, 0.0, state.font_config))
            .fold(0.0_f32, f32::max);
        let overlay_w = (156.0 + max_val_w).clamp(260.0, (main_w - 30.0).max(260.0));
        let overlay_h = 12.0 + (stats_rows.len() as f32) * 23.0 + 13.0;
        let rect = RectPx::new(15.0, 50.0, overlay_w, overlay_h);
        b.push_glass(
            "stats-overlay",
            ZIndex::STATS_AND_AB_LOOP,
            rect,
            10.0,
            Some(CssBackdropRule::StatsOverlay),
            ChameleonSkin::None,
            theme,
            None,
        );
        b.push_solid(
            "stats-overlay-bg",
            ZIndex::STATS_AND_AB_LOOP,
            rect,
            rgba(10, 12, 18, 0.88),
            [10.0; 4],
            1.0,
            rgba(255, 255, 255, 0.10),
            None,
        );
        for (idx, (k, v)) in stats_rows.iter().enumerate() {
            let ry = rect.y + 12.0 + (idx as f32) * 23.0;
            b.push_text(
                format!("stats-row-key-{idx}"),
                ZIndex::STATS_AND_AB_LOOP,
                RectPx::new(rect.x + 14.0, ry, 118.0, 18.0),
                *k,
                FontRole::Mono,
                12.0,
                500,
                rgba(255, 255, 255, 0.62),
                TextAlign::Left,
                Some(rect),
            );
            b.push_text(
                format!("stats-row-val-{idx}"),
                ZIndex::STATS_AND_AB_LOOP,
                RectPx::new(rect.x + 126.0, ry, rect.width - 140.0, 18.0),
                v.clone(),
                FontRole::Mono,
                12.0,
                600,
                rgba(255, 255, 255, 0.95),
                TextAlign::Right,
                Some(rect),
            );
        }
    }

    // A-B Loop Indicator: Dark Frosted Cinema pill with glowing accent dot + tabular range,
    // right-aligned cleanly above the VLC-style Volume OSD (`right: 28px`, `top: 102px`, `h: 30px`).
    // Opacity-only pulse (`KeyframeId::Pulse`) avoids text scaling/shimmer.
    if state.ab_loop != AbLoopState::Off {
        let ab_cp = b.checkpoint();
        let right = 28.0 + playlist_w;
        let (prefix, range_text) = match state.ab_loop {
            AbLoopState::Off => ("", String::new()),
            AbLoopState::PointASet(a_ms) => ("A:", UiState::format_time((a_ms as f64) / 1000.0)),
            AbLoopState::Active(a_ms, b_ms) => (
                "A–B",
                format!(
                    "{} → {}",
                    UiState::format_time((a_ms as f64) / 1000.0),
                    UiState::format_time((b_ms as f64) / 1000.0)
                ),
            ),
        };
        let prefix_w =
            measure_text_width(prefix, FontRole::Mono, 11.5, 600, 0.0, state.font_config);
        let range_w = measure_text_width(
            &range_text,
            FontRole::Mono,
            11.5,
            600,
            0.0,
            state.font_config,
        );
        let pw = 11.0 + 7.0 + 7.0 + prefix_w + 6.0 + range_w + 11.0;
        let ph = 30.0;
        let rect = RectPx::new((w - right - pw).max(8.0), 102.0, pw, ph);
        let ab_glass = hud_frosted_glass(
            rect,
            [ph * 0.5; 4],
            rgba(14, 17, 24, 0.72),
            rgba(255, 255, 255, 0.12),
            false,
        );
        b.push_custom_glass(
            "ab-loop-indicator",
            ZIndex::STATS_AND_AB_LOOP,
            ab_glass,
            None,
            None,
        );
        // Subtle glowing halo + crisp 7px accent dot
        let dot_cx = rect.x + 11.0 + 3.5;
        let dot_cy = rect.y + ph * 0.5;
        b.push_solid(
            "ab-loop-indicator-dot-glow",
            ZIndex::STATS_AND_AB_LOOP,
            RectPx::new(dot_cx - 6.5, dot_cy - 6.5, 13.0, 13.0),
            with_alpha(theme.accent, 0.28),
            [6.5; 4],
            0.0,
            [0.0; 4],
            None,
        );
        b.push_solid(
            "ab-loop-indicator-dot",
            ZIndex::STATS_AND_AB_LOOP,
            RectPx::new(dot_cx - 3.5, dot_cy - 3.5, 7.0, 7.0),
            theme.accent,
            [3.5; 4],
            0.0,
            [0.0; 4],
            None,
        );
        let prefix_x = rect.x + 11.0 + 7.0 + 7.0;
        b.push_text(
            "ab-loop-indicator-prefix",
            ZIndex::STATS_AND_AB_LOOP,
            RectPx::new(prefix_x, rect.y + 7.0, prefix_w + 2.0, 16.0),
            prefix,
            FontRole::Mono,
            11.5,
            600,
            rgba(255, 255, 255, 0.60),
            TextAlign::Left,
            None,
        );
        b.push_text(
            "ab-loop-indicator-label",
            ZIndex::STATS_AND_AB_LOOP,
            RectPx::new(prefix_x + prefix_w + 6.0, rect.y + 7.0, range_w + 2.0, 16.0),
            range_text,
            FontRole::Mono,
            11.5,
            600,
            rgba(255, 255, 255, 0.96),
            TextAlign::Left,
            None,
        );
        if state.anim.ab_pulse_phase > 1e-4 {
            let kf = evaluate_keyframe(
                KeyframeId::Pulse,
                state.anim.ab_pulse_phase,
                state.motion_profile,
            );
            b.apply_subtree_anim(
                ab_cp,
                rect.x + rect.width * 0.5,
                rect.y + rect.height * 0.5,
                kf,
                false,
            );
        }
    }

    // Dual-Geometry Recording Indicator: Burst split-flap pill (`z: 54`, `top: 48`, `height: 30`) vs Clip flush bezel tab (`z: 2000`, `top: 0`, `height: 28`, stop btn `z: 2501`)
    let rec_breath = evaluate_keyframe(
        KeyframeId::RecordingRubyBreath,
        state.anim.recording_pulse_phase,
        state.motion_profile,
    );
    match state.recording_indicator {
        RecordingIndicatorMode::Hidden => {}
        RecordingIndicatorMode::BurstActive { count } => {
            let is_flashing = state.anim.recording_digit_t > 0.0;
            let flash_ratio = (state.anim.recording_digit_t / 0.18).clamp(0.0, 1.0);
            let count_font = if is_flashing {
                11.5 + flash_ratio * 1.5
            } else {
                11.5
            };
            let count_w = measure_text_width(
                &format!("{count}"),
                FontRole::Mono,
                count_font,
                700,
                0.0,
                state.font_config,
            )
            .max(12.0);
            let unit = if count == 1 { "frame" } else { "frames" };
            let unit_w =
                measure_text_width(unit, FontRole::Mono, 10.5, 600, 0.0, state.font_config)
                    .max(32.0);
            let chip_w = 9.0 + count_w + 4.0 + unit_w + 9.0;
            let title_txt = "Burst Capturing";
            let title_w =
                measure_text_width(title_txt, FontRole::Ui, 12.0, 600, 0.0, state.font_config);
            let (pts_txt, pts_w) = if let Some(ref p) = state.recording_pts {
                let t = format!("({p})");
                let w = measure_text_width(&t, FontRole::Mono, 11.0, 500, 0.0, state.font_config);
                (Some(t), w + 6.0)
            } else {
                (None, 0.0)
            };
            let pill_h = 32.0;
            let pill_w = (12.0 + 14.0 + 9.0 + title_w + pts_w + 9.0 + chip_w + 7.0).max(220.0);
            let rect = RectPx::new((main_w - pill_w) * 0.5, 48.0, pill_w, pill_h);
            let pill_cp = b.checkpoint();
            let burst_glass = hud_frosted_glass(
                rect,
                [pill_h * 0.5; 4],
                rgba(14, 17, 24, 0.72),
                rgba(255, 255, 255, 0.12),
                false,
            );
            b.push_custom_glass(
                "recording-burst-pill",
                ZIndex::RECORDING_BURST_PILL,
                burst_glass,
                Some(CssBackdropRule::RecordingIndicator),
                None,
            );
            let cam_alpha = (255.0 * rec_breath.opacity).round().clamp(120.0, 255.0) as u8;
            b.push_svg(
                "recording-cam",
                ZIndex::RECORDING_BURST_PILL,
                SvgId::RecordingCam,
                SvgVariant::Default,
                RectPx::new(rect.x + 12.0, rect.y + 9.0, 14.0, 14.0),
                [0xff, 0x3b, 0x30, cam_alpha],
                None,
            );
            b.push_text(
                "recording-burst-title",
                ZIndex::RECORDING_BURST_PILL,
                RectPx::new(rect.x + 35.0, rect.y + 7.0, title_w + 2.0, 18.0),
                title_txt,
                FontRole::Ui,
                12.0,
                600,
                rgba(255, 255, 255, 0.96),
                TextAlign::Left,
                None,
            );
            if let Some(pts) = pts_txt {
                b.push_text(
                    "recording-burst-pts",
                    ZIndex::RECORDING_BURST_PILL,
                    RectPx::new(rect.x + 35.0 + title_w + 6.0, rect.y + 7.5, pts_w, 17.0),
                    pts,
                    FontRole::Mono,
                    11.0,
                    500,
                    rgba(255, 255, 255, 0.58),
                    TextAlign::Left,
                    None,
                );
            }
            let badge_r = RectPx::new(
                rect.x + rect.width - chip_w - 7.0,
                rect.y + 5.0,
                chip_w,
                22.0,
            );
            b.push_solid(
                "recording-burst-badge-bg",
                ZIndex::RECORDING_BURST_PILL,
                badge_r,
                rgba(255, 255, 255, 0.10),
                [11.0; 4],
                1.0,
                rgba(255, 255, 255, 0.10),
                None,
            );
            if is_flashing {
                b.push_text(
                    "recording-burst-count-flash",
                    ZIndex::RECORDING_BURST_PILL,
                    RectPx::new(badge_r.x + 9.0, badge_r.y + 3.0, count_w, 16.0),
                    format!("{count}"),
                    FontRole::Mono,
                    count_font,
                    700,
                    [1.0, 0.25, 0.25, flash_ratio.clamp(0.4, 1.0)],
                    TextAlign::Right,
                    None,
                );
            }
            b.push_text(
                "recording-burst-count",
                ZIndex::RECORDING_BURST_PILL,
                RectPx::new(badge_r.x + 9.0, badge_r.y + 3.0, count_w, 16.0),
                format!("{count}"),
                FontRole::Mono,
                count_font,
                700,
                [1.0; 4],
                TextAlign::Right,
                None,
            );
            b.push_text(
                "recording-burst-unit",
                ZIndex::RECORDING_BURST_PILL,
                RectPx::new(
                    badge_r.x + 9.0 + count_w + 4.0,
                    badge_r.y + 3.5,
                    unit_w,
                    15.0,
                ),
                unit,
                FontRole::Mono,
                10.5,
                600,
                rgba(255, 255, 255, 0.72),
                TextAlign::Left,
                None,
            );
            // Electron `.recording-indicator` entrance: recordingPillIn.
            if state.anim.recording_pill_t < 0.999 {
                let kf = evaluate_keyframe(
                    KeyframeId::RecordingPillIn,
                    state.anim.recording_pill_t,
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    pill_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            }
        }
        RecordingIndicatorMode::ClipActive { elapsed_ds } => {
            // Single clean Frosted Cinema top bezel notch (zero double-stacked opaque box,
            // dynamic auto-width, pulsing REC dot).
            let mins = elapsed_ds / 600;
            let secs = (elapsed_ds % 600) / 10;
            let tenths = elapsed_ds % 10;
            let timer_str = format!("{mins:02}:{secs:02}.{tenths}");
            let timer_w = measure_text_width(
                &timer_str,
                FontRole::Mono,
                12.0,
                700,
                0.36,
                state.font_config,
            );
            let notch_h = 30.0;
            let notch_w = (12.0 + 7.0 + 9.0 + timer_w + 10.0 + 1.0 + 10.0 + 20.0 + 8.0).max(122.0);
            let rect = RectPx::new((main_w - notch_w) * 0.5, 0.0, notch_w, notch_h);
            // Shift glass up by 1px and clip at y >= 0 so `border-top: none` draws cleanly on a single surface.
            let glass = hud_frosted_glass(
                RectPx::new(rect.x, -1.0, rect.width, rect.height + 1.0),
                [0.0, 0.0, 11.0, 11.0],
                rgba(12, 15, 22, 0.80),
                rgba(255, 255, 255, 0.12),
                true,
            );
            let notch_clip = RectPx::new(rect.x - 24.0, 0.0, rect.width + 48.0, rect.height + 28.0);
            b.push_custom_glass(
                "recording-clip-bezel-tab",
                ZIndex::MODAL_OVERLAY,
                glass,
                Some(CssBackdropRule::RecordingClipActive),
                Some(notch_clip),
            );
            // Breathing red REC indicator dot
            let dot_alpha = rec_breath.opacity.clamp(0.45, 1.0);
            let dot_cx = rect.x + 12.0 + 3.5;
            let dot_cy = rect.y + notch_h * 0.5;
            b.push_solid(
                "recording-clip-rec-glow",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(dot_cx - 6.0, dot_cy - 6.0, 12.0, 12.0),
                rgba(255, 59, 48, 0.32 * dot_alpha),
                [6.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            b.push_solid(
                "recording-clip-rec-dot",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(dot_cx - 3.5, dot_cy - 3.5, 7.0, 7.0),
                rgba(255, 59, 48, dot_alpha),
                [3.5; 4],
                0.0,
                [0.0; 4],
                None,
            );
            let timer_x = rect.x + 12.0 + 7.0 + 9.0;
            b.push_text_spaced(
                "recording-clip-timer",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(timer_x, rect.y + 6.0, timer_w + 4.0, 18.0),
                timer_str,
                FontRole::Mono,
                12.0,
                700,
                0.36,
                [1.0; 4],
                TextAlign::Left,
                None,
            );
            let div_x = rect.x + rect.width - 8.0 - 20.0 - 10.0 - 1.0;
            b.push_solid(
                "recording-clip-divider",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(div_x, rect.y + 9.0, 1.0, 12.0),
                rgba(255, 255, 255, 0.16),
                [0.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            let stop_rect = RectPx::new(rect.x + rect.width - 28.0, rect.y + 5.0, 20.0, 20.0);
            let stop_cp = b.checkpoint();
            let stop_alpha = rec_breath.opacity.clamp(0.75, 1.0);
            b.push_solid(
                "recording-stop-btn-bg",
                ZIndex::RECORDING_STOP_BTN,
                stop_rect,
                rgba(225, 29, 72, stop_alpha),
                [6.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            b.push_svg(
                "recording-stop-square",
                ZIndex::RECORDING_STOP_BTN,
                SvgId::RecordingStopSquare,
                SvgVariant::Default,
                RectPx::new(stop_rect.x + 5.5, stop_rect.y + 5.5, 9.0, 9.0),
                [255; 4],
                None,
            );
            b.push_hit(
                HitTarget::RecordingStopClip,
                ZIndex::RECORDING_STOP_BTN,
                stop_rect.expanded(6.0),
                CursorHint::Pointer,
            );
            if state.anim.clip_stop_pop_t > 0.0 {
                let t = 1.0 - (state.anim.clip_stop_pop_t / 0.4).clamp(0.0, 1.0);
                let kf = evaluate_keyframe(KeyframeId::RecordingBtnPop, t, state.motion_profile);
                b.apply_subtree_anim(
                    stop_cp,
                    stop_rect.x + stop_rect.width * 0.5,
                    stop_rect.y + stop_rect.height * 0.5,
                    kf,
                    false,
                );
            }
        }
        RecordingIndicatorMode::ClipSaving => {
            let exit_y = if state.anim.clip_exit_t > 0.0 {
                -(1.0 - (state.anim.clip_exit_t / 0.35).clamp(0.0, 1.0)) * 32.0
            } else {
                0.0
            };
            let saving_txt = "Saving clip...";
            let saving_w =
                measure_text_width(saving_txt, FontRole::Ui, 12.0, 600, 0.0, state.font_config);
            let notch_h = 30.0;
            let notch_w = (12.0 + saving_w + 10.0 + 1.0 + 10.0 + 20.0 + 8.0).max(146.0);
            let rect = RectPx::new((main_w - notch_w) * 0.5, exit_y, notch_w, notch_h);
            let glass = hud_frosted_glass(
                RectPx::new(rect.x, rect.y - 1.0, rect.width, rect.height + 1.0),
                [0.0, 0.0, 11.0, 11.0],
                rgba(12, 15, 22, 0.80),
                rgba(255, 255, 255, 0.12),
                true,
            );
            let notch_clip = RectPx::new(
                rect.x - 24.0,
                rect.y.max(0.0),
                rect.width + 48.0,
                rect.height + 28.0,
            );
            b.push_custom_glass(
                "recording-clip-bezel-tab",
                ZIndex::MODAL_OVERLAY,
                glass,
                Some(CssBackdropRule::RecordingClipActive),
                Some(notch_clip),
            );
            b.push_text(
                "recording-clip-saving-lbl",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(rect.x + 12.0, rect.y + 6.0, saving_w + 4.0, 18.0),
                saving_txt,
                FontRole::Ui,
                12.0,
                600,
                rgba(255, 255, 255, 0.92),
                TextAlign::Left,
                None,
            );
            let div_x = rect.x + rect.width - 8.0 - 20.0 - 10.0 - 1.0;
            b.push_solid(
                "recording-clip-divider",
                ZIndex::MODAL_OVERLAY,
                RectPx::new(div_x, rect.y + 9.0, 1.0, 12.0),
                rgba(255, 255, 255, 0.16),
                [0.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            let stop_rect = RectPx::new(rect.x + rect.width - 28.0, rect.y + 5.0, 20.0, 20.0);
            let morph_t = (1.0 - (state.anim.clip_folder_t / 0.35)).clamp(0.0, 1.0);
            // Keep button crisp crimson (#e11d48) while saving spinner is visible and transition
            // cleanly into emerald (#10b981) right around the icon flip at morph_t == 0.5.
            let color_t = ((morph_t - 0.35) / 0.30).clamp(0.0, 1.0);
            let stop_color = [
                0.882 * (1.0 - color_t) + 0.063 * color_t,
                0.114 * (1.0 - color_t) + 0.725 * color_t,
                0.282 * (1.0 - color_t) + 0.506 * color_t,
                1.0,
            ];
            b.push_solid(
                "recording-stop-btn-bg",
                ZIndex::RECORDING_STOP_BTN,
                stop_rect,
                stop_color,
                [6.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            if morph_t < 0.5 {
                b.push_svg_rotated(
                    "recording-clip-saving-spinner",
                    ZIndex::RECORDING_STOP_BTN,
                    SvgId::ToastSpinnerArc,
                    SvgVariant::Default,
                    RectPx::new(stop_rect.x + 4.0, stop_rect.y + 4.0, 12.0, 12.0),
                    [255; 4],
                    state.anim.spinner_phase * 360.0,
                    None,
                );
            } else {
                b.push_svg(
                    "recording-stop-folder",
                    ZIndex::RECORDING_STOP_BTN,
                    SvgId::RecordingStopFolder,
                    SvgVariant::Default,
                    RectPx::new(stop_rect.x + 4.5, stop_rect.y + 4.5, 11.0, 11.0),
                    [255; 4],
                    None,
                );
            }
        }
        RecordingIndicatorMode::Saved { label_frames } => {
            if label_frames {
                let n = state.recording_saved_frame_count.max(1);
                let count_txt = if n == 1 {
                    "1 Frame".to_string()
                } else {
                    format!("{n} Frames")
                };
                let label_txt = "Saved to Screenshots";
                let label_w =
                    measure_text_width(label_txt, FontRole::Ui, 12.0, 600, 0.0, state.font_config);
                let chip_txt_w = measure_text_width(
                    &count_txt,
                    FontRole::Mono,
                    11.0,
                    600,
                    0.0,
                    state.font_config,
                );
                let chip_w = (chip_txt_w + 18.0).max(64.0);
                let pill_h = 32.0;
                let pill_w = (12.0 + 14.0 + 9.0 + label_w + 9.0 + chip_w + 7.0).max(248.0);
                let rect = RectPx::new((main_w - pill_w) * 0.5, 48.0, pill_w, pill_h);
                let saved_glass = hud_frosted_glass(
                    rect,
                    [pill_h * 0.5; 4],
                    rgba(14, 17, 24, 0.72),
                    rgba(255, 255, 255, 0.12),
                    false,
                );
                b.push_custom_glass(
                    "recording-saved-pill",
                    ZIndex::RECORDING_BURST_PILL,
                    saved_glass,
                    Some(CssBackdropRule::RecordingIndicator),
                    None,
                );
                // Emerald folder logo on the left per user decision (Card 05)
                b.push_svg(
                    "recording-saved-folder",
                    ZIndex::RECORDING_BURST_PILL,
                    SvgId::RecordingSavedFolder,
                    SvgVariant::Default,
                    RectPx::new(rect.x + 12.0, rect.y + 9.0, 14.0, 14.0),
                    [0x34, 0xd3, 0x99, 255],
                    None,
                );
                b.push_text(
                    "recording-saved-text",
                    ZIndex::RECORDING_BURST_PILL,
                    RectPx::new(rect.x + 35.0, rect.y + 7.0, label_w + 2.0, 18.0),
                    label_txt,
                    FontRole::Ui,
                    12.0,
                    600,
                    rgba(255, 255, 255, 0.96),
                    TextAlign::Left,
                    None,
                );
                let badge_r = RectPx::new(
                    rect.x + rect.width - chip_w - 7.0,
                    rect.y + 5.0,
                    chip_w,
                    22.0,
                );
                b.push_solid(
                    "recording-saved-count-bg",
                    ZIndex::RECORDING_BURST_PILL,
                    badge_r,
                    rgba(52, 211, 153, 0.16),
                    [11.0; 4],
                    1.0,
                    rgba(52, 211, 153, 0.36),
                    None,
                );
                b.push_text(
                    "recording-saved-count",
                    ZIndex::RECORDING_BURST_PILL,
                    RectPx::new(badge_r.x + 4.0, badge_r.y + 3.0, badge_r.width - 8.0, 16.0),
                    count_txt,
                    FontRole::Mono,
                    11.0,
                    600,
                    rgba8(0x6e, 0xe7, 0xb7, 255),
                    TextAlign::Center,
                    None,
                );
                b.push_hit(
                    HitTarget::RecordingOpenFolder,
                    ZIndex::RECORDING_BURST_PILL,
                    rect,
                    CursorHint::Pointer,
                );
            } else {
                // Clip saved morph: single clean emerald-bordered frosted bezel notch
                let saved_txt = "Saved";
                let saved_w =
                    measure_text_width(saved_txt, FontRole::Ui, 12.0, 600, 0.0, state.font_config);
                let notch_h = 30.0;
                let notch_w = (12.0 + saved_w + 10.0 + 1.0 + 10.0 + 20.0 + 8.0).max(106.0);
                let rect = RectPx::new((main_w - notch_w) * 0.5, 0.0, notch_w, notch_h);
                let glass = hud_frosted_glass(
                    RectPx::new(rect.x, -1.0, rect.width, rect.height + 1.0),
                    [0.0, 0.0, 11.0, 11.0],
                    rgba(12, 15, 22, 0.80),
                    rgba(52, 211, 153, 0.45),
                    true,
                );
                let notch_clip =
                    RectPx::new(rect.x - 24.0, 0.0, rect.width + 48.0, rect.height + 28.0);
                b.push_custom_glass(
                    "recording-saved-pill",
                    ZIndex::MODAL_OVERLAY,
                    glass,
                    Some(CssBackdropRule::RecordingClipActive),
                    Some(notch_clip),
                );
                b.push_text(
                    "recording-saved-text",
                    ZIndex::MODAL_OVERLAY,
                    RectPx::new(rect.x + 12.0, rect.y + 6.0, saved_w + 4.0, 18.0),
                    saved_txt,
                    FontRole::Ui,
                    12.0,
                    600,
                    rgba8(0x6e, 0xe7, 0xb7, 255),
                    TextAlign::Left,
                    None,
                );
                let div_x = rect.x + rect.width - 8.0 - 20.0 - 10.0 - 1.0;
                b.push_solid(
                    "recording-clip-divider",
                    ZIndex::MODAL_OVERLAY,
                    RectPx::new(div_x, rect.y + 9.0, 1.0, 12.0),
                    rgba(255, 255, 255, 0.16),
                    [0.0; 4],
                    0.0,
                    [0.0; 4],
                    None,
                );
                let folder_btn = RectPx::new(rect.x + rect.width - 28.0, rect.y + 5.0, 20.0, 20.0);
                b.push_solid(
                    "recording-saved-folder-bg",
                    ZIndex::RECORDING_STOP_BTN,
                    folder_btn,
                    rgba8(0x10, 0xb9, 0x81, 255),
                    [6.0; 4],
                    0.0,
                    [0.0; 4],
                    None,
                );
                b.push_svg(
                    "recording-saved-folder",
                    ZIndex::RECORDING_STOP_BTN,
                    SvgId::RecordingStopFolder,
                    SvgVariant::Default,
                    RectPx::new(folder_btn.x + 4.5, folder_btn.y + 4.5, 11.0, 11.0),
                    [255; 4],
                    None,
                );
                b.push_hit(
                    HitTarget::RecordingOpenFolder,
                    ZIndex::RECORDING_STOP_BTN,
                    rect,
                    CursorHint::Pointer,
                );
            }
        }
    }

    // Screenshot Preview & Delete/Restore Carousel
    let (card_x, top, card_w, preview_img_h) = if state.mini_player {
        let x = 10.0_f32;
        let t = 36.0_f32;
        let cw = (w * 0.30).clamp(108.0, 180.0);
        let aspect = state.video_aspect_ratio.clamp(0.5, 2.5);
        let img_h = ((cw - 8.0) / aspect).clamp(54.0, (h - t - 52.0).max(54.0));
        (x, t, cw, img_h)
    } else {
        let t = if state.stats_overlay.visible {
            296.0
        } else {
            86.0
        };
        let aspect = state.video_aspect_ratio.clamp(0.5, 2.5);
        let img_h = (252.0_f32 / aspect).clamp(90.0, 260.0);
        (24.0_f32, t, 260.0_f32, img_h)
    };
    let mut notice_anchor_y: Option<f32> = None;
    let preview_img_w = card_w - 8.0;
    let preview_card_h = preview_img_h + 8.0;
    match state.carousel_mode {
        CarouselMode::Hidden => {}
        CarouselMode::SinglePreview => {
            let preview_cp = b.checkpoint();
            let rect = RectPx::new(card_x, top, card_w, preview_card_h);
            notice_anchor_y = Some(rect.y + rect.height + 10.0);
            b.push_glass(
                "screenshot-preview",
                ZIndex::SCREENSHOT_PREVIEW,
                rect,
                12.0,
                None,
                ChameleonSkin::None,
                theme,
                None,
            );
            let is_restored_badge = state
                .screenshot_badge
                .as_ref()
                .is_some_and(|(_, is_del)| !*is_del);
            if let Some(last) = b.glass_panels.last_mut() {
                last.glass.fill_color_0 = [18.0 / 255.0, 18.0 / 255.0, 18.0 / 255.0, 0.96];
                last.glass.fill_color_1 = [18.0 / 255.0, 18.0 / 255.0, 18.0 / 255.0, 0.96];
                // Match Electron `.screenshot-preview` (main.css:1113):
                // `box-shadow: 0 12px 36px rgba(0,0,0,0.75), 0 0 0 1px rgba(255,255,255,0.18)`.
                // CSS box-shadow rings are drawn OUTSIDE the box, so use the
                // shader's outer ring (not border_width, which paints inside
                // and doubled the apparent ring to 4px).
                last.glass.border_width = 0.0;
                if state.anim.screenshot_deleting {
                    // `.deleting` (main.css:1133): red ring + red glow.
                    last.glass.shadow_blur = 36.0;
                    last.glass.shadow_offset = [0.0, 12.0];
                    last.glass.outer_ring_width = 2.0;
                    last.glass.outer_ring_color = [1.0, 77.0 / 255.0, 77.0 / 255.0, 1.0];
                    last.glass.shadow_color = [1.0, 77.0 / 255.0, 77.0 / 255.0, 0.4];
                } else if is_restored_badge {
                    // `.restoring` (main.css:1139): 2px #34d399 ring + green glow.
                    last.glass.shadow_blur = 36.0;
                    last.glass.shadow_offset = [0.0, 12.0];
                    last.glass.outer_ring_width = 2.0;
                    last.glass.outer_ring_color = [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 1.0];
                    last.glass.shadow_color = [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 0.35];
                } else {
                    last.glass.shadow_blur = 0.0;
                    last.glass.shadow_offset = [0.0, 0.0];
                    last.glass.shadow_color = [0.0, 0.0, 0.0, 0.0];
                    last.glass.outer_ring_width = 1.0;
                    last.glass.outer_ring_color = [1.0, 1.0, 1.0, 0.18];
                }
            }
            b.image_slots.push(UiImageSlot {
                id: "screenshot-preview-img".to_string(),
                z_index: ZIndex::SCREENSHOT_PREVIEW,
                rect: RectPx::new(rect.x + 4.0, rect.y + 4.0, preview_img_w, preview_img_h),
                corner_radius: 8.0,
                opacity: 1.0,
                key: if state.anim.screenshot_deleting {
                    format!("screenshot-deleted:{}", state.carousel_index)
                } else {
                    format!("screenshot:{}", state.carousel_index)
                },
                clip_rect: Some(rect),
                rotation_deg: 0.0,
                brightness: 1.0,
            });
            if let Some((badge_text, is_deleted)) = &state.screenshot_badge {
                let badge_cp = b.checkpoint();
                let badge_upper = badge_text.to_uppercase();
                let bw = (measure_text_width(
                    &badge_upper,
                    FontRole::Ui,
                    11.0,
                    600,
                    0.5,
                    state.font_config,
                ) + 20.0)
                    .clamp(58.0, 124.0);
                let badge_r = RectPx::new(rect.x + 10.0, rect.y + 10.0, bw, 22.0);
                let (badge_bg, badge_br, badge_fg) = if *is_deleted {
                    (
                        rgba(45, 12, 14, 0.94),
                        rgba(255, 77, 77, 0.6),
                        rgba8(0xff, 0x6b, 0x6b, 255),
                    )
                } else {
                    (
                        rgba(10, 36, 20, 0.94),
                        rgba(52, 211, 153, 0.6),
                        rgba8(0x34, 0xd3, 0x99, 255),
                    )
                };
                b.push_solid(
                    "screenshot-preview-badge-bg",
                    ZIndex::SCREENSHOT_PREVIEW + 1,
                    badge_r,
                    badge_bg,
                    [6.0; 4],
                    1.0,
                    badge_br,
                    Some(rect),
                );
                b.push_text_spaced(
                    "screenshot-preview-badge-text",
                    ZIndex::SCREENSHOT_PREVIEW + 1,
                    badge_r,
                    badge_upper,
                    FontRole::Ui,
                    11.0,
                    600,
                    0.5,
                    badge_fg,
                    TextAlign::Center,
                    Some(rect),
                );
                let parent_dur = if state.anim.screenshot_deleting {
                    0.45
                } else {
                    0.40
                };
                let badge_t = (state.anim.screenshot_t * parent_dur / 0.20).min(1.0);
                if badge_t < 0.999 {
                    let badge_kf =
                        evaluate_keyframe(KeyframeId::BadgePopIn, badge_t, state.motion_profile);
                    b.apply_subtree_anim(
                        badge_cp,
                        badge_r.x + badge_r.width * 0.5,
                        badge_r.y + badge_r.height * 0.5,
                        badge_kf,
                        false,
                    );
                }
            }
            let is_hovered = !state.anim.screenshot_deleting
                && !state.anim.screenshot_hiding
                && b.is_hovered(HitTarget::SinglePreviewOpenFolder);
            if !state.anim.screenshot_deleting && !state.anim.screenshot_hiding {
                b.push_hit(
                    HitTarget::SinglePreviewOpenFolder,
                    ZIndex::SCREENSHOT_PREVIEW,
                    rect,
                    CursorHint::Pointer,
                );
            }
            if state.anim.screenshot_deleting {
                let kf = evaluate_keyframe(
                    KeyframeId::PreviewDeletePop,
                    state.anim.screenshot_t,
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    preview_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    true,
                );
            } else if state.screenshot_badge.is_some() {
                if state.anim.screenshot_t < 0.999 {
                    let kf = evaluate_keyframe(
                        KeyframeId::PreviewRestorePop,
                        state.anim.screenshot_t,
                        state.motion_profile,
                    );
                    b.apply_subtree_anim(
                        preview_cp,
                        rect.x + rect.width * 0.5,
                        rect.y + rect.height * 0.5,
                        kf,
                        false,
                    );
                } else if state.anim.screenshot_hiding {
                    let e = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.screenshot_exit_t);
                    let kf = KeyframeSample {
                        opacity: 1.0 - e,
                        translate_y: lerp(0.0, -8.0, e),
                        scale_x: lerp(1.0, 0.96, e),
                        scale_y: lerp(1.0, 0.96, e),
                        ..Default::default()
                    };
                    b.apply_subtree_anim(
                        preview_cp,
                        rect.x + rect.width * 0.5,
                        rect.y + rect.height * 0.5,
                        kf,
                        false,
                    );
                } else if is_hovered {
                    let kf = KeyframeSample {
                        scale_x: 1.03,
                        scale_y: 1.03,
                        opacity: 1.0,
                        ..Default::default()
                    };
                    b.apply_subtree_anim(
                        preview_cp,
                        rect.x + rect.width * 0.5,
                        rect.y + rect.height * 0.5,
                        kf,
                        false,
                    );
                }
            } else if state.anim.screenshot_t < 0.999 {
                let e = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.screenshot_t);
                let target_scale = if is_hovered { 1.03 } else { 1.0 };
                let kf = KeyframeSample {
                    opacity: e,
                    translate_y: lerp(-8.0, 0.0, e),
                    scale_x: lerp(0.96, target_scale, e),
                    scale_y: lerp(0.96, target_scale, e),
                    ..Default::default()
                };
                b.apply_subtree_anim(
                    preview_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            } else if state.anim.screenshot_hiding {
                let e = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.screenshot_exit_t);
                let kf = KeyframeSample {
                    opacity: 1.0 - e,
                    translate_y: lerp(0.0, -8.0, e),
                    scale_x: lerp(1.0, 0.96, e),
                    scale_y: lerp(1.0, 0.96, e),
                    ..Default::default()
                };
                b.apply_subtree_anim(
                    preview_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            } else if is_hovered {
                let kf = KeyframeSample {
                    scale_x: 1.03,
                    scale_y: 1.03,
                    opacity: 1.0,
                    ..Default::default()
                };
                b.apply_subtree_anim(
                    preview_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            }
        }
        CarouselMode::DeleteCarousel | CarouselMode::RestoreCarousel => {
            // Compact top-left widget (`top: 86px, left: 24px, width: 260px`)
            // matching golden `overlay-screenshot-carousel-1280x720.png`
            let carousel_cp = b.checkpoint();
            let cw = card_w;
            let ch = preview_card_h;
            let rect = RectPx::new(card_x, top, cw, ch);
            notice_anchor_y = Some(rect.y + ch + 10.0);
            let is_restoring_carousel = state.carousel_mode == CarouselMode::RestoreCarousel
                && state
                    .screenshot_badge
                    .as_ref()
                    .is_some_and(|(_, del)| !*del);
            let is_action_animating = state.anim.screenshot_deleting
                || is_restoring_carousel
                || state.anim.screenshot_hiding;
            let carousel_hovered = !is_action_animating
                && matches!(
                    state.hovered_target,
                    Some(
                        HitTarget::CarouselPrev
                            | HitTarget::CarouselNext
                            | HitTarget::CarouselConfirm
                            | HitTarget::CarouselClose
                    )
                );
            let carousel_opacity = if carousel_hovered || is_action_animating {
                1.0
            } else {
                0.82
            };
            b.push_glass(
                "screenshot-carousel",
                ZIndex::SCREENSHOT_CAROUSEL,
                rect,
                12.0,
                Some(CssBackdropRule::CarouselMode),
                ChameleonSkin::None,
                theme,
                None,
            );
            if let Some(last) = b.glass_panels.last_mut() {
                last.glass.opacity *= carousel_opacity;
                // Match Electron `.screenshot-preview.carousel-mode` (main.css:1221):
                // `0 8px 28px rgba(0,0,0,0.5), 0 0 0 1px rgba(255,255,255,0.08)`.
                last.glass.shadow_blur = 28.0;
                last.glass.shadow_offset = [0.0, 8.0];
                last.glass.border_width = 0.0;
                last.glass.outer_ring_width = 1.0;
                last.glass.outer_ring_color = [1.0, 1.0, 1.0, 0.08];
                last.glass.shadow_color = [0.0, 0.0, 0.0, 0.5 * carousel_opacity];
                if state.anim.screenshot_deleting {
                    last.glass.outer_ring_width = 2.0;
                    last.glass.outer_ring_color = [1.0, 77.0 / 255.0, 77.0 / 255.0, 1.0];
                } else if is_restoring_carousel {
                    // `.carousel-mode.restoring` (main.css:1244): green ring + glow.
                    last.glass.outer_ring_width = 2.0;
                    last.glass.outer_ring_color = [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 1.0];
                    last.glass.shadow_blur = 36.0;
                    last.glass.shadow_offset = [0.0, 12.0];
                    last.glass.shadow_color = [
                        52.0 / 255.0,
                        211.0 / 255.0,
                        153.0 / 255.0,
                        0.40 * carousel_opacity,
                    ];
                }
            }
            b.image_slots.push(UiImageSlot {
                id: "screenshot-carousel-img".to_string(),
                z_index: ZIndex::SCREENSHOT_CAROUSEL,
                rect: RectPx::new(rect.x + 4.0, rect.y + 4.0, cw - 8.0, ch - 8.0),
                corner_radius: 8.0,
                opacity: carousel_opacity,
                key: format!("carousel:{}:{}", state.carousel_index, state.carousel_total),
                clip_rect: Some(rect),
                rotation_deg: 0.0,
                brightness: 1.0,
            });
            if state.anim.screenshot_deleting {
                // In Electron: .screenshot-preview.carousel-mode .screenshot-preview-badge.deleted (main.css:1280)
                let badge_r = RectPx::new(rect.x + 10.0, rect.y + 10.0, 68.0, 22.0);
                b.push_solid(
                    "carousel-badge-bg",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    badge_r,
                    rgba(220, 38, 38, 0.92),
                    [6.0; 4],
                    1.0,
                    rgba(255, 77, 77, 0.8),
                    Some(rect),
                );
                b.push_text_spaced(
                    "carousel-badge",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    badge_r,
                    "DELETED".to_string(),
                    FontRole::Ui,
                    11.0,
                    600,
                    0.5,
                    [1.0, 1.0, 1.0, 1.0],
                    TextAlign::Center,
                    Some(rect),
                );
            } else if is_restoring_carousel {
                // In Electron: .screenshot-preview.carousel-mode .screenshot-preview-badge.restored (main.css:1289)
                let badge_r = RectPx::new(rect.x + 10.0, rect.y + 10.0, 78.0, 22.0);
                b.push_solid(
                    "carousel-badge-bg",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    badge_r,
                    rgba(10, 36, 20, 0.94),
                    [6.0; 4],
                    1.0,
                    rgba(52, 211, 153, 0.8),
                    Some(rect),
                );
                b.push_text_spaced(
                    "carousel-badge",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    badge_r,
                    "RESTORED".to_string(),
                    FontRole::Ui,
                    11.0,
                    600,
                    0.5,
                    rgba8(0x34, 0xd3, 0x99, 255),
                    TextAlign::Center,
                    Some(rect),
                );
            } else {
                // Floating dark pill badge "N / M" at top-left of preview image
                let badge_r = RectPx::new(rect.x + 10.0, rect.y + 10.0, 44.0, 20.0);
                b.push_solid(
                    "carousel-badge-bg",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    badge_r,
                    rgba(10, 12, 18, 0.72 * carousel_opacity),
                    [10.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(rect),
                );
                b.push_text_spaced(
                    "carousel-badge",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    RectPx::new(badge_r.x + 2.0, badge_r.y + 1.0, badge_r.width - 4.0, 18.0),
                    format!(
                        "{} / {}",
                        state.carousel_index + 1,
                        state.carousel_total.max(1)
                    ),
                    FontRole::Ui,
                    10.0,
                    600,
                    0.5,
                    [1.0, 1.0, 1.0, carousel_opacity],
                    TextAlign::Center,
                    Some(rect),
                );
            }
            if !is_action_animating {
                let prev_r = RectPx::new(rect.x + 10.0, rect.y + ch * 0.5 - 11.0, 22.0, 22.0);
                let next_r = RectPx::new(rect.x + cw - 32.0, rect.y + ch * 0.5 - 11.0, 22.0, 22.0);
                let close_r = RectPx::new(rect.x + cw - 30.0, rect.y + 8.0, 22.0, 22.0);
                for (bg_id, r) in [
                    ("carousel-prev-bg", prev_r),
                    ("carousel-next-bg", next_r),
                    ("carousel-close-bg", close_r),
                ] {
                    b.push_solid(
                        bg_id,
                        ZIndex::SCREENSHOT_CAROUSEL + 1,
                        r,
                        rgba(10, 12, 18, 0.68 * carousel_opacity),
                        [11.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(rect),
                    );
                }
                let svg_tint_alpha = (255.0 * carousel_opacity).round() as u8;
                b.push_svg(
                    "carousel-prev",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    SvgId::CarouselPrevArrow,
                    SvgVariant::Default,
                    RectPx::new(prev_r.x + 3.0, prev_r.y + 3.0, 16.0, 16.0),
                    [255, 255, 255, svg_tint_alpha],
                    Some(rect),
                );
                b.push_svg(
                    "carousel-next",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    SvgId::CarouselNextArrow,
                    SvgVariant::Default,
                    RectPx::new(next_r.x + 3.0, next_r.y + 3.0, 16.0, 16.0),
                    [255, 255, 255, svg_tint_alpha],
                    Some(rect),
                );
                b.push_svg(
                    "carousel-close",
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    SvgId::ModalCloseSubtitle,
                    SvgVariant::Default,
                    RectPx::new(close_r.x + 5.0, close_r.y + 5.0, 12.0, 12.0),
                    [255, 255, 255, svg_tint_alpha],
                    Some(rect),
                );
                // Electron's carousel has no visible confirm pill (keyboard-driven:
                // Enter / D / Z), so no action button is mounted here.
                b.push_hit(
                    HitTarget::CarouselPrev,
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    prev_r,
                    CursorHint::Pointer,
                );
                b.push_hit(
                    HitTarget::CarouselNext,
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    next_r,
                    CursorHint::Pointer,
                );
                b.push_hit(
                    HitTarget::CarouselClose,
                    ZIndex::SCREENSHOT_CAROUSEL + 1,
                    close_r,
                    CursorHint::Pointer,
                );
            }
            if state.anim.screenshot_deleting {
                let kf = evaluate_keyframe(
                    KeyframeId::PreviewDeletePop,
                    state.anim.screenshot_t,
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    carousel_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    true,
                );
            } else if is_restoring_carousel && state.anim.screenshot_t < 0.999 {
                let kf = evaluate_keyframe(
                    KeyframeId::PreviewRestorePop,
                    state.anim.screenshot_t,
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    carousel_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            } else if state.anim.screenshot_hiding {
                let e = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.screenshot_exit_t);
                let kf = KeyframeSample {
                    opacity: 1.0 - e,
                    translate_y: lerp(0.0, -8.0, e),
                    scale_x: lerp(1.0, 0.96, e),
                    scale_y: lerp(1.0, 0.96, e),
                    ..Default::default()
                };
                b.apply_subtree_anim(
                    carousel_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            } else if carousel_hovered {
                let kf = KeyframeSample {
                    scale_x: 1.02,
                    scale_y: 1.02,
                    opacity: 1.0,
                    ..Default::default()
                };
                b.apply_subtree_anim(
                    carousel_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            }
        }
    }
    if let Some(notice) = &state.screenshot_notice {
        let notice_cp = b.checkpoint();
        let ny = notice_anchor_y.unwrap_or(top);
        let lower_notice = notice.to_ascii_lowercase();
        let notice_icon = if lower_notice.contains("restore") {
            Some(SvgId::NoticeUndo)
        } else if lower_notice.contains("delete") {
            Some(SvgId::NoticeCameraOff)
        } else {
            None
        };
        let (font_sz, pad_x, icon_sz, icon_gap, min_nw, max_nw, nh) = if state.mini_player {
            (
                11.0,
                10.0,
                12.0,
                6.0,
                110.0,
                (w - card_x * 2.0).clamp(110.0, 250.0),
                28.0,
            )
        } else {
            (12.0, 12.0, 14.0, 8.0, 120.0, 280.0, 32.0)
        };
        let icon_total = if notice_icon.is_some() {
            icon_sz + icon_gap
        } else {
            0.0
        };
        let txt_w = measure_text_width(notice, FontRole::Ui, font_sz, 500, 0.1, state.font_config);
        let nw = (pad_x + icon_total + txt_w + pad_x + 2.0).clamp(min_nw, max_nw);
        let nrect = RectPx::new(card_x, ny, nw, nh);
        let notice_glass = hud_frosted_glass(
            nrect,
            [nh * 0.5; 4],
            rgba(14, 17, 24, 0.72),
            rgba(255, 255, 255, 0.12),
            false,
        );
        b.push_custom_glass(
            "screenshot-notice",
            ZIndex::SCREENSHOT_NOTICE,
            notice_glass,
            Some(CssBackdropRule::ScreenshotNotice),
            None,
        );
        if let Some(svg_id) = notice_icon {
            b.push_svg(
                "screenshot-notice-icon",
                ZIndex::SCREENSHOT_NOTICE,
                svg_id,
                SvgVariant::Default,
                RectPx::new(
                    nrect.x + pad_x,
                    nrect.y + (nh - icon_sz) * 0.5,
                    icon_sz,
                    icon_sz,
                ),
                [255, 255, 255, 184],
                None,
            );
        }
        b.push_text_spaced(
            "screenshot-notice-text",
            ZIndex::SCREENSHOT_NOTICE,
            RectPx::new(
                nrect.x + pad_x + icon_total,
                nrect.y,
                (nrect.width - pad_x * 2.0 - icon_total).max(24.0),
                nrect.height,
            ),
            notice.clone(),
            FontRole::Ui,
            font_sz,
            500,
            0.1,
            [1.0, 1.0, 1.0, 0.96],
            TextAlign::Left,
            None,
        );
        if state.anim.screenshot_notice_t < 0.999 {
            let kf = evaluate_keyframe(
                KeyframeId::ScreenshotNoticeIn,
                state.anim.screenshot_notice_t,
                state.motion_profile,
            );
            b.apply_subtree_anim(
                notice_cp,
                nrect.x + nrect.width * 0.5,
                nrect.y + nrect.height * 0.5,
                kf,
                false,
            );
        } else if state.anim.screenshot_notice_hiding {
            let e = cubic_bezier(0.25, 0.1, 0.25, 1.0, state.anim.screenshot_notice_exit_t);
            let kf = KeyframeSample {
                opacity: 1.0 - e,
                translate_y: lerp(0.0, -6.0, e),
                scale_x: lerp(1.0, 0.96, e),
                scale_y: lerp(1.0, 0.96, e),
                ..Default::default()
            };
            b.apply_subtree_anim(
                notice_cp,
                nrect.x + nrect.width * 0.5,
                nrect.y + nrect.height * 0.5,
                kf,
                false,
            );
        }
    }

    // Unified Frosted Cinema Toast Stack (max 3, centered within `main_w` so toasts never
    // straddle the Playlist sidebar seam; while a modal is open, positioned in guaranteed clear
    // space — above the modal, beside the modal, or compactly in the titlebar strip left of the
    // window buttons on tight viewports — so neither modal headers nor footer controls are ever
    // obscured (`AUD-08`)).
    #[derive(Clone, Copy)]
    enum ToastModalPlacement {
        None,
        AboveModal { top_y: f32, max_bottom_y: f32 },
        LeftMargin { max_x: f32 },
        RightMargin { min_x: f32 },
        TitlebarStrip { max_right_x: f32 },
    }
    let toast_area_w = main_w.max(200.0);
    let titlebar_btns_w = bp.titlebar_btn_width() * 3.0;
    let modal_placement = if let Some(active_modal) = state.active_modal {
        let mr = compute_modal_panel_rect(state, active_modal, bp, w, h, playlist_w);
        let right_margin = w - (mr.x + mr.width);
        if mr.y >= TITLEBAR_HEIGHT + 44.0 {
            ToastModalPlacement::AboveModal {
                top_y: TITLEBAR_HEIGHT + 4.0,
                max_bottom_y: mr.y - 4.0,
            }
        } else if active_modal == ModalId::BgSettings && mr.x >= 200.0 {
            ToastModalPlacement::LeftMargin {
                max_x: (mr.x - 12.0).max(168.0),
            }
        } else if right_margin >= 200.0 {
            ToastModalPlacement::RightMargin {
                min_x: mr.x + mr.width + 12.0,
            }
        } else {
            ToastModalPlacement::TitlebarStrip {
                max_right_x: (w - titlebar_btns_w - 8.0).max(120.0),
            }
        }
    } else {
        ToastModalPlacement::None
    };
    let toast_cap_w = match modal_placement {
        ToastModalPlacement::None | ToastModalPlacement::AboveModal { .. } => {
            (toast_area_w - 24.0).max(160.0)
        }
        ToastModalPlacement::LeftMargin { max_x } => (max_x - 16.0).max(160.0),
        ToastModalPlacement::RightMargin { min_x } => (w - min_x - 12.0).max(160.0),
        ToastModalPlacement::TitlebarStrip { max_right_x } => {
            (max_right_x - 8.0).clamp(120.0, 320.0)
        }
    };
    let mut toast_stack_bottom_y = h - 80.0;
    let mut toast_stack_top_y = match modal_placement {
        ToastModalPlacement::AboveModal { top_y, .. } => top_y,
        ToastModalPlacement::LeftMargin { .. } | ToastModalPlacement::RightMargin { .. } => {
            TITLEBAR_HEIGHT + 8.0
        }
        ToastModalPlacement::TitlebarStrip { .. } => 3.0,
        ToastModalPlacement::None => TITLEBAR_HEIGHT + 4.0,
    };
    let mut titlebar_strip_right_x = match modal_placement {
        ToastModalPlacement::TitlebarStrip { max_right_x } => max_right_x,
        _ => (w - titlebar_btns_w - 8.0).max(120.0),
    };
    for (i, toast) in state.toasts.iter().take(MAX_VISIBLE_TOASTS).enumerate() {
        let toast_cp = b.checkpoint();
        let is_update_avail = toast.kind == ToastKind::UpdateAvailable;
        let is_update_ok = toast.kind == ToastKind::UpdateSuccess;
        let is_error = toast.kind == ToastKind::Error || !toast.actions.is_empty();
        let fg = rgba(255, 255, 255, 0.96);

        let ClassifiedInfoToast {
            message: display_msg,
            icon: info_icon,
            tone: info_tone,
        } = if !is_update_avail && !is_update_ok && !is_error {
            classify_info_toast(&toast.message)
        } else {
            ClassifiedInfoToast {
                message: toast.message.clone(),
                icon: None,
                tone: InfoToastTone::Neutral,
            }
        };
        let text_w = measure_text_width(
            &display_msg,
            FontRole::Ui,
            13.0,
            500,
            0.0,
            state.font_config,
        );
        let ver_str = toast.version_tag.as_deref().map(|v| {
            if v.starts_with('v') {
                v.to_string()
            } else {
                format!("v{v}")
            }
        });
        let ver_w = ver_str.as_deref().map_or(0.0, |v| {
            measure_text_width(v, FontRole::Mono, 10.5, 600, 0.0, state.font_config) + 14.0
        });
        let action_lbl = if toast.downloading {
            "Updating..."
        } else {
            "Update"
        };
        let action_w = if is_update_avail {
            let lbl_w =
                measure_text_width(action_lbl, FontRole::Ui, 11.5, 600, 0.0, state.font_config);
            if toast.downloading {
                (10.0 + 12.0 + 6.0 + lbl_w + 10.0).max(86.0)
            } else {
                (lbl_w + 20.0).max(58.0)
            }
        } else {
            0.0
        };
        let action_widths: Vec<f32> = if is_error {
            toast
                .actions
                .iter()
                .map(|act| {
                    (measure_text_width(
                        &act.label,
                        FontRole::Ui,
                        11.5,
                        600,
                        0.0,
                        state.font_config,
                    ) + 20.0)
                        .max(54.0)
                })
                .collect()
        } else {
            Vec::new()
        };
        let actions_group_w: f32 = if action_widths.is_empty() {
            0.0
        } else {
            action_widths.iter().sum::<f32>() + (action_widths.len().saturating_sub(1) as f32) * 6.0
        };
        let actions_slot_w = if actions_group_w > 0.0 {
            actions_group_w + 10.0
        } else {
            0.0
        };

        let wrap_line_h = (13.0_f32 * 1.35).round();
        let (tw, mut th, is_multiline, text_box_h, err_actions_stacked) = if is_update_avail {
            let ver_slot = if ver_w > 0.0 { ver_w + 8.0 } else { 0.0 };
            let max_upd_w = toast_cap_w.min(560.0);
            let width =
                (12.0 + 16.0 + 9.0 + text_w + ver_slot + 10.0 + action_w + 6.0 + 20.0 + 10.0)
                    .clamp(240.0_f32.min(max_upd_w), max_upd_w);
            (width, 38.0, false, 18.0, false)
        } else if is_update_ok {
            let max_ok_w = toast_cap_w.min(480.0);
            let width = (14.0 + 16.0 + 9.0 + text_w + 8.0 + 20.0 + 10.0)
                .clamp(180.0_f32.min(max_ok_w), max_ok_w);
            (width, 38.0, false, 18.0, false)
        } else if is_error {
            let max_err_w = toast_cap_w.min(560.0);
            let inline_chrome_w = 14.0 + 16.0 + 9.0 + actions_slot_w + 8.0 + 20.0 + 10.0;
            let raw_w = inline_chrome_w + text_w;
            if raw_w <= max_err_w {
                let width = raw_w.clamp(160.0_f32.min(max_err_w), max_err_w);
                (width, 38.0, false, 18.0, false)
            } else if toast.actions.is_empty() || (max_err_w - inline_chrome_w) >= 140.0 {
                // Multi-line error wrap alongside icon and (if present) right-aligned action buttons.
                let avail_w = (max_err_w - inline_chrome_w).max(80.0);
                let (mw, mh, lines) = measure_wrapped_text(
                    &display_msg,
                    FontRole::Ui,
                    13.0,
                    wrap_line_h,
                    avail_w,
                    500,
                    state.font_config,
                );
                let multi = lines > 1;
                let width = if multi {
                    (inline_chrome_w + mw + 4.0).clamp(160.0_f32.min(max_err_w), max_err_w)
                } else {
                    max_err_w
                };
                let height = (mh + 16.0).max(38.0);
                (width, height, multi, mh, false)
            } else {
                // Narrow viewport with action buttons: stack actions cleanly on a 2nd row below wrapped message.
                let top_chrome_w = 14.0 + 16.0 + 9.0 + 8.0 + 20.0 + 10.0;
                let avail_w = (max_err_w - top_chrome_w).max(80.0);
                let (mw, mh, _) = measure_wrapped_text(
                    &display_msg,
                    FontRole::Ui,
                    13.0,
                    wrap_line_h,
                    avail_w,
                    500,
                    state.font_config,
                );
                let top_h = mh.max(20.0);
                let width = (top_chrome_w + mw + 4.0)
                    .max(39.0 + actions_group_w + 14.0)
                    .clamp(160.0_f32.min(max_err_w), max_err_w);
                let height = 10.0 + top_h + 8.0 + 24.0 + 10.0;
                (width, height, true, top_h, true)
            }
        } else {
            // Unified Info toast: widened max 440px, monochrome SVG icon + dynamic auto-height wrap
            let max_info_w = toast_cap_w.min(440.0);
            let icon_slot = info_icon.map_or(0.0, |ico| ico.width + 9.0);
            let chrome_w = 14.0 + icon_slot + 14.0;
            let raw_w = chrome_w + text_w + 2.0;
            if raw_w <= max_info_w {
                let width = raw_w.clamp(76.0, max_info_w);
                (width, 36.0, false, 18.0, false)
            } else {
                let avail_w = (max_info_w - chrome_w).max(80.0);
                let (mw, mh, lines) = measure_wrapped_text(
                    &display_msg,
                    FontRole::Ui,
                    13.0,
                    wrap_line_h,
                    avail_w,
                    500,
                    state.font_config,
                );
                let multi = lines > 1;
                let width = (chrome_w + mw + 4.0).clamp(160.0_f32.min(max_info_w), max_info_w);
                let height = if multi { (mh + 16.0).max(46.0) } else { 36.0 };
                (width, height, multi, mh, false)
            }
        };

        let rect = match modal_placement {
            ToastModalPlacement::None => {
                let toast_x = ((toast_area_w - tw) * 0.5).clamp(8.0, (toast_area_w - tw).max(8.0));
                let r = RectPx::new(toast_x, toast_stack_bottom_y - th, tw, th);
                toast_stack_bottom_y = r.y - 8.0;
                r
            }
            ToastModalPlacement::AboveModal { max_bottom_y, .. } => {
                if toast_stack_top_y + th <= max_bottom_y {
                    let toast_x =
                        ((toast_area_w - tw) * 0.5).clamp(8.0, (toast_area_w - tw).max(8.0));
                    let r = RectPx::new(toast_x, toast_stack_top_y, tw, th);
                    toast_stack_top_y = r.y + r.height + 6.0;
                    r
                } else {
                    th = th.min(TITLEBAR_HEIGHT - 6.0);
                    let r_x = (titlebar_strip_right_x - tw).max(8.0);
                    titlebar_strip_right_x = r_x - 6.0;
                    RectPx::new(r_x, 3.0, tw.min((w - titlebar_btns_w - 16.0).max(80.0)), th)
                }
            }
            ToastModalPlacement::LeftMargin { max_x } => {
                let avail_w = (max_x - 8.0).max(80.0);
                let eff_w = tw.min(avail_w);
                let toast_x = ((max_x - eff_w) * 0.5).clamp(8.0, (max_x - eff_w).max(8.0));
                let r = RectPx::new(toast_x, toast_stack_top_y, eff_w, th);
                toast_stack_top_y = r.y + r.height + 8.0;
                r
            }
            ToastModalPlacement::RightMargin { min_x } => {
                let avail_w = (w - 12.0 - min_x).max(80.0);
                let eff_w = tw.min(avail_w);
                let toast_x = (w - 12.0 - eff_w).max(min_x);
                let r = RectPx::new(toast_x, toast_stack_top_y, eff_w, th);
                toast_stack_top_y = r.y + r.height + 8.0;
                r
            }
            ToastModalPlacement::TitlebarStrip { max_right_x } => {
                th = th.min(TITLEBAR_HEIGHT - 6.0);
                let eff_w = tw.min((max_right_x - 8.0).max(80.0));
                let r_x = (titlebar_strip_right_x - eff_w).max(8.0);
                titlebar_strip_right_x = r_x - 6.0;
                RectPx::new(r_x, 3.0, eff_w, th)
            }
        };

        let (glass_fill, glass_border) = if is_error {
            (rgba(34, 13, 18, 0.84), rgba(244, 63, 94, 0.42))
        } else if is_update_ok || info_tone == InfoToastTone::Success {
            (rgba(11, 30, 22, 0.82), rgba(52, 211, 153, 0.38))
        } else if info_tone == InfoToastTone::Warning {
            (rgba(34, 24, 10, 0.82), rgba(245, 158, 11, 0.38))
        } else {
            (rgba(14, 17, 24, 0.76), rgba(255, 255, 255, 0.12))
        };
        let corner_r = if is_multiline { 12.0 } else { th * 0.5 };
        let toast_glass = hud_frosted_glass(rect, [corner_r; 4], glass_fill, glass_border, false);
        b.push_custom_glass(
            format!("toast-{}", toast.id),
            ZIndex::TOAST_CONTAINER,
            toast_glass,
            Some(CssBackdropRule::ToastUpdatePill),
            None,
        );

        if is_update_avail {
            // Card 08: Clean accent download icon (NO hardcoded clashing sky-blue pulse dot)
            let ico_x = rect.x + 12.0;
            b.push_svg(
                format!("toast-icon-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                SvgId::ToastUpdateBadge,
                SvgVariant::Default,
                RectPx::new(ico_x, rect.y + (th - 16.0) * 0.5, 16.0, 16.0),
                rgba_f32_to_u8(theme.accent),
                Some(rect),
            );
            let close_r = RectPx::new(
                rect.x + rect.width - 30.0,
                rect.y + (th - 20.0) * 0.5,
                20.0,
                20.0,
            );
            let act_r = RectPx::new(
                close_r.x - 6.0 - action_w,
                rect.y + (th - 24.0) * 0.5,
                action_w,
                24.0,
            );
            let msg_x = ico_x + 16.0 + 9.0;
            let avail_before_act = (act_r.x - 8.0 - msg_x).max(0.0);
            let show_ver = ver_str.is_some() && avail_before_act >= ver_w + 8.0 + 48.0;
            let ver_slot = if show_ver { ver_w + 8.0 } else { 0.0 };
            let msg_max_w = (avail_before_act - ver_slot).max(0.0);
            let msg_w = text_w.min(msg_max_w);
            b.push_text(
                format!("toast-msg-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                RectPx::new(
                    msg_x,
                    rect.y + (th - 18.0) * 0.5,
                    (msg_w + 2.0).min(msg_max_w),
                    18.0,
                ),
                display_msg,
                FontRole::Ui,
                13.0,
                500,
                fg,
                TextAlign::Left,
                Some(rect),
            );
            if show_ver {
                if let Some(ver) = &ver_str {
                    let ver_r = RectPx::new(
                        msg_x + msg_w + 8.0,
                        rect.y + (th - 20.0) * 0.5,
                        ver_w
                            .max(32.0)
                            .min((act_r.x - 8.0 - (msg_x + msg_w + 8.0)).max(0.0)),
                        20.0,
                    );
                    b.push_solid(
                        format!("toast-ver-bg-{}", toast.id),
                        ZIndex::TOAST_CONTAINER,
                        ver_r,
                        rgba(255, 255, 255, 0.09),
                        [6.0; 4],
                        1.0,
                        rgba(255, 255, 255, 0.12),
                        Some(rect),
                    );
                    b.push_text(
                        format!("toast-ver-txt-{}", toast.id),
                        ZIndex::TOAST_CONTAINER,
                        RectPx::new(
                            ver_r.x + 2.0,
                            ver_r.y + 2.0,
                            (ver_r.width - 4.0).max(0.0),
                            16.0,
                        ),
                        ver.clone(),
                        FontRole::Mono,
                        10.5,
                        600,
                        rgba(255, 255, 255, 0.84),
                        TextAlign::Center,
                        Some(rect),
                    );
                }
            }
            let act_hov = !toast.downloading && b.is_hovered(HitTarget::ToastUpdateNow);
            b.push_solid(
                format!("toast-update-btn-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                act_r,
                if toast.downloading {
                    with_alpha(theme.accent, 0.50)
                } else if act_hov {
                    theme.accent_hover
                } else {
                    theme.accent
                },
                [12.0; 4],
                0.0,
                [0.0; 4],
                Some(rect),
            );
            if toast.downloading {
                // Smooth rotating vector arc spinner
                b.push_svg_rotated(
                    format!("toast-spinner-{}", toast.id),
                    ZIndex::TOAST_CONTAINER + 1,
                    SvgId::ToastSpinnerArc,
                    SvgVariant::Default,
                    RectPx::new(act_r.x + 9.0, act_r.y + 6.0, 12.0, 12.0),
                    [255; 4],
                    state.anim.spinner_phase * 360.0,
                    Some(rect),
                );
                b.push_text(
                    format!("toast-update-lbl-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(act_r.x + 26.0, act_r.y + 3.0, act_r.width - 32.0, 18.0),
                    action_lbl,
                    FontRole::Ui,
                    11.5,
                    600,
                    [1.0; 4],
                    TextAlign::Left,
                    Some(rect),
                );
            } else {
                b.push_text(
                    format!("toast-update-lbl-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(act_r.x, act_r.y + 3.0, act_r.width, 18.0),
                    action_lbl,
                    FontRole::Ui,
                    11.5,
                    600,
                    [1.0; 4],
                    TextAlign::Center,
                    Some(rect),
                );
                b.push_hit(
                    HitTarget::ToastUpdateNow,
                    ZIndex::TOAST_CONTAINER + 1,
                    act_r,
                    CursorHint::Pointer,
                );
            }
            let close_hov = b.is_hovered(HitTarget::ToastDismiss(toast.id));
            if close_hov {
                b.push_solid(
                    format!("toast-close-hov-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    close_r,
                    rgba(255, 255, 255, 0.12),
                    [10.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(rect),
                );
            }
            b.push_svg(
                format!("toast-close-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                SvgId::ToastUpdateClose,
                SvgVariant::Default,
                RectPx::new(close_r.x + 4.5, close_r.y + 4.5, 11.0, 11.0),
                if close_hov {
                    [255; 4]
                } else {
                    [255, 255, 255, 150]
                },
                Some(rect),
            );
            b.push_hit(
                HitTarget::ToastDismiss(toast.id),
                ZIndex::TOAST_CONTAINER + 1,
                close_r,
                CursorHint::Pointer,
            );
        } else if is_update_ok {
            b.push_svg(
                format!("toast-ok-ico-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                SvgId::ToastSuccessCheck,
                SvgVariant::Default,
                RectPx::new(rect.x + 14.0, rect.y + (th - 16.0) * 0.5, 16.0, 16.0),
                [0x34, 0xd3, 0x99, 255],
                Some(rect),
            );
            let close_r = RectPx::new(
                rect.x + rect.width - 30.0,
                rect.y + (th - 20.0) * 0.5,
                20.0,
                20.0,
            );
            b.push_text(
                format!("toast-msg-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                RectPx::new(
                    rect.x + 39.0,
                    rect.y + (th - 18.0) * 0.5,
                    (close_r.x - (rect.x + 39.0) - 8.0).max(0.0),
                    18.0,
                ),
                display_msg,
                FontRole::Ui,
                13.0,
                500,
                fg,
                TextAlign::Left,
                Some(rect),
            );
            let close_hov = b.is_hovered(HitTarget::ToastDismiss(toast.id));
            if close_hov {
                b.push_solid(
                    format!("toast-close-hov-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    close_r,
                    rgba(255, 255, 255, 0.12),
                    [10.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(rect),
                );
            }
            b.push_svg(
                format!("toast-close-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                SvgId::ToastUpdateClose,
                SvgVariant::Default,
                RectPx::new(close_r.x + 4.5, close_r.y + 4.5, 11.0, 11.0),
                if close_hov {
                    [255; 4]
                } else {
                    [255, 255, 255, 150]
                },
                Some(rect),
            );
            b.push_hit(
                HitTarget::ToastDismiss(toast.id),
                ZIndex::TOAST_CONTAINER + 1,
                close_r,
                CursorHint::Pointer,
            );
        } else if is_error {
            // Card 07: Crimson alert icon + FIXED left-to-right button order (primary first, ghost second)
            let err_svg = if toast.actions.is_empty() {
                SvgId::ToastErrorAlert
            } else {
                SvgId::ToastWarningAlert
            };
            let err_ico_y = if err_actions_stacked {
                rect.y + 11.0
            } else {
                rect.y + (th - 16.0) * 0.5
            };
            b.push_svg(
                format!("toast-err-ico-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                err_svg,
                SvgVariant::Default,
                RectPx::new(rect.x + 14.0, err_ico_y, 16.0, 16.0),
                [0xfb, 0x71, 0x85, 255],
                Some(rect),
            );
            let close_y = if err_actions_stacked {
                rect.y + 9.0
            } else {
                rect.y + (th - 20.0) * 0.5
            };
            let close_r = RectPx::new(rect.x + rect.width - 30.0, close_y, 20.0, 20.0);
            let close_hov = b.is_hovered(HitTarget::ToastDismiss(toast.id));
            if close_hov {
                b.push_solid(
                    format!("toast-close-hov-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    close_r,
                    rgba(255, 255, 255, 0.12),
                    [10.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(rect),
                );
            }
            b.push_svg(
                format!("toast-close-{}", toast.id),
                ZIndex::TOAST_CONTAINER,
                SvgId::ToastErrorClose,
                SvgVariant::Default,
                RectPx::new(close_r.x + 4.5, close_r.y + 4.5, 11.0, 11.0),
                if close_hov {
                    [255; 4]
                } else {
                    [255, 255, 255, 150]
                },
                Some(rect),
            );
            b.push_hit(
                HitTarget::ToastDismiss(toast.id),
                ZIndex::TOAST_CONTAINER + 1,
                close_r,
                CursorHint::Pointer,
            );
            // Lay out actions strictly LEFT-TO-RIGHT so idx=0 (Retry) is on the left and idx=1 (Update yt-dlp) is on the right.
            let (actions_start_x, actions_y) = if err_actions_stacked {
                let start_x = (rect.x + 39.0)
                    .min((rect.x + rect.width - 12.0 - actions_group_w).max(rect.x + 12.0));
                (start_x, rect.y + 10.0 + text_box_h + 8.0)
            } else {
                (
                    close_r.x - 8.0 - actions_group_w,
                    rect.y + (th - 24.0) * 0.5,
                )
            };
            let mut cur_x = actions_start_x;
            for (idx, (act, aw)) in toast.actions.iter().zip(action_widths.iter()).enumerate() {
                let aw = *aw;
                let act_r = RectPx::new(cur_x, actions_y, aw, 24.0);
                cur_x += aw + 6.0;
                let is_hov = b.is_hovered(HitTarget::ToastAction(toast.id, idx));
                let (btn_bg, btn_bw, btn_border, btn_fg) = if idx == 0 {
                    (
                        if is_hov {
                            theme.accent_hover
                        } else {
                            theme.accent
                        },
                        0.0,
                        [0.0; 4],
                        [1.0; 4],
                    )
                } else {
                    (
                        if is_hov {
                            rgba(255, 255, 255, 0.16)
                        } else {
                            rgba(255, 255, 255, 0.08)
                        },
                        1.0,
                        rgba(255, 255, 255, 0.18),
                        rgba(255, 255, 255, 0.92),
                    )
                };
                b.push_solid(
                    format!("toast-action-bg-{}-{idx}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    act_r,
                    btn_bg,
                    [12.0; 4],
                    btn_bw,
                    btn_border,
                    Some(rect),
                );
                b.push_text(
                    format!("toast-action-label-{}-{idx}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(act_r.x, act_r.y + 3.0, act_r.width, 18.0),
                    act.label.clone(),
                    FontRole::Ui,
                    11.5,
                    600,
                    btn_fg,
                    TextAlign::Center,
                    Some(rect),
                );
                b.push_hit(
                    HitTarget::ToastAction(toast.id, idx),
                    ZIndex::TOAST_CONTAINER + 1,
                    act_r,
                    CursorHint::Pointer,
                );
            }
            let msg_x = rect.x + 39.0;
            let msg_right_limit = if toast.actions.is_empty() || err_actions_stacked {
                close_r.x - 8.0
            } else {
                actions_start_x - 10.0
            };
            let msg_max_w = (msg_right_limit - msg_x).max(0.0);
            if is_multiline {
                let msg_y = if err_actions_stacked {
                    rect.y + 10.0
                } else {
                    rect.y + (th - text_box_h) * 0.5
                };
                b.push_text_wrapped(
                    format!("toast-msg-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(msg_x, msg_y, msg_max_w, text_box_h),
                    display_msg,
                    FontRole::Ui,
                    13.0,
                    500,
                    fg,
                    TextAlign::Left,
                    Some(rect),
                );
            } else {
                b.push_text(
                    format!("toast-msg-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(
                        msg_x,
                        rect.y + (th - 18.0) * 0.5,
                        text_w.min(msg_max_w),
                        18.0,
                    ),
                    display_msg,
                    FontRole::Ui,
                    13.0,
                    500,
                    fg,
                    TextAlign::Left,
                    Some(rect),
                );
            }
        } else {
            // Card 06: Unified Frosted Info Toast with crisp monochrome SVG icon & auto-height wrap
            let mut msg_x = rect.x + 14.0;
            if let Some(ico) = info_icon {
                b.push_svg(
                    format!("toast-info-ico-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    ico.svg,
                    SvgVariant::Default,
                    RectPx::new(
                        msg_x,
                        rect.y + (th - ico.height) * 0.5,
                        ico.width,
                        ico.height,
                    ),
                    ico.tint,
                    Some(rect),
                );
                msg_x += ico.width + 9.0;
            }
            let avail_w = (rect.x + rect.width - 14.0 - msg_x).max(24.0);
            let align = if info_icon.is_some() || is_multiline {
                TextAlign::Left
            } else {
                TextAlign::Center
            };
            if is_multiline {
                b.push_text_wrapped(
                    format!("toast-msg-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(msg_x, rect.y + (th - text_box_h) * 0.5, avail_w, text_box_h),
                    display_msg,
                    FontRole::Ui,
                    13.0,
                    500,
                    fg,
                    align,
                    Some(rect),
                );
            } else {
                b.push_text(
                    format!("toast-msg-{}", toast.id),
                    ZIndex::TOAST_CONTAINER,
                    RectPx::new(msg_x, rect.y + (th - 18.0) * 0.5, avail_w, 18.0),
                    display_msg,
                    FontRole::Ui,
                    13.0,
                    500,
                    fg,
                    align,
                    Some(rect),
                );
            }
            b.push_hit(
                HitTarget::ToastDismiss(toast.id),
                ZIndex::TOAST_CONTAINER,
                rect,
                CursorHint::Pointer,
            );
        }
        if toast.closing {
            let exit_p = MotionProfile::ease_standard(toast.exit_t);
            let kf = KeyframeSample {
                opacity: (1.0 - exit_p).clamp(0.0, 1.0),
                scale_x: 1.0 - 0.05 * exit_p,
                scale_y: 1.0 - 0.05 * exit_p,
                ..Default::default()
            };
            b.apply_subtree_anim(
                toast_cp,
                rect.x + rect.width * 0.5,
                rect.y + rect.height * 0.5,
                kf,
                false,
            );
            b.hit_regions.truncate(toast_cp.hit);
        } else {
            let visible_len = state.toasts.len().min(MAX_VISIBLE_TOASTS);
            let enter_t = if toast.enter_t < 0.999 {
                toast.enter_t
            } else if i + 1 == visible_len && state.anim.toast_t < 0.999 {
                state.anim.toast_t
            } else {
                1.0
            };
            if enter_t < 0.999 {
                let kf = evaluate_keyframe(
                    KeyframeId::ToastIn,
                    MotionProfile::ease_emphasized(enter_t),
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    toast_cp,
                    rect.x + rect.width * 0.5,
                    rect.y + rect.height * 0.5,
                    kf,
                    false,
                );
            }
        }
    }

    // Drag-and-drop Overlay (`z: 10060`, `player.js:300-316`, `main.css`)
    if state.drop_overlay_active {
        let rect = RectPx::new(0.0, 0.0, w, h);
        b.push_glass(
            "drop-overlay",
            ZIndex::DROP_OVERLAY,
            rect,
            0.0,
            Some(CssBackdropRule::DropOverlay),
            ChameleonSkin::None,
            theme,
            None,
        );
        let card_r = RectPx::new((w - 280.0) * 0.5, (h - 132.0) * 0.5, 280.0, 132.0);
        b.push_solid(
            "drop-overlay-content",
            ZIndex::DROP_OVERLAY,
            card_r,
            rgba(18, 22, 32, 0.86),
            [16.0; 4],
            2.0,
            with_alpha(theme.accent, 0.55),
            None,
        );
        b.push_svg(
            "drop-overlay-icon",
            ZIndex::DROP_OVERLAY,
            SvgId::WelcomeOpenFile,
            SvgVariant::Default,
            RectPx::new(
                card_r.x + (card_r.width - 40.0) * 0.5,
                card_r.y + 24.0,
                40.0,
                40.0,
            ),
            rgba_f32_to_u8(theme.accent),
            Some(card_r),
        );
        b.push_text(
            "drop-overlay-text",
            ZIndex::DROP_OVERLAY,
            RectPx::new(card_r.x + 16.0, card_r.y + 80.0, card_r.width - 32.0, 26.0),
            "Drop media file to play",
            FontRole::Display,
            16.0,
            600,
            [1.0; 4],
            TextAlign::Center,
            Some(card_r),
        );
    }
}
