use super::*;

fn blend_opaque_over(bg: [f32; 4], fg: [f32; 4]) -> [f32; 4] {
    let a = fg[3].clamp(0.0, 1.0);
    [
        bg[0] * (1.0 - a) + fg[0] * a,
        bg[1] * (1.0 - a) + fg[1] * a,
        bg[2] * (1.0 - a) + fg[2] * a,
        1.0,
    ]
}

#[allow(clippy::too_many_arguments)]
fn draw_playlist_row_content(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    orig_idx: usize,
    display_num: usize,
    title: &str,
    row_rect: RectPx,
    clip_rect: RectPx,
    z: i32,
    is_floating: bool,
    row_hovered: bool,
    rm_hovered: bool,
) {
    let is_active = state.playlist.current_index == Some(orig_idx);
    let id_prefix = if is_floating {
        "playlist-drag-float"
    } else {
        "playlist-row"
    };

    if is_floating {
        // Sharp Edge lifted card: soft drop shadow, opaque surface, crisp 2px border, straight 3px accent bar
        b.push_gradient(
            format!("{id_prefix}-shadow-bottom"),
            z,
            RectPx::new(
                row_rect.x,
                row_rect.y + row_rect.height,
                row_rect.width,
                10.0,
            ),
            rgba(0, 0, 0, 0.42),
            rgba(0, 0, 0, 0.0),
            180.0,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
        b.push_gradient(
            format!("{id_prefix}-shadow-top"),
            z,
            RectPx::new(row_rect.x, row_rect.y - 5.0, row_rect.width, 5.0),
            rgba(0, 0, 0, 0.0),
            rgba(0, 0, 0, 0.28),
            180.0,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
        let fill = if is_active {
            blend_opaque_over(theme.bg_secondary, theme.accent_dim)
        } else {
            blend_opaque_over(theme.bg_secondary, theme.bg_tertiary)
        };
        b.push_solid(
            format!("{id_prefix}-bg-{orig_idx}"),
            z,
            row_rect,
            fill,
            [2.0; 4],
            1.0,
            with_alpha(theme.text_primary, 0.14),
            Some(clip_rect),
        );
    } else if is_active || row_hovered {
        b.push_solid(
            format!("{id_prefix}-{orig_idx}"),
            z,
            row_rect,
            if is_active {
                theme.accent_dim
            } else {
                theme.bg_tertiary
            },
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
    }

    if is_active {
        b.push_solid(
            format!("{id_prefix}-accent-{orig_idx}"),
            z,
            RectPx::new(row_rect.x, row_rect.y, 3.0, row_rect.height),
            theme.accent,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
    }

    // Left wider 3-dot + 3-bar drag grip handle
    let grip_rect = RectPx::new(
        row_rect.x + 8.0,
        row_rect.y + 5.0,
        28.0,
        row_rect.height - 10.0,
    );
    let grip_hovered = !is_floating && b.is_hovered(HitTarget::PlaylistDragHandle(orig_idx));
    if is_active || grip_hovered {
        b.push_solid(
            format!("{id_prefix}-grip-bg-{orig_idx}"),
            z,
            grip_rect,
            with_alpha(theme.text_primary, if grip_hovered { 0.10 } else { 0.06 }),
            [5.0; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
    }
    let grip_color = if is_active {
        theme.accent
    } else if grip_hovered || row_hovered {
        theme.text_secondary
    } else {
        with_alpha(theme.text_tertiary, 0.78)
    };
    let gx = grip_rect.x + 4.5;
    let gy = grip_rect.y + (grip_rect.height - 11.4) * 0.5;
    for row_i in 0..3 {
        let ry = gy + (row_i as f32) * 4.5;
        b.push_solid(
            format!("{id_prefix}-grip-dot-{orig_idx}-{row_i}"),
            z,
            RectPx::new(gx, ry, 2.4, 2.4),
            grip_color,
            [0.6; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
        b.push_solid(
            format!("{id_prefix}-grip-bar-{orig_idx}-{row_i}"),
            z,
            RectPx::new(gx + 4.2, ry, 14.8, 2.4),
            grip_color,
            [0.7; 4],
            0.0,
            [0.0; 4],
            Some(clip_rect),
        );
    }

    // Track index or 3-bar equalizer icon for the active track
    let idx_x = row_rect.x + 41.0;
    if is_active {
        let eq_y_bottom = row_rect.y + (row_rect.height + 11.0) * 0.5;
        let phase = state.anim.playlist_eq_phase * std::f32::consts::TAU;
        let bar_ratios = if state.playing && state.motion_profile != MotionProfile::Reduced {
            [
                0.42 + 0.52 * (0.5 + 0.5 * phase.sin()),
                0.45 + 0.55 * (0.5 + 0.5 * (phase + 2.1).sin()),
                0.38 + 0.55 * (0.5 + 0.5 * (phase + 4.2).sin()),
            ]
        } else {
            [0.62, 1.0, 0.52]
        };
        for (bi, ratio) in bar_ratios.into_iter().enumerate() {
            let bh = (12.0 * ratio).clamp(3.0, 12.0);
            b.push_solid(
                format!("{id_prefix}-eq-{orig_idx}-{bi}"),
                z,
                RectPx::new(idx_x + (bi as f32) * 4.2, eq_y_bottom - bh, 2.5, bh),
                theme.accent,
                [1.0; 4],
                0.0,
                [0.0; 4],
                Some(clip_rect),
            );
        }
    } else {
        b.push_text(
            format!("{id_prefix}-index-{orig_idx}"),
            z,
            RectPx::new(idx_x - 2.0, row_rect.y + 10.0, 22.0, 18.0),
            format!("{}", display_num),
            FontRole::Mono,
            11.5,
            400,
            theme.text_tertiary,
            TextAlign::Left,
            Some(clip_rect),
        );
    }

    b.push_text(
        format!("{id_prefix}-title-{orig_idx}"),
        z,
        RectPx::new(
            row_rect.x + 60.0,
            row_rect.y + 10.0,
            (row_rect.width - 92.0).max(20.0),
            19.0,
        ),
        title.to_string(),
        FontRole::Ui,
        13.0,
        if is_active { 600 } else { 400 },
        if is_active {
            theme.text_primary
        } else {
            theme.text_secondary
        },
        TextAlign::Left,
        Some(clip_rect),
    );

    let rm_rect = RectPx::new(
        row_rect.x + row_rect.width - 30.0,
        row_rect.y + (row_rect.height - 22.0) * 0.5,
        22.0,
        22.0,
    );
    if row_hovered || is_active || is_floating {
        if rm_hovered && !is_floating {
            b.push_solid(
                format!("{id_prefix}-remove-bg-{orig_idx}"),
                z + 1,
                rm_rect,
                with_alpha(theme.accent, 0.16),
                [5.0; 4],
                0.0,
                [0.0; 4],
                Some(clip_rect),
            );
        }
        b.push_svg(
            format!("{id_prefix}-remove-{orig_idx}"),
            z + 1,
            SvgId::ModalCloseSubtitle,
            SvgVariant::Default,
            RectPx::new(rm_rect.x + 6.0, rm_rect.y + 6.0, 10.0, 10.0),
            rgba_f32_to_u8(if rm_hovered && !is_floating {
                theme.accent
            } else {
                theme.text_tertiary
            }),
            Some(clip_rect),
        );
    }

    if !is_floating {
        b.push_hit_clipped(
            HitTarget::PlaylistRow(orig_idx),
            z,
            row_rect,
            clip_rect,
            CursorHint::Pointer,
        );
        b.push_hit_clipped(
            HitTarget::PlaylistDragHandle(orig_idx),
            z + 1,
            grip_rect,
            clip_rect,
            CursorHint::Grab,
        );
        // Only register the remove hit target when the remove button is visible so
        // clicking near the right edge of an unhovered row never deletes it blindly.
        if row_hovered || is_active {
            b.push_hit_clipped(
                HitTarget::PlaylistRowRemove(orig_idx),
                z + 1,
                rm_rect,
                clip_rect,
                CursorHint::Pointer,
            );
        }
    }
}

pub(super) fn build_playlist_sidebar(
    b: &mut FrameBuilder,
    state: &UiState,
    _bp: &BreakpointState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
) -> VirtualSlice {
    let pw = state.playlist.effective_width(w);
    let px = (w - pw).max(0.0);
    let panel_rect = RectPx::new(px, 0.0, pw, h);

    // Opaque sidebar surface + `box-shadow: -12px 0 32px rgba(0,0,0,0.35)` (`playlist.css:1-28`)
    let shadow_w = 32.0_f32.min(px);
    if shadow_w > 1.0 {
        b.push_gradient(
            "playlist-sidebar-shadow",
            ZIndex::PLAYLIST_SIDEBAR,
            RectPx::new(px - shadow_w, 0.0, shadow_w, h),
            rgba(0, 0, 0, 0.0),
            rgba(0, 0, 0, 0.28),
            90.0,
            [0.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
    }
    b.push_solid(
        "playlist-sidebar",
        ZIndex::PLAYLIST_SIDEBAR,
        panel_rect,
        theme.bg_secondary,
        [0.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    b.push_hit(
        HitTarget::PlaylistSurface,
        ZIndex::PLAYLIST_SIDEBAR,
        panel_rect,
        CursorHint::Default,
    );
    let resize_active = state.playlist.resizing || b.is_hovered(HitTarget::PlaylistResizeHandle);
    b.push_solid(
        "playlist-sidebar-border",
        ZIndex::PLAYLIST_SIDEBAR + 2,
        RectPx::new(px, 0.0, if resize_active { 2.0 } else { 1.0 }, h),
        if resize_active {
            theme.accent
        } else {
            theme.border_color
        },
        [0.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    b.push_hit(
        HitTarget::PlaylistResizeHandle,
        ZIndex::PLAYLIST_SIDEBAR + 2,
        RectPx::new(
            (px - 2.5).max(0.0),
            TITLEBAR_HEIGHT,
            5.0,
            (h - TITLEBAR_HEIGHT).max(0.0),
        ),
        CursorHint::ResizeEw,
    );

    // Header (height 36px, left `>` close icon + `"Playlist"`, matching `playlist.css:45-83` & golden PNG)
    let close_rect = RectPx::new(px + 12.0, 4.0, 28.0, 28.0);
    let close_hovered = b.is_hovered(HitTarget::PlaylistClose);
    if close_hovered {
        b.push_solid(
            "btnClosePlaylist-bg",
            ZIndex::PLAYLIST_SIDEBAR,
            close_rect,
            theme.bg_tertiary,
            [6.0; 4],
            0.0,
            [0.0; 4],
            Some(panel_rect),
        );
    }
    b.push_svg(
        "btnClosePlaylist",
        ZIndex::PLAYLIST_SIDEBAR,
        SvgId::PlaylistClose,
        SvgVariant::Default,
        RectPx::new(close_rect.x + 6.0, close_rect.y + 6.0, 16.0, 16.0),
        rgba_f32_to_u8(if close_hovered {
            theme.text_primary
        } else {
            theme.text_secondary
        }),
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::PlaylistClose,
        ZIndex::PLAYLIST_SIDEBAR,
        close_rect,
        CursorHint::Pointer,
    );
    let hdr_rect = RectPx::new(px + 46.0, 8.0, pw - 60.0, 20.0);
    b.push_text(
        "playlist-header",
        ZIndex::PLAYLIST_SIDEBAR,
        hdr_rect,
        "Playlist",
        FontRole::Display,
        13.0,
        600,
        theme.text_primary,
        TextAlign::Left,
        Some(panel_rect),
    );
    b.push_solid(
        "playlist-header-divider",
        ZIndex::PLAYLIST_SIDEBAR,
        RectPx::new(px, 36.0, pw, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );

    // 4 borderless toolbar icon buttons (36x36, `padding: 6px 16px`, `gap: 6px`)
    let repeat_variant = if state.repeat == RepeatMode::One {
        SvgVariant::RepeatOne
    } else {
        SvgVariant::Default
    };
    let tools = [
        (
            "btnAddToPlaylist",
            SvgId::PlaylistAddFiles,
            SvgVariant::Default,
            HitTarget::PlaylistAddFiles,
            false,
            18.0,
            18.0,
        ),
        (
            "btnShufflePlaylist",
            SvgId::PlaylistShuffle,
            SvgVariant::Default,
            HitTarget::PlaylistShuffle,
            state.shuffle,
            18.0,
            18.0,
        ),
        (
            "btnRepeatPlaylist",
            SvgId::PlaylistRepeat,
            repeat_variant,
            HitTarget::PlaylistRepeat,
            state.repeat != RepeatMode::None,
            22.0,
            11.0,
        ),
        (
            "btnClearPlaylist",
            SvgId::PlaylistClear,
            SvgVariant::Default,
            HitTarget::PlaylistClear,
            false,
            18.0,
            18.0,
        ),
    ];
    for (i, (id, svg, variant, target, active, sw, sh)) in tools.into_iter().enumerate() {
        let bx = px + 16.0 + (i as f32) * 42.0;
        let brect = RectPx::new(bx, 43.0, 36.0, 36.0);
        let hovered = b.is_hovered(target.clone());
        if active || hovered {
            b.push_solid(
                format!("{id}-bg"),
                ZIndex::PLAYLIST_SIDEBAR,
                brect,
                if active {
                    theme.accent_dim
                } else {
                    theme.bg_tertiary
                },
                [8.0; 4],
                0.0,
                [0.0; 4],
                Some(panel_rect),
            );
        }
        b.push_svg(
            id,
            ZIndex::PLAYLIST_SIDEBAR,
            svg,
            variant,
            RectPx::new(
                brect.x + (brect.width - sw) * 0.5,
                brect.y + (brect.height - sh) * 0.5,
                sw,
                sh,
            ),
            if active {
                rgba_f32_to_u8(theme.accent)
            } else if hovered {
                rgba_f32_to_u8(theme.text_primary)
            } else {
                rgba_f32_to_u8(theme.text_secondary)
            },
            Some(panel_rect),
        );
        b.push_hit(target, ZIndex::PLAYLIST_SIDEBAR, brect, CursorHint::Pointer);
    }
    b.push_solid(
        "playlist-toolbar-divider",
        ZIndex::PLAYLIST_SIDEBAR,
        RectPx::new(px, 85.0, pw, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );

    // Search input (y: 94, h: 34)
    let search_rect = RectPx::new(px + 16.0, 94.0, (pw - 32.0).max(40.0), 34.0);
    draw_text_input_box(
        b,
        state,
        theme,
        "playlist-search",
        ZIndex::PLAYLIST_SIDEBAR,
        search_rect,
        theme.bg_tertiary,
        theme.border_color,
        8.0,
        10.0,
        13.0,
        "Search playlist...",
        FocusedTextField::PlaylistSearch,
        HitTarget::PlaylistSearch,
        Some(panel_rect),
    );

    b.push_solid(
        "playlist-search-divider",
        ZIndex::PLAYLIST_SIDEBAR,
        RectPx::new(px, 136.0, pw, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );

    // Virtualized playlist viewport with Parting Wave drag reorder + Sharp Edge floating row
    let list_y = 138.0;
    let footer_h = 36.0;
    let list_h = (h - list_y - footer_h).max(40.0);
    let list_rect = RectPx::new(px + 1.0, list_y, (pw - 1.0).max(40.0), list_h);
    let slice = state.playlist.virtual_window(list_h);
    let filtered = state.playlist.filtered_items();
    let slots = state.playlist.visual_slots(&filtered);
    let is_dragging = state.playlist.drag_orig_idx.is_some();

    for vis_idx in slice.start_index..slice.end_index {
        if let Some((slot_idx, slot_orig)) = slots.get(vis_idx) {
            let base_y =
                list_y + (*slot_idx as f32) * PLAYLIST_ITEM_HEIGHT - state.playlist.scroll_top_px;
            if let Some(orig_idx) = *slot_orig {
                if let Some(item) = state.playlist.items.get(orig_idx) {
                    let offset_y = state
                        .playlist
                        .row_offsets_y
                        .get(orig_idx)
                        .copied()
                        .unwrap_or(0.0);
                    let row_rect =
                        RectPx::new(list_rect.x, base_y + offset_y, list_rect.width, 39.0);
                    let row_hovered = !is_dragging
                        && (b.is_hovered(HitTarget::PlaylistRow(orig_idx))
                            || b.is_hovered(HitTarget::PlaylistDragHandle(orig_idx))
                            || b.is_hovered(HitTarget::PlaylistRowRemove(orig_idx)));
                    let rm_hovered =
                        !is_dragging && b.is_hovered(HitTarget::PlaylistRowRemove(orig_idx));
                    draw_playlist_row_content(
                        b,
                        state,
                        theme,
                        orig_idx,
                        *slot_idx + 1,
                        &item.name,
                        row_rect,
                        list_rect,
                        ZIndex::PLAYLIST_SIDEBAR,
                        false,
                        row_hovered,
                        rm_hovered,
                    );
                }
            } else {
                // Clean recessed landing pocket (no dashed border)
                let pocket_rect = RectPx::new(
                    list_rect.x + 4.0,
                    base_y + 1.0,
                    (list_rect.width - 8.0).max(20.0),
                    37.0,
                );
                let pocket_fill = if theme.mode == ThemeMode::Oled {
                    rgba(255, 255, 255, 0.08)
                } else {
                    rgba(0, 0, 0, 0.28)
                };
                let pocket_border = if theme.mode == ThemeMode::Oled {
                    with_alpha(theme.accent, 0.45)
                } else {
                    with_alpha(theme.accent, 0.28)
                };
                b.push_solid(
                    "playlist-drop-pocket",
                    ZIndex::PLAYLIST_SIDEBAR,
                    pocket_rect,
                    pocket_fill,
                    [4.0; 4],
                    1.0,
                    pocket_border,
                    Some(list_rect),
                );
                b.push_gradient(
                    "playlist-drop-pocket-inset",
                    ZIndex::PLAYLIST_SIDEBAR,
                    RectPx::new(pocket_rect.x, pocket_rect.y, pocket_rect.width, 6.0),
                    rgba(0, 0, 0, 0.34),
                    rgba(0, 0, 0, 0.0),
                    180.0,
                    [4.0, 4.0, 0.0, 0.0],
                    0.0,
                    [0.0; 4],
                    Some(list_rect),
                );
            }
        }
    }

    if let Some(drag_orig) = state.playlist.drag_orig_idx {
        if let Some(item) = state.playlist.items.get(drag_orig) {
            let float_y = (state.playlist.drag_pointer_y - state.playlist.drag_grab_offset_y)
                .clamp(list_y - 4.0, list_y + list_h - 35.0);
            let float_rect = RectPx::new(
                (list_rect.x - 2.0).max(0.0),
                float_y,
                list_rect.width + 4.0,
                39.0,
            );
            let float_clip = RectPx::new(
                (panel_rect.x - 4.0).max(0.0),
                list_y - 8.0,
                panel_rect.width + 8.0,
                list_h + 16.0,
            );
            let display_num = state
                .playlist
                .drag_target_vis_pos
                .map(|p| p + 1)
                .unwrap_or(drag_orig + 1);
            draw_playlist_row_content(
                b,
                state,
                theme,
                drag_orig,
                display_num,
                &item.name,
                float_rect,
                float_clip,
                ZIndex::PLAYLIST_SIDEBAR + 6,
                true,
                true,
                false,
            );
        }
    }

    if state.playlist.items.is_empty() {
        let cy = list_rect.y + (list_rect.height - 96.0).max(16.0) * 0.45;
        b.push_svg(
            "playlist-empty-icon",
            ZIndex::PLAYLIST_SIDEBAR,
            SvgId::PlaylistEmptyList,
            SvgVariant::Default,
            RectPx::new(list_rect.x + (list_rect.width - 40.0) * 0.5, cy, 40.0, 40.0),
            rgba_f32_to_u8(with_alpha(theme.text_tertiary, 0.72)),
            Some(list_rect),
        );
        b.push_text(
            "playlist-empty-title",
            ZIndex::PLAYLIST_SIDEBAR,
            RectPx::new(list_rect.x + 16.0, cy + 50.0, list_rect.width - 32.0, 20.0),
            "Playlist is empty",
            FontRole::Ui,
            13.5,
            600,
            theme.text_secondary,
            TextAlign::Center,
            Some(list_rect),
        );
        b.push_text(
            "playlist-empty-hint",
            ZIndex::PLAYLIST_SIDEBAR,
            RectPx::new(list_rect.x + 16.0, cy + 72.0, list_rect.width - 32.0, 18.0),
            "Drop files or click + to add",
            FontRole::Ui,
            12.0,
            400,
            theme.text_tertiary,
            TextAlign::Center,
            Some(list_rect),
        );
    } else if filtered.is_empty() {
        let cy = list_rect.y + (list_rect.height - 48.0).max(16.0) * 0.45;
        b.push_text(
            "playlist-no-matches-title",
            ZIndex::PLAYLIST_SIDEBAR,
            RectPx::new(list_rect.x + 16.0, cy, list_rect.width - 32.0, 20.0),
            "No matches",
            FontRole::Ui,
            13.5,
            600,
            theme.text_secondary,
            TextAlign::Center,
            Some(list_rect),
        );
        b.push_text(
            "playlist-no-matches-hint",
            ZIndex::PLAYLIST_SIDEBAR,
            RectPx::new(list_rect.x + 16.0, cy + 22.0, list_rect.width - 32.0, 18.0),
            "Try a different search",
            FontRole::Ui,
            12.0,
            400,
            theme.text_tertiary,
            TextAlign::Center,
            Some(list_rect),
        );
    }

    let total_list_h = (filtered.len() as f32) * PLAYLIST_ITEM_HEIGHT;
    if total_list_h > list_rect.height + 0.5 {
        let track_r = RectPx::new(
            list_rect.x + list_rect.width - 6.0,
            list_rect.y + 3.0,
            4.0,
            (list_rect.height - 6.0).max(20.0),
        );
        let max_scroll = (total_list_h - list_rect.height).max(1.0);
        let thumb_h =
            ((list_rect.height / total_list_h) * track_r.height).clamp(24.0, track_r.height);
        let thumb_y = track_r.y
            + (state.playlist.scroll_top_px.clamp(0.0, max_scroll) / max_scroll)
                * (track_r.height - thumb_h);
        b.push_solid(
            "playlist-scroll-thumb",
            ZIndex::PLAYLIST_SIDEBAR + 1,
            RectPx::new(track_r.x, thumb_y, track_r.width, thumb_h),
            with_alpha(theme.text_tertiary, 0.35),
            [2.0; 4],
            0.0,
            [0.0; 4],
            Some(list_rect),
        );
    }

    // Sidebar footer (`border-top`, `"0 items"` / `"N items"` / `"N of M items"`, matching `playlist.css:254-261`, `playlist.js`)
    let footer_y = (h - 36.0).max(list_y);
    b.push_solid(
        "playlist-footer-divider",
        ZIndex::PLAYLIST_SIDEBAR,
        RectPx::new(px, footer_y, pw, 1.0),
        theme.border_color,
        [0.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    let count = filtered.len();
    let total = state.playlist.items.len();
    let total_label = if total == 1 {
        "1 item".to_string()
    } else {
        format!("{total} items")
    };
    let count_label = if !state.playlist.search_query.trim().is_empty() {
        format!("{count} of {total_label}")
    } else {
        total_label
    };
    b.push_text(
        "playlist-footer-count",
        ZIndex::PLAYLIST_SIDEBAR,
        RectPx::new(px + 16.0, footer_y + 9.0, pw - 32.0, 18.0),
        count_label,
        FontRole::Ui,
        12.0,
        400,
        theme.text_tertiary,
        TextAlign::Left,
        Some(panel_rect),
    );

    slice
}
