use super::super::*;
use super::eq_preset_label;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_equalizer_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    is_light: bool,
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    z: i32,
    panel_rect: RectPx,
    header_h: f32,
    compact_modal_body_cp: FrameCheckpoint,
) {
    let preset_r = RectPx::new(
        panel_rect.x + 23.0,
        panel_rect.y + 85.0,
        panel_rect.width - 46.0,
        36.0,
    );
    let preset_hovered = b.is_hovered(HitTarget::EqPresetSelect);
    b.push_solid(
        "eq-preset-bg",
        z,
        preset_r,
        theme.bg_secondary,
        [8.0; 4],
        1.0,
        if preset_hovered {
            theme.border_focus
        } else {
            theme.border_color
        },
        Some(panel_rect),
    );
    b.push_text(
        "eq-preset-label",
        z,
        RectPx::new(
            preset_r.x + 12.0,
            preset_r.y + 8.0,
            preset_r.width - 40.0,
            20.0,
        ),
        eq_preset_label(state.equalizer.preset),
        FontRole::Ui,
        13.0,
        500,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    b.push_svg(
        "eq-preset-chevron",
        z,
        SvgId::BgPickerChevron,
        SvgVariant::Default,
        RectPx::new(
            preset_r.x + preset_r.width - 26.0,
            preset_r.y + 10.0,
            16.0,
            16.0,
        ),
        rgba_f32_to_u8(theme.text_secondary),
        Some(panel_rect),
    );
    b.push_hit(HitTarget::EqPresetSelect, z, preset_r, CursorHint::Pointer);
    b.push_solid(
        "eq-preset-divider",
        z,
        RectPx::new(panel_rect.x, panel_rect.y + 137.0, panel_rect.width, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );

    let band_labels = [
        "31Hz", "62Hz", "125Hz", "250Hz", "500Hz", "1K", "2K", "4K", "8K", "16K",
    ];
    let band_gap = 8.0_f32;
    let band_w = ((panel_rect.width - 46.0 - 9.0 * band_gap) / 10.0).max(20.0);
    let tracks_top = panel_rect.y + 191.0;
    let track_h = if bp.max_h_620 {
        (panel_rect.height - 259.0).clamp(80.0, 120.0)
    } else {
        (panel_rect.height - 279.0).clamp(140.0, 264.0)
    };
    let track_bg = theme.border_focus;
    for (idx, freq_lbl) in band_labels.iter().enumerate() {
        let col_x = panel_rect.x + 23.0 + (idx as f32) * (band_w + band_gap);
        let db = state.equalizer.bands.get(idx).copied().unwrap_or(0.0);
        let db_text = if db.abs() < 0.05 {
            "0 dB".to_string()
        } else if (db - db.round()).abs() < 0.05 {
            format!("{:+.0} dB", db.round())
        } else {
            format!("{db:+.1} dB")
        };
        b.push_text(
            format!("eq-val-{idx}"),
            z,
            RectPx::new(col_x, tracks_top - 22.0, band_w, 18.0),
            db_text,
            FontRole::Mono,
            11.0,
            700,
            theme.text_primary,
            TextAlign::Center,
            Some(panel_rect),
        );
        let track_x = col_x + (band_w - 6.0) * 0.5;
        let track_top = tracks_top + 10.0;
        let track_len = (track_h - 20.0).max(16.0);
        let srect = RectPx::new(col_x + 4.0, tracks_top, band_w - 8.0, track_h);
        b.push_solid(
            format!("eq-band-{idx}"),
            z,
            RectPx::new(track_x, track_top, 6.0, track_len),
            track_bg,
            [3.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        // Thumb position (-12 dB bottom .. +12 dB top) & accent fill bar from 0 dB center
        let norm = ((db + 12.0) / 24.0).clamp(0.0, 1.0) as f32;
        let center_y = track_top + 0.5 * track_len;
        let thumb_center_y = track_top + (1.0 - norm) * track_len;
        let fill_top = center_y.min(thumb_center_y);
        let fill_h = (center_y - thumb_center_y).abs();
        if fill_h > 1.0 {
            b.push_solid(
                format!("eq-band-fill-{idx}"),
                z,
                RectPx::new(track_x, fill_top, 6.0, fill_h),
                theme.accent,
                [3.0; 4],
                0.0,
                [0.0; 4],
                Some(panel_rect),
            );
        }
        let thumb_y = thumb_center_y - 8.0;
        b.push_solid(
            format!("eq-thumb-{idx}"),
            z,
            RectPx::new(col_x + (band_w - 16.0) * 0.5, thumb_y, 16.0, 16.0),
            theme.accent,
            [8.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
        b.push_hit(HitTarget::EqBandSlider(idx), z, srect, CursorHint::Grab);
        b.push_text(
            format!("eq-freq-{idx}"),
            z,
            RectPx::new(col_x, tracks_top + track_h + 6.0, band_w, 18.0),
            *freq_lbl,
            FontRole::Ui,
            11.0,
            600,
            theme.text_secondary,
            TextAlign::Center,
            Some(panel_rect),
        );
    }

    let footer_y =
        (tracks_top + track_h + 28.0).max(panel_rect.y + panel_rect.height - 62.0);
    b.push_solid(
        "eq-footer-divider",
        z,
        RectPx::new(panel_rect.x, footer_y, panel_rect.width, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    let reset_r = RectPx::new(
        panel_rect.x + panel_rect.width - 98.0,
        footer_y + 12.0,
        76.0,
        32.0,
    );
    let reset_hovered = b.is_hovered(HitTarget::EqReset);
    b.push_solid(
        "eq-reset-bg",
        z,
        reset_r,
        if reset_hovered {
            if is_light {
                rgba(0, 0, 0, 0.08)
            } else {
                rgba(255, 255, 255, 0.08)
            }
        } else {
            pill_idle_bg
        },
        [8.0; 4],
        1.0,
        pill_idle_border,
        Some(panel_rect),
    );
    b.push_text(
        "eq-reset-label",
        z,
        RectPx::new(reset_r.x, reset_r.y + 6.0, reset_r.width, 20.0),
        "Reset",
        FontRole::Ui,
        12.0,
        600,
        theme.text_primary,
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(HitTarget::EqReset, z, reset_r, CursorHint::Pointer);

    let content_bottom = footer_y + 62.0 - panel_rect.y;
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
            "eq-scroll-thumb",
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
