use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_subtitle_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    is_light: bool,
    card_bg: [f32; 4],
    card_border: [f32; 4],
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    sub_extra_h: f32,
    z: i32,
    panel_rect: RectPx,
    header_h: f32,
    compact_modal_body_cp: FrameCheckpoint,
) {
    let cx = panel_rect.x + 18.0;
    let cw = panel_rect.width - 36.0;
    let cyan = if is_light {
        theme.accent_text_on_dim()
    } else {
        rgba(0, 242, 254, 1.0)
    };
    let cyan_bg = if is_light {
        theme.accent_dim
    } else {
        rgba(0, 242, 254, 0.12)
    };
    let sub_div = if is_light {
        theme.border_color
    } else {
        rgba(255, 255, 255, 0.04)
    };

    // Card 1: SUBTITLE TRACK
    let c1 = RectPx::new(cx, panel_rect.y + 84.0, cw, 122.0 + sub_extra_h);
    b.push_solid(
        "sub-card-1",
        z,
        c1,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "sub-track-hdr",
        z,
        RectPx::new(c1.x + 14.0, c1.y + 12.0, 140.0, 16.0),
        "SUBTITLE TRACK",
        FontRole::Ui,
        10.5,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );

    let has_selected_sub = state.subtitle_tracks.iter().any(|t| t.selected);
    let start_x = c1.x + 14.0;
    let max_pill_x = c1.x + c1.width - 14.0;
    let max_pill_w = (max_pill_x - start_x).max(60.0);
    let mut pill_x = start_x;
    let mut pill_y = c1.y + 36.0;
    let off_r = RectPx::new(pill_x, pill_y, 44.0, 30.0);
    b.push_solid(
        "sub-off-pill",
        z,
        off_r,
        if !has_selected_sub {
            cyan_bg
        } else {
            pill_idle_bg
        },
        [8.0; 4],
        1.0,
        if !has_selected_sub {
            cyan
        } else {
            pill_idle_border
        },
        Some(panel_rect),
    );
    b.push_text(
        "sub-off-lbl",
        z,
        RectPx::new(off_r.x, off_r.y + 6.0, off_r.width, 18.0),
        "Off",
        FontRole::Ui,
        11.5,
        600,
        if !has_selected_sub {
            cyan
        } else {
            theme.text_primary
        },
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleTrackSelect(-1),
        z,
        off_r,
        CursorHint::Pointer,
    );
    pill_x += 50.0;

    for (idx, trk) in state.subtitle_tracks.iter().enumerate() {
        let lbl = if trk.label.is_empty() {
            format!("Track {}", trk.id)
        } else {
            trk.label.clone()
        };
        let lbl_w =
            measure_text_width(&lbl, FontRole::Ui, 11.5, 600, 0.0, state.font_config);
        let pw = (lbl_w + 22.0).clamp(52.0, max_pill_w.min(180.0));
        if pill_x > start_x && pill_x + pw > max_pill_x {
            pill_x = start_x;
            pill_y += 36.0;
        }
        let tr = RectPx::new(pill_x, pill_y, pw, 30.0);
        b.push_solid(
            format!("sub-trk-pill-{idx}"),
            z,
            tr,
            if trk.selected { cyan_bg } else { pill_idle_bg },
            [8.0; 4],
            1.0,
            if trk.selected { cyan } else { pill_idle_border },
            Some(panel_rect),
        );
        b.push_text(
            format!("sub-trk-lbl-{idx}"),
            z,
            RectPx::new(tr.x + 6.0, tr.y + 6.0, tr.width - 12.0, 18.0),
            lbl,
            FontRole::Ui,
            11.5,
            600,
            if trk.selected {
                cyan
            } else {
                theme.text_primary
            },
            TextAlign::Center,
            Some(tr),
        );
        b.push_hit(
            HitTarget::SubtitleTrackSelect(trk.id),
            z,
            tr,
            CursorHint::Pointer,
        );
        pill_x += pw + 6.0;
    }

    let load_r = RectPx::new(c1.x + 14.0, c1.y + 78.0 + sub_extra_h, cw - 28.0, 33.0);
    b.push_solid(
        "sub-load-bg",
        z,
        load_r,
        pill_idle_bg,
        [8.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    // Dashed border (`settings.css` dashed outline around Load External Subtitle)
    let dash_col = if is_light {
        theme.border_focus
    } else {
        rgba(255, 255, 255, 0.16)
    };
    let dash_step = 8.0_f32;
    let mut dx = load_r.x + 4.0;
    let mut di = 0u32;
    while dx + 4.0 < load_r.x + load_r.width - 4.0 {
        let seg_w = 4.0_f32.min(load_r.x + load_r.width - 4.0 - dx);
        b.push_solid(
            format!("sub-load-dt-{di}"),
            z,
            RectPx::new(dx, load_r.y, seg_w, 1.0),
            dash_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        b.push_solid(
            format!("sub-load-db-{di}"),
            z,
            RectPx::new(dx, load_r.y + load_r.height - 1.0, seg_w, 1.0),
            dash_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        dx += dash_step;
        di += 1;
    }
    let mut dy = load_r.y + 4.0;
    while dy + 4.0 < load_r.y + load_r.height - 4.0 {
        let seg_h = 4.0_f32.min(load_r.y + load_r.height - 4.0 - dy);
        b.push_solid(
            format!("sub-load-dl-{di}"),
            z,
            RectPx::new(load_r.x, dy, 1.0, seg_h),
            dash_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        b.push_solid(
            format!("sub-load-dr-{di}"),
            z,
            RectPx::new(load_r.x + load_r.width - 1.0, dy, 1.0, seg_h),
            dash_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        dy += dash_step;
        di += 1;
    }
    b.push_text(
        "sub-load-lbl",
        z,
        RectPx::new(load_r.x + 14.0, load_r.y + 8.0, load_r.width - 28.0, 18.0),
        "Load External Subtitle",
        FontRole::Ui,
        12.0,
        600,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleLoadExternal,
        z,
        load_r,
        CursorHint::Pointer,
    );

    // Card 2: SYNC ADJUSTMENT
    let c2 = RectPx::new(cx, panel_rect.y + 217.0 + sub_extra_h, cw, 138.0);
    b.push_solid(
        "sub-card-2",
        z,
        c2,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "sub-sync-hdr",
        z,
        RectPx::new(c2.x + 14.0, c2.y + 12.0, 150.0, 16.0),
        "SYNC ADJUSTMENT",
        FontRole::Ui,
        10.5,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let sync_badge = RectPx::new(c2.x + cw - 72.0, c2.y + 10.0, 58.0, 24.0);
    b.push_solid(
        "sub-sync-val-bg",
        z,
        sync_badge,
        cyan_bg,
        [7.0; 4],
        1.0,
        if is_light {
            theme.accent
        } else {
            rgba(0, 242, 254, 0.45)
        },
        Some(panel_rect),
    );
    b.push_text(
        "sub-sync-val",
        z,
        RectPx::new(sync_badge.x, sync_badge.y + 3.0, sync_badge.width, 18.0),
        format!("{:.1}s", state.subtitle_delay_secs),
        FontRole::Mono,
        11.5,
        700,
        cyan,
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_text(
        "sub-sync-min",
        z,
        RectPx::new(c2.x + 14.0, c2.y + 51.0, 32.0, 16.0),
        "-10s",
        FontRole::Mono,
        10.5,
        500,
        theme.text_tertiary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let sslider = RectPx::new(c2.x + 48.0, c2.y + 48.0, cw - 96.0, 22.0);
    b.push_solid(
        "sub-slider-track",
        z,
        RectPx::new(sslider.x, sslider.y + 9.0, sslider.width, 4.0),
        if is_light {
            rgba(0, 0, 0, 0.16)
        } else {
            rgba(255, 255, 255, 0.2)
        },
        [2.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    let snorm = ((state.subtitle_delay_secs + 10.0) / 20.0).clamp(0.0, 1.0) as f32;
    b.push_solid(
        "sub-slider-thumb",
        z,
        RectPx::new(
            sslider.x + (sslider.width - 14.0) * snorm,
            sslider.y + 4.0,
            14.0,
            14.0,
        ),
        theme.accent,
        [7.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(HitTarget::SubDelaySlider, z, sslider, CursorHint::Pointer);
    b.push_text(
        "sub-sync-max",
        z,
        RectPx::new(c2.x + cw - 46.0, c2.y + 51.0, 32.0, 16.0),
        "+10s",
        FontRole::Mono,
        10.5,
        500,
        theme.text_tertiary,
        TextAlign::Right,
        Some(panel_rect),
    );

    let sbw = (cw - 52.0) / 5.0;
    for (i, (lbl, step)) in [
        ("-0.5s", -500),
        ("-0.1s", -100),
        ("Reset", 0),
        ("+0.1s", 100),
        ("+0.5s", 500),
    ]
    .iter()
    .enumerate()
    {
        let br = RectPx::new(
            c2.x + 14.0 + (i as f32) * (sbw + 6.0),
            c2.y + 77.0,
            sbw,
            29.0,
        );
        b.push_solid(
            format!("sub-btn-{i}"),
            z,
            br,
            pill_idle_bg,
            [8.0; 4],
            1.0,
            pill_idle_border,
            Some(panel_rect),
        );
        b.push_text(
            format!("sub-btn-lbl-{i}"),
            z,
            RectPx::new(br.x, br.y + 5.5, br.width, 18.0),
            *lbl,
            FontRole::Ui,
            11.5,
            600,
            theme.text_primary,
            TextAlign::Center,
            Some(panel_rect),
        );
        b.push_hit(HitTarget::SubDelayStep(*step), z, br, CursorHint::Pointer);
    }
    b.push_text(
        "sub-sync-earlier",
        z,
        RectPx::new(c2.x + 14.0, c2.y + 114.0, 80.0, 14.0),
        "Earlier (-)",
        FontRole::Ui,
        10.0,
        500,
        theme.text_tertiary,
        TextAlign::Left,
        Some(panel_rect),
    );
    b.push_text(
        "sub-sync-later",
        z,
        RectPx::new(c2.x + cw - 94.0, c2.y + 114.0, 80.0, 14.0),
        "Later (+)",
        FontRole::Ui,
        10.0,
        500,
        theme.text_tertiary,
        TextAlign::Right,
        Some(panel_rect),
    );

    // Card 3: APPEARANCE (4 rows: Font Size, Font Color, Background Color, Background Opacity)
    let c3_y = panel_rect.y + 366.0 + sub_extra_h;
    let c3_h = (panel_rect.height - (386.0 + sub_extra_h)).max(176.0);
    let c3 = RectPx::new(cx, c3_y, cw, c3_h);
    b.push_solid(
        "sub-card-3",
        z,
        c3,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "sub-app-hdr",
        z,
        RectPx::new(c3.x + 14.0, c3.y + 12.0, 120.0, 16.0),
        "APPEARANCE",
        FontRole::Ui,
        10.5,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );

    let row_h = 38.0;
    let r1_y = c3.y + 33.0;
    // Row 1: Font Size (12..=64 slider matching `index.html:785`)
    b.push_text(
        "sub-fs-lbl",
        z,
        RectPx::new(c3.x + 14.0, r1_y + 10.0, 110.0, 18.0),
        "Font Size",
        FontRole::Ui,
        12.5,
        500,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let fs_slider = RectPx::new(c3.x + 201.0, r1_y + 8.0, cw - 246.0, 22.0);
    let fs_span = (SUBTITLE_FONT_SIZE_MAX - SUBTITLE_FONT_SIZE_MIN) as f32;
    let fs_norm = (((state.subtitle_font_size as f32) - SUBTITLE_FONT_SIZE_MIN as f32)
        / fs_span)
        .clamp(0.0, 1.0);
    b.push_solid(
        "sub-fs-track",
        z,
        RectPx::new(fs_slider.x, fs_slider.y + 9.0, fs_slider.width, 4.0),
        if is_light {
            rgba(0, 0, 0, 0.16)
        } else {
            rgba(255, 255, 255, 0.2)
        },
        [2.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_solid(
        "sub-fs-thumb",
        z,
        RectPx::new(
            fs_slider.x + (fs_slider.width - 14.0) * fs_norm,
            fs_slider.y + 4.0,
            14.0,
            14.0,
        ),
        theme.accent,
        [7.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleFontSizeSlider,
        z,
        fs_slider,
        CursorHint::Pointer,
    );
    b.push_text(
        "sub-fs-val",
        z,
        RectPx::new(c3.x + cw - 58.0, r1_y + 10.0, 44.0, 18.0),
        format!("{}px", state.subtitle_font_size),
        FontRole::Mono,
        11.5,
        600,
        theme.text_secondary,
        TextAlign::Right,
        Some(panel_rect),
    );

    // Row 2: Font Color (outer dark frame + inset color swatch, 28x28 rounded 7px)
    let r2_y = r1_y + row_h;
    b.push_solid(
        "sub-div-1",
        z,
        RectPx::new(c3.x + 14.0, r2_y, cw - 28.0, 1.0),
        sub_div,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_text(
        "sub-fc-lbl",
        z,
        RectPx::new(c3.x + 14.0, r2_y + 10.0, 140.0, 18.0),
        "Font Color",
        FontRole::Ui,
        12.5,
        500,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let fc_frame = RectPx::new(c3.x + cw - 42.0, r2_y + 5.0, 28.0, 28.0);
    b.push_solid(
        "sub-fc-frame",
        z,
        fc_frame,
        if is_light {
            rgba(0, 0, 0, 0.04)
        } else {
            rgba(0, 0, 0, 0.0)
        },
        [7.0; 4],
        1.0,
        pill_idle_border,
        Some(panel_rect),
    );
    let fc_rgba =
        parse_hex_rgba(&state.subtitle_font_color).unwrap_or([1.0, 1.0, 1.0, 1.0]);
    b.push_solid(
        "sub-fc-swatch",
        z,
        RectPx::new(
            fc_frame.x + 3.0,
            fc_frame.y + 3.0,
            fc_frame.width - 6.0,
            fc_frame.height - 6.0,
        ),
        fc_rgba,
        [4.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleFontColorPicker,
        z,
        fc_frame,
        CursorHint::Pointer,
    );

    // Row 3: Background Color (outer dark frame + inset color swatch, 28x28 rounded 7px)
    let r3_y = r2_y + row_h;
    b.push_solid(
        "sub-div-2",
        z,
        RectPx::new(c3.x + 14.0, r3_y, cw - 28.0, 1.0),
        sub_div,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_text(
        "sub-bc-lbl",
        z,
        RectPx::new(c3.x + 14.0, r3_y + 10.0, 150.0, 18.0),
        "Background Color",
        FontRole::Ui,
        12.5,
        500,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let bc_frame = RectPx::new(c3.x + cw - 42.0, r3_y + 5.0, 28.0, 28.0);
    b.push_solid(
        "sub-bc-frame",
        z,
        bc_frame,
        if is_light {
            rgba(0, 0, 0, 0.04)
        } else {
            rgba(0, 0, 0, 0.0)
        },
        [7.0; 4],
        1.0,
        pill_idle_border,
        Some(panel_rect),
    );
    let bc_rgba = parse_hex_rgba(&state.subtitle_bg_color).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    b.push_solid(
        "sub-bc-swatch",
        z,
        RectPx::new(
            bc_frame.x + 3.0,
            bc_frame.y + 3.0,
            bc_frame.width - 6.0,
            bc_frame.height - 6.0,
        ),
        bc_rgba,
        [4.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleBgColorPicker,
        z,
        bc_frame,
        CursorHint::Pointer,
    );

    // Row 4: Background Opacity
    let r4_y = r3_y + row_h;
    b.push_solid(
        "sub-div-3",
        z,
        RectPx::new(c3.x + 14.0, r4_y, cw - 28.0, 1.0),
        sub_div,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_text(
        "sub-bo-lbl",
        z,
        RectPx::new(c3.x + 14.0, r4_y + 10.0, 130.0, 18.0),
        "Background Opacity",
        FontRole::Ui,
        12.5,
        500,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let bo_slider = RectPx::new(c3.x + 201.0, r4_y + 8.0, cw - 246.0, 22.0);
    let bo_norm = ((state.subtitle_bg_opacity_pct as f32) / 100.0).clamp(0.0, 1.0);
    b.push_solid(
        "sub-bo-track",
        z,
        RectPx::new(bo_slider.x, bo_slider.y + 9.0, bo_slider.width, 4.0),
        if is_light {
            rgba(0, 0, 0, 0.16)
        } else {
            rgba(255, 255, 255, 0.2)
        },
        [2.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_solid(
        "sub-bo-thumb",
        z,
        RectPx::new(
            bo_slider.x + (bo_slider.width - 14.0) * bo_norm,
            bo_slider.y + 4.0,
            14.0,
            14.0,
        ),
        theme.accent,
        [7.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::SubtitleBgOpacitySlider,
        z,
        bo_slider,
        CursorHint::Pointer,
    );
    b.push_text(
        "sub-bo-val",
        z,
        RectPx::new(c3.x + cw - 58.0, r4_y + 10.0, 44.0, 18.0),
        format!("{}%", state.subtitle_bg_opacity_pct),
        FontRole::Mono,
        11.5,
        600,
        theme.text_secondary,
        TextAlign::Right,
        Some(panel_rect),
    );

    let content_bottom = (c3.y + c3.height + 16.0) - panel_rect.y;
    let max_scroll = (content_bottom - panel_rect.height).max(0.0);
    if max_scroll > 0.5 {
        let body_clip = RectPx::new(
            panel_rect.x,
            panel_rect.y + header_h + 1.0,
            panel_rect.width,
            (panel_rect.height - header_h - 2.0).max(40.0),
        );
        let scroll_y = state.modal_scroll_y.clamp(0.0, max_scroll);
        b.scroll_and_clip_subtree(compact_modal_body_cp, scroll_y, body_clip, panel_rect);
        let track_h_sb = (body_clip.height - 8.0).max(20.0);
        let thumb_h = ((body_clip.height / (body_clip.height + max_scroll)) * track_h_sb)
            .clamp(24.0, track_h_sb);
        let thumb_y = body_clip.y + 4.0 + (scroll_y / max_scroll) * (track_h_sb - thumb_h);
        b.push_solid(
            "sub-scroll-thumb",
            z + 1,
            RectPx::new(panel_rect.x + panel_rect.width - 7.0, thumb_y, 4.0, thumb_h),
            if is_light {
                rgba(0, 0, 0, 0.20)
            } else {
                rgba(255, 255, 255, 0.18)
            },
            [2.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    }
}
