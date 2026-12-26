use super::*;

fn format_youtube_quality_button_label(raw: &str) -> String {
    if raw.eq_ignore_ascii_case("audio") || raw.eq_ignore_ascii_case("audio only") {
        "Audio only".to_string()
    } else if raw.eq_ignore_ascii_case("auto") {
        "Auto".to_string()
    } else {
        let mapped = hybrid_core::network::map_quality_label(raw);
        if mapped != "Auto" {
            mapped.to_string()
        } else if let Ok(stripped) = raw.trim_end_matches(['p', 'P']).parse::<f64>() {
            hybrid_core::network::map_quality_label(&stripped.to_string()).to_string()
        } else {
            raw.to_string()
        }
    }
}

fn youtube_quality_button_font_and_pad(bp: BreakpointState) -> (f32, f32) {
    if bp.max_w_1150_playlist {
        (10.0, 4.0)
    } else if bp.max_w_760 {
        (10.5, 4.0)
    } else if bp.max_w_860 {
        (11.0, 5.0)
    } else {
        (13.0, 10.0)
    }
}

fn control_svg_dimensions(svg: SvgId, btn_size: f32, max_w_1000: bool) -> (f32, f32) {
    let (base_w, base_h) = if max_w_1000 {
        match svg {
            SvgId::CtrlPlay | SvgId::CtrlPause => (24.0, 24.0),
            SvgId::CtrlRepeat => (20.0, 10.0),
            _ => (18.0, 18.0),
        }
    } else {
        match svg {
            SvgId::CtrlPlay | SvgId::CtrlPause => (32.0, 32.0),
            SvgId::CtrlRepeat => (24.0, 12.0),
            SvgId::CtrlPlaylist | SvgId::CtrlShuffle | SvgId::CtrlAbLoop => (20.0, 20.0),
            _ => (22.0, 22.0),
        }
    };
    let max_fit = (btn_size - 2.0).max(12.0);
    if base_w > max_fit || base_h > max_fit {
        let s = (max_fit / base_w.max(base_h)).min(1.0);
        ((base_w * s).round(), (base_h * s).round())
    } else {
        (base_w, base_h)
    }
}


pub(super) fn build_controls_bar(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    main_w: f32,
    h: f32,
) {
    let pad_x = if bp.max_w_1000 { 8.0 } else { 14.0 };
    let pad_bottom = if bp.max_w_1000 { 8.0 } else { 12.0 };
    let bar_pad_x = if bp.max_w_1150_playlist {
        6.0
    } else if bp.max_w_760 {
        8.0
    } else {
        0.0
    };
    let bar_pad_y = if bp.max_w_1150_playlist || bp.max_w_760 {
        4.0
    } else {
        0.0
    };
    let content_x = pad_x + bar_pad_x;
    let bar_h = if bp.max_w_1150_playlist {
        28.0
    } else if bp.max_w_760 {
        32.0
    } else if bp.max_w_1000 {
        38.0
    } else {
        44.0
    };
    let bar_top_y = h - (bar_h + bar_pad_y * 2.0) - pad_bottom;
    let bar_y = bar_top_y + bar_pad_y;
    let prog_hover = is_hovered(state, &HitTarget::ProgressSeek)
        || matches!(state.hovered_target, Some(HitTarget::ChapterMarker(_)))
        || state.is_dragging_progress;
    let prog_h = if prog_hover { 6.0 } else { 4.0 };
    let dpr = state.dpr.max(1.0);
    let prog_y = ((bar_top_y - 10.0 - 4.0) * dpr).round() / dpr;
    // `.controls-wrapper` (`controls.css:16`): `padding: 0 14px 12px` (0 top padding)
    let wrapper_y = prog_y;
    let wrapper_h = (h - wrapper_y).max(52.0);

    // Multi-stop `theme.bg_controls` gradient backdrop (`controls.css:17`, `themes.css`)
    // Rendered via `UiQuadPass` (`push_gradient`) in strict Z-order without X-raying underlying panes.
    let mid_stop = 1.0 - theme.bg_controls.mid.map(|(_, s)| s).unwrap_or(0.5);
    let mid_y = (wrapper_y + wrapper_h * mid_stop).round();
    let mid_col = theme
        .bg_controls
        .mid
        .map(|(c, _)| c)
        .unwrap_or(theme.bg_controls.start);
    let top_rect = RectPx::new(0.0, wrapper_y, main_w, (mid_y - wrapper_y).max(1.0));
    let bot_rect = RectPx::new(0.0, mid_y, main_w, (h - mid_y).max(1.0));
    b.push_gradient(
        "controls-bar-backdrop-top",
        ZIndex::CONTROLS_BAR,
        top_rect,
        theme.bg_controls.end,
        mid_col,
        180.0,
        [0.0; 4],
        0.0,
        [0.0; 4],
        // No self-clip: the anti-aliased fragment clip would feather this rect's bottom edge and
        // the abutting bottom rect's top edge, leaving a 1px bright seam across the video.
        None,
    );
    b.push_gradient(
        "controls-bar-backdrop",
        ZIndex::CONTROLS_BAR,
        bot_rect,
        mid_col,
        theme.bg_controls.start,
        180.0,
        [0.0; 4],
        0.0,
        [0.0; 4],
        // See `controls-bar-backdrop-top`: self-clipping both halves creates a feathered seam.
        None,
    );

    let prog_w = (main_w - pad_x * 2.0).max(80.0);
    b.push_hit(
        HitTarget::ControlsBarSurface,
        ZIndex::CONTROLS_BAR,
        RectPx::new(pad_x, bar_top_y, prog_w, bar_h + bar_pad_y * 2.0),
        CursorHint::Default,
    );
    let prog_rect = RectPx::new(pad_x, prog_y - (prog_h - 4.0) * 0.5, prog_w, prog_h);

    // Progress track + buffer + played fill + handle + chapters + hover thumb
    b.push_solid(
        "progress-track",
        ZIndex::CONTROLS_WRAPPER,
        prog_rect,
        theme.progress_bg,
        [prog_h * 0.5; 4],
        0.0,
        [0.0; 4],
        None,
    );
    let dur = state.duration_secs.max(0.001);
    let buf_ratio = if state.anim.progress_buffer_ratio > 0.0 {
        state.anim.progress_buffer_ratio.clamp(0.0, 1.0)
    } else {
        (state.buffered_secs / dur).clamp(0.0, 1.0) as f32
    };
    let play_ratio = if state.is_live_stream {
        1.0
    } else if state.is_dragging_progress {
        (state.current_secs / dur).clamp(0.0, 1.0) as f32
    } else if state.anim.progress_fill_ratio > 0.0 {
        state.anim.progress_fill_ratio.clamp(0.0, 1.0)
    } else {
        (state.current_secs / dur).clamp(0.0, 1.0) as f32
    };
    b.push_solid(
        "progress-buffer",
        ZIndex::CONTROLS_WRAPPER,
        RectPx::new(prog_rect.x, prog_rect.y, prog_w * buf_ratio, prog_h),
        theme.progress_buffer,
        [prog_h * 0.5; 4],
        0.0,
        [0.0; 4],
        None,
    );
    b.push_solid(
        "progress-fill",
        ZIndex::CONTROLS_WRAPPER,
        RectPx::new(prog_rect.x, prog_rect.y, prog_w * play_ratio, prog_h),
        theme.accent,
        [prog_h * 0.5; 4],
        0.0,
        [0.0; 4],
        None,
    );
    if prog_hover {
        let hx = prog_rect.x + prog_w * play_ratio - 7.0;
        let hy = prog_rect.y + prog_h * 0.5 - 7.0;
        b.push_solid(
            "progress-handle",
            ZIndex::CONTROLS_WRAPPER + 1,
            RectPx::new(hx, hy, 14.0, 14.0),
            theme.accent,
            [7.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
    }
    b.push_hit(
        HitTarget::ProgressSeek,
        ZIndex::CONTROLS_WRAPPER,
        RectPx::new(prog_rect.x, prog_rect.y - 6.0, prog_w, 18.0),
        CursorHint::Pointer,
    );

    for (i, ch) in state.chapter_positions_norm.iter().enumerate() {
        let cx = prog_rect.x + prog_w * ch.clamp(0.0, 1.0);
        let ch_target = HitTarget::ChapterMarker(i);
        let ch_active = state.current_chapter == Some(i) || is_hovered(state, &ch_target);
        b.push_solid(
            format!("chapter-marker-{i}"),
            ZIndex::CONTROLS_WRAPPER + 2,
            RectPx::new(cx - 1.0, prog_rect.y - 1.0, 2.0, prog_h + 2.0),
            if ch_active {
                theme.accent
            } else {
                rgba(255, 255, 255, 0.4)
            },
            [1.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        b.push_hit(
            ch_target,
            ZIndex::CONTROLS_WRAPPER + 2,
            RectPx::new(cx - 4.0, prog_rect.y - 4.0, 8.0, prog_h + 8.0),
            CursorHint::Pointer,
        );
    }

    if let Some(hover_norm) = state.hover_thumb_norm.filter(|_| {
        state.hover_thumb_has_frame && !state.is_live_stream && !state.is_dragging_progress
    }) {
        let hover_cp = b.checkpoint();
        let norm = hover_norm.clamp(0.0, 1.0);
        let hx = (prog_rect.x + prog_w * norm - 96.0).clamp(8.0, (main_w - 200.0).max(8.0));
        let thumb_rect = RectPx::new(hx, prog_rect.y - 120.0, 192.0, 108.0);
        b.push_glass(
            "progress-hover-thumb",
            ZIndex::PROGRESS_HOVER_THUMB,
            thumb_rect,
            10.0,
            None,
            ChameleonSkin::None,
            theme,
            None,
        );
        b.image_slots.push(UiImageSlot {
            id: "progress-hover-thumb-img".to_string(),
            z_index: ZIndex::PROGRESS_HOVER_THUMB,
            rect: thumb_rect,
            corner_radius: 10.0,
            opacity: if state.hover_thumb_loading { 0.62 } else { 1.0 },
            key: format!("hover-thumb:{norm:.6}"),
            clip_rect: None,
            rotation_deg: 0.0,
            brightness: 1.0,
        });
        if state.hover_thumb_loading {
            b.push_solid(
                "progress-hover-thumb-dim",
                ZIndex::PROGRESS_HOVER_THUMB,
                thumb_rect,
                rgba(8, 9, 11, 0.38),
                [10.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
            let shimmer_w = thumb_rect.width * 0.45;
            let shimmer_x = thumb_rect.x - shimmer_w
                + state.hover_thumb_shimmer_phase * (thumb_rect.width + shimmer_w);
            b.push_solid(
                "progress-hover-thumb-shimmer",
                ZIndex::PROGRESS_HOVER_THUMB,
                RectPx::new(shimmer_x, thumb_rect.y, shimmer_w, thumb_rect.height),
                rgba(255, 255, 255, 0.13),
                [0.0; 4],
                0.0,
                [0.0; 4],
                Some(thumb_rect),
            );
        }
        let hover_time_label = UiState::format_time(norm as f64 * state.duration_secs);
        let measured_w = measure_text_width(
            &hover_time_label,
            FontRole::Mono,
            11.0,
            600,
            0.0,
            state.font_config,
        );
        let badge_w = (measured_w + 14.0).clamp(46.0, thumb_rect.width - 12.0);
        let badge_r = RectPx::new(
            thumb_rect.x + (thumb_rect.width - badge_w) * 0.5,
            thumb_rect.y + thumb_rect.height - 27.0,
            badge_w,
            20.0,
        );
        b.push_solid(
            "progress-hover-thumb-time-bg",
            ZIndex::PROGRESS_HOVER_THUMB + 1,
            badge_r,
            rgba(0, 0, 0, 0.88),
            [5.0; 4],
            1.0,
            rgba(255, 255, 255, 0.14),
            None,
        );
        b.push_text(
            "progress-hover-thumb-time",
            ZIndex::PROGRESS_HOVER_THUMB + 1,
            badge_r,
            hover_time_label,
            FontRole::Mono,
            11.0,
            700,
            [1.0; 4],
            TextAlign::Center,
            None,
        );
        if state.anim.hover_thumb_t < 0.999 {
            let kf = evaluate_keyframe(
                KeyframeId::HoverThumbIn,
                MotionProfile::ease_emphasized(state.anim.hover_thumb_t),
                state.motion_profile,
            );
            b.apply_subtree_anim(
                hover_cp,
                thumb_rect.x + thumb_rect.width * 0.5,
                thumb_rect.y + thumb_rect.height,
                kf,
                false,
            );
        }
    }

    // Main controls bar using Taffy row layout
    let bar_w = (main_w - content_x * 2.0).max(200.0);
    let btn_sz = bp.ctrl_btn_size_for(state.welcome_active);
    let play_sz = bp.ctrl_play_btn_size_for(state.welcome_active);
    let base_vol_w = bp.volume_slider_width();
    let spring_tx = state.volume_spring.transforms(base_vol_w);
    let vol_w = (base_vol_w * spring_tx.scale_x).max(24.0);

    #[derive(Clone)]
    struct BtnItem {
        id: &'static str,
        svg: SvgId,
        variant: SvgVariant,
        target: HitTarget,
        size: f32,
        active: bool,
    }

    let mut pre_vol_items: Vec<BtnItem> = Vec::new();
    if bp.show_prev_next() {
        pre_vol_items.push(BtnItem {
            id: "btnPrev",
            svg: SvgId::CtrlPrev,
            variant: SvgVariant::Default,
            target: HitTarget::PrevTrack,
            size: btn_sz,
            active: false,
        });
    }
    pre_vol_items.push(BtnItem {
        id: "btnPlay",
        svg: if state.playing {
            SvgId::CtrlPause
        } else {
            SvgId::CtrlPlay
        },
        variant: SvgVariant::Default,
        target: HitTarget::PlayPause,
        size: play_sz,
        active: false,
    });
    if bp.show_prev_next() {
        pre_vol_items.push(BtnItem {
            id: "btnNext",
            svg: SvgId::CtrlNext,
            variant: SvgVariant::Default,
            target: HitTarget::NextTrack,
            size: btn_sz,
            active: false,
        });
    }
    let vol_svg = if state.muted || state.volume_pct == 0 {
        SvgId::CtrlVolumeMute
    } else if state.volume_pct < 50 {
        SvgId::CtrlVolumeLow
    } else {
        SvgId::CtrlVolumeHigh
    };
    let vol_btn_item = BtnItem {
        id: "btnVolume",
        svg: vol_svg,
        variant: SvgVariant::Default,
        target: HitTarget::MuteToggle,
        size: btn_sz,
        active: false,
    };

    let mut right_items: Vec<BtnItem> = Vec::new();
    // Matches `controls.js:1988-2002` + `controls.css:714`:
    // On welcome screen: `bgSettingsToggle` (hidden <=860px; kept mounted when playlist is open),
    // `btnPlaylist`, `btnSettings`, `btnFullscreen`.
    // During playback: playback controls (`btnSpeed`, `btnEqualizer`, `btnAudioTrack`, `btnSubtitles`,
    // optional `btnYoutubeQuality`) + secondary toggles (`btnRepeat`, `btnShuffle`, `btnABLoop`, `btnLock`,
    // gated by `bp.show_secondary_toggles()` which hides them at <=860px or when playlist is open)
    // + `btnPlaylist`, `btnSettings`, `btnFullscreen`.
    if state.welcome_active && !bp.max_w_860 {
        right_items.push(BtnItem {
            id: "bgSettingsToggle",
            svg: SvgId::CtrlBgSparkles,
            variant: SvgVariant::Default,
            target: HitTarget::BgSettingsToggle,
            size: btn_sz,
            active: state.active_modal == Some(ModalId::BgSettings),
        });
    }
    if !state.welcome_active && bp.show_speed_btn() {
        right_items.push(BtnItem {
            id: "btnSpeed",
            svg: SvgId::CtrlSettings,
            variant: SvgVariant::Default,
            target: HitTarget::SpeedButton,
            size: btn_sz,
            active: (state.speed - 1.0).abs() > 0.01,
        });
    }
    if !state.welcome_active && bp.show_eq_and_subs() {
        right_items.push(BtnItem {
            id: "btnEqualizer",
            svg: SvgId::CtrlEqualizer,
            variant: SvgVariant::Default,
            target: HitTarget::EqualizerButton,
            size: btn_sz,
            active: state.active_modal == Some(ModalId::Equalizer),
        });
    }
    if !state.welcome_active && bp.show_audio_track() {
        right_items.push(BtnItem {
            id: "btnAudioTrack",
            svg: SvgId::CtrlAudioTrack,
            variant: SvgVariant::Default,
            target: HitTarget::AudioTrackButton,
            size: btn_sz,
            active: state.active_modal == Some(ModalId::Audio),
        });
    }
    if !state.welcome_active && bp.show_eq_and_subs() {
        right_items.push(BtnItem {
            id: "btnSubtitles",
            svg: SvgId::CtrlSubtitles,
            variant: SvgVariant::Default,
            target: HitTarget::SubtitlesButton,
            size: btn_sz,
            active: state.active_modal == Some(ModalId::Subtitles),
        });
    }
    right_items.push(BtnItem {
        id: "btnPlaylist",
        svg: SvgId::CtrlPlaylist,
        variant: SvgVariant::Default,
        target: HitTarget::PlaylistToggle,
        size: btn_sz,
        active: state.playlist.open,
    });
    if !state.welcome_active && bp.show_secondary_toggles() {
        right_items.push(BtnItem {
            id: "btnRepeat",
            svg: SvgId::CtrlRepeat,
            variant: if state.repeat == RepeatMode::One {
                SvgVariant::RepeatOne
            } else {
                SvgVariant::Default
            },
            target: HitTarget::RepeatToggle,
            size: btn_sz,
            active: state.repeat != RepeatMode::None,
        });
        right_items.push(BtnItem {
            id: "btnShuffle",
            svg: SvgId::CtrlShuffle,
            variant: SvgVariant::Default,
            target: HitTarget::ShuffleToggle,
            size: btn_sz,
            active: state.shuffle,
        });
        right_items.push(BtnItem {
            id: "btnABLoop",
            svg: SvgId::CtrlAbLoop,
            variant: match state.ab_loop {
                AbLoopState::Off => SvgVariant::Default,
                AbLoopState::PointASet(_) => SvgVariant::AbLoopA,
                AbLoopState::Active(_, _) => SvgVariant::AbLoopAb,
            },
            target: HitTarget::AbLoopToggle,
            size: btn_sz,
            active: state.ab_loop != AbLoopState::Off,
        });
    }
    // Note: `#btnScreenshot` (`bp.show_screenshot_btn() == false`) is NEVER mounted!
    let _ = bp.show_screenshot_btn();
    if !state.welcome_active && bp.show_secondary_toggles() {
        right_items.push(BtnItem {
            id: "btnLock",
            svg: SvgId::CtrlLock,
            variant: SvgVariant::Default,
            target: HitTarget::LockToggle,
            size: btn_sz,
            active: state.locked,
        });
    }
    if !state.welcome_active && bp.show_youtube_quality(state.is_youtube) {
        right_items.push(BtnItem {
            id: "btnYoutubeQuality",
            svg: SvgId::CtrlSettings,
            variant: SvgVariant::Default,
            target: HitTarget::YoutubeQualityButton,
            size: btn_sz,
            active: state.active_dropdown == Some(DropdownKind::YoutubeQuality),
        });
    }
    right_items.push(BtnItem {
        id: "btnSettings",
        svg: SvgId::CtrlSettings,
        variant: SvgVariant::Default,
        target: HitTarget::SettingsButton,
        size: btn_sz,
        active: false,
    });
    if !state.welcome_active {
        right_items.push(BtnItem {
            id: "btnMiniPlayer",
            svg: SvgId::CtrlMiniPlayerEnter,
            variant: SvgVariant::Default,
            target: HitTarget::MiniPlayerToggle,
            size: btn_sz,
            active: state.mini_player,
        });
    }
    right_items.push(BtnItem {
        id: "btnFullscreen",
        svg: if state.window_maximize_state == WindowMaximizeState::Fullscreen {
            SvgId::CtrlFullscreenExit
        } else {
            SvgId::CtrlFullscreenEnter
        },
        variant: SvgVariant::Default,
        target: HitTarget::FullscreenToggle,
        size: btn_sz,
        active: state.window_maximize_state == WindowMaximizeState::Fullscreen,
    });

    let mut taffy = TaffyTree::<()>::new();
    // The compact playlist tier is playback-only (the welcome screen keeps full-size controls).
    let compact_playback_playlist = bp.max_w_1280_playlist && !state.welcome_active;
    let left_gap = if bp.max_w_1000 || compact_playback_playlist {
        2.0
    } else {
        4.0
    };
    let right_gap = if bp.max_w_1000 || compact_playback_playlist {
        2.0
    } else {
        4.0
    };
    let vol_margin_left = if bp.max_w_1150_playlist {
        2.0
    } else if bp.max_w_1000 {
        4.0
    } else {
        10.0
    };
    let vol_inner_gap = if bp.max_w_860 || bp.max_w_1150_playlist {
        2.0
    } else {
        0.0
    };
    let vol_slider_margin_left = if bp.max_w_1150_playlist {
        2.0
    } else if bp.max_w_1000 {
        4.0
    } else {
        8.0
    };
    let vol_val_w = if bp.max_w_1000 { 34.0 } else { 40.0 };
    let vol_val_margin_left = if bp.max_w_1000 { 6.0 } else { 12.0 };
    let time_margin_left = if !bp.show_volume_value() {
        // Keep >= 8px clear gap after the 12px volume slider thumb when `%` text is hidden (e.g. 640x360).
        10.0
    } else if bp.max_w_1000 || bp.max_w_1150_playlist {
        4.0
    } else {
        8.0
    };
    let time_font = if bp.max_w_1150_playlist {
        10.5
    } else if bp.max_w_760 {
        11.0
    } else if bp.max_w_1000 {
        11.5
    } else {
        13.0
    };

    let mut pre_vol_nodes = Vec::new();
    for item in &pre_vol_items {
        pre_vol_nodes.push(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(item.size),
                        height: length(item.size),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        );
    }

    let vol_btn_node = taffy
        .new_leaf(Style {
            size: Size {
                width: length(vol_btn_item.size),
                height: length(vol_btn_item.size),
            },
            flex_shrink: 0.0,
            ..Default::default()
        })
        .unwrap();
    let vol_slider_node = if bp.show_volume_slider() {
        Some(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(vol_w),
                        height: length(20.0),
                    },
                    margin: Rect {
                        left: length(vol_slider_margin_left),
                        ..Rect::zero()
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };
    let vol_val_node = if bp.show_volume_value() {
        Some(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(vol_val_w),
                        height: length(18.0),
                    },
                    margin: Rect {
                        left: length(vol_val_margin_left),
                        ..Rect::zero()
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };
    let mut vol_children = vec![vol_btn_node];
    if let Some(vs) = vol_slider_node {
        vol_children.push(vs);
    }
    if let Some(vn) = vol_val_node {
        vol_children.push(vn);
    }
    let vol_container = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(vol_inner_gap),
                    height: zero(),
                },
                margin: Rect {
                    left: length(vol_margin_left),
                    ..Rect::zero()
                },
                flex_shrink: 0.0,
                ..Default::default()
            },
            &vol_children,
        )
        .unwrap();

    let time_node = if bp.show_time_display() {
        let left_str = UiState::format_time(state.current_secs);
        let dur_str = if state.is_live_stream {
            "LIVE".to_string()
        } else if state.time_remaining_mode && state.duration_secs > 0.0 {
            format!(
                "-{}",
                UiState::format_time((state.duration_secs - state.current_secs).max(0.0))
            )
        } else {
            UiState::format_time(state.duration_secs)
        };
        let est_left_w = measure_text_width(
            &left_str,
            FontRole::Mono,
            time_font,
            500,
            0.0,
            state.font_config,
        );
        let sep_pad = if bp.max_w_1000 { 4.0 } else { 6.0 };
        let sep_w = measure_text_width("/", FontRole::Mono, time_font, 500, 0.0, state.font_config);
        let dur_w = measure_text_width(
            &dur_str,
            FontRole::Mono,
            time_font,
            500,
            0.0,
            state.font_config,
        )
        .max(24.0);
        let dynamic_time_w = est_left_w + sep_pad * 2.0 + sep_w + dur_w + 4.0;
        Some(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(dynamic_time_w),
                        height: length(20.0),
                    },
                    margin: Rect {
                        left: length(time_margin_left),
                        ..Rect::zero()
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };
    let mut left_children = pre_vol_nodes.clone();
    left_children.push(vol_container);
    if let Some(tn) = time_node {
        left_children.push(tn);
    }
    let left_row = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(left_gap),
                    height: zero(),
                },
                flex_shrink: 0.0,
                ..Default::default()
            },
            &left_children,
        )
        .unwrap();

    let spacer = taffy
        .new_leaf(Style {
            flex_grow: 1.0,
            ..Default::default()
        })
        .unwrap();
    let mut right_nodes = Vec::new();
    for item in &right_items {
        let item_w = if item.id == "btnYoutubeQuality" {
            let (font_px, pad_x) = youtube_quality_button_font_and_pad(*bp);
            let disp_lbl = format_youtube_quality_button_label(&state.youtube_quality_label);
            let lbl_w = measure_text_width(
                &disp_lbl,
                FontRole::Ui,
                font_px,
                600,
                0.0,
                state.font_config,
            );
            (lbl_w + pad_x * 2.0).max(item.size)
        } else {
            item.size
        };
        right_nodes.push(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(item_w),
                        height: length(item.size),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        );
    }
    let right_row = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(right_gap),
                    height: zero(),
                },
                flex_shrink: 0.0,
                ..Default::default()
            },
            &right_nodes,
        )
        .unwrap();

    let root = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                size: Size {
                    width: length(bar_w),
                    height: length(bar_h),
                },
                ..Default::default()
            },
            &[left_row, spacer, right_row],
        )
        .unwrap();

    taffy
        .compute_layout(
            root,
            Size {
                width: AvailableSpace::Definite(bar_w),
                height: AvailableSpace::Definite(bar_h),
            },
        )
        .unwrap();

    let ctrl_z = ZIndex::CONTROLS_BAR + 1;
    let white_u8 = [255, 255, 255, 255];
    let accent_u8 = rgba_f32_to_u8(theme.accent);
    let left_l = taffy.layout(left_row).unwrap();
    let vol_cont_l = taffy.layout(vol_container).unwrap();
    let right_l = taffy.layout(right_row).unwrap();

    b.push_hit(
        HitTarget::VolumeContainerSurface,
        ctrl_z,
        RectPx::new(
            content_x + left_l.location.x + vol_cont_l.location.x,
            bar_y + left_l.location.y + vol_cont_l.location.y,
            vol_cont_l.size.width,
            vol_cont_l.size.height,
        ),
        CursorHint::Default,
    );

    for (item, node) in pre_vol_items.iter().zip(pre_vol_nodes.iter()) {
        let l = taffy.layout(*node).unwrap();
        let rect = RectPx::new(
            content_x + left_l.location.x + l.location.x,
            bar_y + left_l.location.y + l.location.y,
            l.size.width,
            l.size.height,
        );
        if is_hovered(state, &item.target) {
            b.push_solid(
                format!("{}-hover-bg", item.id),
                ctrl_z,
                rect,
                rgba(255, 255, 255, 0.10),
                [8.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        let (svg_w, svg_h) = control_svg_dimensions(item.svg, rect.width, bp.max_w_1000);
        let sx = rect.x + (rect.width - svg_w) * 0.5;
        let sy = rect.y + (rect.height - svg_h) * 0.5;
        b.push_svg(
            item.id,
            ctrl_z,
            item.svg,
            item.variant,
            RectPx::new(sx, sy, svg_w, svg_h),
            if item.active { accent_u8 } else { white_u8 },
            None,
        );
        b.push_hit(item.target.clone(), ctrl_z, rect, CursorHint::Pointer);
    }

    // `#btnVolume` inside `.volume-container`
    {
        let l = taffy.layout(vol_btn_node).unwrap();
        let mut rect = RectPx::new(
            content_x + left_l.location.x + vol_cont_l.location.x + l.location.x,
            bar_y + left_l.location.y + vol_cont_l.location.y + l.location.y,
            l.size.width,
            l.size.height,
        );
        rect.x += spring_tx.btn_volume_translate_x;
        if is_hovered(state, &vol_btn_item.target) {
            b.push_solid(
                "btnVolume-hover-bg",
                ctrl_z,
                rect,
                rgba(255, 255, 255, 0.10),
                [8.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        let (svg_w, svg_h) = control_svg_dimensions(vol_btn_item.svg, rect.width, bp.max_w_1000);
        let sx = rect.x + (rect.width - svg_w) * 0.5;
        let sy = rect.y + (rect.height - svg_h) * 0.5;
        b.push_svg(
            vol_btn_item.id,
            ctrl_z,
            vol_btn_item.svg,
            vol_btn_item.variant,
            RectPx::new(sx, sy, svg_w, svg_h),
            white_u8,
            None,
        );
        b.push_hit(
            vol_btn_item.target.clone(),
            ctrl_z,
            rect,
            CursorHint::Pointer,
        );
    }

    if let Some(vol_slider_node) = vol_slider_node {
        let vs_l = taffy.layout(vol_slider_node).unwrap();
        let vs_rect = RectPx::new(
            content_x + left_l.location.x + vol_cont_l.location.x + vs_l.location.x,
            bar_y + left_l.location.y + vol_cont_l.location.y + vs_l.location.y,
            vs_l.size.width,
            vs_l.size.height,
        );
        let vs_track_x = vs_rect.x + 4.0;
        let vs_track_w = (vs_rect.width - 8.0).max(8.0);
        b.push_solid(
            "volume-slider-track",
            ctrl_z,
            RectPx::new(vs_track_x, vs_rect.y + 8.0, vs_track_w, 4.0),
            rgba(255, 255, 255, 0.22),
            [2.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        let max_vol = if state.volume_boost_enabled {
            200.0
        } else {
            100.0
        };
        let vol_fill_ratio = if state.muted {
            0.0
        } else {
            (state.volume_pct as f32 / max_vol).clamp(0.0, 1.0)
        };
        b.push_solid(
            "volume-slider-fill",
            ctrl_z,
            RectPx::new(
                vs_track_x,
                vs_rect.y + 8.0,
                vs_track_w * vol_fill_ratio,
                4.0,
            ),
            if state.volume_pct > 100 {
                theme.ytdlp_pending
            } else {
                [1.0, 1.0, 1.0, 1.0]
            },
            [2.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        // White circular volume thumb (matches golden PNGs & controls.css:511-521)
        let thumb_cx = vs_track_x + vs_track_w * vol_fill_ratio;
        b.push_solid(
            "volume-slider-thumb",
            ctrl_z,
            RectPx::new(thumb_cx - 6.0, vs_rect.y + 4.0, 12.0, 12.0),
            [1.0, 1.0, 1.0, 1.0],
            [6.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        b.push_hit(
            HitTarget::VolumeSlider,
            ctrl_z,
            vs_rect,
            CursorHint::Pointer,
        );
    }

    if let Some(vn) = vol_val_node {
        let l = taffy.layout(vn).unwrap();
        let rect = RectPx::new(
            content_x
                + left_l.location.x
                + vol_cont_l.location.x
                + l.location.x
                + spring_tx.volume_value_translate_x,
            bar_y + left_l.location.y + vol_cont_l.location.y + l.location.y,
            l.size.width,
            l.size.height,
        );
        b.push_text(
            "volume-value",
            ctrl_z,
            rect,
            format!("{}%", state.volume_pct),
            FontRole::Ui,
            11.0,
            600,
            [1.0; 4],
            TextAlign::Left,
            None,
        );
    }

    if let Some(tn) = time_node {
        let l = taffy.layout(tn).unwrap();
        let line_h = (time_font * 1.25).round();
        let rect = RectPx::new(
            content_x + left_l.location.x + l.location.x + spring_tx.time_display_translate_x,
            bar_y + (bar_h - line_h) * 0.5,
            l.size.width,
            line_h,
        );
        let left_str = UiState::format_time(state.current_secs);
        let dur_str = if state.is_live_stream {
            "LIVE".to_string()
        } else if state.time_remaining_mode && state.duration_secs > 0.0 {
            format!(
                "-{}",
                UiState::format_time((state.duration_secs - state.current_secs).max(0.0))
            )
        } else {
            UiState::format_time(state.duration_secs)
        };
        let est_left_w = measure_text_width(
            &left_str,
            FontRole::Mono,
            time_font,
            500,
            0.0,
            state.font_config,
        );
        let sep_pad = if bp.max_w_1000 { 4.0 } else { 6.0 };
        let sep_w = measure_text_width("/", FontRole::Mono, time_font, 500, 0.0, state.font_config);
        let dur_w = measure_text_width(
            &dur_str,
            FontRole::Mono,
            time_font,
            500,
            0.0,
            state.font_config,
        )
        .max(24.0);
        b.push_text(
            "time-display",
            ctrl_z,
            RectPx::new(rect.x, rect.y, est_left_w, 20.0),
            left_str,
            FontRole::Mono,
            time_font,
            500,
            [1.0; 4],
            TextAlign::Left,
            None,
        );
        b.push_text(
            "time-separator",
            ctrl_z,
            RectPx::new(rect.x + est_left_w + sep_pad, rect.y, sep_w + 4.0, 20.0),
            "/",
            FontRole::Mono,
            time_font,
            500,
            rgba(255, 255, 255, 0.5),
            TextAlign::Left,
            None,
        );
        let total_rect = RectPx::new(
            rect.x + est_left_w + sep_pad * 2.0 + sep_w,
            rect.y,
            dur_w + 4.0,
            20.0,
        );
        b.push_text(
            "time-total",
            ctrl_z,
            total_rect,
            dur_str,
            FontRole::Mono,
            time_font,
            500,
            [1.0; 4],
            TextAlign::Left,
            None,
        );
        b.push_hit(
            HitTarget::TimeRemainingToggle,
            ctrl_z,
            total_rect,
            CursorHint::Pointer,
        );
    }

    for (item, node) in right_items.iter().zip(right_nodes.iter()) {
        let l = taffy.layout(*node).unwrap();
        let rect = RectPx::new(
            content_x + right_l.location.x + l.location.x,
            bar_y + right_l.location.y + l.location.y,
            l.size.width,
            l.size.height,
        );
        if item.active {
            b.push_solid(
                format!("{}-active-bg", item.id),
                ctrl_z,
                rect,
                rgba(255, 255, 255, 0.08),
                [8.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        } else if is_hovered(state, &item.target) {
            b.push_solid(
                format!("{}-hover-bg", item.id),
                ctrl_z,
                rect,
                rgba(255, 255, 255, 0.10),
                [8.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        if item.id == "btnSpeed" {
            // `#btnSpeed` renders text (`1x`, `1.5x`, etc.) matching golden PNG & index.html `.ctrl-btn-text`
            let speed_txt = if (state.speed - state.speed.round()).abs() < 0.01 {
                format!("{}x", state.speed.round() as i32)
            } else {
                format!("{:.2}", state.speed)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
                    + "x"
            };
            b.push_text(
                "btnSpeed-label",
                ctrl_z,
                RectPx::new(
                    rect.x,
                    rect.y + (rect.height - 16.0) * 0.5,
                    rect.width,
                    16.0,
                ),
                speed_txt,
                FontRole::Ui,
                12.0,
                600,
                if item.active { theme.accent } else { [1.0; 4] },
                TextAlign::Center,
                None,
            );
        } else if item.id == "btnYoutubeQuality" {
            let (font_px, _) = youtube_quality_button_font_and_pad(*bp);
            let label = format_youtube_quality_button_label(&state.youtube_quality_label);
            b.push_text(
                "btnYoutubeQuality-label",
                ctrl_z,
                RectPx::new(
                    rect.x,
                    rect.y + (rect.height - (font_px + 4.0)) * 0.5,
                    rect.width,
                    font_px + 4.0,
                ),
                label,
                FontRole::Ui,
                font_px,
                600,
                if item.active { theme.accent } else { [1.0; 4] },
                TextAlign::Center,
                None,
            );
        } else {
            let (svg_w, svg_h) = control_svg_dimensions(item.svg, rect.width, bp.max_w_1000);
            let sx = rect.x + (rect.width - svg_w) * 0.5;
            let sy = rect.y + (rect.height - svg_h) * 0.5;
            b.push_svg(
                item.id,
                ctrl_z,
                item.svg,
                item.variant,
                RectPx::new(sx, sy, svg_w, svg_h),
                if item.active { accent_u8 } else { white_u8 },
                None,
            );
        }
        b.push_hit(item.target.clone(), ctrl_z, rect, CursorHint::Pointer);
    }
}
