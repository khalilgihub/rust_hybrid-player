use super::*;

pub(super) fn build_titlebar(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    main_w: f32,
) {
    let mut taffy = TaffyTree::<()>::new();
    let btn_w = bp.titlebar_btn_width();

    let brand_node = taffy
        .new_leaf(Style {
            size: Size {
                width: length(20.0),
                height: length(20.0),
            },
            margin: Rect {
                left: length(14.0),
                right: length(10.0),
                top: zero(),
                bottom: zero(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        })
        .unwrap();

    let title_measured_w = measure_text_width(
        &state.window_title,
        FontRole::Display,
        12.0,
        600,
        0.3,
        state.font_config,
    );
    let max_title_w =
        (main_w - 44.0 - btn_w * 3.0 - if state.is_live_stream { 58.0 } else { 12.0 }).max(40.0);
    let title_node = taffy
        .new_leaf(Style {
            flex_grow: if state.is_live_stream { 0.0 } else { 1.0 },
            flex_shrink: 1.0,
            size: Size {
                width: if state.is_live_stream {
                    length(title_measured_w.min(max_title_w))
                } else {
                    auto()
                },
                height: length(20.0),
            },
            min_size: Size {
                width: length(40.0),
                height: length(20.0),
            },
            ..Default::default()
        })
        .unwrap();

    let live_node = if state.is_live_stream {
        Some(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(44.0),
                        height: length(18.0),
                    },
                    margin: Rect {
                        left: length(8.0),
                        right: length(8.0),
                        top: zero(),
                        bottom: zero(),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };

    let live_spacer_node = if state.is_live_stream {
        Some(
            taffy
                .new_leaf(Style {
                    flex_grow: 1.0,
                    ..Default::default()
                })
                .unwrap(),
        )
    } else {
        None
    };

    let mut win_btns = Vec::new();
    for _ in 0..3 {
        win_btns.push(
            taffy
                .new_leaf(Style {
                    size: Size {
                        width: length(btn_w),
                        height: length(TITLEBAR_HEIGHT),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                })
                .unwrap(),
        );
    }

    let mut children = vec![brand_node, title_node];
    if let Some(ln) = live_node {
        children.push(ln);
    }
    if let Some(sn) = live_spacer_node {
        children.push(sn);
    }
    children.extend_from_slice(&win_btns);

    let root = taffy
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                size: Size {
                    width: length(main_w),
                    height: length(TITLEBAR_HEIGHT),
                },
                ..Default::default()
            },
            &children,
        )
        .unwrap();

    taffy
        .compute_layout(
            root,
            Size {
                width: AvailableSpace::Definite(main_w),
                height: AvailableSpace::Definite(TITLEBAR_HEIGHT),
            },
        )
        .unwrap();

    let tb_colors = theme.titlebar_colors(state.welcome_active, state.active_modal.is_some());
    let over_video_chrome = !state.welcome_active && state.active_modal.is_none();
    if over_video_chrome {
        // Subtle dark top gradient scrim for titlebar contrast over bright video scenes.
        b.push_gradient(
            "titlebar-top-scrim",
            ZIndex::TITLEBAR,
            RectPx::new(0.0, 0.0, main_w, TITLEBAR_HEIGHT + 16.0),
            rgba(0, 0, 0, 0.36),
            rgba(0, 0, 0, 0.0),
            180.0,
            [0.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
    } else if theme.mode == ThemeMode::Light {
        // Light theme flips titlebar ink to `#1a1a2e` over dark welcome/modal backdrops;
        // provide a light frosted strip so titlebar text & window controls stay >13:1 legible.
        b.push_solid(
            "titlebar-light-strip",
            ZIndex::TITLEBAR,
            RectPx::new(0.0, 0.0, main_w, TITLEBAR_HEIGHT),
            rgba(245, 247, 252, 0.94),
            [0.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
        b.push_solid(
            "titlebar-light-strip-border",
            ZIndex::TITLEBAR,
            RectPx::new(0.0, TITLEBAR_HEIGHT - 1.0, main_w, 1.0),
            rgba(0, 0, 0, 0.08),
            [0.0; 4],
            0.0,
            [0.0; 4],
            None,
        );
    }

    // Drag region stops before window buttons (`.titlebar` has `background: transparent` per main.css:160)
    let drag_w = (main_w - btn_w * 3.0).max(0.0);
    b.push_hit(
        HitTarget::TitlebarDrag,
        ZIndex::TITLEBAR,
        RectPx::new(0.0, 0.0, drag_w, TITLEBAR_HEIGHT),
        CursorHint::Default,
    );

    let brand_l = taffy.layout(brand_node).unwrap();
    if tb_colors.has_text_shadow {
        for (suffix, dx, dy, alpha) in [
            ("shadow-top", 0.0_f32, -0.75_f32, 180_u8),
            ("shadow-left", -0.75, 0.5, 195),
            ("shadow-right", 0.75, 0.5, 195),
            ("shadow", 0.0, 1.25, 235),
        ] {
            b.push_svg(
                format!("titlebar-brand-mark-{suffix}"),
                ZIndex::TITLEBAR,
                SvgId::BrandMarkTitlebar,
                SvgVariant::Default,
                RectPx::new(brand_l.location.x + dx, brand_l.location.y + dy, 20.0, 20.0),
                [0, 0, 0, alpha],
                None,
            );
        }
    }
    b.push_svg(
        "titlebar-brand-mark",
        ZIndex::TITLEBAR,
        SvgId::BrandMarkTitlebar,
        SvgVariant::Default,
        RectPx::new(brand_l.location.x, brand_l.location.y, 20.0, 20.0),
        rgba_f32_to_u8(theme.accent),
        None,
    );

    let title_l = taffy.layout(title_node).unwrap();
    let title_rect = RectPx::new(
        title_l.location.x,
        title_l.location.y,
        title_l.size.width,
        20.0,
    );
    if tb_colors.has_text_shadow {
        for (shadow_id, dx, dy, alpha) in [
            ("titlebar-title-shadow-top", 0.0_f32, -0.75_f32, 0.72_f32),
            ("titlebar-title-shadow-left", -0.75, 0.5, 0.78),
            ("titlebar-title-shadow-right", 0.75, 0.5, 0.78),
            ("titlebar-title-shadow", 0.0, 1.25, 0.94),
        ] {
            b.push_text_spaced(
                shadow_id,
                ZIndex::TITLEBAR,
                RectPx::new(
                    title_rect.x + dx,
                    title_rect.y + dy,
                    title_rect.width,
                    title_rect.height,
                ),
                state.window_title.clone(),
                FontRole::Display,
                12.0,
                600,
                0.3,
                [0.0, 0.0, 0.0, alpha],
                TextAlign::Left,
                None,
            );
        }
    }
    b.push_text_spaced(
        "titlebar-title",
        ZIndex::TITLEBAR,
        title_rect,
        state.window_title.clone(),
        FontRole::Display,
        12.0,
        600,
        0.3,
        tb_colors.title_fg,
        TextAlign::Left,
        None,
    );

    if let Some(ln) = live_node {
        let ll = taffy.layout(ln).unwrap();
        let lrect = RectPx::new(ll.location.x, ll.location.y, ll.size.width, ll.size.height);
        let live_light_chrome = state.theme == ThemeMode::Light && !over_video_chrome;
        b.push_solid(
            "titlebar-live-badge",
            ZIndex::TITLEBAR,
            lrect,
            if live_light_chrome {
                rgba(185, 28, 28, 0.12)
            } else {
                rgba(239, 68, 68, 0.16)
            },
            [4.0; 4],
            1.0,
            if live_light_chrome {
                rgba(185, 28, 28, 0.45)
            } else {
                rgba(239, 68, 68, 0.55)
            },
            None,
        );
        b.push_text(
            "titlebar-live-text",
            ZIndex::TITLEBAR,
            lrect,
            "LIVE",
            FontRole::Display,
            10.0,
            700,
            if live_light_chrome {
                theme.ytdlp_error
            } else {
                rgba8(0xf8, 0x71, 0x71, 255)
            },
            TextAlign::Center,
            None,
        );
    }

    let max_svg = match state.window_maximize_state {
        WindowMaximizeState::Restored => SvgId::TitlebarMaximizeSquare,
        WindowMaximizeState::Maximized => SvgId::TitlebarRestoreStacked,
        WindowMaximizeState::Fullscreen => SvgId::TitlebarExitFullscreenMonitor,
    };
    let btn_specs = [
        (
            "btnMinimize",
            SvgId::TitlebarMinimize,
            HitTarget::TitlebarMinimize,
        ),
        ("btnMaximize", max_svg, HitTarget::TitlebarMaximize),
        ("btnClose", SvgId::TitlebarClose, HitTarget::TitlebarClose),
    ];
    let btn_tint = rgba_f32_to_u8(tb_colors.btn_fg);
    for (i, (id, svg, target)) in btn_specs.into_iter().enumerate() {
        let bl = taffy.layout(win_btns[i]).unwrap();
        let rect = RectPx::new(bl.location.x, bl.location.y, bl.size.width, bl.size.height);
        let hovered = is_hovered(state, &target);
        if hovered {
            let hover_bg = if target == HitTarget::TitlebarClose {
                rgba8(0xe8, 0x11, 0x23, 255)
            } else if over_video_chrome {
                rgba(0, 0, 0, 0.52)
            } else if state.theme == ThemeMode::Light {
                rgba(0, 0, 0, 0.08)
            } else {
                rgba(255, 255, 255, 0.16)
            };
            b.push_solid(
                format!("{id}-hover"),
                ZIndex::TITLEBAR,
                rect,
                hover_bg,
                [0.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
        let svg_rect = RectPx::new(
            rect.x + (rect.width - 12.0) * 0.5,
            rect.y + 12.0,
            12.0,
            12.0,
        );
        // Parity with Electron `.titlebar-btn` (`main.css:271-299`): the button surface is
        // transparent at rest, so no rounded dark backing is drawn here. Legibility over bright
        // video comes from the multi-directional icon halo & drop shadow below.
        if tb_colors.has_text_shadow && !(hovered && target == HitTarget::TitlebarClose) {
            for (suffix, dx, dy, alpha) in [
                ("shadow-top", 0.0_f32, -0.75_f32, 180_u8),
                ("shadow-left", -0.75, 0.5, 195),
                ("shadow-right", 0.75, 0.5, 195),
                ("shadow", 0.0, 1.25, 235),
            ] {
                b.push_svg(
                    format!("{id}-{suffix}"),
                    ZIndex::TITLEBAR,
                    svg,
                    SvgVariant::Default,
                    RectPx::new(
                        svg_rect.x + dx,
                        svg_rect.y + dy,
                        svg_rect.width,
                        svg_rect.height,
                    ),
                    [0, 0, 0, alpha],
                    None,
                );
            }
        }
        let icon_tint = if hovered && target == HitTarget::TitlebarClose {
            [255, 255, 255, 255]
        } else {
            btn_tint
        };
        b.push_svg(
            id,
            ZIndex::TITLEBAR,
            svg,
            SvgVariant::Default,
            svg_rect,
            icon_tint,
            None,
        );
        b.push_hit(target, ZIndex::TITLEBAR, rect, CursorHint::Default);
    }
}
