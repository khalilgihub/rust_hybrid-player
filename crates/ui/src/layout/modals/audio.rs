use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_audio_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    is_light: bool,
    card_bg: [f32; 4],
    card_border: [f32; 4],
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    audio_extra_h: f32,
    z: i32,
    panel_rect: RectPx,
    header_h: f32,
    compact_modal_body_cp: FrameCheckpoint,
) {
    let cx = panel_rect.x + 19.0;
    let cw = panel_rect.width - 38.0;
    // Card 1: ANIME PRESET (fit-content left-aligned pills)
    let c1 = RectPx::new(cx, panel_rect.y + 83.0, cw, 84.0);
    b.push_solid(
        "audio-card-1",
        z,
        c1,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "audio-preset-hdr",
        z,
        RectPx::new(c1.x + 14.0, c1.y + 11.0, 220.0, 16.0),
        "ANIME PRESET (SUBS / DUBS)",
        FontRole::Ui,
        10.0,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let subs_w = 174.0_f32.min((cw - 36.0) * 0.56);
    let dubs_w = 132.0_f32.min((cw - 36.0) - subs_w);
    let r_subs = RectPx::new(c1.x + 14.0, c1.y + 37.0, subs_w, 32.0);
    let r_dubs = RectPx::new(c1.x + 22.0 + subs_w, c1.y + 37.0, dubs_w, 32.0);
    let current_audio_opt = state
        .audio_tracks
        .iter()
        .find(|t| t.selected)
        .or_else(|| state.audio_tracks.first());
    let (is_jap_audio, is_eng_audio) = current_audio_opt
        .map(|t| {
            let mt = hybrid_core::tracks::MediaTrack {
                id: t.id,
                lang: t.lang.clone(),
                title: t.label.clone(),
                selected: t.selected,
                external: t.external,
            };
            (
                hybrid_core::tracks::is_japanese_track(&mt),
                hybrid_core::tracks::is_english_track(&mt),
            )
        })
        .unwrap_or((false, false));

    for (id, r, lbl, tgt, active) in [
        (
            "audio-subs",
            r_subs,
            "Subs (Japanese + Subtitles)",
            HitTarget::AudioPresetSubs,
            is_jap_audio,
        ),
        (
            "audio-dubs",
            r_dubs,
            "Dubs (English Voice)",
            HitTarget::AudioPresetDubs,
            is_eng_audio,
        ),
    ] {
        let hovered = b.is_hovered(tgt.clone());
        b.push_solid(
            format!("{id}-bg"),
            z,
            r,
            if active {
                theme.accent_dim
            } else if hovered {
                if is_light {
                    rgba(0, 0, 0, 0.08)
                } else {
                    rgba(255, 255, 255, 0.09)
                }
            } else {
                pill_idle_bg
            },
            [8.0; 4],
            1.0,
            if active {
                theme.accent
            } else {
                pill_idle_border
            },
            Some(panel_rect),
        );
        b.push_text(
            format!("{id}-lbl"),
            z,
            RectPx::new(r.x + 6.0, r.y + 7.0, r.width - 12.0, 18.0),
            lbl,
            FontRole::Ui,
            11.0,
            600,
            if active {
                theme.accent_text_on_dim()
            } else {
                theme.text_primary
            },
            TextAlign::Center,
            Some(panel_rect),
        );
        b.push_hit(tgt, z, r, CursorHint::Pointer);
    }

    // Card 2: VOICE / AUDIO TRACK
    let c2 = RectPx::new(cx, panel_rect.y + 177.0, cw, 78.0 + audio_extra_h);
    b.push_solid(
        "audio-card-2",
        z,
        c2,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "audio-trk-hdr",
        z,
        RectPx::new(c2.x + 14.0, c2.y + 11.0, 200.0, 16.0),
        "VOICE / AUDIO TRACK",
        FontRole::Ui,
        10.0,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    if state.audio_tracks.is_empty() {
        b.push_text_italic(
            "audio-trk-msg",
            z,
            RectPx::new(c2.x + 14.0, c2.y + 38.0, cw - 28.0, 18.0),
            "No audio tracks found",
            FontRole::Ui,
            12.0,
            400,
            theme.text_secondary,
            TextAlign::Left,
            Some(panel_rect),
        );
    } else {
        let start_x = c2.x + 14.0;
        let max_tx = c2.x + c2.width - 14.0;
        let max_tw = (max_tx - start_x).max(70.0);
        let mut tx = start_x;
        let mut ty = c2.y + 34.0;
        for (idx, trk) in state.audio_tracks.iter().enumerate() {
            let lbl = if trk.label.is_empty() {
                format!("Track {}", trk.id)
            } else {
                trk.label.clone()
            };
            let lbl_w =
                measure_text_width(&lbl, FontRole::Ui, 11.0, 600, 0.0, state.font_config);
            let tw = (lbl_w + 22.0).clamp(64.0, max_tw.min(190.0));
            if tx > start_x && tx + tw > max_tx {
                tx = start_x;
                ty += 36.0;
            }
            let tr = RectPx::new(tx, ty, tw, 30.0);
            b.push_solid(
                format!("audio-trk-pill-{idx}"),
                z,
                tr,
                if trk.selected {
                    theme.accent_dim
                } else {
                    pill_idle_bg
                },
                [8.0; 4],
                1.0,
                if trk.selected {
                    theme.accent
                } else {
                    pill_idle_border
                },
                Some(panel_rect),
            );
            b.push_text(
                format!("audio-trk-lbl-{idx}"),
                z,
                RectPx::new(tr.x + 6.0, tr.y + 6.0, tr.width - 12.0, 18.0),
                lbl,
                FontRole::Ui,
                11.5,
                600,
                if trk.selected {
                    theme.accent_text_on_dim()
                } else {
                    theme.text_primary
                },
                TextAlign::Center,
                Some(tr),
            );
            b.push_hit(
                HitTarget::AudioTrackSelect(trk.id),
                z,
                tr,
                CursorHint::Pointer,
            );
            tx += tw + 6.0;
        }
    }

    // Card 3: AUDIO SYNC
    let c3 = RectPx::new(cx, panel_rect.y + 265.0 + audio_extra_h, cw, 82.0);
    b.push_solid(
        "audio-card-3",
        z,
        c3,
        card_bg,
        [14.0; 4],
        1.0,
        card_border,
        Some(panel_rect),
    );
    b.push_text(
        "audio-sync-hdr",
        z,
        RectPx::new(c3.x + 14.0, c3.y + 12.0, 140.0, 16.0),
        "AUDIO SYNC",
        FontRole::Ui,
        10.0,
        700,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let sync_gap = 8.0_f32;
    let bw = (cw - 28.0 - 3.0 * sync_gap) / 4.0;
    let delay_ms = (state.audio_delay_secs * 1000.0).round() as i32;
    let btns = [
        ("-100ms", -100, false),
        (&format!("{delay_ms}ms") as &str, 0, true),
        ("+100ms", 100, false),
        ("Reset", 0, false),
    ];
    for (i, (lbl, step, is_val)) in btns.into_iter().enumerate() {
        let r = RectPx::new(
            c3.x + 14.0 + (i as f32) * (bw + sync_gap),
            c3.y + 38.0,
            bw,
            30.0,
        );
        b.push_solid(
            format!("audio-sync-btn-{i}"),
            z,
            r,
            if is_val {
                theme.accent_dim
            } else {
                pill_idle_bg
            },
            [if is_val { 6.0 } else { 8.0 }; 4],
            if is_val { 0.0 } else { 1.0 },
            if is_val { [0.0; 4] } else { pill_idle_border },
            Some(panel_rect),
        );
        b.push_text(
            format!("audio-sync-lbl-{i}"),
            z,
            RectPx::new(r.x, r.y + 6.0, r.width, 18.0),
            lbl.to_string(),
            FontRole::Mono,
            11.0,
            600,
            if is_val {
                // High-contrast ink for WCAG AA >= 4.5:1 on accent_dim badge
                if is_light {
                    theme.text_primary
                } else {
                    rgba(224, 244, 255, 1.0)
                }
            } else {
                theme.text_primary
            },
            TextAlign::Center,
            Some(panel_rect),
        );
        if !is_val {
            b.push_hit(HitTarget::AudioDelayStep(step), z, r, CursorHint::Pointer);
        }
    }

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
            "audio-scroll-thumb",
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
