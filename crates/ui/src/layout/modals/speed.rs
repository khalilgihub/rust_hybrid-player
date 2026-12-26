use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_speed_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    is_light: bool,
    card_bg: [f32; 4],
    card_border: [f32; 4],
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    z: i32,
    panel_rect: RectPx,
    header_h: f32,
    compact_modal_body_cp: FrameCheckpoint,
) {
    let cw = panel_rect.width - 40.0;
    let cx = panel_rect.x + 20.0;
    let speed_style = |active: bool, hovered: bool| {
        if active {
            if is_light {
                (theme.accent_dim, theme.accent, theme.accent_text_on_dim())
            } else {
                (
                    rgba(0, 242, 254, 0.22),
                    rgba(0, 242, 254, 0.60),
                    rgba(0, 242, 254, 1.0),
                )
            }
        } else if hovered {
            (
                if is_light {
                    rgba(0, 0, 0, 0.08)
                } else {
                    rgba(255, 255, 255, 0.09)
                },
                if is_light {
                    theme.border_focus
                } else {
                    rgba(255, 255, 255, 0.16)
                },
                theme.text_primary,
            )
        } else {
            (pill_idle_bg, pill_idle_border, theme.text_primary)
        }
    };

    b.push_text(
        "speed-slow-hdr",
        z,
        RectPx::new(cx, panel_rect.y + 85.0, cw, 16.0),
        "SLOW",
        FontRole::Ui,
        10.0,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let col_w = (cw - 16.0) / 3.0;
    for (i, lbl) in ["0.25x", "0.5x", "0.75x"].iter().enumerate() {
        let r = RectPx::new(
            cx + (i as f32) * (col_w + 8.0),
            panel_rect.y + 105.5,
            col_w,
            33.0,
        );
        let target = HitTarget::SpeedPreset(i);
        let active = (state.speed - SPEED_PRESETS[i]).abs() < 0.02;
        let (bg, br, fg) = speed_style(active, b.is_hovered(target.clone()));
        b.push_solid(
            format!("speed-slow-{i}"),
            z,
            r,
            bg,
            [8.0; 4],
            1.0,
            br,
            Some(panel_rect),
        );
        b.push_text(
            format!("speed-slow-lbl-{i}"),
            z,
            RectPx::new(r.x, r.y + 8.0, r.width, 18.0),
            *lbl,
            FontRole::Ui,
            12.5,
            if active { 700 } else { 600 },
            fg,
            TextAlign::Center,
            Some(panel_rect),
        );
        b.push_hit(target, z, r, CursorHint::Pointer);
    }
    let norm_r = RectPx::new(cx, panel_rect.y + 152.0, cw, 33.0);
    let is_normal = (state.speed - SPEED_PRESETS[3]).abs() < 0.02;
    let (nbg, nbr, nfg) = speed_style(is_normal, b.is_hovered(HitTarget::SpeedPreset(3)));
    if is_normal && !is_light {
        b.push_gradient(
            "speed-normal-bg",
            z,
            norm_r,
            rgba(0, 242, 254, 0.22),
            rgba(79, 172, 254, 0.30),
            135.0,
            [9.0; 4],
            1.0,
            rgba(0, 242, 254, 0.60),
            Some(panel_rect),
        );
    } else {
        b.push_solid(
            "speed-normal-bg",
            z,
            norm_r,
            nbg,
            [9.0; 4],
            1.0,
            nbr,
            Some(panel_rect),
        );
    }
    b.push_text(
        "speed-normal-lbl",
        z,
        RectPx::new(norm_r.x, norm_r.y + 7.5, norm_r.width, 18.0),
        "Normal (1.0x)",
        FontRole::Ui,
        13.0,
        700,
        nfg,
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(HitTarget::SpeedPreset(3), z, norm_r, CursorHint::Pointer);

    b.push_text(
        "speed-fast-hdr",
        z,
        RectPx::new(cx, panel_rect.y + 199.0, cw, 16.0),
        "FAST",
        FontRole::Ui,
        10.0,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    for (i, lbl) in ["1.25x", "1.5x", "1.75x", "2x", "3x", "4x"]
        .iter()
        .enumerate()
    {
        let preset_idx = i + 4;
        let row = i / 3;
        let col = i % 3;
        let r = RectPx::new(
            cx + (col as f32) * (col_w + 8.0),
            panel_rect.y + 219.0 + (row as f32) * 37.8,
            col_w,
            33.0,
        );
        let target = HitTarget::SpeedPreset(preset_idx);
        let active = (state.speed - SPEED_PRESETS[preset_idx]).abs() < 0.02;
        let (bg, br, fg) = speed_style(active, b.is_hovered(target.clone()));
        b.push_solid(
            format!("speed-fast-{i}"),
            z,
            r,
            bg,
            [8.0; 4],
            1.0,
            br,
            Some(panel_rect),
        );
        b.push_text(
            format!("speed-fast-lbl-{i}"),
            z,
            RectPx::new(r.x, r.y + 7.0, r.width, 18.0),
            *lbl,
            FontRole::Ui,
            12.5,
            if active { 700 } else { 600 },
            fg,
            TextAlign::Center,
            Some(panel_rect),
        );
        b.push_hit(target, z, r, CursorHint::Pointer);
    }
    let custom_y = (panel_rect.y + 304.0).max(panel_rect.y + panel_rect.height - 68.0);
    let custom_r = RectPx::new(cx, custom_y, cw, 50.0);
    b.push_solid(
        "speed-custom-card",
        z,
        custom_r,
        card_bg,
        [12.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "speed-custom-lbl",
        z,
        RectPx::new(custom_r.x + 14.0, custom_r.y + 16.0, 92.0, 18.0),
        "Custom Speed",
        FontRole::Ui,
        12.5,
        600,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let slider_r = RectPx::new(custom_r.x + 114.0, custom_r.y + 13.0, cw - 190.0, 24.0);
    b.push_solid(
        "speed-slider-track",
        z,
        RectPx::new(slider_r.x, custom_r.y + 23.0, slider_r.width, 4.0),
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
    let snorm = ((state.speed - 0.1) / 3.9).clamp(0.0, 1.0) as f32;
    b.push_solid(
        "speed-slider-thumb",
        z,
        RectPx::new(
            slider_r.x + slider_r.width * snorm - 7.0,
            custom_r.y + 18.0,
            14.0,
            14.0,
        ),
        theme.accent,
        [7.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_hit(HitTarget::SpeedSlider, z, slider_r, CursorHint::Pointer);
    let val_badge = RectPx::new(custom_r.x + cw - 66.0, custom_r.y + 13.0, 54.0, 24.0);
    b.push_solid(
        "speed-custom-val-bg",
        z,
        val_badge,
        if is_light {
            theme.accent_dim
        } else {
            rgba(0, 242, 254, 0.08)
        },
        [6.0; 4],
        1.0,
        if is_light {
            theme.accent
        } else {
            rgba(0, 242, 254, 0.25)
        },
        Some(panel_rect),
    );
    b.push_text(
        "speed-custom-val",
        z,
        RectPx::new(val_badge.x, val_badge.y + 3.0, val_badge.width, 18.0),
        format!("{:.2}x", state.speed),
        FontRole::Mono,
        11.0,
        700,
        if is_light {
            theme.accent_text_on_dim()
        } else {
            rgba(0, 242, 254, 1.0)
        },
        TextAlign::Center,
        Some(panel_rect),
    );

    let content_bottom = (custom_r.y + custom_r.height + 18.0) - panel_rect.y;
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
            "speed-scroll-thumb",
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
