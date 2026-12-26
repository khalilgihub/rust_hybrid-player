use super::*;

pub(super) fn build_welcome_screen(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    main_w: f32,
    h: f32,
) {
    let mut taffy = TaffyTree::<()>::new();
    // Content area starts below titlebar
    let content_h = (h - TITLEBAR_HEIGHT).max(100.0);
    // Bottom padding matches main.css `.welcome-content`: 96px normal, 88px at max-h: 620px
    let pad_bottom = if bp.max_h_620 { 88.0 } else { 96.0 };
    // Gap between buttons row and recent pill: 12px normal, 8px at max-h: 620px
    let actions_gap = if bp.max_h_620 { 8.0 } else { 12.0 };
    // Button geometry: Open File `151x43` (`main.css:2522`, `130x37` at `max-h: 620`),
    // Open Link `142x45.5` (`main.css:2351,2510`, `125x40` at `max-h: 620`).
    let (btn_w, btn_h, link_btn_w, link_btn_h, btn_font) = if bp.max_h_620 {
        (130.0, 37.0, 125.0, 40.0, 14.0)
    } else {
        (151.0, 43.0, 142.0, 45.5, 15.0)
    };

    let open_file_node = taffy
        .new_leaf(Style {
            size: Size {
                width: length(btn_w),
                height: length(btn_h),
            },
            ..Default::default()
        })
        .unwrap();
    let open_link_node = taffy
        .new_leaf(Style {
            size: Size {
                width: length(link_btn_w),
                height: length(link_btn_h),
            },
            ..Default::default()
        })
        .unwrap();
    let actions_row = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(10.0),
                    height: zero(),
                },
                flex_shrink: 0.0,
                ..Default::default()
            },
            &[open_file_node, open_link_node],
        )
        .unwrap();

    // Recent files pill: omit when there are no recent files so no blank pill appears.
    let recent_count = state.recent_files.len().min(5);
    let recent_w = (main_w - 12.0).clamp(220.0, 440.0);
    let rec_pad = if bp.max_h_620 { 10.0 } else { 12.0 };
    let max_recent_h = if bp.max_h_620 {
        (h * 0.26).max(60.0)
    } else {
        (h * 0.32).min((h - 260.0).max(60.0)).max(60.0)
    };
    let recent_node = if recent_count > 0 {
        let content_h_rec = rec_pad * 2.0
            + 24.0
            + (recent_count as f32) * 34.0
            + ((recent_count.saturating_sub(1)) as f32) * 6.0;
        let recent_h = content_h_rec.min(max_recent_h);
        Some(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(recent_w),
                        height: length(recent_h),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };

    // Root: flex-col, align-center, justify FLEX_END (bottom), gap & padding-bottom match CSS
    let children_vec: Vec<_> = if let Some(rn) = recent_node {
        vec![actions_row, rn]
    } else {
        vec![actions_row]
    };
    let root = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::CENTER,
                justify_content: JustifyContent::FLEX_END,
                gap: Size {
                    width: length(0.0),
                    height: length(actions_gap),
                },
                size: Size {
                    width: length(main_w),
                    height: length(content_h),
                },
                padding: Rect {
                    bottom: length(pad_bottom),
                    ..Rect::zero()
                },
                ..Default::default()
            },
            &children_vec,
        )
        .unwrap();

    taffy
        .compute_layout(
            root,
            Size {
                width: AvailableSpace::Definite(main_w),
                height: AvailableSpace::Definite(content_h),
            },
        )
        .unwrap();

    let y_off = TITLEBAR_HEIGHT;
    let row_l = taffy.layout(actions_row).unwrap();
    let row_rect = RectPx::new(
        row_l.location.x,
        y_off + row_l.location.y,
        row_l.size.width,
        row_l.size.height,
    );
    b.push_hit(
        HitTarget::WelcomeContentSurface,
        ZIndex::WELCOME_SCREEN,
        row_rect,
        CursorHint::Default,
    );
    let of_l = taffy.layout(open_file_node).unwrap();
    let of_rect = RectPx::new(
        row_l.location.x + of_l.location.x,
        y_off + row_l.location.y + of_l.location.y,
        of_l.size.width,
        of_l.size.height,
    );
    let of_hover = is_hovered(state, &HitTarget::OpenFile);
    let of_icon_y = of_rect.y + (of_rect.height - 18.0) * 0.5;
    let of_txt_y = of_rect.y + (of_rect.height - 20.0) * 0.5;
    let of_lbl_w = 68.0 * (btn_font / 15.0);
    let of_start_x = of_rect.x + (of_rect.width - (18.0 + 8.0 + of_lbl_w)) * 0.5;
    b.push_solid(
        "btnOpenFile-bg",
        ZIndex::WELCOME_SCREEN,
        of_rect,
        if of_hover {
            theme.accent_hover
        } else {
            theme.accent
        },
        [12.0; 4],
        0.0,
        [0.0; 4],
        None,
    );
    b.push_svg(
        "btnOpenFile-icon",
        ZIndex::WELCOME_SCREEN,
        SvgId::WelcomeOpenFile,
        SvgVariant::Default,
        RectPx::new(of_start_x, of_icon_y, 18.0, 18.0),
        [255; 4],
        None,
    );
    b.push_text(
        "btnOpenFile-label",
        ZIndex::WELCOME_SCREEN,
        RectPx::new(of_start_x + 26.0, of_txt_y, of_lbl_w + 16.0, 20.0),
        "Open File",
        FontRole::Ui,
        btn_font,
        600,
        [1.0; 4],
        TextAlign::Left,
        None,
    );
    b.push_hit(
        HitTarget::OpenFile,
        ZIndex::WELCOME_SCREEN,
        of_rect,
        CursorHint::Pointer,
    );

    let ol_l = taffy.layout(open_link_node).unwrap();
    let ol_rect = RectPx::new(
        row_l.location.x + ol_l.location.x,
        y_off + row_l.location.y + ol_l.location.y,
        ol_l.size.width,
        ol_l.size.height,
    );
    // `.btn-open-link` (`main.css:2351-2375`): always navy translucent gradient + ice-blue border/text
    let ol_hover = is_hovered(state, &HitTarget::OpenLink);
    b.push_gradient(
        "btnOpenLink-bg",
        ZIndex::WELCOME_SCREEN,
        ol_rect,
        if ol_hover {
            rgba(16, 32, 64, 0.96)
        } else {
            rgba(11, 26, 53, 0.90)
        },
        if ol_hover {
            rgba(11, 22, 45, 0.95)
        } else {
            rgba(9, 18, 36, 0.92)
        },
        180.0,
        [12.0; 4],
        1.0,
        if ol_hover {
            rgba(167, 214, 255, 0.52)
        } else {
            rgba(144, 188, 255, 0.36)
        },
        None,
    );
    let ol_fg = rgba(238, 246, 255, 0.96);
    let ol_icon_y = ol_rect.y + (ol_rect.height - 18.0) * 0.5;
    let ol_txt_y = ol_rect.y + (ol_rect.height - 20.0) * 0.5;
    let ol_lbl_w = 72.0 * (btn_font / 15.0);
    let ol_start_x = ol_rect.x + (ol_rect.width - (18.0 + 8.0 + ol_lbl_w)) * 0.5;
    b.push_svg(
        "btnOpenLink-icon",
        ZIndex::WELCOME_SCREEN,
        SvgId::WelcomeOpenLink,
        SvgVariant::Default,
        RectPx::new(ol_start_x, ol_icon_y, 18.0, 18.0),
        rgba_f32_to_u8(ol_fg),
        None,
    );
    b.push_text(
        "btnOpenLink-label",
        ZIndex::WELCOME_SCREEN,
        RectPx::new(ol_start_x + 26.0, ol_txt_y, ol_lbl_w + 16.0, 20.0),
        "Open Link",
        FontRole::Ui,
        btn_font,
        600,
        ol_fg,
        TextAlign::Left,
        None,
    );
    b.push_hit(
        HitTarget::OpenLink,
        ZIndex::WELCOME_SCREEN,
        ol_rect,
        CursorHint::Pointer,
    );

    // Recent files pill (hidden when no recent files)
    if let Some(recent_node) = recent_node {
        let rec_l = taffy.layout(recent_node).unwrap();
        let rec_box = RectPx::new(
            rec_l.location.x,
            y_off + rec_l.location.y,
            rec_l.size.width,
            rec_l.size.height,
        );
        // Outer capsule (`main.css:2386-2389`): var(--bg-glass-heavy), blur(8px), border 1px rgba(255,255,255,0.08)
        let mut rec_glass = GlassRect::new(
            rec_box.x,
            rec_box.y,
            rec_box.width,
            rec_box.height,
            14.0,
            theme.mode,
        )
        .with_backdrop_rule(CssBackdropRule::WelcomeRecent, theme.mode);
        let rec_border = if theme.mode == hybrid_shaders::ThemeMode::Light {
            rgba(0, 0, 0, 0.08)
        } else {
            rgba(255, 255, 255, 0.08)
        };
        rec_glass.border_color_0 = rec_border;
        rec_glass.border_color_1 = rec_border;
        rec_glass.border_color_2 = rec_border;
        rec_glass.shadow_blur = 0.0;
        rec_glass.shadow_color = [0.0; 4];
        b.push_custom_glass(
            "welcome-recent-bg",
            ZIndex::WELCOME_SCREEN,
            rec_glass,
            Some(CssBackdropRule::WelcomeRecent),
            None,
        );
        b.push_hit(
            HitTarget::WelcomeContentSurface,
            ZIndex::WELCOME_SCREEN,
            rec_box,
            CursorHint::Default,
        );
        let is_light = theme.mode == hybrid_shaders::ThemeMode::Light;
        if recent_count > 0 {
            let heading_col = if is_light {
                rgba(26, 26, 46, 0.88)
            } else {
                rgba(234, 240, 255, 0.88)
            };
            b.push_text(
                "recent-header",
                ZIndex::WELCOME_SCREEN,
                RectPx::new(
                    rec_box.x + rec_pad,
                    rec_box.y + rec_pad,
                    (rec_box.width - rec_pad * 2.0).max(40.0),
                    16.0,
                ),
                "RECENTLY PLAYED",
                FontRole::Ui,
                12.0,
                700,
                heading_col,
                TextAlign::Left,
                Some(rec_box),
            );
            for (i, item) in state.recent_files.iter().take(recent_count).enumerate() {
                let row_rect = RectPx::new(
                    rec_box.x + rec_pad,
                    rec_box.y + rec_pad + 24.0 + (i as f32) * 40.0,
                    (rec_box.width - rec_pad * 2.0).max(40.0),
                    34.0,
                );
                if row_rect.y + row_rect.height > rec_box.y + rec_box.height + 0.5 {
                    break;
                }
                let row_hover = is_hovered(state, &HitTarget::RecentFile(i));
                let row_bg = match (is_light, row_hover) {
                    (true, false) => rgba(0, 0, 0, 0.04),
                    (true, true) => rgba(0, 0, 0, 0.08),
                    (false, false) => rgba(255, 255, 255, 0.03),
                    (false, true) => rgba(255, 255, 255, 0.11),
                };
                let row_fg = match (is_light, row_hover) {
                    (true, false) => rgba8(0x1a, 0x1a, 0x2e, 255),
                    (true, true) => [0.0, 0.0, 0.0, 1.0],
                    (false, false) => rgba(236, 241, 255, 0.90),
                    (false, true) => [1.0, 1.0, 1.0, 1.0],
                };
                b.push_solid(
                    format!("recent-item-bg-{i}"),
                    ZIndex::WELCOME_SCREEN,
                    row_rect,
                    row_bg,
                    [8.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(rec_box),
                );
                b.push_svg(
                    format!("recent-play-{i}"),
                    ZIndex::WELCOME_SCREEN,
                    SvgId::WelcomeRecentPlay,
                    SvgVariant::Default,
                    RectPx::new(row_rect.x + 12.0, row_rect.y + 9.0, 16.0, 16.0),
                    rgba_f32_to_u8(row_fg),
                    Some(rec_box),
                );
                b.push_text(
                    format!("recent-title-{i}"),
                    ZIndex::WELCOME_SCREEN,
                    RectPx::new(
                        row_rect.x + 38.0,
                        row_rect.y + 7.0,
                        row_rect.width - 48.0,
                        20.0,
                    ),
                    item.name.clone(),
                    FontRole::Ui,
                    13.0,
                    500,
                    row_fg,
                    TextAlign::Left,
                    Some(rec_box),
                );
                b.push_hit(
                    HitTarget::RecentFile(i),
                    ZIndex::WELCOME_SCREEN,
                    row_rect,
                    CursorHint::Pointer,
                );
            }
        }
    }
}
