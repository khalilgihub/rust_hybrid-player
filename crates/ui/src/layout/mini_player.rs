use super::*;

/// Picture-in-Picture (Mini Player) compact floating overlay inspired by Chrome PiP:
/// - Draggable top bar with title + Minimize, Back-to-Full-Player, Close buttons
/// - Centered Rewind (seek step), circular Play/Pause, Forward (seek step) controls
/// - Bottom slim seek bar with vertical pill thumb, timestamp, Mute, and Subtitles buttons
pub(super) fn build_mini_player_overlay(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
) {
    // 1. Draggable top strip with subtle dark gradient scrim for icon/title legibility over bright scenes
    b.push_gradient(
        "pip-top-scrim",
        ZIndex::TITLEBAR,
        RectPx::new(0.0, 0.0, w, 46.0_f32.min(h)),
        rgba(0, 0, 0, 0.48),
        rgba(0, 0, 0, 0.0),
        180.0,
        [0.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    let win_btn_w = 28.0_f32;
    let win_btn_h = 26.0_f32;
    let win_btn_gap = 4.0_f32;
    let win_btns_total_w = win_btn_w * 3.0 + win_btn_gap * 2.0 + 8.0;
    let drag_w = (w - win_btns_total_w).max(40.0);
    b.push_hit(
        HitTarget::TitlebarDrag,
        ZIndex::TITLEBAR,
        RectPx::new(0.0, 0.0, drag_w, 34.0),
        CursorHint::Default,
    );

    b.push_svg(
        "pip-brand-mark",
        ZIndex::TITLEBAR,
        SvgId::BrandMarkTitlebar,
        SvgVariant::Default,
        RectPx::new(12.0, 9.0, 16.0, 16.0),
        [255, 255, 255, 235],
        None,
    );

    let raw_title = state
        .window_title
        .strip_suffix(" — Hybrid Player")
        .unwrap_or(state.window_title.as_str())
        .trim();
    let display_title = if raw_title.is_empty() {
        "Hybrid Player"
    } else {
        raw_title
    };
    let title_max_w = (drag_w - 40.0).max(24.0);
    b.push_text(
        "pip-title",
        ZIndex::TITLEBAR,
        RectPx::new(34.0, 7.0, title_max_w, 20.0),
        display_title.to_string(),
        FontRole::Ui,
        12.0,
        500,
        [1.0, 1.0, 1.0, 0.94],
        TextAlign::Left,
        Some(RectPx::new(34.0, 4.0, title_max_w, 26.0)),
    );

    let top_buttons = [
        (
            "pip-btn-minimize",
            SvgId::TitlebarMinimize,
            HitTarget::TitlebarMinimize,
            11.0_f32,
            false,
        ),
        (
            "pip-btn-exit",
            SvgId::CtrlMiniPlayerExit,
            HitTarget::MiniPlayerToggle,
            14.0_f32,
            false,
        ),
        (
            "pip-btn-close",
            SvgId::TitlebarClose,
            HitTarget::TitlebarClose,
            11.0_f32,
            true,
        ),
    ];
    let mut bx = w - 8.0 - (win_btn_w * 3.0 + win_btn_gap * 2.0);
    for (id, svg, target, icon_sz, is_close) in top_buttons {
        let rect = RectPx::new(bx, 4.0, win_btn_w, win_btn_h);
        let hovered = b.is_hovered(target.clone());
        if hovered {
            let bg = if is_close {
                rgba(232, 17, 35, 0.90)
            } else {
                rgba(255, 255, 255, 0.16)
            };
            b.push_solid(
                format!("{id}-bg"),
                ZIndex::TITLEBAR,
                rect,
                bg,
                [6.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        b.push_svg(
            id,
            ZIndex::TITLEBAR,
            svg,
            SvgVariant::Default,
            RectPx::new(
                rect.x + (rect.width - icon_sz) * 0.5,
                rect.y + (rect.height - icon_sz) * 0.5,
                icon_sz,
                icon_sz,
            ),
            [255, 255, 255, if hovered { 255 } else { 230 }],
            None,
        );
        b.push_hit(target, ZIndex::TITLEBAR, rect, CursorHint::Pointer);
        bx += win_btn_w + win_btn_gap;
    }

    // 2. Center playback cluster: Rewind (seek step), circular Play/Pause, Forward (seek step)
    let cx = w * 0.5;
    let cy = (h * 0.5).clamp(56.0, (h - 76.0).max(56.0));

    let play_sz = 52.0_f32;
    let play_rect = RectPx::new(cx - play_sz * 0.5, cy - play_sz * 0.5, play_sz, play_sz);
    let play_hovered = b.is_hovered(HitTarget::PlayPause);
    let play_bg = if play_hovered {
        [
            (theme.accent[0] * 1.12).min(1.0),
            (theme.accent[1] * 1.12).min(1.0),
            (theme.accent[2] * 1.12).min(1.0),
            0.96,
        ]
    } else {
        [theme.accent[0], theme.accent[1], theme.accent[2], 0.88]
    };
    b.push_solid(
        "pip-play-circle",
        ZIndex::CONTROLS_BAR,
        play_rect,
        play_bg,
        [play_sz * 0.5; 4],
        1.0,
        rgba(255, 255, 255, 0.18),
        None,
    );
    let play_icon_sz = 22.0_f32;
    let play_icon_x = play_rect.x + (play_sz - play_icon_sz) * 0.5;
    b.push_svg(
        "pip-play-icon",
        ZIndex::CONTROLS_BAR,
        if state.playing {
            SvgId::CtrlPause
        } else {
            SvgId::CtrlPlay
        },
        SvgVariant::Default,
        RectPx::new(
            play_icon_x,
            play_rect.y + (play_sz - play_icon_sz) * 0.5,
            play_icon_sz,
            play_icon_sz,
        ),
        [255, 255, 255, 255],
        None,
    );
    b.push_hit(
        HitTarget::PlayPause,
        ZIndex::CONTROLS_BAR,
        play_rect,
        CursorHint::Pointer,
    );

    let skip_sz = 36.0_f32;
    let skip_offset = 56.0_f32.min((w * 0.28).max(46.0));
    for (id, svg, target, sx) in [
        (
            "pip-rewind-10",
            SvgId::MiniPlayerRewind10,
            HitTarget::MiniPlayerRewind10,
            cx - skip_offset - skip_sz * 0.5,
        ),
        (
            "pip-forward-10",
            SvgId::MiniPlayerForward10,
            HitTarget::MiniPlayerForward10,
            cx + skip_offset - skip_sz * 0.5,
        ),
    ] {
        let srect = RectPx::new(sx, cy - skip_sz * 0.5, skip_sz, skip_sz);
        let hovered = b.is_hovered(target.clone());
        if hovered {
            b.push_solid(
                format!("{id}-bg"),
                ZIndex::CONTROLS_BAR,
                srect,
                rgba(255, 255, 255, 0.16),
                [skip_sz * 0.5; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        let isz = 24.0_f32;
        let icon_color = [255, 255, 255, if hovered { 255 } else { 235 }];
        b.push_svg(
            id,
            ZIndex::CONTROLS_BAR,
            svg,
            SvgVariant::Default,
            RectPx::new(
                srect.x + (skip_sz - isz) * 0.5,
                srect.y + (skip_sz - isz) * 0.5,
                isz,
                isz,
            ),
            icon_color,
            None,
        );
        let step_text = state.seek_step_secs.to_string();
        let step_font_sz = if step_text.len() >= 2 { 8.0 } else { 9.0 };
        b.push_text(
            format!("{id}-label"),
            ZIndex::CONTROLS_BAR,
            RectPx::new(
                srect.x,
                srect.y + (skip_sz - 12.0) * 0.5 + 0.5,
                skip_sz,
                12.0,
            ),
            step_text,
            FontRole::Ui,
            step_font_sz,
            700,
            if hovered {
                rgba(255, 255, 255, 1.0)
            } else {
                rgba(255, 255, 255, 0.92)
            },
            TextAlign::Center,
            None,
        );
        b.push_hit(target, ZIndex::CONTROLS_BAR, srect, CursorHint::Pointer);
    }

    // 3. Bottom slim progress bar + time / mute / subtitles row with subtle dark gradient scrim
    let bot_scrim_h = 68.0_f32.min(h);
    b.push_gradient(
        "pip-bottom-scrim",
        ZIndex::CONTROLS_BAR,
        RectPx::new(0.0, (h - bot_scrim_h).max(0.0), w, bot_scrim_h),
        rgba(0, 0, 0, 0.0),
        rgba(0, 0, 0, 0.56),
        180.0,
        [0.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    let pad_x = 14.0_f32;
    let bar_w = (w - pad_x * 2.0).max(40.0);
    let track_h = 3.0_f32;
    let track_y = h - 38.0;
    let track_rect = RectPx::new(pad_x, track_y, bar_w, track_h);
    let hit_rect = RectPx::new(pad_x, track_y - 7.0, bar_w, 17.0);
    let prog_hovered = b.is_hovered(HitTarget::ProgressSeek) || state.is_dragging_progress;

    let ratio = if state.is_live_stream {
        1.0_f32
    } else if state.duration_secs > 0.0 {
        (state.current_secs / state.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0_f32
    };
    let buf_ratio = if state.is_live_stream {
        1.0_f32
    } else if state.duration_secs > 0.0 {
        (state.buffered_secs / state.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0_f32
    };

    b.push_solid(
        "pip-progress-track",
        ZIndex::CONTROLS_BAR,
        track_rect,
        rgba(255, 255, 255, 0.25),
        [track_h * 0.5; 4],
        0.0,
        [0.0; 4],
        None,
    );
    if buf_ratio > 0.001 {
        b.push_solid(
            "pip-progress-buf",
            ZIndex::CONTROLS_BAR,
            RectPx::new(pad_x, track_y, bar_w * buf_ratio, track_h),
            rgba(255, 255, 255, 0.42),
            [track_h * 0.5; 4],
            0.0,
            [0.0; 4],
            None,
        );
    }
    if ratio > 0.001 {
        b.push_solid(
            "pip-progress-fill",
            ZIndex::CONTROLS_BAR,
            RectPx::new(pad_x, track_y, bar_w * ratio, track_h),
            if state.is_live_stream {
                rgba(239, 68, 68, 0.95)
            } else {
                theme.accent
            },
            [track_h * 0.5; 4],
            0.0,
            [0.0; 4],
            None,
        );
    }
    let thumb_w = if prog_hovered { 5.0_f32 } else { 4.0_f32 };
    let thumb_h = if prog_hovered { 16.0_f32 } else { 14.0_f32 };
    let thumb_x = (pad_x + bar_w * ratio - thumb_w * 0.5).clamp(pad_x, pad_x + bar_w - thumb_w);
    b.push_solid(
        "pip-progress-thumb",
        ZIndex::CONTROLS_BAR,
        RectPx::new(
            thumb_x,
            track_y + (track_h - thumb_h) * 0.5,
            thumb_w,
            thumb_h,
        ),
        rgba(255, 255, 255, 0.92),
        [thumb_w * 0.5; 4],
        0.0,
        [0.0; 4],
        None,
    );
    if !state.is_live_stream {
        b.push_hit(
            HitTarget::ProgressSeek,
            ZIndex::CONTROLS_BAR,
            hit_rect,
            CursorHint::Pointer,
        );
    }

    // Bottom row: time on left, Mute + Subtitles on right
    let row_y = h - 26.0;
    let time_text = if state.is_live_stream {
        "LIVE".to_string()
    } else if state.time_remaining_mode && state.duration_secs > 0.0 {
        format!(
            "{} / -{}",
            UiState::format_time(state.current_secs),
            UiState::format_time((state.duration_secs - state.current_secs).max(0.0))
        )
    } else {
        format!(
            "{} / {}",
            UiState::format_time(state.current_secs),
            UiState::format_time(state.duration_secs)
        )
    };
    b.push_text(
        "pip-time-text",
        ZIndex::CONTROLS_BAR,
        RectPx::new(pad_x, row_y + 2.0, (bar_w - 154.0).max(52.0), 18.0),
        time_text,
        FontRole::Ui,
        11.5,
        500,
        if state.is_live_stream {
            rgba(248, 113, 113, 1.0)
        } else {
            rgba(255, 255, 255, 0.92)
        },
        TextAlign::Left,
        None,
    );

    let vol_svg = if state.muted || state.volume_pct == 0 {
        SvgId::CtrlVolumeMute
    } else if state.volume_pct < 50 {
        SvgId::CtrlVolumeLow
    } else {
        SvgId::CtrlVolumeHigh
    };
    let sub_btn_rect = RectPx::new(w - pad_x - 26.0, row_y, 26.0, 22.0);
    let mute_btn_rect = RectPx::new(sub_btn_rect.x - 30.0, row_y, 26.0, 22.0);
    let restore_btn_rect = RectPx::new(mute_btn_rect.x - 30.0, row_y, 26.0, 22.0);
    let delete_btn_rect = RectPx::new(restore_btn_rect.x - 30.0, row_y, 26.0, 22.0);
    let shot_btn_rect = RectPx::new(delete_btn_rect.x - 30.0, row_y, 26.0, 22.0);
    for (id, svg, target, rect, active, isz) in [
        (
            "pip-btn-screenshot",
            SvgId::MiniPlayerScreenshot,
            HitTarget::MiniPlayerScreenshot,
            shot_btn_rect,
            false,
            15.0_f32,
        ),
        (
            "pip-btn-delete-screenshot",
            SvgId::PlaylistClear,
            HitTarget::MiniPlayerDeleteScreenshot,
            delete_btn_rect,
            false,
            15.0_f32,
        ),
        (
            "pip-btn-restore-screenshot",
            SvgId::ShortcutRowReset,
            HitTarget::MiniPlayerRestoreScreenshot,
            restore_btn_rect,
            false,
            14.0_f32,
        ),
        (
            "pip-btn-mute",
            vol_svg,
            HitTarget::MuteToggle,
            mute_btn_rect,
            state.muted,
            16.0_f32,
        ),
        (
            "pip-btn-subtitles",
            SvgId::CtrlSubtitles,
            HitTarget::SubtitlesButton,
            sub_btn_rect,
            state.subtitle_tracks.iter().any(|t| t.selected),
            16.0_f32,
        ),
    ] {
        let hovered = b.is_hovered(target.clone());
        if hovered {
            b.push_solid(
                format!("{id}-bg"),
                ZIndex::CONTROLS_BAR,
                rect,
                rgba(255, 255, 255, 0.14),
                [5.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        let tint = if active {
            [
                (theme.accent[0] * 255.0).round() as u8,
                (theme.accent[1] * 255.0).round() as u8,
                (theme.accent[2] * 255.0).round() as u8,
                255,
            ]
        } else {
            [255, 255, 255, if hovered { 255 } else { 230 }]
        };
        b.push_svg(
            id,
            ZIndex::CONTROLS_BAR,
            svg,
            SvgVariant::Default,
            RectPx::new(
                rect.x + (rect.width - isz) * 0.5,
                rect.y + (rect.height - isz) * 0.5,
                isz,
                isz,
            ),
            tint,
            None,
        );
        b.push_hit(target, ZIndex::CONTROLS_BAR, rect, CursorHint::Pointer);
    }
}
