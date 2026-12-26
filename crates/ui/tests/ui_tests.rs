use std::collections::HashSet;

use hybrid_core::db::{HistoryEntry, PlaylistItemEntry};
use hybrid_core::equalizer::{EqualizerPreset, EQ_BAND_COUNT};
use hybrid_core::shortcuts::{SHORTCUT_CATALOG, VALID_SCREENSHOT_MOUSE_BUTTONS};
use hybrid_shaders::{
    ChameleonSkin, CssBackdropRule, QualityTier, ThemeMode, WelcomeBackgroundKind,
};
use hybrid_ui::a11y::{A11Y_MODAL_ID, A11Y_ROOT_ID};
use hybrid_ui::fonts::{FontRole, TextEngine, BUNDLED_FONT_DATA};
use hybrid_ui::icons::{SvgRasterizer, SvgVariant};
use hybrid_ui::motion::{
    evaluate_keyframe, ElasticRegion, ElasticVolumeSpring, KeyframeId, MotionProfile,
};
use hybrid_ui::primitives::{BreakpointState, HitTarget};
use hybrid_ui::state::{
    AbLoopState, CarouselMode, DropdownKind, FocusedTextField, ModalId, PlaylistUiState,
    RecordingIndicatorMode, ToastAction, ToastItem, ToastKind, TrackOption, UiState,
    BG_CONTROLS_CATALOG, HOVER_TOOLTIP_DELAY_SECS, PLAYLIST_ITEM_HEIGHT, PLAYLIST_OVERSCAN_ROWS,
    PLAYLIST_VIRTUALIZE_THRESHOLD,
};
use hybrid_ui::svg_catalog::SvgId;
use hybrid_ui::tokens::{ChameleonTokens, FontConfig, ThemeTokens, ZIndex};
use hybrid_ui::HybridUi;

#[test]
fn bundled_fonts_load_measure_rasterize_and_fallback() {
    assert_eq!(BUNDLED_FONT_DATA.len(), 6);
    let mut engine = TextEngine::new();
    assert!(
        engine.bundled_face_count() >= 6,
        "expected >= 6 bundled faces loaded, got {}",
        engine.bundled_face_count()
    );
    assert!(engine.has_family("Sora"));
    assert!(engine.has_family("IBM Plex Sans"));

    let branded = FontConfig {
        brand_font_enabled: true,
    };
    assert_eq!(branded.display_family(), "Sora Local");
    assert_eq!(branded.ui_family(), "IBM Plex Sans Local");
    assert_eq!(branded.mono_family(), "Consolas");

    let fallback = FontConfig {
        brand_font_enabled: false,
    };
    assert_eq!(fallback.display_family(), "Segoe UI");
    assert_eq!(fallback.ui_family(), "Segoe UI");
    assert_eq!(fallback.mono_family(), "Consolas");

    let m = engine.measure(
        "Hybrid Player",
        28.0,
        35.0,
        None,
        FontRole::Display,
        700,
        branded,
    );
    assert!(m.width > 40.0 && m.height >= 35.0 && m.line_count == 1);

    let glyphs = engine.rasterize(
        "Hybrid",
        18.0,
        22.0,
        None,
        FontRole::Ui,
        500,
        [255, 255, 255, 255],
        branded,
    );
    assert!(!glyphs.is_empty());
    assert!(glyphs.iter().any(|g| g.data.iter().any(|&b| b > 0)));
}

#[test]
fn all_67_svgs_parse_and_rasterize_and_use_brand_mark() {
    assert_eq!(SvgId::MAIN_UI_COUNT, 75);
    assert_eq!(SvgId::COMPANION_AUTH_COUNT, 3);
    assert_eq!(SvgId::ALL.len(), 78);

    // Titlebar uses dotted-triangle brand-mark.svg geometry, NOT brand-lockup.svg
    let titlebar_brand = SvgId::BrandMarkTitlebar.raw_svg();
    assert!(!titlebar_brand.contains("brand-lockup"));
    assert!(titlebar_brand.contains("<circle"));

    let mut rast = SvgRasterizer::new();
    for &svg in &SvgId::ALL {
        let tree = rast
            .parse_tree(svg, SvgVariant::Default, [255, 255, 255, 255])
            .unwrap_or_else(|e| panic!("failed parsing SVG {svg:?}: {e}"));
        assert!(tree.size().width() > 0.0 && tree.size().height() > 0.0);

        let img = rast
            .rasterize(svg, SvgVariant::Default, 24, 24, [255, 255, 255, 255])
            .unwrap_or_else(|e| panic!("failed rasterizing SVG {svg:?}: {e}"));
        assert_eq!(img.rgba.len(), 24 * 24 * 4);
        assert!(
            img.rgba.chunks_exact(4).any(|px| px[3] > 0),
            "SVG {svg:?} produced completely transparent raster"
        );
    }
    assert_eq!(rast.cache_len(), 78);

    // Cache hit does not duplicate entry
    let _ = rast.rasterize(
        SvgId::CtrlPlay,
        SvgVariant::Default,
        24,
        24,
        [255, 255, 255, 255],
    );
    assert_eq!(rast.cache_len(), 78);

    // Stateful variants render cleanly and differ from default
    let r_def = rast
        .rasterize(
            SvgId::CtrlRepeat,
            SvgVariant::Default,
            24,
            24,
            [255, 255, 255, 255],
        )
        .unwrap();
    let r_one = rast
        .rasterize(
            SvgId::CtrlRepeat,
            SvgVariant::RepeatOne,
            24,
            24,
            [255, 255, 255, 255],
        )
        .unwrap();
    assert_ne!(r_def.rgba, r_one.rgba);

    let ab_def = rast
        .rasterize(
            SvgId::CtrlAbLoop,
            SvgVariant::Default,
            24,
            24,
            [255, 255, 255, 255],
        )
        .unwrap();
    let ab_a = rast
        .rasterize(
            SvgId::CtrlAbLoop,
            SvgVariant::AbLoopA,
            24,
            24,
            [255, 255, 255, 255],
        )
        .unwrap();
    let ab_ab = rast
        .rasterize(
            SvgId::CtrlAbLoop,
            SvgVariant::AbLoopAb,
            24,
            24,
            [255, 255, 255, 255],
        )
        .unwrap();
    assert_ne!(ab_def.rgba, ab_a.rgba);
    assert_ne!(ab_a.rgba, ab_ab.rgba);
}

#[test]
fn theme_tokens_accent_derivation_light_context_flips_and_chameleon() {
    let dark = ThemeTokens::for_mode(ThemeMode::Dark);
    let oled = ThemeTokens::for_mode(ThemeMode::Oled);
    let light = ThemeTokens::for_mode(ThemeMode::Light);

    assert_eq!(dark.glass_blur_px, 20.0);
    assert_eq!(oled.glass_blur_px, 25.0);
    assert_eq!(light.glass_blur_px, 20.0);

    // Always-dark Obsidian Volume OSD in light mode
    assert!(light.volume_osd_bg[0] < 0.1 && light.volume_osd_bg[3] > 0.8);
    assert_eq!(light.volume_osd_fg, [1.0, 1.0, 1.0, 1.0]);

    // Light-mode titlebar context flip (video playback = white fg + shadow; welcome/modal = dark text)
    let tb_video = light.titlebar_colors(false, false);
    assert_eq!(tb_video.title_fg, [1.0, 1.0, 1.0, 1.0]);
    assert!(tb_video.has_text_shadow);

    let tb_welcome = light.titlebar_colors(true, false);
    assert_eq!(tb_welcome.title_fg, light.text_primary);
    assert!(!tb_welcome.has_text_shadow);

    let tb_modal = light.titlebar_colors(false, true);
    assert_eq!(tb_modal.title_fg, light.text_primary);
    assert!(!tb_modal.has_text_shadow);

    // Accent derivation matches `_lighten(hex, 15)` (+38 per channel) & `--accent-dim` `0x4D`
    let themed = dark.clone().with_accent_hex("#38bdf8");
    assert_eq!(themed.accent_rgb, [0x38, 0xbd, 0xf8]);
    assert!((themed.accent_hover[0] - (0x38 + 38) as f32 / 255.0).abs() < 1e-5);
    assert!((themed.accent_hover[1] - (0xbd + 38) as f32 / 255.0).abs() < 1e-5);
    assert!((themed.accent_hover[2] - 1.0).abs() < 1e-5);
    assert!((themed.accent_dim[3] - 0x4D as f32 / 255.0).abs() < 1e-5);

    // Chameleon skins (`settings.css:1388-1459`)
    let faulty = ChameleonTokens::resolve(WelcomeBackgroundKind::Faulty, &dark, false, false);
    assert_eq!(faulty.skin, ChameleonSkin::Faulty);
    assert!(faulty.uses_monospace_body);
    assert!(faulty.has_sweep_overlay);
    assert_eq!(faulty.panel_blur_px, Some(4.0));

    let low_dither = ChameleonTokens::resolve(WelcomeBackgroundKind::Dither, &dark, true, false);
    assert_eq!(low_dither.panel_blur_px, None);

    // Backdrop rule catalog check
    let spec = CssBackdropRule::RecordingIndicator.spec(ThemeMode::Dark);
    assert_eq!(spec.blur_px, 32.0);
    assert!((spec.saturation - 1.9).abs() < 1e-5);
    assert!(
        CssBackdropRule::TitlebarNone
            .spec(ThemeMode::Dark)
            .is_none_override
    );
}

#[test]
fn motion_profiles_all_40_keyframes_and_elastic_volume_spring() {
    assert_eq!(MotionProfile::Balanced.fast_ms(), 120.0);
    assert_eq!(MotionProfile::Reduced.fast_ms(), 90.0);
    assert_eq!(MotionProfile::Showcase.slow_ms(), 360.0);

    assert_eq!(KeyframeId::ALL.len(), 40);
    let mut companion_count = 0usize;
    for &kf in &KeyframeId::ALL {
        if kf.is_companion_auth() {
            companion_count += 1;
        }
        for t in [0.0_f32, 0.5, 1.0] {
            let s = evaluate_keyframe(kf, t, MotionProfile::Balanced);
            assert!(s.opacity.is_finite() && s.scale_x.is_finite() && s.rotate_deg.is_finite());
        }
    }
    assert_eq!(companion_count, 2);

    // Elastic volume spring drag left & right + damped snap-back settlement
    let mut spring = ElasticVolumeSpring::default();
    let vol_left = spring.handle_drag(50.0, 100.0, 180.0, false);
    assert_eq!(vol_left, 0);
    assert_eq!(spring.region, ElasticRegion::Left);
    assert!(spring.transforms(80.0).btn_volume_translate_x < 0.0);

    let vol_right = spring.handle_drag(260.0, 100.0, 180.0, false);
    assert_eq!(vol_right, 100);
    assert_eq!(spring.region, ElasticRegion::Right);
    assert!(spring.overflow > 0.0 && spring.overflow <= ElasticVolumeSpring::MAX_OVERFLOW);

    let tx = spring.transforms(80.0);
    assert!(
        tx.scale_x > 1.0 && tx.volume_value_translate_x > 0.0 && tx.time_display_translate_x > 0.0
    );

    spring.release();
    let mut steps = 0;
    while spring.step() && steps < 200 {
        steps += 1;
    }
    assert!(steps > 0 && steps < 200);
    assert_eq!(spring.overflow, 0.0);
    assert_eq!(spring.region, ElasticRegion::Middle);
}

#[test]
fn volume_drag_uses_inset_track_bounds_matching_the_drawn_thumb() {
    // The thumb is drawn on a track inset 4px from the slider rect on each
    // side (layout.rs). A pointer on the drawn right end must map to 100%, and
    // one on the drawn left end to 0%, or the slider feels offset by 4px.
    let mut spring = ElasticVolumeSpring::default();
    let rect_x = 100.0_f32;
    let rect_w = 80.0_f32;
    let track_left = rect_x + 4.0;
    let track_right = rect_x + rect_w - 4.0;

    assert_eq!(
        spring.handle_drag(track_left, track_left, track_right, false),
        0
    );
    assert_eq!(
        spring.handle_drag(track_right, track_left, track_right, false),
        100
    );
    assert_eq!(
        spring.handle_drag(
            (track_left + track_right) / 2.0,
            track_left,
            track_right,
            false
        ),
        50
    );
}

#[test]
fn responsive_breakpoints_and_hidden_screenshot_btn() {
    let bp_wide = BreakpointState::evaluate(1280.0, 720.0, false);
    assert_eq!(bp_wide.titlebar_btn_width(), 46.0);
    assert_eq!(bp_wide.ctrl_btn_size(), 40.0);
    assert_eq!(bp_wide.volume_slider_width(), 80.0);
    assert!(bp_wide.show_secondary_toggles());
    assert!(bp_wide.show_youtube_quality(true));
    assert!(!bp_wide.show_screenshot_btn());

    let bp_1150_pl = BreakpointState::evaluate(1100.0, 720.0, true);
    assert!(bp_1150_pl.max_w_1150_playlist);
    assert_eq!(bp_1150_pl.ctrl_btn_size(), 24.0);
    assert_eq!(bp_1150_pl.volume_slider_width(), 34.0);
    assert!(!bp_1150_pl.show_eq_and_subs());
    assert!(!bp_1150_pl.show_speed_btn());
    // Electron `controls.css:248-256` hides repeat/shuffle/A-B loop/lock/bg-settings
    // whenever the playlist drawer is open.
    assert!(!bp_1150_pl.show_secondary_toggles());

    // 1151-1280px playlist-open keeps every playback button, using the compact sizing tier.
    let bp_1200_pl = BreakpointState::evaluate(1200.0, 720.0, true);
    assert!(bp_1200_pl.max_w_1280_playlist);
    assert_eq!(bp_1200_pl.ctrl_btn_size(), 30.0);
    assert_eq!(bp_1200_pl.ctrl_play_btn_size(), 32.0);
    assert!(bp_1200_pl.show_eq_and_subs());
    assert!(bp_1200_pl.show_speed_btn());
    assert!(!bp_1200_pl.show_secondary_toggles());
    // The welcome screen keeps full-size controls: Electron hides `bgSettingsToggle` there,
    // so the remaining buttons already fit and must not be compacted.
    assert_eq!(bp_1200_pl.ctrl_btn_size_for(true), 40.0);
    assert_eq!(bp_1200_pl.ctrl_play_btn_size_for(true), 44.0);

    let bp_1281_pl = BreakpointState::evaluate(1281.0, 720.0, true);
    assert!(!bp_1281_pl.max_w_1280_playlist);
    assert_eq!(bp_1281_pl.ctrl_btn_size(), 40.0);

    let bp_860 = BreakpointState::evaluate(860.0, 600.0, false);
    assert!(bp_860.max_w_860 && bp_860.max_h_620);
    assert!(!bp_860.show_secondary_toggles());
    assert_eq!(bp_860.volume_slider_width(), 50.0);

    let bp_760 = BreakpointState::evaluate(760.0, 600.0, false);
    assert!(!bp_760.show_volume_value());
    assert!(!bp_760.show_audio_track());
    assert!(!bp_760.show_youtube_quality(true));

    let bp_640_pl = BreakpointState::evaluate(640.0, 360.0, true);
    assert_eq!(bp_640_pl.titlebar_btn_width(), 38.0);
    assert_eq!(bp_640_pl.playlist_width(), 320.0);
    assert!(!bp_640_pl.show_prev_next());
    assert!(!bp_640_pl.show_time_display());

    // Confirm #btnScreenshot is never emitted in playback controls frame
    let ui = HybridUi::new();
    let state = UiState {
        welcome_active: false,
        playing: true,
        ..Default::default()
    };
    let frame = ui.build_frame(&state);
    assert!(!frame.svg_quads.iter().any(|q| q.id == "btnScreenshot"));
}

#[test]
fn playlist_virtualization_threshold_and_layout_window() {
    let make_items = |n: usize| -> Vec<PlaylistItemEntry> {
        (0..n)
            .map(|i| PlaylistItemEntry {
                path: format!("C:/video/{i}.mp4"),
                name: format!("Track {i}"),
            })
            .collect()
    };

    let pl80 = PlaylistUiState {
        open: true,
        items: make_items(PLAYLIST_VIRTUALIZE_THRESHOLD),
        ..Default::default()
    };
    let s80 = pl80.virtual_window(400.0);
    assert!(!s80.is_virtualized);
    assert_eq!((s80.start_index, s80.end_index), (0, 80));

    let pl1000 = PlaylistUiState {
        open: true,
        items: make_items(1000),
        scroll_top_px: 40.0 * PLAYLIST_ITEM_HEIGHT,
        ..Default::default()
    };
    let s1000 = pl1000.virtual_window(400.0);
    assert!(s1000.is_virtualized);
    assert_eq!(s1000.total_height_px, 1000.0 * PLAYLIST_ITEM_HEIGHT);
    assert_eq!(s1000.start_index, 40 - PLAYLIST_OVERSCAN_ROWS);
    assert_eq!(s1000.end_index, 50 + PLAYLIST_OVERSCAN_ROWS);

    // Frame builder only emits visible virtualized rows
    let ui = HybridUi::new();
    let state = UiState {
        playlist: pl1000,
        ..Default::default()
    };
    let frame = ui.build_frame(&state);
    let emitted_rows = frame
        .hit_regions
        .iter()
        .filter(|h| matches!(h.target, HitTarget::PlaylistRow(_)))
        .count();
    assert!(emitted_rows < 40 && emitted_rows > 0);
}

#[test]
fn taffy_layouts_across_three_viewports_osds_bezel_carousel_and_7_modals() {
    let ui = HybridUi::new();

    // 1. Welcome & Playback across 1280x720, 900x600, 640x360
    for (vw, vh) in [(1280.0_f32, 720.0), (900.0, 600.0), (640.0, 360.0)] {
        let mut s = UiState {
            viewport_w: vw,
            viewport_h: vh,
            recent_files: vec![HistoryEntry {
                path: "C:/a.mp4".into(),
                name: "Demo.mp4".into(),
                duration: 90.0,
                timestamp: 10,
            }],
            ..Default::default()
        };
        let wf = ui.build_frame(&s);
        assert!(wf
            .hit_regions
            .iter()
            .any(|h| h.target == HitTarget::OpenFile));
        for h in &wf.hit_regions {
            assert!(h.rect.width > 0.0 && h.rect.height > 0.0);
            assert!(h.rect.x >= 0.0 && h.rect.x + h.rect.width <= vw + 1.0);
        }

        s.welcome_active = false;
        s.playing = true;
        let pf = ui.build_frame(&s);
        assert!(pf
            .hit_regions
            .iter()
            .any(|h| h.target == HitTarget::PlayPause));
        assert!(pf
            .hit_regions
            .iter()
            .any(|h| h.target == HitTarget::ProgressSeek));
    }

    // 2. Recording burst pill (top: 48, z: 54) vs Clip flush bezel tab (top: 0, h: 28, z: 2000, stop z: 2501)
    let mut rs = UiState {
        welcome_active: false,
        recording_indicator: RecordingIndicatorMode::BurstActive { count: 4 },
        ..Default::default()
    };
    let burst_f = ui.build_frame(&rs);
    let burst_glass = burst_f
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-burst-pill")
        .unwrap();
    assert_eq!(burst_glass.z_index, ZIndex::RECORDING_BURST_PILL);
    assert_eq!(burst_glass.glass.y, 48.0);

    rs.recording_indicator = RecordingIndicatorMode::ClipActive { elapsed_ds: 35 };
    let clip_f = ui.build_frame(&rs);
    let clip_glass = clip_f
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-clip-bezel-tab")
        .unwrap();
    assert_eq!(clip_glass.z_index, ZIndex::MODAL_OVERLAY);
    // Single glass notch shifted y=-1 with clip_rect.y=0 so no top border draws
    assert_eq!(clip_glass.glass.y, -1.0);
    assert_eq!(clip_glass.glass.height, 31.0);
    assert_eq!(clip_glass.clip_rect.unwrap().y, 0.0);
    let stop_hit = clip_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::RecordingStopClip)
        .unwrap();
    assert_eq!(stop_hit.z_index, ZIndex::RECORDING_STOP_BTN);
    assert_eq!(stop_hit.rect.width, 32.0); // 20x20 expanded by 6px each side

    // 3. Screenshot preview vs Delete/Restore Carousel + Notice
    rs.carousel_mode = CarouselMode::DeleteCarousel;
    rs.screenshot_notice = Some("Saved".into());
    rs.toasts.push(ToastItem {
        id: 1,
        kind: ToastKind::UpdateAvailable,
        message: "yt-dlp update".into(),
        version_tag: Some("2026.1".into()),
        downloading: false,
        ..Default::default()
    });
    let cf = ui.build_frame(&rs);
    assert!(cf
        .glass_panels
        .iter()
        .any(|g| g.id == "screenshot-carousel" && g.z_index == ZIndex::SCREENSHOT_CAROUSEL));
    assert!(cf
        .glass_panels
        .iter()
        .any(|g| g.id == "screenshot-notice" && g.z_index == ZIndex::SCREENSHOT_NOTICE));

    // 4. All 7 Modals + #bgAccordionPopover + 27 welcome controls + 53 shortcuts + AccessKit modal inertness
    assert_eq!(BG_CONTROLS_CATALOG.len(), 27);
    assert_eq!(SHORTCUT_CATALOG.len(), 53);
    assert_eq!(VALID_SCREENSHOT_MOUSE_BUTTONS, [-1, 1, 3, 4]);

    let mut ms = UiState {
        welcome_active: true,
        ..Default::default()
    };
    for modal in [
        ModalId::Equalizer,
        ModalId::Speed,
        ModalId::Subtitles,
        ModalId::Audio,
        ModalId::Settings,
        ModalId::NetworkStream,
        ModalId::BgSettings,
    ] {
        ms.open_modal(modal);
        if modal == ModalId::BgSettings {
            ms.bg_accordion_open = true;
        }
        let mf = ui.build_frame(&ms);
        assert!(mf
            .hit_regions
            .iter()
            .any(|h| h.target == HitTarget::ModalClose));

        // AccessKit modal inertness check: background controls excluded when modal is open;
        // focus tracks `focused_target` (e.g. NetworkStreamInput text field) or falls back to modal dialog.
        if modal == ModalId::NetworkStream {
            let focused_node = mf
                .a11y_tree
                .nodes
                .iter()
                .find(|(id, _)| *id == mf.a11y_tree.focus)
                .expect("focused node must exist in a11y tree");
            assert_eq!(focused_node.1.role(), accesskit::Role::TextInput);
        } else {
            assert_eq!(mf.a11y_tree.focus, A11Y_MODAL_ID);
        }
        let root_node = mf
            .a11y_tree
            .nodes
            .iter()
            .find(|(id, _)| *id == A11Y_ROOT_ID)
            .unwrap();
        assert_eq!(root_node.1.children(), &[A11Y_MODAL_ID]);

        if modal == ModalId::Equalizer {
            let eq_sliders = mf
                .hit_regions
                .iter()
                .filter(|h| matches!(h.target, HitTarget::EqBandSlider(_)))
                .count();
            assert_eq!(eq_sliders, EQ_BAND_COUNT);
            ms.set_eq_preset(EqualizerPreset::Rock);
            assert_ne!(ms.equalizer.bands, [0.0; EQ_BAND_COUNT]);
        }

        if modal == ModalId::Settings {
            assert_eq!(ms.filtered_shortcuts().len(), 53);
            // Verify AccessKit exposes the 53rd shortcut when scrolled to the bottom
            // (regression guard against legacy `.take(52)` truncation in `a11y.rs`).
            let mut scrolled_settings = ms.clone();
            scrolled_settings.viewport_h = 1600.0;
            scrolled_settings.modal_scroll_y = 10_000.0;
            scrolled_settings.shortcut_scroll_y = 10_000.0;
            let scrolled_f = ui.build_frame(&scrolled_settings);
            let last_shortcut = SHORTCUT_CATALOG.last().expect("catalog non-empty");
            assert!(
                scrolled_f.a11y_tree.nodes.iter().any(|(_, n)| n
                    .label()
                    .is_some_and(|l| l.starts_with(last_shortcut.label))),
                "Settings AccessKit tree must include the 53rd shortcut '{}'",
                last_shortcut.label
            );
            ms.shortcut_search_query = "mini player".into();
            let filtered_f = ui.build_frame(&ms);
            assert!(
                filtered_f
                    .hit_regions
                    .iter()
                    .any(|h| h.target == HitTarget::ShortcutRebind("toggle-mini-player".into()))
                    || ms
                        .filtered_shortcuts()
                        .iter()
                        .any(|(id, _, _, _)| *id == "toggle-mini-player"),
                "filtered_shortcuts must find toggle-mini-player"
            );
            ms.shortcut_search_query = "fullscreen".into();
            assert!(!ms.filtered_shortcuts().is_empty());
            ms.shortcut_search_query.clear();
        }

        if modal == ModalId::BgSettings {
            // Welcome content hidden while BgSettings drawer is open (main.css:2983-2986)
            assert!(!mf
                .hit_regions
                .iter()
                .any(|h| h.target == HitTarget::OpenFile));
            // Electron mounts a live preview only for the active/hovered accordion card
            // (settings.js `_mountAccordionPreview`). At rest just the selected effect's
            // canvas is present; other cards show their procedural CSS gradient only.
            let previews: Vec<_> = mf.shader_slots.iter().filter(|s| s.is_preview).collect();
            assert_eq!(previews.len(), 1);
            assert!(previews
                .iter()
                .all(|p| p.rect.width >= 400.0 && p.rect.height >= 240.0));
        }
    }

    // Check top-most z-index hit-test resolution
    let mut hz = UiState {
        welcome_active: true,
        ..Default::default()
    };
    hz.open_modal(ModalId::Speed);
    let hf = ui.build_frame(&hz);
    let corner_hit = ui.hit_test(&hf, 10.0, 10.0).unwrap();
    assert_eq!(corner_hit.z_index, ZIndex::MODAL_OVERLAY);
    let slider_hit = ui.hit_test(&hf, 640.0, 350.0).unwrap();
    assert_eq!(slider_hit.z_index, ZIndex::MODAL_OVERLAY + 1);

    // Ensure every BackdropRule / ZIndex layer is sane
    let unique_keys: HashSet<&'static str> = BG_CONTROLS_CATALOG.iter().map(|c| c.id).collect();
    assert_eq!(unique_keys.len(), 27);
}

#[test]
fn golden_parity_welcome_controls_modals_playlist_and_overlays() {
    let ui = HybridUi::new();

    // 1. Welcome screen shows bottom control bar (welcome button subset), bottom-aligned actions, in-flow #recentFiles container, transparent titlebar
    let ws = UiState::default();
    let wf = ui.build_frame(&ws);
    assert!(!wf.solid_rects.iter().any(|r| r.id == "titlebar-bg"));
    assert!(!wf.svg_quads.iter().any(|q| q.id == "welcome-logo"));
    assert!(!wf.text_runs.iter().any(|t| t.id == "welcome-title"));
    // Empty recent_files omits `.welcome-recent` pill; populated recent_files renders it.
    assert!(!wf.glass_panels.iter().any(|g| g.id == "welcome-recent-bg"));
    assert!(!wf.text_runs.iter().any(|t| t.id == "recent-header"));
    let mut ws_recent = UiState::default();
    ws_recent.recent_files.push(HistoryEntry {
        path: "C:/clip.mp4".into(),
        name: "clip.mp4".into(),
        duration: 120.0,
        timestamp: 1,
    });
    let wf_recent = ui.build_frame(&ws_recent);
    assert!(wf_recent
        .glass_panels
        .iter()
        .any(|g| g.id == "welcome-recent-bg"));
    assert!(wf_recent.text_runs.iter().any(|t| t.id == "recent-header"));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::OpenFile));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::OpenLink));
    // Welcome control bar visible with welcome-only right buttons
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::PlayPause));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::PlaylistToggle));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SettingsButton));
    assert!(wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::FullscreenToggle));
    assert!(!wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SpeedButton));
    assert!(!wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::EqualizerButton));
    assert!(!wf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::LockToggle));

    // At 640x360 welcome, BgSettingsToggle is hidden per controls.css:714
    let ws_narrow = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        ..Default::default()
    };
    let wfn = ui.build_frame(&ws_narrow);
    assert!(!wfn
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    assert!(wfn
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::PlaylistToggle));

    // 2. Settings modal opens at scroll_y = 0 showing Appearance / Behavior / Screenshots (NOT shortcuts)
    let mut ss = UiState::default();
    ss.open_modal(ModalId::Settings);
    let sf = ui.build_frame(&ss);
    assert!(sf.text_runs.iter().any(|t| t.text == "APPEARANCE"));
    assert!(sf.text_runs.iter().any(|t| t.text == "BEHAVIOR"));
    assert!(sf.text_runs.iter().any(|t| t.text == "SCREENSHOTS"));
    assert!(!sf
        .text_runs
        .iter()
        .any(|t| t.id.starts_with("shortcut-label-")));
    assert!(sf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SettingsThemeSelect));

    // Searching in Settings keeps all settings cards visible and filters shortcuts
    ss.shortcut_search_query = "fullscreen".into();
    ss.settings_scroll_y = 740.0;
    let sf_search = ui.build_frame(&ss);
    assert!(sf_search
        .text_runs
        .iter()
        .any(|t| t.id.starts_with("shortcut-label-")));

    // 3. Equalizer modal renders title, preset, 10 band labels + Reset
    let mut eqs = UiState::default();
    eqs.open_modal(ModalId::Equalizer);
    let eqf = ui.build_frame(&eqs);
    assert!(eqf.text_runs.iter().any(|t| t.text == "Audio Equalizer"));
    assert!(eqf.text_runs.iter().any(|t| t.text == "31Hz"));
    assert!(eqf.text_runs.iter().any(|t| t.text == "16K"));
    assert!(eqf.text_runs.iter().any(|t| t.text == "Reset"));

    // 4. Empty Playlist shows "Playlist" header & "0 items" footer
    let mut pls = UiState::default();
    pls.playlist.open = true;
    let plf = ui.build_frame(&pls);
    assert!(plf
        .text_runs
        .iter()
        .any(|t| t.id == "playlist-header" && t.text == "Playlist"));
    assert!(plf
        .text_runs
        .iter()
        .any(|t| t.id == "playlist-footer-count" && t.text == "0 items"));

    // 5. Overlays: Burst pill, Clip bezel tab bottom-only corners + timer, compact top-left carousel
    let mut ov = UiState {
        recording_indicator: RecordingIndicatorMode::BurstActive { count: 1 },
        carousel_mode: CarouselMode::DeleteCarousel,
        carousel_index: 1,
        carousel_total: 2,
        ..Default::default()
    };
    let ovf = ui.build_frame(&ov);
    assert!(ovf.text_runs.iter().any(|t| t.text == "Burst Capturing"));
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "recording-burst-count" && t.text == "1"));
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "recording-burst-unit" && t.text == "frame"));
    let car = ovf
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-carousel")
        .unwrap();
    assert_eq!(
        (car.glass.x, car.glass.y, car.glass.width),
        (24.0, 86.0, 260.0)
    );
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "carousel-badge" && t.text == "2 / 2"));

    ov.recording_indicator = RecordingIndicatorMode::ClipActive { elapsed_ds: 35 };
    let clipf = ui.build_frame(&ov);
    let bezel_tab = clipf
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-clip-bezel-tab")
        .unwrap();
    assert_eq!(bezel_tab.glass.corner_radii, [0.0, 0.0, 11.0, 11.0]);
    assert!(
        !clipf
            .solid_rects
            .iter()
            .any(|r| r.id == "recording-clip-bezel-bg"),
        "clip bezel must use a single glass surface without double-stacked opaque box"
    );
    assert!(clipf
        .text_runs
        .iter()
        .any(|t| t.id == "recording-clip-timer" && t.text == "00:03.5"));

    // 6. Polish parity (#80): white volume fill + circular thumb, "1x" speed button label, bottom-center toast, 0.85 modal backdrop
    let mut pb = UiState {
        welcome_active: false,
        playing: true,
        ..Default::default()
    };
    pb.toasts.push(ToastItem {
        id: 7,
        kind: ToastKind::Info,
        message: "Loaded 1 file(s)".into(),
        version_tag: None,
        downloading: false,
        ..Default::default()
    });
    let pbf = ui.build_frame(&pb);
    let vol_fill = pbf
        .solid_rects
        .iter()
        .find(|r| r.id == "volume-slider-fill")
        .unwrap();
    assert_eq!(vol_fill.color, [1.0, 1.0, 1.0, 1.0]);
    assert!(pbf
        .solid_rects
        .iter()
        .any(|r| r.id == "volume-slider-thumb"));
    assert!(pbf
        .text_runs
        .iter()
        .any(|t| t.id == "btnSpeed-label" && t.text == "1x"));
    let toast_r = pbf.glass_panels.iter().find(|g| g.id == "toast-7").unwrap();
    assert!(((toast_r.glass.x + toast_r.glass.width * 0.5) - 640.0).abs() < 1.0);
    assert!((toast_r.glass.y + toast_r.glass.height - (720.0 - 80.0)).abs() < 1.0);
    assert!(!pbf.svg_quads.iter().any(|q| q.id == "toast-close-7"));
    // Info toast text must be vertically centered inside the frosted pill.
    let toast_msg = pbf
        .text_runs
        .iter()
        .find(|t| t.id == "toast-msg-7")
        .unwrap();
    assert!(
        ((toast_msg.rect.y + toast_msg.rect.height * 0.5)
            - (toast_r.glass.y + toast_r.glass.height * 0.5))
            .abs()
            < 0.5
    );

    let eq_bd = eqf
        .solid_rects
        .iter()
        .find(|r| r.id == "modal-backdrop")
        .unwrap();
    assert!((eq_bd.color[3] - 0.85).abs() < 1e-4);
}

#[test]
fn visual_parity_tasks_1_to_8() {
    let ui = HybridUi::new();

    // Task 1: Titlebar 12px text, text-shadow in Dark/OLED, crisp 20x20 BrandMarkTitlebar
    let mut s = UiState::default();
    let f_dark = ui.build_frame(&s);
    let title = f_dark
        .text_runs
        .iter()
        .find(|t| t.id == "titlebar-title")
        .unwrap();
    assert_eq!(title.font_size_px, 12.0);
    assert!(f_dark
        .text_runs
        .iter()
        .any(|t| t.id == "titlebar-title-shadow"));
    let mark = f_dark
        .svg_quads
        .iter()
        .find(|q| q.id == "titlebar-brand-mark")
        .unwrap();
    assert_eq!((mark.rect.width, mark.rect.height), (20.0, 20.0));

    // Task 2: #btnOpenLink always navy gradient even in Light theme
    s.theme = ThemeMode::Light;
    let f_light = ui.build_frame(&s);
    let open_link = f_light
        .solid_rects
        .iter()
        .find(|r| r.id == "btnOpenLink-bg")
        .unwrap();
    assert!(open_link.gradient.is_some());
    assert!((open_link.color[2] - (53.0 / 255.0)).abs() < 0.02);
    assert!((open_link.border_color[0] - (144.0 / 255.0)).abs() < 0.02);

    // Task 3: Playback controls gradient backdrop and exact SVG sizes
    let mut pb = UiState {
        welcome_active: false,
        playing: false,
        subtitle_tracks: vec![TrackOption {
            id: 1,
            label: "English".into(),
            lang: "en".into(),
            selected: true,
            external: false,
        }],
        ..Default::default()
    };
    let pbf = ui.build_frame(&pb);
    let backdrop_top = pbf
        .solid_rects
        .iter()
        .find(|r| r.id == "controls-bar-backdrop-top" && r.gradient.is_some())
        .expect("controls-bar-backdrop-top gradient");
    let backdrop_bot = pbf
        .solid_rects
        .iter()
        .find(|r| r.id == "controls-bar-backdrop" && r.gradient.is_some())
        .expect("controls-bar-backdrop gradient");
    // Regression: self-clipping each gradient half feathers the shared edge and draws a 1px
    // bright seam over the video. The quad bounds already clip the gradient.
    assert!(backdrop_top.clip_rect.is_none());
    assert!(backdrop_bot.clip_rect.is_none());
    let play_svg = pbf.svg_quads.iter().find(|q| q.id == "btnPlay").unwrap();
    assert_eq!((play_svg.rect.width, play_svg.rect.height), (32.0, 32.0));
    let rep_svg = pbf.svg_quads.iter().find(|q| q.id == "btnRepeat").unwrap();
    assert_eq!((rep_svg.rect.width, rep_svg.rect.height), (24.0, 12.0));
    let pl_svg = pbf
        .svg_quads
        .iter()
        .find(|q| q.id == "btnPlaylist")
        .unwrap();
    assert_eq!((pl_svg.rect.width, pl_svg.rect.height), (20.0, 20.0));

    // Electron `controls.css:248-256`: playlist-open hides the secondary toggles.
    pb.playlist.open = true;
    let pbf_pl = ui.build_frame(&pb);
    for hidden in [
        HitTarget::RepeatToggle,
        HitTarget::ShuffleToggle,
        HitTarget::AbLoopToggle,
        HitTarget::LockToggle,
        HitTarget::BgSettingsToggle,
    ] {
        assert!(!pbf_pl.hit_regions.iter().any(|h| h.target == hidden));
    }

    // The secondary toggles still collapse at <=860px where the control bar cannot fit them.
    pb.viewport_w = 860.0;
    pb.viewport_h = 600.0;
    let pbf_narrow = ui.build_frame(&pb);
    for hidden in [
        HitTarget::RepeatToggle,
        HitTarget::ShuffleToggle,
        HitTarget::AbLoopToggle,
        HitTarget::LockToggle,
    ] {
        assert!(!pbf_narrow.hit_regions.iter().any(|h| h.target == hidden));
    }

    // 1200px playlist-open: all playback buttons stay mounted and the bar ends before the
    // 320px sidebar (no clipped gear/fullscreen under the queue).
    pb.viewport_w = 1200.0;
    pb.viewport_h = 720.0;
    let pbf_tight = ui.build_frame(&pb);
    for visible in [
        HitTarget::SpeedButton,
        HitTarget::EqualizerButton,
        HitTarget::AudioTrackButton,
        HitTarget::SubtitlesButton,
        HitTarget::SettingsButton,
        HitTarget::FullscreenToggle,
    ] {
        assert!(pbf_tight.hit_regions.iter().any(|h| h.target == visible));
    }
    // Electron `controls.css:248-256`: secondary toggles are hidden while the drawer is open.
    for hidden in [
        HitTarget::RepeatToggle,
        HitTarget::ShuffleToggle,
        HitTarget::AbLoopToggle,
        HitTarget::LockToggle,
    ] {
        assert!(!pbf_tight.hit_regions.iter().any(|h| h.target == hidden));
    }
    let fullscreen = pbf_tight
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::FullscreenToggle)
        .unwrap();
    assert!(
        fullscreen.rect.x + fullscreen.rect.width <= 1200.0 - 320.0 + 0.5,
        "fullscreen button clipped by playlist: {:?}",
        fullscreen.rect
    );

    // Task 4: Populated overlays
    let mut ov = UiState {
        welcome_active: false,
        loading_visible: true,
        ab_loop: AbLoopState::Active(12_000, 45_000),
        recording_indicator: RecordingIndicatorMode::BurstActive { count: 3 },
        ..Default::default()
    };
    ov.skip_indicator.visible = true;
    ov.skip_indicator.forward = true;
    ov.skip_indicator.accumulated_secs = 10;
    ov.stats_overlay.visible = true;
    ov.stats_overlay.resolution = "1920x1080".into();
    ov.duration_secs = 3600.0;
    ov.hover_thumb_norm = Some(0.5004);
    ov.hover_thumb_has_frame = true;
    let ovf = ui.build_frame(&ov);
    assert!(ovf
        .solid_rects
        .iter()
        .any(|r| r.id == "loading-spinner-dot-0"));
    // One single circle: a 90° accent arc on the ring radius (CSS border-top).
    let dots: Vec<_> = ovf
        .solid_rects
        .iter()
        .filter(|r| r.id.starts_with("loading-spinner-dot-"))
        .collect();
    assert_eq!(dots.len(), 16, "spinner should be one short continuous arc");
    assert!(dots.iter().all(|r| r.rect.width <= 3.0));
    assert!(!ovf
        .solid_rects
        .iter()
        .any(|r| r.id.starts_with("loading-spinner-glow-")));
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "skip-indicator-label" && t.text == "+10s"));
    assert_eq!(
        ovf.text_runs
            .iter()
            .filter(|t| t.id.starts_with("stats-row-key-"))
            .count(),
        7
    );
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "ab-loop-indicator-prefix" && t.text == "A–B"));
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "ab-loop-indicator-label" && t.text == "0:12 → 0:45"));
    assert!(ovf
        .image_slots
        .iter()
        .any(|s| s.key == "hover-thumb:0.500400"));
    assert!(ovf
        .text_runs
        .iter()
        .any(|t| t.id == "progress-hover-thumb-time" && t.text == "30:01"));
    let burst = ovf
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-burst-pill")
        .unwrap();
    assert_eq!(burst.glass.height, 32.0);

    // Task 5: Opaque playlist sidebar + flat 39px active row with left accent bar
    pb.playlist.items.push(PlaylistItemEntry {
        name: "Episode 1.mkv".into(),
        path: "ep1.mkv".into(),
    });
    pb.playlist.current_index = Some(0);
    let plf = ui.build_frame(&pb);
    let sidebar = plf
        .solid_rects
        .iter()
        .find(|r| r.id == "playlist-sidebar")
        .unwrap();
    assert_eq!(sidebar.rect.width, 320.0);
    let row = plf
        .solid_rects
        .iter()
        .find(|r| r.id == "playlist-row-0")
        .unwrap();
    assert_eq!(row.rect.height, 39.0);
    assert_eq!(row.corner_radii, [0.0; 4]);
    assert!(plf
        .solid_rects
        .iter()
        .any(|r| r.id == "playlist-row-accent-0" && r.rect.width == 3.0));

    // Task 6: BgSettings has no .bg-quality-pills & Accordion uses 1/2.0/3.8 flex + close + 22px check circle
    let mut bgs = UiState {
        bg_accordion_open: true,
        ..Default::default()
    };
    bgs.open_modal(ModalId::BgSettings);
    bgs.bg_accordion_open = true;
    let bgf = ui.build_frame(&bgs);
    assert!(bgf.svg_quads.iter().any(|q| q.id == "bg-pop-close-svg"));
    let check_bg = bgf
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-check-badge-Dither")
        .unwrap();
    assert_eq!((check_bg.rect.width, check_bg.rect.height), (22.0, 22.0));
    let dither_card = bgf
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-card-frame-Dither")
        .unwrap();
    let particles_card = bgf
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-card-frame-Particles")
        .unwrap();
    assert!(dither_card.rect.width > particles_card.rect.width * 3.0);

    // Task 7: Speed all 10 presets distinct, Subtitles 4 appearance rows, Audio 0ms translucent, Settings no dividers & Player Actions
    let mut sp = UiState::default();
    sp.open_modal(ModalId::Speed);
    let spf = ui.build_frame(&sp);
    for idx in 0..10 {
        assert!(
            spf.hit_regions
                .iter()
                .any(|h| h.target == HitTarget::SpeedPreset(idx)),
            "missing SpeedPreset({idx})"
        );
    }

    let mut sub = UiState::default();
    sub.open_modal(ModalId::Subtitles);
    let subf = ui.build_frame(&sub);
    assert!(subf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SubtitleFontSizeSlider));
    assert!(subf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SubtitleFontColorPicker));
    assert!(subf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SubtitleBgColorPicker));
    assert!(subf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SubtitleBgOpacitySlider));

    let mut aud = UiState::default();
    aud.open_modal(ModalId::Audio);
    let audf = ui.build_frame(&aud);
    let zero_ms = audf
        .solid_rects
        .iter()
        .find(|r| r.id == "audio-sync-btn-1")
        .unwrap();
    assert!((zero_ms.color[3] - 0.30).abs() < 0.02);
    assert!(zero_ms.color[0] > 0.8 && zero_ms.color[2] < 0.15);

    let mut set = UiState::default();
    set.open_modal(ModalId::Settings);
    let setf0 = ui.build_frame(&set);
    assert!(!setf0
        .solid_rects
        .iter()
        .any(|r| r.id.starts_with("settings-beh-div-") || r.id == "settings-accent-divider"));
    set.settings_scroll_y = 2200.0;
    let setf_bot = ui.build_frame(&set);
    assert!(setf_bot
        .text_runs
        .iter()
        .any(|t| t.text == "PLAYER ACTIONS"));
    assert!(setf_bot
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::SettingsQuit));

    // Task 8: Medium preset defaults + animation stepper settles cleanly
    let mut anim_s = UiState::default();
    assert_eq!(anim_s.welcome_quality, QualityTier::Medium);
    assert_eq!(anim_s.dither_cfg.pixel_size, 3.0);
    assert_eq!(anim_s.particles_cfg.particle_count, 210);
    anim_s.anim.trigger_toast_in();
    assert!(anim_s.step_animations(0.05));
    for _ in 0..40 {
        anim_s.step_animations(0.05);
    }
    assert!(!anim_s.step_animations(0.05));
}

#[test]
fn workstream_a_hit_surfaces_focus_only_search_focus_rings_and_delayed_tooltips() {
    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        ..Default::default()
    };
    s.open_modal(ModalId::Settings);
    s.anim.modal_t = 1.0;

    let modal_frame = ui.build_frame(&s);
    let panel_region = modal_frame
        .hit_regions
        .iter()
        .find(|r| r.target == HitTarget::ModalPanelSurface)
        .expect("ModalPanelSurface missing");
    // Clicking interior padding of modal must hit ModalPanelSurface, not ModalBackdrop
    assert_eq!(
        modal_frame
            .hit_test(
                panel_region.rect.x + 12.0,
                panel_region.rect.y + panel_region.rect.height - 12.0
            )
            .map(|r| &r.target),
        Some(&HitTarget::ModalPanelSurface)
    );
    // Clicking outside panel hits ModalBackdrop
    assert_eq!(
        modal_frame.hit_test(10.0, 100.0).map(|r| &r.target),
        Some(&HitTarget::ModalBackdrop)
    );

    // BgSettings + #bgAccordionPopover surfaces
    s.open_modal(ModalId::BgSettings);
    s.bg_accordion_open = true;
    s.anim.modal_t = 1.0;
    let bg_frame = ui.build_frame(&s);
    assert!(bg_frame
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::BgAccordionSurface));

    // Welcome + Playlist surfaces & PlaylistSearch focus-only border/caret
    s.close_modals();
    s.welcome_active = false;
    s.playlist.open = true;
    s.anim.playlist_t = 1.0;
    s.hovered_target = Some(HitTarget::PlaylistSearch);
    s.focused_text_field = None;
    let pl_hover_only = ui.build_frame(&s);
    assert!(pl_hover_only
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::ControlsBarSurface));
    assert!(pl_hover_only
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::PlaylistSurface));
    assert!(pl_hover_only
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::VolumeContainerSurface));
    assert!(!pl_hover_only
        .solid_rects
        .iter()
        .any(|r| r.id == "playlist-search-caret"));
    let tokens = ThemeTokens::for_mode(s.theme);
    let box_hover = pl_hover_only
        .solid_rects
        .iter()
        .find(|r| r.id == "playlist-search-box")
        .unwrap();
    assert_ne!(box_hover.border_color, tokens.accent);

    s.focused_text_field = Some(FocusedTextField::PlaylistSearch);
    let pl_focused = ui.build_frame(&s);
    assert!(pl_focused
        .solid_rects
        .iter()
        .any(|r| r.id == "playlist-search-caret"));
    let box_focused = pl_focused
        .solid_rects
        .iter()
        .find(|r| r.id == "playlist-search-box")
        .unwrap();
    assert_eq!(box_focused.border_color, tokens.accent);

    // Focus-visible ring omits ModalClose, renders on PlayPause when focus_visible = true
    s.focused_target = Some(HitTarget::PlayPause);
    s.focus_visible = true;
    let focus_frame = ui.build_frame(&s);
    assert!(focus_frame
        .solid_rects
        .iter()
        .any(|r| r.id == "focus-visible-ring"));
    s.focus_visible = false;
    let no_focus_frame = ui.build_frame(&s);
    assert!(!no_focus_frame
        .solid_rects
        .iter()
        .any(|r| r.id == "focus-visible-ring"));

    // Delayed hover tooltip
    s.hovered_target = Some(HitTarget::PlayPause);
    s.hover_tooltip_elapsed_secs = HOVER_TOOLTIP_DELAY_SECS - 0.1;
    let early_tip = ui.build_frame(&s);
    assert!(!early_tip
        .solid_rects
        .iter()
        .any(|r| r.id == "hover-tooltip-bg"));
    s.hover_tooltip_elapsed_secs = HOVER_TOOLTIP_DELAY_SECS + 0.05;
    let shown_tip = ui.build_frame(&s);
    assert!(shown_tip
        .solid_rects
        .iter()
        .any(|r| r.id == "hover-tooltip-bg"));
}

#[test]
fn workstream_b_titlebar_live_time_chapters_thumb_osd_eq_and_tracks() {
    use hybrid_ui::motion::UiAnimationState;
    use hybrid_ui::state::{DropdownKind, WindowMaximizeState};

    let ui = HybridUi::new();

    // B.1: Titlebar hidden when locked; kept visible when playlist.open; slides up in fullscreen auto-hide
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        window_title: "Stream Title — Creator — Hybrid Player".to_string(),
        locked: true,
        auto_hide_controls: true,
        anim: UiAnimationState {
            controls_t: 0.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let locked_frame = ui.build_frame(&s);
    assert!(!locked_frame
        .text_runs
        .iter()
        .any(|t| t.id == "titlebar-title"));
    assert!(!locked_frame
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::TitlebarClose));

    s.locked = false;
    s.playlist.open = true;
    s.anim.playlist_t = 1.0;
    let pl_open_frame = ui.build_frame(&s);
    assert!(pl_open_frame
        .text_runs
        .iter()
        .any(|t| t.id == "titlebar-title"));

    s.playlist.open = false;
    s.anim.playlist_t = 0.0;
    s.window_maximize_state = WindowMaximizeState::Fullscreen;
    s.anim.controls_t = 0.0;
    let fs_hidden_frame = ui.build_frame(&s);
    assert!(!fs_hidden_frame
        .text_runs
        .iter()
        .any(|t| t.id == "titlebar-title"));

    // B.2: Inline LIVE badge right after title text + #btnYoutubeQuality text label + LIVE duration
    s.auto_hide_controls = false;
    s.anim.controls_t = 1.0;
    s.is_youtube = true;
    s.is_live_stream = true;
    s.youtube_quality_label = "1080p".to_string();
    s.youtube_quality_options = vec!["Auto".to_string(), "1080p".to_string()];
    let live_frame = ui.build_frame(&s);
    let title_txt = live_frame
        .text_runs
        .iter()
        .find(|t| t.id == "titlebar-title")
        .expect("titlebar-title");
    let live_badge = live_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "titlebar-live-badge")
        .expect("titlebar-live-badge");
    assert!(
        live_badge.rect.x >= title_txt.rect.x + title_txt.rect.width - 2.0
            && live_badge.rect.x < title_txt.rect.x + title_txt.rect.width + 48.0,
        "live badge should sit inline right after title text"
    );
    let yt_btn_lbl = live_frame
        .text_runs
        .iter()
        .find(|t| t.id == "btnYoutubeQuality-label")
        .expect("btnYoutubeQuality-label");
    assert_eq!(yt_btn_lbl.text, "1080p");
    let right_time = live_frame
        .text_runs
        .iter()
        .find(|t| t.id == "time-total")
        .expect("time-total");
    assert_eq!(right_time.text, "LIVE");

    // B.3: time_remaining_mode keeps elapsed on left (#currentTime) and -remaining on right (#totalTime)
    s.is_live_stream = false;
    s.duration_secs = 120.0;
    s.current_secs = 30.0;
    s.time_remaining_mode = true;
    let rem_frame = ui.build_frame(&s);
    let left_t = rem_frame
        .text_runs
        .iter()
        .find(|t| t.id == "time-display")
        .expect("time-display");
    let right_t = rem_frame
        .text_runs
        .iter()
        .find(|t| t.id == "time-total")
        .expect("time-total");
    assert_eq!(left_t.text, "0:30");
    assert_eq!(right_t.text, "-1:30");
    assert!(rem_frame
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::TimeRemainingToggle));

    // B.4: Interactive ChapterMarker + hover thumb gated on hover_thumb_has_frame & is-loading shimmer
    s.chapter_positions_norm = vec![0.25, 0.75];
    s.chapter_times_secs = vec![30.0, 90.0];
    s.chapter_titles = vec!["Intro".to_string(), "Climax".to_string()];
    s.hovered_target = Some(HitTarget::ChapterMarker(1));
    s.hover_tooltip_elapsed_secs = HOVER_TOOLTIP_DELAY_SECS + 0.1;
    s.hover_thumb_norm = Some(0.5);
    s.hover_thumb_has_frame = false;
    let no_frame_thumb = ui.build_frame(&s);
    assert!(no_frame_thumb
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::ChapterMarker(0)));
    assert!(no_frame_thumb
        .text_runs
        .iter()
        .any(|t| t.id == "hover-tooltip-text" && t.text.contains("Climax")));
    assert!(!no_frame_thumb
        .solid_rects
        .iter()
        .any(|r| r.id == "progress-hover-thumb"));

    s.hover_thumb_has_frame = true;
    s.hover_thumb_loading = true;
    let loading_thumb = ui.build_frame(&s);
    assert!(loading_thumb
        .solid_rects
        .iter()
        .any(|r| r.id == "progress-hover-thumb-dim"));
    assert!(loading_thumb
        .solid_rects
        .iter()
        .any(|r| r.id == "progress-hover-thumb-shimmer"));

    // B.5: Volume OSD bare `{val}%` text (no background pill) shifted below active AB loop indicator
    s.hover_thumb_norm = None;
    s.volume_osd.visible = true;
    s.volume_osd.percent = 85;
    s.anim.volume_osd_ttl_secs = 0.9;
    s.ab_loop = AbLoopState::Active(10, 40);
    let osd_frame = ui.build_frame(&s);
    assert!(
        !osd_frame
            .solid_rects
            .iter()
            .any(|r| r.id == "top-right-volume-osd"),
        "volume OSD must not draw a solid background pill"
    );
    assert!(
        !osd_frame
            .glass_panels
            .iter()
            .any(|g| g.id == "top-right-volume-osd-glass"),
        "volume OSD must not draw a glass background pill"
    );
    let ab_ind = osd_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "ab-loop-indicator")
        .expect("ab-loop-indicator");
    let vol_val = osd_frame
        .text_runs
        .iter()
        .find(|t| t.id == "top-right-volume-osd-val")
        .expect("top-right-volume-osd-val");
    assert!(vol_val.rect.y >= ab_ind.glass.y + ab_ind.glass.height);
    assert_eq!(vol_val.text.as_str(), "Volume 85%");
    assert_eq!(vol_val.color, [1.0, 1.0, 1.0, 1.0]);
    assert!(
        !osd_frame
            .text_runs
            .iter()
            .any(|t| t.id == "top-right-volume-osd-pct"),
        "VLC-style Volume OSD must not emit separate cyan % run"
    );

    // B.6: EQ 0.5 dB formatting & Custom option in EqPreset dropdown
    s.open_modal(ModalId::Equalizer);
    s.anim.modal_t = 1.0;
    s.equalizer.bands[0] = 2.5;
    s.equalizer.bands[1] = -3.0;
    s.active_dropdown = Some(DropdownKind::EqPreset);
    s.dropdown_scroll_y = 0.0;
    let eq_frame = ui.build_frame(&s);
    assert!(eq_frame.text_runs.iter().any(|t| t.text == "+2.5 dB"));
    assert!(eq_frame.text_runs.iter().any(|t| t.text == "-3 dB"));
    let menu_bg = eq_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "dropdown-menu-bg")
        .expect("dropdown-menu-bg");
    assert!(menu_bg.rect.height <= 240.0);
    s.dropdown_scroll_y = 120.0;
    let eq_scrolled = ui.build_frame(&s);
    assert!(eq_scrolled
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::DropdownOption(EqualizerPreset::BUILTIN_PRESETS.len())));
    s.dropdown_scroll_y = 0.0;

    // B.7: Subtitle/Audio wrap >4 tracks + Off/Subs/Dubs active highlights
    s.active_dropdown = None;
    s.open_modal(ModalId::Subtitles);
    s.anim.modal_t = 1.0;
    s.subtitle_tracks = (1..=6)
        .map(|i| TrackOption {
            id: i,
            label: format!("Track {i} Long Name"),
            lang: "en".to_string(),
            selected: false,
            external: i == 6,
        })
        .collect();
    let sub_frame = ui.build_frame(&s);
    assert!(sub_frame
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::SubtitleTrackSelect(6)));
    let off_pill = sub_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "sub-off-pill")
        .expect("sub-off-pill");
    assert!(off_pill.border_color[1] > 0.9 && off_pill.border_color[2] > 0.9);

    s.open_modal(ModalId::Audio);
    s.anim.modal_t = 1.0;
    s.audio_tracks = vec![
        TrackOption {
            id: 1,
            label: "jpn • Japanese (AAC)".to_string(),
            lang: "jpn".to_string(),
            selected: true,
            external: false,
        },
        TrackOption {
            id: 2,
            label: "eng • English (AAC)".to_string(),
            lang: "eng".to_string(),
            selected: false,
            external: false,
        },
        TrackOption {
            id: 3,
            label: "spa • Spanish (AAC)".to_string(),
            lang: "spa".to_string(),
            selected: false,
            external: false,
        },
        TrackOption {
            id: 4,
            label: "fra • French (AAC)".to_string(),
            lang: "fra".to_string(),
            selected: false,
            external: false,
        },
        TrackOption {
            id: 5,
            label: "deu • German (AAC)".to_string(),
            lang: "deu".to_string(),
            selected: false,
            external: false,
        },
    ];
    let audio_frame = ui.build_frame(&s);
    assert!(audio_frame
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::AudioTrackSelect(5)));

    // B.8: Stats overlay uses "-" empty placeholders
    s.close_modals();
    s.stats_overlay.visible = true;
    let stats_frame = ui.build_frame(&s);
    assert!(stats_frame.text_runs.iter().any(|t| t.text == "-"));
}

#[test]
fn workstream_c_welcome_playlist_recording_preview_settings_and_toasts() {
    let ui = HybridUi::new();

    // C.1: Open playlist centers welcome buttons within `main_w` (`w - 320`) so Open Link is never occluded
    let mut s = UiState::default();
    let wf_closed = ui.build_frame(&s);
    let open_closed = wf_closed
        .solid_rects
        .iter()
        .find(|r| r.id == "btnOpenFile-bg")
        .unwrap()
        .rect;
    s.playlist.open = true;
    s.anim.playlist_t = 1.0;
    let wf_open = ui.build_frame(&s);
    let open_with_pl = wf_open
        .solid_rects
        .iter()
        .find(|r| r.id == "btnOpenFile-bg")
        .unwrap()
        .rect;
    assert!(((open_closed.x - open_with_pl.x) - 160.0).abs() < 1.0);
    assert!(wf_open
        .text_runs
        .iter()
        .any(|t| t.id == "playlist-empty-title" && t.text == "Playlist is empty"));

    // C.2: Playlist search no matches, active equalizer row, "N of M items", scrollbar
    s.playlist.items = vec![
        PlaylistItemEntry {
            path: "a.mp4".into(),
            name: "Alpha".into(),
        },
        PlaylistItemEntry {
            path: "b.mp4".into(),
            name: "Beta".into(),
        },
    ];
    s.playlist.current_index = Some(0);
    s.playlist.search_query = "alpha".into();
    let pl_filtered = ui.build_frame(&s);
    assert!((0..3).all(|bi| {
        pl_filtered
            .solid_rects
            .iter()
            .any(|r| r.id == format!("playlist-row-eq-0-{bi}"))
    }));
    assert!(pl_filtered
        .text_runs
        .iter()
        .any(|t| t.id == "playlist-footer-count" && t.text == "1 of 2 items"));
    s.playlist.search_query = "zzz".into();
    let pl_none = ui.build_frame(&s);
    assert!(pl_none
        .text_runs
        .iter()
        .any(|t| t.id == "playlist-no-matches-title" && t.text == "No matches"));
    s.playlist.open = false;

    // C.3 / C.4: Recording ClipSaving, Saved burst count, Saved clip morph, SinglePreview aspect & no close btn
    s.welcome_active = false;
    s.recording_indicator = RecordingIndicatorMode::ClipSaving;
    let saving_f = ui.build_frame(&s);
    assert!(saving_f
        .text_runs
        .iter()
        .any(|t| t.id == "recording-clip-saving-lbl" && t.text == "Saving clip..."));

    s.recording_indicator = RecordingIndicatorMode::Saved { label_frames: true };
    s.recording_saved_frame_count = 3;
    let burst_saved_f = ui.build_frame(&s);
    assert!(burst_saved_f
        .text_runs
        .iter()
        .any(|t| t.id == "recording-saved-text" && t.text == "Saved to Screenshots"));
    assert!(burst_saved_f
        .text_runs
        .iter()
        .any(|t| t.id == "recording-saved-count" && t.text == "3 Frames"));

    s.recording_indicator = RecordingIndicatorMode::Saved {
        label_frames: false,
    };
    let clip_saved_f = ui.build_frame(&s);
    assert!(clip_saved_f
        .solid_rects
        .iter()
        .any(|r| r.id == "recording-saved-folder-bg"));

    s.carousel_mode = CarouselMode::SinglePreview;
    s.video_aspect_ratio = 1.0; // square video -> taller preview than 16:9
    s.screenshot_badge = Some(("Deleted".into(), true));
    let prev_f = ui.build_frame(&s);
    let card = prev_f
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .unwrap();
    assert!((card.glass.height - 260.0).abs() < 1.0);
    let badge_bg = prev_f
        .solid_rects
        .iter()
        .find(|r| r.id == "screenshot-preview-badge-bg")
        .unwrap();
    assert_eq!(badge_bg.corner_radii, [6.0; 4]);
    assert!(prev_f.text_runs.iter().any(|t| {
        t.id == "screenshot-preview-badge-text"
            && t.text == "DELETED"
            && (t.letter_spacing_px - 0.5).abs() < 1e-4
    }));
    assert!(!prev_f
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::CarouselClose));

    // C.3: Drop overlay content card
    s.drop_overlay_active = true;
    let drop_f = ui.build_frame(&s);
    assert!(drop_f
        .solid_rects
        .iter()
        .any(|r| r.id == "drop-overlay-content"));
    assert!(drop_f
        .text_runs
        .iter()
        .any(|t| t.id == "drop-overlay-text" && t.text == "Drop media file to play"));
    s.drop_overlay_active = false;

    // C.5: Settings search keeps Appearance, default screenshot dir, yt-dlp conditional update, Gridmotion thumbs & popover previews
    s.open_modal(ModalId::Settings);
    s.shortcut_search_query = "play".into();
    s.default_screenshot_dir = "C:/Users/Test/Pictures/Hybrid Player".into();
    s.recording_shortcut_id = Some("toggle-play".into());
    s.recording_shortcut_preview = Some("Ctrl + ...".into());
    s.ytdlp_version = "2025.03.21".into();
    let set_top = ui.build_frame(&s);
    assert!(set_top.text_runs.iter().any(|t| t.text == "APPEARANCE"));
    assert!(set_top
        .text_runs
        .iter()
        .any(|t| t.id == "settings-ss-dir-val"
            && t.text == "C:/Users/Test/Pictures/Hybrid Player (Default)"));
    s.settings_scroll_y = 740.0;
    let set_mid = ui.build_frame(&s);
    assert!(set_mid
        .text_runs
        .iter()
        .any(|t| t.id == "shortcut-key-lbl-toggle-play" && t.text == "Ctrl + ..."));
    s.settings_scroll_y = 1200.0;
    let set_bot_no_upd = ui.build_frame(&s);
    assert!(set_bot_no_upd
        .text_runs
        .iter()
        .any(|t| t.id == "ytdlp-ver-val" && t.text == "2025.03.21"));
    assert!(!set_bot_no_upd
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::YtdlpPerformUpdate));
    s.ytdlp_update_available = true;
    s.ytdlp_latest_version = Some("2025.04.01".into());
    let set_bot_upd = ui.build_frame(&s);
    assert!(set_bot_upd
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::YtdlpPerformUpdate));
    assert!(set_bot_upd
        .text_runs
        .iter()
        .any(|t| t.id == "ytdlp-update-btn-lbl" && t.text == "Update to v2025.04.01"));

    s.open_modal(ModalId::BgSettings);
    s.welcome_background = WelcomeBackgroundKind::Gridmotion;
    s.bg_accordion_open = true;
    s.anim.bg_accordion_t = 1.0;
    let bg_empty = ui.build_frame(&s);
    assert!(!bg_empty
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgGridmotionClearImages));
    assert!(bg_empty
        .solid_rects
        .iter()
        .any(|r| r.id == "bg-accordion-preview-Gridmotion" && r.gradient.is_some()));
    s.gridmotion_custom_pictures = vec!["C:/img1.png".into(), "C:/img2.png".into()];
    s.bg_settings_scroll_y = 260.0;
    let bg_pics = ui.build_frame(&s);
    assert!(bg_pics
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgGridmotionClearImages));
    assert!(bg_pics
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgGridmotionRemoveImage(0)));
    assert!(bg_pics
        .image_slots
        .iter()
        .any(|slot| slot.key == "bg-thumb:1"));

    // C.1: Over video, toasts keep dark Frosted Cinema glass even in Light theme; UpdateAvailable pill exposes Update button
    s.close_modals();
    s.theme = ThemeMode::Light;
    s.toasts.push(ToastItem {
        id: 1,
        kind: ToastKind::Info,
        message: "Light hello".into(),
        version_tag: None,
        downloading: false,
        ..Default::default()
    });
    s.toasts.push(ToastItem {
        id: 2,
        kind: ToastKind::UpdateAvailable,
        message: "Update ready".into(),
        version_tag: Some("2025.04.01".into()),
        downloading: false,
        ..Default::default()
    });
    let tf = ui.build_frame(&s);
    let info_toast = tf.glass_panels.iter().find(|g| g.id == "toast-1").unwrap();
    assert!(info_toast.glass.fill_color_0[0] < 0.15);
    assert!(tf
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::ToastUpdateNow));
    assert!(tf
        .text_runs
        .iter()
        .any(|t| t.id == "toast-ver-txt-2" && t.text == "v2025.04.01"));
}

#[test]
fn all_toast_variants_vertically_center_their_message_in_the_pill() {
    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        ..Default::default()
    };
    let cases = [
        (1u64, ToastKind::Info, "Loaded 1 file(s)"),
        (2, ToastKind::Error, "Failed to load media"),
        (3, ToastKind::UpdateSuccess, "yt-dlp updated to v1"),
        (4, ToastKind::UpdateAvailable, "yt-dlp update available"),
    ];
    for (id, kind, msg) in cases {
        s.toasts.clear();
        s.toasts.push(ToastItem {
            id,
            kind,
            message: msg.into(),
            version_tag: if kind == ToastKind::UpdateAvailable {
                Some("2025.04.01".into())
            } else {
                None
            },
            ..Default::default()
        });
        let f = ui.build_frame(&s);
        let pill = f
            .glass_panels
            .iter()
            .find(|g| g.id == format!("toast-{id}"))
            .unwrap_or_else(|| panic!("missing toast-{id} glass ({kind:?})"));
        let pill_center_y = pill.glass.y + pill.glass.height * 0.5;
        let text = f
            .text_runs
            .iter()
            .find(|t| t.id == format!("toast-msg-{id}"))
            .unwrap_or_else(|| panic!("missing toast-msg-{id} ({kind:?})"));
        let text_center_y = text.rect.y + text.rect.height * 0.5;
        assert!(
            (text_center_y - pill_center_y).abs() < 0.5,
            "{kind:?} message center {text_center_y} != pill center {pill_center_y}"
        );
    }
}

#[test]
fn error_toast_message_does_not_overlap_its_action_buttons() {
    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        ..Default::default()
    };
    s.push_toast(
        ToastItem::new(77, ToastKind::Error, "Failed to load media").with_actions([
            ToastAction::new("retry", "Retry"),
            ToastAction::new("settings", "Settings"),
        ]),
    );
    let f = ui.build_frame(&s);
    let msg = f
        .text_runs
        .iter()
        .find(|t| t.id == "toast-msg-77")
        .expect("toast message run");
    let first_action = f
        .text_runs
        .iter()
        .find(|t| t.id == "toast-action-label-77-0")
        .expect("first toast action run");
    assert!(
        msg.rect.x + msg.rect.width <= first_action.rect.x + 0.5,
        "message right {} overlaps action left {}",
        msg.rect.x + msg.rect.width,
        first_action.rect.x
    );
}

#[test]
fn chapter_hover_keeps_progress_handle_and_tooltip_helper() {
    use hybrid_ui::layout::target_has_tooltip;

    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        duration_secs: 100.0,
        current_secs: 40.0,
        chapter_positions_norm: vec![0.25],
        chapter_times_secs: vec![25.0],
        chapter_titles: vec!["Chapter 1".into()],
        hovered_target: Some(HitTarget::ChapterMarker(0)),
        hover_tooltip_elapsed_secs: 0.5,
        ..UiState::default()
    };

    let f = ui.build_frame(&s);
    assert!(
        f.solid_rects.iter().any(|r| r.id == "progress-handle"),
        "hovering a chapter marker must keep the progress handle visible"
    );
    assert!(
        f.text_runs
            .iter()
            .any(|t| t.id == "hover-tooltip-text" && t.text == "Chapter 1 - 0:25"),
        "chapter marker tooltip should appear after delay"
    );
    assert!(target_has_tooltip(&s, &HitTarget::ChapterMarker(0)));
    assert!(target_has_tooltip(&s, &HitTarget::PlayPause));
    assert!(!target_has_tooltip(&s, &HitTarget::ControlsBarSurface));
    assert!(!target_has_tooltip(&s, &HitTarget::ModalBackdrop));

    s.hovered_target = None;
    let f2 = ui.build_frame(&s);
    assert!(!f2.solid_rects.iter().any(|r| r.id == "progress-handle"));
}

#[test]
fn parity_fixes_1_to_7_ui_animations_previews_toasts_notices() {
    let ui = HybridUi::new();

    // Bug 1 & 2: #bgAccordionGallery pre-hover previews visible (no opaque #050508 cover),
    // smooth per-card flex/reveal interpolation, and closing popover fades UiShaderSlot opacity.
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: true,
        welcome_background: WelcomeBackgroundKind::Dither,
        ..Default::default()
    };
    s.open_modal_animated(ModalId::BgSettings);
    s.bg_accordion_open = true;
    s.anim.trigger_bg_accordion_in();
    for _ in 0..25 {
        s.step_animations(1.0 / 60.0);
    }
    let f_open = ui.build_frame(&s);
    assert!(!f_open
        .solid_rects
        .iter()
        .any(|r| r.id.starts_with("bg-accordion-live-mount-")));
    let open_previews: Vec<_> = f_open
        .shader_slots
        .iter()
        .filter(|slot| slot.is_preview)
        .collect();
    assert_eq!(open_previews.len(), 1);
    assert!(open_previews
        .iter()
        .any(|p| p.kind == WelcomeBackgroundKind::Dither && (p.opacity - 1.0).abs() < 1e-3));

    // Hover Particles card and step mid-transition (~100ms of 350ms).
    s.hovered_target = Some(HitTarget::BgAccordionCard(WelcomeBackgroundKind::Particles));
    for _ in 0..6 {
        s.step_animations(1.0 / 60.0);
    }
    let w_particles = s.anim.accordion_card_weights[1];
    let rev_particles = s.anim.accordion_card_reveal[1];
    assert!(
        w_particles > 1.01 && w_particles < 1.99,
        "hovered card flex weight should smoothly interpolate, got {w_particles}"
    );
    assert!(
        rev_particles > 0.01 && rev_particles < 0.99,
        "hovered card reveal should smoothly interpolate, got {rev_particles}"
    );
    let hovered_frame = ui.build_frame(&s);
    let hovered_previews: Vec<_> = hovered_frame
        .shader_slots
        .iter()
        .filter(|slot| slot.is_preview)
        .collect();
    assert_eq!(
        hovered_previews.len(),
        2,
        "selected + hovered cards mount previews"
    );

    // Close popover: shader preview opacity must attenuate smoothly (< 0.85) instead of staying 1.0.
    s.bg_accordion_open = false;
    s.anim.trigger_bg_accordion_out();
    assert!(s.anim.bg_accordion_closing);
    s.step_animations(0.12);
    let f_closing = ui.build_frame(&s);
    let closing_previews: Vec<_> = f_closing
        .shader_slots
        .iter()
        .filter(|slot| slot.is_preview)
        .collect();
    assert_eq!(closing_previews.len(), 2);
    assert!(closing_previews
        .iter()
        .all(|p| p.opacity < 0.85 && p.opacity > 0.0));

    // Bug 3 (UI): Over-video titlebar is fully transparent like Electron's `.titlebar`
    // (`main.css:155-163`): no full-width dark scrim and no per-button pill backing. Legibility
    // comes only from the icon drop shadows.
    let mut vid = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        playing: true,
        ..Default::default()
    };
    let vf = ui.build_frame(&vid);
    assert!(
        !vf.solid_rects
            .iter()
            .any(|r| r.id == "titlebar-video-scrim"),
        "titlebar must stay transparent over video"
    );
    assert!(vf.svg_quads.iter().any(|q| q.id == "btnMinimize-shadow"));
    assert!(vf.svg_quads.iter().any(|q| q.id == "btnMaximize-shadow"));
    for id in ["btnMinimize", "btnMaximize", "btnClose"] {
        assert!(
            !vf.solid_rects
                .iter()
                .any(|r| r.id == format!("{id}-contrast-pill")),
            "{id} must not render a contrast pill"
        );
    }

    // Bug 4 (UI): #bgSettingsToggle hidden <=860px and during playback, but it must stay
    // available while the playlist drawer is open (regression: opening Playlist removed it).
    let mut wt = UiState {
        viewport_w: 900.0,
        viewport_h: 720.0,
        welcome_active: true,
        ..Default::default()
    };
    assert!(ui
        .build_frame(&wt)
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    wt.viewport_w = 860.0;
    assert!(!ui
        .build_frame(&wt)
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    wt.viewport_w = 1280.0;
    wt.playlist.open = true;
    assert!(ui
        .build_frame(&wt)
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    wt.viewport_w = 860.0;
    assert!(!ui
        .build_frame(&wt)
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));
    wt.viewport_w = 1280.0;
    wt.playlist.open = false;
    wt.welcome_active = false;
    assert!(!ui
        .build_frame(&wt)
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::BgSettingsToggle));

    // Bug 6: Toasts auto-dismiss after TTL (2s info, 12s error, paused when downloading) with exit fade.
    vid.push_toast(ToastItem::new(1, ToastKind::Info, "Audio: Track 1"));
    let mut err_toast = ToastItem::new(2, ToastKind::Error, "Stream failed");
    err_toast.downloading = true;
    vid.push_toast(err_toast);
    assert_eq!(vid.toasts.len(), 2);
    for _ in 0..125 {
        vid.step_animations(1.0 / 60.0);
    }
    assert!(
        vid.toasts[0].closing,
        "info toast should begin closing after 2s"
    );
    assert!(!vid.toasts[1].closing, "downloading toast should pause TTL");
    for _ in 0..20 {
        vid.step_animations(1.0 / 60.0);
    }
    assert_eq!(vid.toasts.len(), 1);
    assert_eq!(vid.toasts[0].id, 2);
    vid.toasts[0].downloading = false;
    for _ in 0..750 {
        vid.step_animations(1.0 / 60.0);
    }
    assert!(
        vid.toasts.is_empty(),
        "error toast should expire after 12s + 250ms fade"
    );

    // Bug 7 (UI): #screenshotNotice is top-left Frosted Cinema pill (`left: 24px`, `max-width: 280px`, full pill radius).
    vid.screenshot_notice = Some("No screenshots to delete".into());
    let nf = ui.build_frame(&vid);
    let notice_glass = nf
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-notice")
        .unwrap();
    assert!((notice_glass.glass.x - 24.0).abs() < 1e-4);
    assert!((notice_glass.glass.y - 86.0).abs() < 1e-4);
    assert!(notice_glass.glass.width <= 280.0);
    assert_eq!(notice_glass.glass.corner_radii, [16.0; 4]);
    assert!(nf
        .svg_quads
        .iter()
        .any(|q| q.id == "screenshot-notice-icon" && q.svg == SvgId::NoticeCameraOff));
    vid.stats_overlay.visible = true;
    let nf_stats = ui.build_frame(&vid);
    let notice_stats = nf_stats
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-notice")
        .unwrap();
    assert!((notice_stats.glass.y - 296.0).abs() < 1e-4);
}

#[test]
fn regression_hover_thumb_default_modal_accordion_and_titlebar_contrast() {
    let ui = HybridUi::new();

    // 1. Default hover_thumb_has_frame must be false; hovering before frame arrives must NOT emit image slot.
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        duration_secs: 120.0,
        hover_thumb_norm: Some(0.4),
        ..Default::default()
    };
    assert!(!s.hover_thumb_has_frame);
    let f_no_thumb = ui.build_frame(&s);
    assert!(!f_no_thumb
        .image_slots
        .iter()
        .any(|img| img.key.starts_with("hover-thumb:")));

    // 2. open_modal clears bg_accordion_open AND bg_accordion_closing.
    s.bg_accordion_open = true;
    s.anim.bg_accordion_closing = true;
    s.open_modal(ModalId::Settings);
    assert!(!s.bg_accordion_open);
    assert!(!s.anim.bg_accordion_closing);

    // 3. Over-video hovered btnMinimize still gets a legible hover surface, but the titlebar
    // itself remains transparent (no full-width scrim).
    let vid_hov = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        playing: true,
        hovered_target: Some(HitTarget::TitlebarMinimize),
        ..Default::default()
    };
    let hf = ui.build_frame(&vid_hov);
    assert!(!hf
        .solid_rects
        .iter()
        .any(|r| r.id == "titlebar-video-scrim"));
    let min_hov = hf
        .solid_rects
        .iter()
        .find(|r| r.id == "btnMinimize-hover")
        .unwrap();
    assert!(min_hov.color[0] < 0.05 && min_hov.color[3] >= 0.45);

    // 4. Narrow viewport #bgAccordionPopover pins the preview to the card top
    //    (Electron `.bg-accordion-live-mount canvas { top: 0 }`, settings.css:1737).
    let narrow = UiState {
        viewport_w: 880.0,
        viewport_h: 720.0,
        welcome_active: true,
        bg_accordion_open: true,
        active_modal: Some(ModalId::BgSettings),
        welcome_background: WelcomeBackgroundKind::Dither,
        ..Default::default()
    };
    let nf = ui.build_frame(&narrow);
    let card = nf
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-card-frame-Dither")
        .unwrap();
    let slot = nf
        .shader_slots
        .iter()
        .find(|sl| sl.id == "bg-preview-Dither")
        .unwrap();
    assert!(
        (slot.rect.y - card.rect.y).abs() <= 2.0,
        "accordion preview must be pinned to the card top"
    );
}

#[test]
fn item10_unlock_overlay_activity_hover_and_exact_geometry() {
    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    s.set_locked_ui(true);
    assert!(ui
        .build_frame(&s)
        .svg_quads
        .iter()
        .all(|q| q.id != "unlock-icon"));

    s.notify_activity();
    for _ in 0..16 {
        s.step_animations(1.0 / 60.0);
    }
    let shown = ui.build_frame(&s);
    let bg = shown
        .glass_panels
        .iter()
        .find(|g| g.id == "unlock-overlay")
        .unwrap();
    assert_eq!(bg.glass.y, 54.0);
    assert_eq!(bg.glass.height, 34.0);
    assert!((bg.glass.x + bg.glass.width - (1280.0 - 18.0)).abs() < 0.01);
    assert!(shown
        .svg_quads
        .iter()
        .any(|q| q.id == "unlock-icon" && q.rect.width == 14.0));
    assert!(shown
        .text_runs
        .iter()
        .any(|t| t.id == "unlock-label" && t.text == "Unlock"));

    for _ in 0..100 {
        s.step_animations(1.0 / 60.0);
    }
    assert!(s.anim.unlock_t > 0.9);
    s.set_unlock_hovered(true);
    for _ in 0..180 {
        s.step_animations(1.0 / 60.0);
    }
    assert_eq!(s.anim.unlock_t, 1.0);
    s.set_unlock_hovered(false);
    for _ in 0..140 {
        s.step_animations(1.0 / 60.0);
    }
    assert_eq!(s.anim.unlock_t, 0.0);
    assert!(!ui
        .build_frame(&s)
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::UnlockControls));

    s.notify_activity();
    s.step_animations(0.1);
    let midway = ui.build_frame(&s);
    let midway_bg = midway
        .glass_panels
        .iter()
        .find(|g| g.id == "unlock-overlay")
        .unwrap();
    assert!(midway_bg.glass.opacity > 0.0 && midway_bg.glass.opacity < 1.0);
    assert!(midway_bg.glass.y < 54.0);
    s.show_unlock_button = false;
    s.step_animations(1.0 / 60.0);
    assert_eq!(s.anim.unlock_t, 0.0);
}

#[test]
fn item31_burst_pts_title_and_digit_flash() {
    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        ..Default::default()
    };
    s.set_burst_capture(4, Some("PTS 123.45".into()));
    let initial = ui.build_frame(&s);
    assert!(initial
        .text_runs
        .iter()
        .any(|t| t.id == "recording-burst-title" && t.text == "Burst Capturing"));
    assert!(initial
        .text_runs
        .iter()
        .any(|t| t.id == "recording-burst-pts" && t.text == "(PTS 123.45)"));
    let initial_count = initial
        .text_runs
        .iter()
        .find(|t| t.id == "recording-burst-count-flash")
        .unwrap();
    assert!(
        initial_count.color[1] < 0.4,
        "{initial_count:?} timer={}",
        s.anim.recording_digit_t
    );
    s.step_animations(0.05);
    let flashing = ui.build_frame(&s);
    assert!(
        flashing
            .text_runs
            .iter()
            .find(|t| t.id == "recording-burst-count")
            .unwrap()
            .font_size_px
            > 11.5,
    );
    // Step past both the 180ms digit flash and the 300ms pill entrance so
    // scale/font-size settle back to their resting values.
    for _ in 0..24 {
        s.step_animations(1.0 / 60.0);
    }
    assert_eq!(s.anim.recording_digit_t, 0.0);
    let settled = ui.build_frame(&s);
    assert_eq!(
        settled
            .text_runs
            .iter()
            .find(|t| t.id == "recording-burst-count")
            .unwrap()
            .font_size_px,
        11.5
    );

    s.set_burst_capture(4, Some("PTS 123.45".into()));
    assert_eq!(s.anim.recording_digit_t, 0.0);
    s.set_burst_capture(9, None);
    assert!(s.anim.recording_digit_t > 0.0);
    assert!(!ui
        .build_frame(&s)
        .text_runs
        .iter()
        .any(|t| t.id == "recording-burst-pts"));
}

#[test]
fn item32_clip_stop_save_morph_hold_and_exit() {
    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        ..Default::default()
    };
    s.begin_clip_stop_save(42);
    assert_eq!(s.recording_indicator, RecordingIndicatorMode::ClipSaving);
    let start = ui.build_frame(&s);
    let stop = start
        .solid_rects
        .iter()
        .find(|r| r.id == "recording-stop-btn-bg")
        .unwrap();
    assert!(stop.color[0] > 0.7);
    let spinner = start
        .svg_quads
        .iter()
        .find(|q| q.id == "recording-clip-saving-spinner" && q.svg == SvgId::ToastSpinnerArc)
        .unwrap();
    assert_eq!(spinner.tint_rgba[3], 255);

    for _ in 0..25 {
        s.step_animations(1.0 / 60.0);
    }
    let morphed = ui.build_frame(&s);
    let stop = morphed
        .solid_rects
        .iter()
        .find(|r| r.id == "recording-stop-btn-bg")
        .unwrap();
    assert!(stop.color[1] > stop.color[0] * 2.0);
    let folder = morphed
        .svg_quads
        .iter()
        .find(|q| q.id == "recording-stop-folder")
        .unwrap();
    assert_eq!(folder.tint_rgba[3], 255);
    assert_eq!(folder.rotation_deg, 0.0);
    assert!(s.recording_indicator == RecordingIndicatorMode::ClipSaving);

    for _ in 0..36 {
        s.step_animations(1.0 / 60.0);
    }
    assert!(s.anim.clip_exit_t > 0.0);
    for _ in 0..22 {
        s.step_animations(1.0 / 60.0);
    }
    assert_eq!(s.recording_indicator, RecordingIndicatorMode::Hidden);
}

#[test]
fn item39_error_toast_actions_close_and_item40_updating_spinner() {
    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        ..Default::default()
    };
    s.push_toast(
        ToastItem::new(77, ToastKind::Error, "Network failed").with_actions([
            ToastAction::new("retry", "Retry"),
            ToastAction::new("settings", "Settings"),
            ToastAction::new("ignored", "Ignored"),
        ]),
    );
    assert_eq!(s.toasts[0].actions.len(), 2);
    let error = ui.build_frame(&s);
    assert!(error
        .svg_quads
        .iter()
        .any(|q| q.id == "toast-close-77" && q.svg == SvgId::ToastErrorClose));
    for idx in 0..2 {
        assert!(error
            .hit_regions
            .iter()
            .any(|r| r.target == HitTarget::ToastAction(77, idx)));
        assert!(error
            .text_runs
            .iter()
            .any(|t| t.id == format!("toast-action-label-77-{idx}")));
    }
    assert!(!error
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::ToastAction(77, 2)));
    assert!(!error
        .hit_regions
        .iter()
        .any(|r| r.target == HitTarget::ToastDismiss(77) && r.rect.width > 22.0));

    s.push_toast(ToastItem {
        id: 88,
        kind: ToastKind::UpdateAvailable,
        message: "yt-dlp update".into(),
        downloading: true,
        ..Default::default()
    });
    let updating = ui.build_frame(&s);
    let spinner = updating
        .svg_quads
        .iter()
        .find(|q| q.id == "toast-spinner-88" && q.svg == SvgId::ToastSpinnerArc)
        .expect("smooth vector arc spinner SVG");
    let start_rot = spinner.rotation_deg;
    assert!(updating
        .text_runs
        .iter()
        .any(|t| t.id == "toast-update-lbl-88" && t.text == "Updating..."));
    s.step_animations(0.1);
    let moved = ui.build_frame(&s);
    let moved_rot = moved
        .svg_quads
        .iter()
        .find(|q| q.id == "toast-spinner-88")
        .unwrap()
        .rotation_deg;
    assert_ne!(moved_rot, start_rot, "arc spinner must rotate continuously");
}

#[test]
fn item42_43_44_21_controls_progress_dynamic_time_and_audio_quality() {
    use hybrid_ui::state::DropdownKind;

    let ui = HybridUi::new();
    let mut s = UiState {
        welcome_active: false,
        is_youtube: true,
        youtube_quality_label: "audio".into(),
        youtube_quality_options: vec!["auto".into(), "audio".into(), "1080p".into()],
        duration_secs: 100.0,
        buffered_secs: 80.0,
        ..Default::default()
    };
    s.step_animations(0.1);
    s.step_animations(0.1);
    let short = ui.build_frame(&s);
    let short_time = short
        .text_runs
        .iter()
        .find(|t| t.id == "time-display")
        .unwrap();
    s.current_secs = 3600.0;
    s.duration_secs = 7200.0;
    s.step_animations(0.1);
    let long = ui.build_frame(&s);
    let long_time = long
        .text_runs
        .iter()
        .find(|t| t.id == "time-display")
        .unwrap();
    assert!(long_time.rect.width > short_time.rect.width);
    assert_ne!(short_time.rect.width, 110.0);
    assert!(long
        .text_runs
        .iter()
        .any(|t| t.id == "btnYoutubeQuality-label" && t.text == "Audio only"));
    s.active_dropdown = Some(DropdownKind::YoutubeQuality);
    assert!(ui
        .build_frame(&s)
        .text_runs
        .iter()
        .any(|t| t.id == "dropdown-opt-lbl-1" && t.text == "Audio only"));
    s.active_dropdown = None;

    s.duration_secs = 100.0;
    s.current_secs = 10.0;
    s.step_animations(0.1);
    s.current_secs = 20.0;
    s.step_animations(0.01);
    let fill_mid = s.anim.progress_fill_ratio;
    assert!(fill_mid > 0.10 && fill_mid < 0.20, "fill_mid={fill_mid}");
    for _ in 0..5 {
        s.step_animations(0.01);
    }
    assert!((s.anim.progress_fill_ratio - 0.20).abs() < 1e-5);
    s.current_secs = 80.0;
    s.step_animations(0.01);
    assert!((s.anim.progress_fill_ratio - 0.80).abs() < 1e-5);

    s.auto_hide_controls = true;
    s.anim.controls_t = 1.0;
    let full = ui.build_frame(&s);
    let full_bar = full
        .solid_rects
        .iter()
        .find(|r| r.id == "controls-bar-backdrop")
        .unwrap();
    let base_y = full_bar.rect.y;
    s.anim.controls_t = 0.5;
    let mid = ui.build_frame(&s);
    let mid_bar = mid
        .solid_rects
        .iter()
        .find(|r| r.id == "controls-bar-backdrop")
        .unwrap();
    let expected_y = base_y + 8.0 * (1.0 - s.anim.controls_t);
    assert!((mid_bar.rect.y - expected_y).abs() < 0.01);
    s.anim.controls_t = 1.0;
    for _ in 0..3 {
        s.step_animations(0.1);
    }
    assert!(s.anim.controls_t > 0.0 && s.anim.controls_t < 0.2);
    for _ in 0..5 {
        s.step_animations(0.1);
    }
    assert_eq!(s.anim.controls_t, 0.0);
}

#[test]
fn ab_loop_badge_pulses_opacity_without_scaling_or_shifting_text() {
    let ui = HybridUi::new();
    let base = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        playing: true,
        ..Default::default()
    };

    // Electron `.ab-loop-indicator` (`main.css:2636-2656`) runs `animation: pulse`, whose
    // keyframes (`animations.css:123-126`) animate opacity only. Scaling the subtree (the old
    // `PulseGlow`) re-rasterized the label at a new fractional font size every frame, making the
    // text shimmer and shake.
    for ab_loop in [
        AbLoopState::PointASet(2_000),
        AbLoopState::Active(2_000, 12_000),
    ] {
        let mut rest = base.clone();
        rest.ab_loop = ab_loop;
        rest.anim.ab_pulse_phase = 0.0;
        let rest_frame = ui.build_frame(&rest);
        let rest_pill = rest_frame
            .glass_panels
            .iter()
            .find(|g| g.id == "ab-loop-indicator")
            .expect("ab-loop-indicator");
        let rest_label = rest_frame
            .text_runs
            .iter()
            .find(|t| t.id == "ab-loop-indicator-label")
            .expect("ab-loop-indicator-label");
        assert_eq!(rest_label.font_role, FontRole::Mono);
        assert_eq!(rest_label.weight, 600);
        assert!((rest_label.font_size_px - 11.5).abs() < f32::EPSILON);
        assert!(rest_frame
            .solid_rects
            .iter()
            .any(|r| r.id == "ab-loop-indicator-dot"));
        if matches!(ab_loop, AbLoopState::PointASet(_)) {
            assert!(
                rest_pill.glass.width < 110.0,
                "the A-only pill must hug its label cleanly"
            );
        }

        let mut peak = rest.clone();
        peak.anim.ab_pulse_phase = 0.5;
        let peak_frame = ui.build_frame(&peak);
        let peak_pill = peak_frame
            .glass_panels
            .iter()
            .find(|g| g.id == "ab-loop-indicator")
            .expect("ab-loop-indicator");
        let peak_label = peak_frame
            .text_runs
            .iter()
            .find(|t| t.id == "ab-loop-indicator-label")
            .expect("ab-loop-indicator-label");

        assert_eq!(
            (
                peak_pill.glass.x,
                peak_pill.glass.y,
                peak_pill.glass.width,
                peak_pill.glass.height
            ),
            (
                rest_pill.glass.x,
                rest_pill.glass.y,
                rest_pill.glass.width,
                rest_pill.glass.height
            ),
            "pulse must not move or scale the pill ({ab_loop:?})"
        );
        assert_eq!(
            peak_label.rect, rest_label.rect,
            "pulse must not move or scale the label ({ab_loop:?})"
        );
        assert!(
            (peak_label.font_size_px - 11.5).abs() < f32::EPSILON,
            "pulse must not change the rasterized font size ({ab_loop:?})"
        );
        assert!(
            (peak_pill.glass.opacity - 0.6).abs() < 0.01,
            "pulse peak should fade the glass pill to 0.6 ({ab_loop:?})"
        );
        assert!(
            (peak_label.color[3] - 0.96 * 0.6).abs() < 0.02,
            "the label should fade with the pill ({ab_loop:?})"
        );
    }
}

#[test]
fn screenshot_capture_delete_and_restore_animation_parity_with_electron() {
    use hybrid_ui::motion::{evaluate_keyframe, KeyframeId, MotionProfile};
    use hybrid_ui::primitives::HitTarget;
    use hybrid_ui::state::{CarouselMode, UiState};
    use hybrid_ui::HybridUi;

    let ui = HybridUi::new();

    // 1. PreviewDeletePop keyframe matches CSS @keyframes previewDeletePop exactly
    let del_0 = evaluate_keyframe(KeyframeId::PreviewDeletePop, 0.0, MotionProfile::Balanced);
    assert!((del_0.scale_x - 1.0).abs() < 1e-4);
    assert!((del_0.rotate_deg - 0.0).abs() < 1e-4);
    assert!((del_0.opacity - 1.0).abs() < 1e-4);

    let del_30 = evaluate_keyframe(KeyframeId::PreviewDeletePop, 0.30, MotionProfile::Balanced);
    assert!((del_30.scale_x - 1.04).abs() < 1e-3);
    assert!((del_30.rotate_deg - (-1.0)).abs() < 1e-3);
    assert!((del_30.opacity - 1.0).abs() < 1e-3);
    assert!((del_30.glow - 0.15).abs() < 1e-3);

    let del_100 = evaluate_keyframe(KeyframeId::PreviewDeletePop, 1.0, MotionProfile::Balanced);
    assert!((del_100.scale_x - 0.75).abs() < 1e-3);
    assert!((del_100.rotate_deg - 2.0).abs() < 1e-3);
    assert!((del_100.translate_y - 24.0).abs() < 1e-3);
    assert!((del_100.opacity - 0.0).abs() < 1e-3);
    assert!((del_100.glow - (-0.3)).abs() < 1e-3);

    // 2. PreviewRestorePop keyframe matches CSS @keyframes previewRestorePop exactly
    let res_0 = evaluate_keyframe(KeyframeId::PreviewRestorePop, 0.0, MotionProfile::Balanced);
    assert!((res_0.scale_x - 0.85).abs() < 1e-3);
    assert!((res_0.translate_y - 10.0).abs() < 1e-3);
    assert!((res_0.opacity - 0.0).abs() < 1e-3);

    let res_70 = evaluate_keyframe(KeyframeId::PreviewRestorePop, 0.70, MotionProfile::Balanced);
    assert!((res_70.scale_x - 1.02).abs() < 1e-3);
    assert!((res_70.translate_y - (-2.0)).abs() < 1e-3);
    assert!((res_70.opacity - 1.0).abs() < 1e-3);

    let res_100 = evaluate_keyframe(KeyframeId::PreviewRestorePop, 1.0, MotionProfile::Balanced);
    assert!((res_100.scale_x - 1.0).abs() < 1e-3);
    assert!((res_100.translate_y - 0.0).abs() < 1e-3);
    assert!((res_100.opacity - 1.0).abs() < 1e-3);

    // 3. BadgePopIn matches CSS @keyframes badgePopIn: scale(0.85) -> 1.0, opacity: 0 -> 1
    let b_0 = evaluate_keyframe(KeyframeId::BadgePopIn, 0.0, MotionProfile::Balanced);
    assert!((b_0.scale_x - 0.85).abs() < 1e-3);
    assert!((b_0.opacity - 0.0).abs() < 1e-3);
    let b_100 = evaluate_keyframe(KeyframeId::BadgePopIn, 1.0, MotionProfile::Balanced);
    assert!((b_100.scale_x - 1.0).abs() < 1e-3);
    assert!((b_100.opacity - 1.0).abs() < 1e-3);

    // 4. ScreenshotNoticeIn matches CSS @keyframes screenshotNoticeIn: translateY(-8px) scale(0.94) -> 1.0
    let n_0 = evaluate_keyframe(KeyframeId::ScreenshotNoticeIn, 0.0, MotionProfile::Balanced);
    assert!((n_0.translate_y - (-8.0)).abs() < 1e-3);
    assert!((n_0.scale_x - 0.94).abs() < 1e-3);
    assert!((n_0.opacity - 0.0).abs() < 1e-3);
    let n_100 = evaluate_keyframe(KeyframeId::ScreenshotNoticeIn, 1.0, MotionProfile::Balanced);
    assert!((n_100.translate_y - 0.0).abs() < 1e-3);
    assert!((n_100.scale_x - 1.0).abs() < 1e-3);
    assert!((n_100.opacity - 1.0).abs() < 1e-3);

    // 5. Visual Styling: SinglePreview deleting card has red border (2px) and red glow
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::SinglePreview,
        screenshot_badge: Some(("Deleted".into(), true)),
        ..Default::default()
    };
    s.anim.screenshot_deleting = true;
    s.anim.screenshot_t = 0.0;
    let del_frame = ui.build_frame(&s);
    let del_card = del_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .expect("screenshot-preview glass");
    assert_eq!(del_card.glass.border_width, 0.0);
    assert_eq!(del_card.glass.outer_ring_width, 2.0);
    assert_eq!(
        del_card.glass.outer_ring_color,
        [1.0, 77.0 / 255.0, 77.0 / 255.0, 1.0]
    );
    assert_eq!(
        del_card.glass.shadow_color,
        [1.0, 77.0 / 255.0, 77.0 / 255.0, 0.4]
    );

    // 6. Visual Styling: SinglePreview restored card has 2px green outer ring + green glow
    s.anim.screenshot_deleting = false;
    s.screenshot_badge = Some(("Restored".into(), false));
    s.anim.screenshot_t = 1.0;
    let res_frame = ui.build_frame(&s);
    let res_card = res_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .expect("screenshot-preview glass");
    assert_eq!(res_card.glass.border_width, 0.0);
    assert_eq!(res_card.glass.outer_ring_width, 2.0);
    assert_eq!(
        res_card.glass.outer_ring_color,
        [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 1.0]
    );
    assert_eq!(
        res_card.glass.shadow_color,
        [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 0.35]
    );
    assert_eq!(res_card.glass.shadow_blur, 36.0);

    // 7. Visual Styling: Normal preview has rgba(18, 18, 18, 0.96) bg, 1px white ring
    s.screenshot_badge = None;
    s.anim.screenshot_t = 1.0;
    let normal_frame = ui.build_frame(&s);
    let normal_card = normal_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .expect("screenshot-preview glass");
    assert_eq!(normal_card.glass.border_width, 0.0);
    assert_eq!(
        normal_card.glass.fill_color_0,
        [18.0 / 255.0, 18.0 / 255.0, 18.0 / 255.0, 0.96]
    );
    assert_eq!(normal_card.glass.outer_ring_width, 1.0);
    assert_eq!(normal_card.glass.outer_ring_color, [1.0, 1.0, 1.0, 0.18]);
    assert_eq!(normal_card.glass.shadow_blur, 0.0);
    assert_eq!(normal_card.glass.shadow_color, [0.0, 0.0, 0.0, 0.0]);

    // 8. Hover state: hovering single preview scales by 1.03; card radius is 12px, img is 8px
    assert_eq!(normal_card.glass.corner_radii, [12.0; 4]);
    assert_eq!(
        normal_frame
            .image_slots
            .iter()
            .find(|i| i.id == "screenshot-preview-img")
            .unwrap()
            .corner_radius,
        8.0
    );
    s.hovered_target = Some(HitTarget::SinglePreviewOpenFolder);
    let hover_frame = ui.build_frame(&s);
    let hover_card = hover_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .expect("hover screenshot-preview");
    assert!((hover_card.glass.width - 260.0 * 1.03).abs() < 1.0);

    // 8b. Carousel mode: card radius is 12px, img is 8px, and hovering scales by 1.02
    let car_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::DeleteCarousel,
        carousel_total: 2,
        carousel_index: 0,
        hovered_target: Some(HitTarget::CarouselNext),
        ..Default::default()
    };
    let car_frame = ui.build_frame(&car_s);
    let car_card = car_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-carousel")
        .expect("carousel card");
    assert_eq!(car_card.glass.corner_radii, [12.0; 4]);
    assert!((car_card.glass.width - 260.0 * 1.02).abs() < 1.0);
    assert_eq!(
        car_frame
            .image_slots
            .iter()
            .find(|i| i.id == "screenshot-carousel-img")
            .unwrap()
            .corner_radius,
        8.0
    );

    // 9. State Lifecycle: Single screenshot capture entrance (0.3s) -> hold (1.8s) -> exit .hiding (0.3s) -> Hidden
    let mut live_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::SinglePreview,
        ..Default::default()
    };
    live_s.anim.trigger_screenshot_in(1.8);
    assert_eq!(live_s.anim.screenshot_t, 0.0);
    assert_eq!(live_s.anim.screenshot_ttl_secs, 1.8);
    assert!(!live_s.anim.screenshot_hiding);

    // Step 0.3s in 0.05s increments: entrance animation settles to 1.0
    for _ in 0..6 {
        live_s.step_animations(0.05);
    }
    assert!((live_s.anim.screenshot_t - 1.0).abs() < 1e-4);
    assert!(live_s.anim.screenshot_ttl_secs > 1.4);
    assert_eq!(live_s.carousel_mode, CarouselMode::SinglePreview);

    // Step remaining hold time (1.55s in 0.05s increments): triggers screenshot_hiding = true
    for _ in 0..31 {
        live_s.step_animations(0.05);
    }
    assert_eq!(live_s.anim.screenshot_ttl_secs, 0.0);
    assert!(live_s.anim.screenshot_hiding);
    assert_eq!(live_s.carousel_mode, CarouselMode::SinglePreview);

    // Step mid-hiding (0.15s in 0.05s increments): card is still visible, exit_t interpolated
    for _ in 0..3 {
        live_s.step_animations(0.05);
    }
    assert!((live_s.anim.screenshot_exit_t - 0.50).abs() < 1e-2);
    assert_eq!(live_s.carousel_mode, CarouselMode::SinglePreview);

    // Step remaining exit time (0.20s in 0.05s increments): card is removed and hidden
    for _ in 0..4 {
        live_s.step_animations(0.05);
    }
    assert_eq!(live_s.carousel_mode, CarouselMode::Hidden);
    assert!(!live_s.anim.screenshot_hiding);

    // 10. State Lifecycle: Delete screenshot dismisses within 0.45s
    live_s.carousel_mode = CarouselMode::SinglePreview;
    live_s.screenshot_badge = Some(("Deleted".into(), true));
    live_s.anim.trigger_screenshot_delete();
    assert!(live_s.anim.screenshot_deleting);
    assert_eq!(live_s.anim.screenshot_t, 0.0);
    assert_eq!(live_s.anim.screenshot_ttl_secs, 0.45);

    for _ in 0..10 {
        live_s.step_animations(0.05);
    }
    assert_eq!(live_s.carousel_mode, CarouselMode::Hidden);
    assert!(!live_s.anim.screenshot_deleting);

    // 11. State Lifecycle: Notice pill enters (0.22s) -> holds (1.8s) -> exits .hiding (0.20s) -> None
    live_s.screenshot_notice = Some("No screenshots to delete".into());
    live_s.anim.trigger_screenshot_notice();
    assert_eq!(live_s.anim.screenshot_notice_t, 0.0);
    assert_eq!(live_s.anim.screenshot_notice_ttl_secs, 1.8);
    assert!(!live_s.anim.screenshot_notice_hiding);

    for _ in 0..5 {
        live_s.step_animations(0.05);
    }
    assert!((live_s.anim.screenshot_notice_t - 1.0).abs() < 1e-4);
    assert!(live_s.screenshot_notice.is_some());

    for _ in 0..32 {
        live_s.step_animations(0.05);
    }
    assert!(live_s.anim.screenshot_notice_hiding);

    for _ in 0..5 {
        live_s.step_animations(0.05);
    }
    assert_eq!(live_s.screenshot_notice, None);
    assert!(!live_s.anim.screenshot_notice_hiding);

    // 12. Carousel Mode: Delete pop styling, overlays suppressed, and lifecycle
    let mut car_del_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::DeleteCarousel,
        carousel_total: 3,
        carousel_index: 2,
        ..Default::default()
    };
    car_del_s.screenshot_badge = Some(("Deleted".into(), true));
    car_del_s.anim.trigger_screenshot_delete();
    let car_del_frame = ui.build_frame(&car_del_s);
    let car_del_card = car_del_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-carousel")
        .expect("carousel card");
    assert_eq!(car_del_card.glass.border_width, 0.0);
    assert_eq!(car_del_card.glass.outer_ring_width, 2.0);
    assert_eq!(
        car_del_card.glass.outer_ring_color,
        [1.0, 77.0 / 255.0, 77.0 / 255.0, 1.0]
    );
    // Carousel `.deleting` only raises opacity in Electron; shadow stays base.
    assert_eq!(car_del_card.glass.shadow_color, [0.0, 0.0, 0.0, 0.5]);
    // Overlays suppressed during delete animation
    assert!(!car_del_frame.hit_regions.iter().any(|h| matches!(
        h.target,
        HitTarget::CarouselPrev
            | HitTarget::CarouselNext
            | HitTarget::CarouselConfirm
            | HitTarget::CarouselClose
    )));
    // Badge shows "DELETED" with red styling
    let car_badge_text = car_del_frame
        .text_runs
        .iter()
        .find(|t| t.id == "carousel-badge")
        .expect("carousel-badge");
    assert_eq!(car_badge_text.text, "DELETED");
    // Step 0.45s to verify dismissal
    for _ in 0..10 {
        car_del_s.step_animations(0.05);
    }
    assert_eq!(car_del_s.carousel_mode, CarouselMode::Hidden);
    assert!(!car_del_s.anim.screenshot_deleting);

    // 13. Carousel Mode: Restore pop styling, overlays suppressed, and lifecycle
    let mut car_res_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::RestoreCarousel,
        carousel_total: 3,
        carousel_index: 2,
        ..Default::default()
    };
    car_res_s.screenshot_badge = Some(("Restored".into(), false));
    car_res_s.anim.trigger_screenshot_in(0.40);
    let car_res_frame = ui.build_frame(&car_res_s);
    let car_res_card = car_res_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-carousel")
        .expect("carousel card");
    assert_eq!(car_res_card.glass.border_width, 0.0);
    assert_eq!(car_res_card.glass.outer_ring_width, 2.0);
    assert_eq!(
        car_res_card.glass.outer_ring_color,
        [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 1.0]
    );
    assert_eq!(car_res_card.glass.opacity, 0.0);
    // When settled at t=1.0, opacity is 1.0 and the green glow is full 0.40.
    car_res_s.anim.screenshot_t = 1.0;
    let car_res_settled = ui.build_frame(&car_res_s);
    let car_res_card_settled = car_res_settled
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-carousel")
        .expect("carousel card");
    assert_eq!(
        car_res_card_settled.glass.shadow_color,
        [52.0 / 255.0, 211.0 / 255.0, 153.0 / 255.0, 0.40]
    );
    assert_eq!(car_res_card_settled.glass.border_width, 0.0);
    assert_eq!(car_res_card_settled.glass.outer_ring_width, 2.0);
    assert_eq!(car_res_card_settled.glass.opacity, 1.0);
    car_res_s.anim.screenshot_t = 0.0;
    assert!(!car_res_frame.hit_regions.iter().any(|h| matches!(
        h.target,
        HitTarget::CarouselPrev
            | HitTarget::CarouselNext
            | HitTarget::CarouselConfirm
            | HitTarget::CarouselClose
    )));
    let car_res_badge = car_res_frame
        .text_runs
        .iter()
        .find(|t| t.id == "carousel-badge")
        .expect("carousel-badge");
    assert_eq!(car_res_badge.text, "RESTORED");
    // Step 0.40s in 0.05s increments: settles restore pop and triggers hiding
    for _ in 0..8 {
        car_res_s.step_animations(0.05);
    }
    assert!(car_res_s.anim.screenshot_hiding);
    // Step 0.30s hiding exit transition: cleanly hides
    for _ in 0..7 {
        car_res_s.step_animations(0.05);
    }
    assert_eq!(car_res_s.carousel_mode, CarouselMode::Hidden);

    // 14. Screenshot notice Frosted Cinema glass pill + Camera-Off icon
    let not_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        screenshot_notice: Some("No screenshots to delete".into()),
        ..Default::default()
    };
    let not_frame = ui.build_frame(&not_s);
    let not_glass = not_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-notice")
        .expect("screenshot-notice glass");
    assert_eq!(
        not_glass.glass.fill_color_0,
        [14.0 / 255.0, 17.0 / 255.0, 24.0 / 255.0, 0.72]
    );
    assert_eq!(not_glass.glass.border_color_0, [1.0, 1.0, 1.0, 0.12]);
    assert!(not_frame
        .svg_quads
        .iter()
        .any(|q| q.id == "screenshot-notice-icon" && q.svg == SvgId::NoticeCameraOff));
    let not_text = not_frame
        .text_runs
        .iter()
        .find(|t| t.id == "screenshot-notice-text")
        .expect("screenshot-notice text");
    assert_eq!(not_text.color, [1.0, 1.0, 1.0, 0.96]);
}

/// Emits numeric keyframe samples for the Python parity harness and verifies that
/// rotation + brightness are applied to every visible primitive during delete.
#[test]
fn screenshot_delete_keyframe_samples_and_subtree_rotation_parity() {
    // Machine-readable lines consumed by qa/verify_screenshot_animation.py
    for t in [0.0_f32, 0.15, 0.3, 0.45, 0.6, 0.85, 1.0] {
        for (name, id) in [
            ("DELETE", KeyframeId::PreviewDeletePop),
            ("RESTORE", KeyframeId::PreviewRestorePop),
        ] {
            let k = evaluate_keyframe(id, t, MotionProfile::Balanced);
            println!(
                "KFSAMPLE {} t={:.2} scale={:.6} rotate={:.6} tx={:.6} ty={:.6} opacity={:.6} brightness={:.6}",
                name, t, k.scale_x, k.rotate_deg, k.translate_x, k.translate_y, k.opacity, k.brightness
            );
        }
    }

    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::SinglePreview,
        screenshot_badge: Some(("Deleted".into(), true)),
        ..Default::default()
    };
    s.anim.trigger_screenshot_delete();

    // Applied (post-transform) geometry for comparison with real Electron
    // computed `transform` matrices (CSS scales the translation).
    for t_applied in [0.0_f32, 0.15, 0.3, 0.45, 0.6, 0.85, 1.0] {
        s.anim.screenshot_t = t_applied;
        let af = ui.build_frame(&s);
        let ai = af
            .image_slots
            .iter()
            .find(|i| i.id == "screenshot-preview-img")
            .expect("screenshot image");
        println!(
            "APPLIED t={:.2} x={:.4} y={:.4} w={:.4} h={:.4} rotate={:.6} brightness={:.6} opacity={:.6}",
            t_applied, ai.rect.x, ai.rect.y, ai.rect.width, ai.rect.height,
            ai.rotation_deg, ai.brightness, ai.opacity
        );
    }

    // Mid delete (t ~ 0.15): brighten + tilt phase.
    s.anim.screenshot_t = 0.15;
    let mid = ui.build_frame(&s);
    let card = mid
        .glass_panels
        .iter()
        .find(|g| g.id == "screenshot-preview")
        .expect("screenshot-preview glass");
    assert!(card.glass.rotation_deg.abs() > 0.1, "glass card must tilt");
    assert!(
        card.glass.fill_color_0[0] > 18.0 / 255.0,
        "glass must brighten"
    );
    let img = mid
        .image_slots
        .iter()
        .find(|i| i.id == "screenshot-preview-img")
        .expect("screenshot image");
    assert!(img.rotation_deg.abs() > 0.1, "image must tilt");
    assert!(img.brightness > 1.0, "image must brighten");
    let badge_text = mid
        .text_runs
        .iter()
        .find(|t| t.id == "screenshot-preview-badge-text")
        .expect("badge text");
    assert!(badge_text.rotation_deg.abs() > 0.1, "text must tilt");
    let badge_solid = mid
        .solid_rects
        .iter()
        .find(|r| r.id == "screenshot-preview-badge-bg")
        .expect("badge bg");
    assert!(badge_solid.rotation_deg.abs() > 0.1, "badge bg must tilt");

    // Electron carousel has no visible confirm pill.
    let mut carousel = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        carousel_mode: CarouselMode::DeleteCarousel,
        ..Default::default()
    };
    carousel.anim.screenshot_t = 1.0;
    let cframe = ui.build_frame(&carousel);
    assert!(
        !cframe
            .solid_rects
            .iter()
            .any(|r| r.id.starts_with("carousel-confirm")),
        "Electron carousel has no confirm pill"
    );
    assert!(
        !cframe
            .text_runs
            .iter()
            .any(|t| t.id.starts_with("carousel-confirm")),
        "Electron carousel has no confirm label"
    );
}

/// Guards the CSS-equivalent animations wired from the previously dormant keyframes.
#[test]
fn dormant_keyframes_are_now_driven_in_the_renderer() {
    use hybrid_ui::state::RecordingIndicatorMode;
    let ui = HybridUi::new();

    // Recording pill entrance (recordingPillIn).
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        recording_indicator: RecordingIndicatorMode::BurstActive { count: 1 },
        ..Default::default()
    };
    s.anim.recording_pill_t = 0.3;
    let f = ui.build_frame(&s);
    let pill = f
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-burst-pill")
        .unwrap();
    assert!(pill.glass.opacity < 1.0, "recording pill must fade in");

    // UpdateAvailable toast no longer emits the clashing sky-blue pulse dot (Card 08).
    let mut tstate = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        ..Default::default()
    };
    tstate.push_toast(ToastItem::new(
        1,
        ToastKind::UpdateAvailable,
        "Update available",
    ));
    tstate.anim.elapsed_secs = 1.0;
    let tf = ui.build_frame(&tstate);
    assert!(
        !tf.solid_rects
            .iter()
            .any(|r| r.id.starts_with("toast-pulse-dot")),
        "clashing sky-blue pulse dot must be removed from UpdateAvailable toast"
    );

    // Welcome entrance (welcomeTitlebarIn / welcomeControlIn).
    let mut w = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: true,
        ..Default::default()
    };
    w.anim.welcome_t = 0.5;
    let wf = ui.build_frame(&w);
    let btn = wf
        .solid_rects
        .iter()
        .find(|r| r.id == "btnOpenFile-bg")
        .unwrap();
    assert!(btn.color[3] < 1.0, "welcome controls must fade in");

    // Shadow tokens exist for all three themes.
    for m in [ThemeMode::Dark, ThemeMode::Oled, ThemeMode::Light] {
        let tok = ThemeTokens::for_mode(m);
        assert!(tok.shadow_sm[3] > 0.0 && tok.shadow_lg[3] > tok.shadow_sm[3]);
    }
}

#[test]
fn forensic_audit_visual_and_token_regressions() {
    let ui = HybridUi::new();

    // Finding #38: custom accent updates shadow_glow to track accent_dim (not hardcoded red).
    let tok = ThemeTokens::for_mode(ThemeMode::Dark).with_accent_hex("#3b82f6");
    assert_eq!(tok.shadow_glow, tok.accent_dim);
    assert!(tok.shadow_glow[2] > tok.shadow_glow[0]);

    // Finding #25: audio-only playback renders dedicated audio-mode stage.
    let audio_state = UiState {
        welcome_active: false,
        is_audio_only: true,
        loading_visible: false,
        window_title: "Track 01.flac".to_string(),
        ..Default::default()
    };
    let audio_frame = ui.build_frame(&audio_state);
    assert!(
        audio_frame
            .glass_panels
            .iter()
            .any(|g| g.id == "audio-mode-stage"),
        "audio-only mode must render audio-mode-stage"
    );
    assert!(
        audio_frame
            .text_runs
            .iter()
            .any(|t| t.id == "audio-mode-badge" && t.text == "AUDIO ONLY"),
        "audio-only mode must render AUDIO ONLY badge"
    );

    // Finding #28: progress-hover-thumb Z-index sits above mid-layer overlays (50-60) & below titlebar (1400).
    let hover_state = UiState {
        welcome_active: false,
        duration_secs: 200.0,
        hover_thumb_norm: Some(0.5),
        hover_thumb_has_frame: true,
        ..Default::default()
    };
    let hover_frame = ui.build_frame(&hover_state);
    let hover_glass = hover_frame
        .glass_panels
        .iter()
        .find(|g| g.id == "progress-hover-thumb")
        .expect("progress-hover-thumb glass panel");
    assert!(
        hover_glass.z_index > ZIndex::TOP_RIGHT_VOLUME_OSD
            && hover_glass.z_index < ZIndex::TITLEBAR,
        "progress-hover-thumb z={} must exceed overlays (60) and stay under titlebar (1400)",
        hover_glass.z_index
    );

    // Finding #29: @media (max-width: 640px) stacks .bg-accordion-gallery cards vertically with min-height 64px.
    let mut narrow = UiState {
        viewport_w: 600.0,
        viewport_h: 720.0,
        active_modal: Some(ModalId::BgSettings),
        bg_accordion_open: true,
        ..Default::default()
    };
    narrow.anim.modal_t = 1.0;
    narrow.anim.bg_accordion_t = 1.0;
    let narrow_frame = ui.build_frame(&narrow);
    let card_rects: Vec<_> = narrow_frame
        .solid_rects
        .iter()
        .filter(|r| r.id.starts_with("bg-card-frame-"))
        .map(|r| r.rect)
        .collect();
    assert_eq!(
        card_rects.len(),
        5,
        "all 5 accordion cards must render at <= 640px"
    );
    for w in card_rects.windows(2) {
        assert!(
            (w[0].x - w[1].x).abs() < 1.5,
            "narrow accordion cards must share x column: {} vs {}",
            w[0].x,
            w[1].x
        );
        assert!(
            w[1].y > w[0].y + w[0].height - 1.0,
            "narrow accordion cards must stack vertically"
        );
    }
    for r in &card_rects {
        assert!(
            r.height >= 64.0,
            "narrow accordion card min-height must be >= 64px, got {}",
            r.height
        );
    }
}

#[test]
fn audit_c2_c5_ui_focus_quality_button_scroll_dropdown_and_settings_parity() {
    let ui = HybridUi::new();

    // C2-03: compute_main_viewport_width shrinks by playlist width
    let mut st_pl = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    assert!((hybrid_ui::layout::compute_main_viewport_width(&st_pl) - 1280.0).abs() < 0.1);
    st_pl.playlist.open = true;
    st_pl.anim.playlist_t = 1.0;
    assert!((hybrid_ui::layout::compute_main_viewport_width(&st_pl) - 960.0).abs() < 0.1);

    // C5-02: #btnYoutubeQuality uses 13.0px font and auto width (not capped at 96px for "1440p (HD)")
    let mut yt_bar = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        is_youtube: true,
        youtube_quality_label: "1440p (HD)".to_string(),
        ..Default::default()
    };
    let yt_frame = ui.build_frame(&yt_bar);
    let q_lbl = yt_frame
        .text_runs
        .iter()
        .find(|t| t.id == "btnYoutubeQuality-label")
        .expect("btnYoutubeQuality-label");
    assert!((q_lbl.font_size_px - 13.0).abs() < 0.01);
    let q_hit = yt_frame
        .hit_regions
        .iter()
        .find(|r| r.target == HitTarget::YoutubeQualityButton)
        .expect("YoutubeQualityButton hit region");
    assert!(
        q_hit.rect.width >= 85.0 && q_hit.rect.width < 96.0,
        "1440p (HD) auto width should size to text+padding without fixed 96px clamp, got {}",
        q_hit.rect.width
    );
    let mut yt_auto = yt_bar.clone();
    yt_auto.youtube_quality_label = "Auto".to_string();
    let auto_frame = ui.build_frame(&yt_auto);
    let auto_hit = auto_frame
        .hit_regions
        .iter()
        .find(|r| r.target == HitTarget::YoutubeQualityButton)
        .expect("Auto YoutubeQualityButton hit region");
    assert!(
        auto_hit.rect.width < 70.0 && auto_hit.rect.width < q_hit.rect.width,
        "Auto label should auto-size narrower than 1440p (HD) and below 96px clamp, got {}",
        auto_hit.rect.width
    );

    // C5-02 + C5-01: Quality dropdown uses ZIndex::QUALITY_DROPDOWN layer, 240px max-height, and visible focus highlight
    yt_bar.youtube_quality_options = (0..12).map(|i| format!("{}p", 144 + i * 100)).collect();
    yt_bar.active_dropdown = Some(DropdownKind::YoutubeQuality);
    yt_bar.focused_target = Some(HitTarget::DropdownOption(1));
    yt_bar.focus_visible = true;
    let dd_frame = ui.build_frame(&yt_bar);
    let menu_bg = dd_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "dropdown-menu-bg")
        .expect("dropdown-menu-bg");
    assert_eq!(
        menu_bg.z_index,
        ZIndex::CONTROLS_WRAPPER + ZIndex::QUALITY_DROPDOWN
    );
    assert!(
        menu_bg.rect.height <= 240.0 + 0.1,
        "dropdown max height must be 240px, got {}",
        menu_bg.rect.height
    );
    assert!(
        dd_frame
            .solid_rects
            .iter()
            .any(|r| r.id == "dropdown-scroll-thumb"),
        "overflowing dropdown must render scroll thumb"
    );
    let foc_opt = dd_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "dropdown-opt-bg-1")
        .expect("focused unselected dropdown option must render visible highlight");
    assert!(
        foc_opt.border_width >= 1.0,
        "focused dropdown option must have visible border"
    );

    // C5-02: Settings YouTube hint updates for signed-in state, busy disabled buttons, and POT badge
    let mut sett = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        settings_scroll_y: 1200.0,
        youtube_signed_in: true,
        youtube_pot_active: true,
        youtube_extras_enabled: true,
        ytdlp_checking: true,
        ytdlp_update_available: true,
        ytdlp_updating: true,
        ..Default::default()
    };
    sett.open_modal(ModalId::Settings);
    sett.anim.modal_t = 1.0;
    let sett_frame = ui.build_frame(&sett);
    let hint = sett_frame
        .text_runs
        .iter()
        .find(|t| t.id == "yt-account-hint")
        .expect("yt-account-hint");
    assert!(hint.text.contains("Signed in to YouTube"));
    assert!(sett_frame
        .text_runs
        .iter()
        .any(|t| t.id == "ytdlp-pot-lbl" && t.text == "POT: Active"));
    assert!(sett_frame
        .text_runs
        .iter()
        .any(|t| t.id == "ytdlp-check-btn-lbl" && t.text == "Checking..."));
    assert!(sett_frame
        .text_runs
        .iter()
        .any(|t| t.id == "ytdlp-update-btn-lbl" && t.text == "Updating..."));
    assert!(
        !sett_frame
            .hit_regions
            .iter()
            .any(|r| r.target == HitTarget::YtdlpCheckUpdate
                || r.target == HitTarget::YtdlpPerformUpdate),
        "busy check/update buttons must not emit clickable HitTargets"
    );
}

#[test]
fn audit_fixes_ux_c2_c3_quality_active_stats_hwdec_and_settings_yt_busy_feedback() {
    let ui = HybridUi::new();

    // UX-C2: btnYoutubeQuality shows active highlight when DropdownKind::YoutubeQuality is open
    let mut s_closed = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        is_youtube: true,
        youtube_quality_label: "1080p".to_string(),
        ..Default::default()
    };
    let closed_frame = ui.build_frame(&s_closed);
    assert!(
        !closed_frame
            .solid_rects
            .iter()
            .any(|r| r.id == "btnYoutubeQuality-active-bg"),
        "btnYoutubeQuality-active-bg must be absent when dropdown is closed"
    );
    let lbl_closed = closed_frame
        .text_runs
        .iter()
        .find(|t| t.id == "btnYoutubeQuality-label")
        .expect("btnYoutubeQuality-label closed");

    s_closed.active_dropdown = Some(DropdownKind::YoutubeQuality);
    let open_frame = ui.build_frame(&s_closed);
    assert!(
        open_frame
            .solid_rects
            .iter()
            .any(|r| r.id == "btnYoutubeQuality-active-bg"),
        "btnYoutubeQuality-active-bg must render when DropdownKind::YoutubeQuality is open"
    );
    let lbl_open = open_frame
        .text_runs
        .iter()
        .find(|t| t.id == "btnYoutubeQuality-label")
        .expect("btnYoutubeQuality-label open");
    assert_ne!(
        lbl_closed.color, lbl_open.color,
        "btnYoutubeQuality label color must switch to accent when DropdownKind::YoutubeQuality is open"
    );

    // UX-C3 / L19: stats_overlay matches the oracle's 7 telemetry rows (no HWDec / YT Quality)
    s_closed.active_dropdown = None;
    s_closed.stats_overlay.visible = true;
    s_closed.stats_overlay.hwdec = "d3d11va-zero-copy".to_string();
    let stats_frame = ui.build_frame(&s_closed);
    assert!(!stats_frame.text_runs.iter().any(|t| t.text == "HWDec:"));
    assert!(!stats_frame
        .text_runs
        .iter()
        .any(|t| t.text == "d3d11va-zero-copy"));
    assert!(!stats_frame
        .text_runs
        .iter()
        .any(|t| t.text == "YT Quality:"));
    assert_eq!(
        stats_frame
            .text_runs
            .iter()
            .filter(|t| t.id.starts_with("stats-row-key-"))
            .count(),
        7
    );
    let stats_bg = stats_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "stats-overlay-bg")
        .expect("stats-overlay-bg");
    assert!(
        stats_bg.rect.height >= 186.0,
        "stats overlay height must accommodate 7 rows cleanly, got {}",
        stats_bg.rect.height
    );

    // UX-C3: Settings YouTube auth & import in-flight buttons disable hits and update labels
    let mut sett_busy = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        settings_scroll_y: 1200.0,
        youtube_signed_in: false,
        youtube_extras_enabled: true,
        youtube_auth_in_flight: true,
        youtube_import_in_flight: true,
        ..Default::default()
    };
    sett_busy.open_modal(ModalId::Settings);
    sett_busy.anim.modal_t = 1.0;
    let busy_frame = ui.build_frame(&sett_busy);
    assert!(busy_frame
        .text_runs
        .iter()
        .any(|t| t.id == "yt-signin-lbl" && t.text == "Signing in..."));
    assert!(busy_frame
        .text_runs
        .iter()
        .any(|t| t.id == "yt-import-browser-btn-lbl" && t.text == "Importing..."));
    assert!(
        !busy_frame.hit_regions.iter().any(|r| matches!(
            r.target,
            HitTarget::YoutubeSignIn | HitTarget::YoutubeImportBrowserCookies
        )),
        "busy YouTube sign-in / browser-import buttons must not emit clickable HitTargets"
    );

    sett_busy.youtube_signed_in = true;
    let switch_busy_frame = ui.build_frame(&sett_busy);
    assert!(switch_busy_frame
        .text_runs
        .iter()
        .any(|t| t.id == "yt-switch-btn-lbl" && t.text == "Signing in..."));
    assert!(
        !switch_busy_frame
            .hit_regions
            .iter()
            .any(|r| r.target == HitTarget::YoutubeSwitchAccount),
        "busy Switch Account button must not emit clickable HitTarget"
    );
}

#[test]
fn audit_ui_regressions_a00_through_a14() {
    let ui = HybridUi::new();

    // A-00: ZWJ emoji in narrow text input must never panic in scroll_x.clamp
    let mut zwj_state = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        ..Default::default()
    };
    zwj_state.open_modal(ModalId::NetworkStream);
    let zwj = "👨‍👩‍👧‍👦".repeat(20);
    zwj_state.network_stream_url = zwj.clone();
    for cursor_pos in [0, zwj.len() / 2, zwj.len()] {
        zwj_state.text_cursors.network_stream.cursor = cursor_pos;
        zwj_state.text_cursors.network_stream.scroll_x = 120.0;
        let _ = ui.build_frame(&zwj_state);
    }

    // A-01: Light theme welcome/modal titlebar gets light strip backing for high contrast
    let mut lt = UiState {
        theme: ThemeMode::Light,
        welcome_active: true,
        ..Default::default()
    };
    let ltf = ui.build_frame(&lt);
    assert!(ltf
        .solid_rects
        .iter()
        .any(|r| r.id == "titlebar-light-strip"));

    // A-02: Light theme SeekIndicator, BurstActive, Saved pills use dark obsidian glass
    lt.welcome_active = false;
    lt.seek_indicator.visible = true;
    lt.seek_indicator.label = "01:23 / 05:00".into();
    lt.recording_indicator = RecordingIndicatorMode::BurstActive { count: 4 };
    let ltp = ui.build_frame(&lt);
    let seek_g = ltp
        .glass_panels
        .iter()
        .find(|g| g.id == "seek-indicator")
        .unwrap();
    assert!(seek_g.glass.fill_color_0[0] < 0.15);
    let burst_g = ltp
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-burst-pill")
        .unwrap();
    assert!(burst_g.glass.fill_color_0[0] < 0.15);

    // A-03: Scrolled Settings / BgSettings / Playlist never hijack ModalClose or header
    for (modal, scroll) in [
        (ModalId::Settings, 400.0_f32),
        (ModalId::BgSettings, 220.0_f32),
    ] {
        let mut ms = UiState {
            viewport_w: 1280.0,
            viewport_h: 500.0,
            settings_scroll_y: scroll,
            bg_settings_scroll_y: scroll,
            ..Default::default()
        };
        ms.open_modal(modal);
        let mf = ui.build_frame(&ms);
        let close_r = mf
            .hit_regions
            .iter()
            .find(|h| h.target == HitTarget::ModalClose)
            .expect("ModalClose present")
            .rect;
        let cx = close_r.x + close_r.width * 0.5;
        let cy = close_r.y + close_r.height * 0.5;
        let hit = ui.hit_test(&mf, cx, cy).map(|h| &h.target);
        assert_eq!(
            hit,
            Some(&HitTarget::ModalClose),
            "scrolled {modal:?} must not hijack ModalClose"
        );
    }

    // A-04: Enter / pulse animations preserve live hit regions and bg_section_cp excludes popover
    let mut anim_s = UiState {
        welcome_active: true,
        ..Default::default()
    };
    anim_s.anim.welcome_t = 0.4;
    let anim_f = ui.build_frame(&anim_s);
    assert!(anim_f
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::OpenFile));
    assert!(anim_f
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::TitlebarClose));

    // A-05: #bgAccordionPopover does not overlap BgSettings at 1280x720 with playlist open
    let mut acc_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: true,
        ..Default::default()
    };
    acc_s.playlist.open = true;
    acc_s.anim.playlist_t = 1.0;
    acc_s.open_modal(ModalId::BgSettings);
    acc_s.bg_accordion_open = true;
    let acc_f = ui.build_frame(&acc_s);
    let pop_g = acc_f
        .glass_panels
        .iter()
        .find(|g| g.id == "bg-accordion-popover")
        .unwrap();
    let panel_g = acc_f
        .glass_panels
        .iter()
        .find(|g| g.id == "modal-BgSettings")
        .unwrap();
    assert!(
        pop_g.glass.x + pop_g.glass.width <= panel_g.glass.x + 0.5,
        "popover right {} must not overlap BgSettings left {}",
        pop_g.glass.x + pop_g.glass.width,
        panel_g.glass.x
    );

    // A-06: #btnSpeed formats non-integer speeds without double "xx"
    let mut sp_s = UiState {
        welcome_active: false,
        speed: 1.5,
        ..Default::default()
    };
    let sp_f = ui.build_frame(&sp_s);
    let sp_txt = sp_f
        .text_runs
        .iter()
        .find(|t| t.id == "btnSpeed-label")
        .expect("btnSpeed-label");
    assert_eq!(sp_txt.text, "1.5x");
    sp_s.speed = 1.25;
    let sp_f2 = ui.build_frame(&sp_s);
    assert_eq!(
        sp_f2
            .text_runs
            .iter()
            .find(|t| t.id == "btnSpeed-label")
            .unwrap()
            .text,
        "1.25x"
    );

    // A-09: Unselected accordion cards render preview gradients + compact names
    assert!(acc_f
        .solid_rects
        .iter()
        .any(|r| r.id == "bg-accordion-preview-Particles" && r.gradient.is_some()));
    assert!(acc_f
        .text_runs
        .iter()
        .any(|t| t.id == "bg-card-compact-name-Particles"));

    // A-10: ModalClose gets focus-visible-ring when focused
    let mut foc_s = UiState::default();
    foc_s.open_modal(ModalId::Speed);
    foc_s.focused_target = Some(HitTarget::ModalClose);
    foc_s.focus_visible = true;
    let foc_f = ui.build_frame(&foc_s);
    assert!(foc_f
        .solid_rects
        .iter()
        .any(|r| r.id == "focus-visible-ring"));

    // A-12: MotionProfile::Reduced suppresses translation, rotation, and scale across all 40 keyframes
    for &kf in &KeyframeId::ALL {
        for t in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            let s = evaluate_keyframe(kf, t, MotionProfile::Reduced);
            assert_eq!(s.translate_x, 0.0, "{kf:?} @ {t} translate_x");
            assert_eq!(s.translate_y, 0.0, "{kf:?} @ {t} translate_y");
            assert_eq!(s.rotate_deg, 0.0, "{kf:?} @ {t} rotate_deg");
            assert_eq!(s.scale_x, 1.0, "{kf:?} @ {t} scale_x");
            assert_eq!(s.scale_y, 1.0, "{kf:?} @ {t} scale_y");
        }
    }

    // A-14: At 640x360, >= 8px spacing between volume slider thumb and time readout
    let narrow_vid = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        welcome_active: false,
        volume_pct: 100,
        ..Default::default()
    };
    let nvf = ui.build_frame(&narrow_vid);
    let thumb = nvf
        .solid_rects
        .iter()
        .find(|r| r.id == "volume-slider-thumb")
        .unwrap()
        .rect;
    let time_lbl = nvf
        .text_runs
        .iter()
        .find(|t| t.id == "time-display")
        .unwrap()
        .rect;
    assert!(
        time_lbl.x - (thumb.x + thumb.width) >= 8.0,
        "expected >= 8px gap between thumb right ({}) and time left ({})",
        thumb.x + thumb.width,
        time_lbl.x
    );
}

#[test]
fn review_regressions_scroll_child_clips_focus_clip_a11y_channels_and_narrow_accordion() {
    use hybrid_ui::layout::modal_scroll_max;
    use hybrid_ui::state::{ColorPickerTarget, TrackOption};

    let ui = HybridUi::new();

    // 1. A-08: Scrolled Audio modal shifts child pill clip_rect along with text rect
    let mut audio_s = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        welcome_active: false,
        audio_tracks: (1..=6)
            .map(|id| TrackOption {
                id,
                label: format!("Audio Track {id}"),
                lang: "en".into(),
                selected: id == 1,
                external: false,
            })
            .collect(),
        ..Default::default()
    };
    audio_s.open_modal(ModalId::Audio);
    let max_sc = modal_scroll_max(&audio_s);
    assert!(max_sc > 30.0, "expected Audio modal at 640x360 to scroll");
    audio_s.modal_scroll_y = 40.0;
    let af = ui.build_frame(&audio_s);
    let trk_lbl = af
        .text_runs
        .iter()
        .find(|t| t.id == "audio-trk-lbl-0")
        .expect("audio-trk-lbl-0 present");
    let trk_clip = trk_lbl.clip_rect.expect("audio-trk-lbl-0 has clip_rect");
    // Scrolled text rect must overlap its own shifted clip rect (non-zero height)
    assert!(
        trk_clip.height > 10.0
            && trk_lbl.rect.y >= trk_clip.y - 1.0
            && trk_lbl.rect.y < trk_clip.y + trk_clip.height,
        "scrolled child clip {:?} must follow scrolled text rect {:?}",
        trk_clip,
        trk_lbl.rect
    );

    // 2. A-08: Equalizer at 640x360 matches modal_scroll_max (can scroll all the way to Reset button)
    let mut eq_s = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        welcome_active: false,
        ..Default::default()
    };
    eq_s.open_modal(ModalId::Equalizer);
    let eq_max = modal_scroll_max(&eq_s);
    assert!(eq_max > 10.0);
    eq_s.modal_scroll_y = eq_max;
    let eqf = ui.build_frame(&eq_s);
    assert!(
        eqf.hit_regions
            .iter()
            .any(|h| h.target == HitTarget::EqReset),
        "EqReset must be reachable at modal_scroll_max={eq_max}"
    );

    // 3. A-10: focus-visible-ring inside scrolled Settings modal is clipped to body_clip (not full viewport)
    let mut set_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 500.0,
        settings_scroll_y: 80.0,
        ..Default::default()
    };
    set_s.open_modal(ModalId::Settings);
    set_s.focused_target = Some(HitTarget::SettingsThemeSelect);
    set_s.focus_visible = true;
    let set_f = ui.build_frame(&set_s);
    let ring = set_f
        .solid_rects
        .iter()
        .find(|r| r.id == "focus-visible-ring")
        .expect("focus-visible-ring emitted");
    let ring_clip = ring.clip_rect.expect("focus-visible-ring has clip_rect");
    assert!(
        ring_clip.height < set_s.viewport_h - 60.0,
        "focus-visible-ring clip {:?} must be bounded by Settings body_clip, not full viewport",
        ring_clip
    );

    // 4. A-10: Subtitles AccessKit SubOpacity uses 0..=100 range
    let mut sub_s = UiState {
        subtitle_bg_opacity_pct: 65,
        ..Default::default()
    };
    sub_s.open_modal(ModalId::Subtitles);
    let sub_f = ui.build_frame(&sub_s);
    let (_, sub_op_node) = sub_f
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Subtitle Background Opacity"))
        .expect("Subtitle Background Opacity slider present");
    assert_eq!(sub_op_node.min_numeric_value(), Some(0.0));
    assert_eq!(sub_op_node.max_numeric_value(), Some(100.0));
    assert_eq!(sub_op_node.numeric_value(), Some(65.0));

    // 5. A-10: ColorPicker AccessKit exposes all 4 channels (Hue 0..360, R/G/B 0..255 with actual values)
    let mut cp_s = UiState {
        accent_hex: "#3b82f6".into(),
        color_picker_hue: 217.0,
        ..Default::default()
    };
    cp_s.open_modal(ModalId::Settings);
    cp_s.active_color_picker = Some(ColorPickerTarget::Accent);
    let cp_f = ui.build_frame(&cp_s);
    let find_slider = |label: &str| {
        cp_f.a11y_tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .map(|(_, n)| n)
            .unwrap_or_else(|| panic!("missing color picker slider `{label}`"))
    };
    let hue = find_slider("Hue");
    assert_eq!(hue.max_numeric_value(), Some(360.0));
    assert_eq!(hue.numeric_value(), Some(217.0));
    let red = find_slider("Red Channel");
    assert_eq!(red.max_numeric_value(), Some(255.0));
    assert_eq!(red.numeric_value(), Some(0x3b as f64));
    let green = find_slider("Green Channel");
    assert_eq!(green.numeric_value(), Some(0x82 as f64));
    let blue = find_slider("Blue Channel");
    assert_eq!(blue.numeric_value(), Some(0xf6 as f64));

    // 6. A-05: #bgAccordionPopover at 880x600 with playlist open does not overlap BgSettings
    let mut acc_s = UiState {
        viewport_w: 880.0,
        viewport_h: 600.0,
        welcome_active: true,
        ..Default::default()
    };
    acc_s.playlist.open = true;
    acc_s.anim.playlist_t = 1.0;
    acc_s.open_modal(ModalId::BgSettings);
    acc_s.bg_accordion_open = true;
    let acc_f = ui.build_frame(&acc_s);
    let pop_g = acc_f
        .glass_panels
        .iter()
        .find(|g| g.id == "bg-accordion-popover")
        .unwrap();
    let panel_g = acc_f
        .glass_panels
        .iter()
        .find(|g| g.id == "modal-BgSettings")
        .unwrap();
    assert!(
        pop_g.glass.x + pop_g.glass.width <= panel_g.glass.x + 0.5,
        "at 880x600+playlist popover right {} must not overlap BgSettings left {}",
        pop_g.glass.x + pop_g.glass.width,
        panel_g.glass.x
    );
}

#[test]
fn partially_scrolled_eq_band_slider_preserves_unclipped_track_rect_and_respects_body_clip() {
    use hybrid_ui::layout::modal_scroll_max;

    let ui = HybridUi::new();
    let mut eq_s = UiState {
        viewport_w: 640.0,
        viewport_h: 260.0,
        welcome_active: false,
        ..Default::default()
    };
    eq_s.open_modal(ModalId::Equalizer);

    // Baseline unclipped track height at scroll_y = 0
    let base_f = ui.build_frame(&eq_s);
    let base_slider = base_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::EqBandSlider(9))
        .expect("EqBandSlider(9) present at scroll 0");
    let full_track_h = base_slider.rect.height;
    assert!(
        (full_track_h - 80.0).abs() < 0.5,
        "expected compact EQ track_h ~80px, got {full_track_h}"
    );

    // Scroll so EqBandSlider(9) straddles the top of body_clip and its unclipped top overlaps ModalClose
    let max_sc = modal_scroll_max(&eq_s);
    let body_clip = base_slider
        .clip_rect
        .expect("scrolled Equalizer slider has body_clip");
    let desired_scroll = (base_slider.rect.y - body_clip.y + 30.0).clamp(0.0, max_sc);
    eq_s.modal_scroll_y = desired_scroll;
    let scrolled_f = ui.build_frame(&eq_s);

    let slider = scrolled_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::EqBandSlider(9))
        .expect("partially-scrolled EqBandSlider(9) remains present");
    let clip = slider
        .clip_rect
        .expect("partially-scrolled EqBandSlider(9) retains clip_rect");
    let vis = slider
        .clipped_rect()
        .expect("partially-scrolled EqBandSlider(9) has non-empty visible rect");

    // 1. Unclipped logical track height is preserved intact for accurate drag math
    assert!(
        (slider.rect.height - full_track_h).abs() < 0.01,
        "EqBandSlider(9) HitRegion.rect.height ({}) must retain full unclipped height ({full_track_h})",
        slider.rect.height
    );
    assert!(
        slider.rect.y < clip.y && slider.rect.y + slider.rect.height > clip.y,
        "expected EqBandSlider(9) rect {:?} to straddle body_clip top {}",
        slider.rect,
        clip.y
    );
    assert!(
        vis.y >= clip.y - 0.01 && vis.height < slider.rect.height - 5.0,
        "visible clipped_rect {:?} must be strictly shorter than unclipped rect {:?}",
        vis,
        slider.rect
    );

    // 2. Pointer in the clipped-off upper portion (above body_clip.y) must NOT hit EqBandSlider(9)
    let sx = slider.rect.x + slider.rect.width * 0.5;
    let clipped_top_y = (slider.rect.y + clip.y) * 0.5;
    assert!(clipped_top_y >= slider.rect.y && clipped_top_y < clip.y);
    assert_ne!(
        ui.hit_test(&scrolled_f, sx, clipped_top_y)
            .map(|h| &h.target),
        Some(&HitTarget::EqBandSlider(9)),
        "HybridUi::hit_test must not hit EqBandSlider(9) above body_clip.y"
    );
    assert_ne!(
        scrolled_f.hit_test(sx, clipped_top_y).map(|h| &h.target),
        Some(&HitTarget::EqBandSlider(9)),
        "UiFrameOutput::hit_test must not hit EqBandSlider(9) above body_clip.y"
    );

    // 3. ModalClose cannot be hijacked by the partially-scrolled slider
    let close_r = scrolled_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::ModalClose)
        .expect("ModalClose present")
        .rect;
    let close_cx = close_r.x + close_r.width * 0.5;
    let close_cy = close_r.y + close_r.height * 0.5;
    assert_eq!(
        ui.hit_test(&scrolled_f, close_cx, close_cy)
            .map(|h| &h.target),
        Some(&HitTarget::ModalClose),
        "partially-scrolled EqBandSlider must never hijack ModalClose"
    );

    // 4. Pointer inside visible body_clip hits EqBandSlider(9) and yields full unclipped rect
    let vis_y = vis.y + vis.height * 0.5;
    let hit = ui
        .hit_test(&scrolled_f, sx, vis_y)
        .expect("visible slider portion must be hittable");
    assert_eq!(hit.target, HitTarget::EqBandSlider(9));
    assert!(
        (hit.rect.height - full_track_h).abs() < 0.01,
        "hit_test must return full unclipped track height for drag ratio math"
    );
    // Drag ratio at the visible midpoint must reflect true track position (below 0.5 since top is scrolled off)
    let true_ry = (vis_y - hit.rect.y) / hit.rect.height;
    assert!(
        true_ry > 0.55 && true_ry < 0.99,
        "expected unskewed ry in lower half of full track, got {true_ry}"
    );

    // 5. AccessKit bounds for the partially-scrolled slider match its visible clipped_rect
    let (_, ak_node) = scrolled_f
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("EQ Band 10"))
        .expect("AccessKit slider node for EQ Band 10 present");
    let ak_bounds = ak_node.bounds().expect("AccessKit slider has bounds");
    assert!(
        (ak_bounds.y0 - vis.y as f64).abs() < 0.5
            && (ak_bounds.y1 - (vis.y + vis.height) as f64).abs() < 0.5,
        "AccessKit bounds {:?} must match visible clipped rect {:?}",
        ak_bounds,
        vis
    );
}

#[test]
fn bg_settings_slider_uses_theme_accent_fill_and_white_thumb_border() {
    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_background: WelcomeBackgroundKind::Dither,
        ..Default::default()
    };
    s.open_modal(ModalId::BgSettings);
    let f = ui.build_frame(&s);
    let theme = ThemeTokens::for_mode(s.theme).with_accent_hex(&s.accent_hex);

    let fill = f
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-ctrl-fill-bgDitherSpeed")
        .expect("bg-ctrl-fill-bgDitherSpeed present");
    assert_eq!(
        fill.color, theme.accent,
        "bg-settings range fill must match --bgp-track-fill (theme.accent), not chameleon.accent"
    );

    let thumb = f
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-ctrl-thumb-bgDitherSpeed")
        .expect("bg-ctrl-thumb-bgDitherSpeed present");
    assert!(
        (thumb.border_width - 2.0).abs() < 1e-3 && thumb.border_color == [1.0, 1.0, 1.0, 1.0],
        "bg-settings range thumb must have 2px white border matching settings.css:1220"
    );
}

#[test]
fn mini_player_overlay_renders_pip_controls_and_hides_when_idle() {
    let ui = HybridUi::new();
    let mut s = UiState {
        viewport_w: 480.0,
        viewport_h: 270.0,
        welcome_active: false,
        mini_player: true,
        playing: false,
        current_secs: 1731.0,
        duration_secs: 2794.0,
        window_title: "Episode 02 — Hybrid Player".into(),
        ..Default::default()
    };
    let f = ui.build_frame(&s);
    for target in [
        HitTarget::TitlebarDrag,
        HitTarget::TitlebarMinimize,
        HitTarget::MiniPlayerToggle,
        HitTarget::TitlebarClose,
        HitTarget::MiniPlayerRewind10,
        HitTarget::PlayPause,
        HitTarget::MiniPlayerForward10,
        HitTarget::ProgressSeek,
        HitTarget::MiniPlayerScreenshot,
        HitTarget::MiniPlayerDeleteScreenshot,
        HitTarget::MiniPlayerRestoreScreenshot,
        HitTarget::MuteToggle,
        HitTarget::SubtitlesButton,
    ] {
        assert!(
            f.hit_regions.iter().any(|h| h.target == target),
            "mini-player overlay must include {:?}",
            target
        );
    }
    assert!(f
        .text_runs
        .iter()
        .any(|t| t.id == "pip-time-text" && t.text == "28:51 / 46:34"));
    let top_scrim = f
        .solid_rects
        .iter()
        .find(|r| r.id == "pip-top-scrim")
        .expect("mini-player overlay must render top gradient scrim for titlebar legibility");
    assert!(top_scrim.color[3] > 0.0 && top_scrim.gradient.is_some());
    let bottom_scrim = f
        .solid_rects
        .iter()
        .find(|r| r.id == "pip-bottom-scrim")
        .expect("mini-player overlay must render bottom gradient scrim for controls legibility");
    assert!(bottom_scrim.gradient.is_some_and(|(end, _)| end[3] > 0.0));

    // Mini-player accessibility tree must expose mini-aware landmarks and controls
    let a11y_labels: Vec<&str> = f
        .a11y_tree
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label())
        .collect();
    for expected_label in [
        "Mini Player Titlebar",
        "Mini Player Controls",
        "Exit Mini Player",
        "Rewind 5s",
        "Forward 5s",
        "Take Screenshot",
        "Delete Latest Screenshot",
        "Restore Latest Screenshot",
        "Seek Progress",
        "Play",
        "Mute",
        "Subtitles",
    ] {
        assert!(
            a11y_labels.contains(&expected_label),
            "mini-player a11y tree missing '{expected_label}': {a11y_labels:?}"
        );
    }
    assert!(
        !a11y_labels.contains(&"Maximize"),
        "mini-player a11y tree should not expose Maximize"
    );

    // Play/resume icon box must be centered horizontally inside the circular button
    let play_circle = f
        .solid_rects
        .iter()
        .find(|r| r.id == "pip-play-circle")
        .unwrap();
    let play_icon = f
        .svg_quads
        .iter()
        .find(|q| q.id == "pip-play-icon")
        .unwrap();
    let circle_cx = play_circle.rect.x + play_circle.rect.width * 0.5;
    let icon_cx = play_icon.rect.x + play_icon.rect.width * 0.5;
    assert!((icon_cx - circle_cx).abs() < 0.01);

    // Mini-player rewind/forward labels and tooltips reflect user seek_step_secs preference
    s.seek_step_secs = 3;
    let step3_f = ui.build_frame(&s);
    assert!(step3_f
        .text_runs
        .iter()
        .any(|t| t.id == "pip-rewind-10-label" && t.text == "3"));
    assert!(step3_f
        .text_runs
        .iter()
        .any(|t| t.id == "pip-forward-10-label" && t.text == "3"));
    let rew_hit = step3_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::MiniPlayerRewind10)
        .unwrap();
    let fwd_hit = step3_f
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::MiniPlayerForward10)
        .unwrap();
    s.hovered_target = Some(rew_hit.target.clone());
    s.hover_tooltip_elapsed_secs = 1.0;
    let tip_rew = ui.build_frame(&s);
    assert!(tip_rew
        .text_runs
        .iter()
        .any(|t| t.id == "hover-tooltip-text" && t.text == "Rewind 3s"));
    s.hovered_target = Some(fwd_hit.target.clone());
    let tip_fwd = ui.build_frame(&s);
    assert!(tip_fwd
        .text_runs
        .iter()
        .any(|t| t.id == "hover-tooltip-text" && t.text == "Forward 3s"));
    s.hovered_target = None;
    s.hover_tooltip_elapsed_secs = 0.0;

    // Screenshot preview and delete/restore carousels must remain visible in mini-player mode
    s.carousel_mode = CarouselMode::SinglePreview;
    s.carousel_total = 1;
    s.carousel_index = 0;
    let prev_f = ui.build_frame(&s);
    let preview_panel = prev_f
        .image_slots
        .iter()
        .find(|p| p.id == "screenshot-preview-img")
        .expect("screenshot preview must render in mini-player");
    assert!(preview_panel.rect.x + preview_panel.rect.width < rew_hit.rect.x);
    s.carousel_mode = CarouselMode::DeleteCarousel;
    let del_f = ui.build_frame(&s);
    assert!(del_f
        .glass_panels
        .iter()
        .any(|p| p.id == "screenshot-carousel"));
    s.carousel_mode = CarouselMode::RestoreCarousel;
    let res_f = ui.build_frame(&s);
    assert!(res_f
        .glass_panels
        .iter()
        .any(|p| p.id == "screenshot-carousel"));
    s.carousel_mode = CarouselMode::Hidden;

    // Skip indicator notification must be suppressed in mini-player mode
    s.skip_indicator.visible = true;
    s.skip_indicator.accumulated_secs = 10;
    let skip_f = ui.build_frame(&s);
    assert!(!skip_f
        .text_runs
        .iter()
        .any(|t| t.id == "skip-indicator-text"));

    // Clicking Subtitles in mini-player shows a selectable track dropdown
    s.subtitle_tracks = vec![hybrid_ui::state::TrackOption {
        id: 1,
        label: "English [ASS]".into(),
        lang: "en".into(),
        selected: true,
        external: false,
    }];
    s.active_dropdown = Some(DropdownKind::MiniPlayerSubtitles);
    let sub_f = ui.build_frame(&s);
    assert!(sub_f.text_runs.iter().any(|t| t.text == "Off"));
    assert!(sub_f.text_runs.iter().any(|t| t.text == "English [ASS]"));
    s.active_dropdown = None;

    // Auto-hidden state should clear PiP overlay controls, scrims, and empty mini landmarks completely
    s.auto_hide_controls = true;
    s.anim.controls_t = 0.0;
    let hidden_f = ui.build_frame(&s);
    assert!(!hidden_f
        .hit_regions
        .iter()
        .any(|h| h.target == HitTarget::PlayPause));
    assert!(!hidden_f.text_runs.iter().any(|t| t.id == "pip-time-text"));
    assert!(!hidden_f
        .solid_rects
        .iter()
        .any(|r| r.id == "pip-top-scrim" || r.id == "pip-bottom-scrim"));
    assert!(!hidden_f.a11y_tree.nodes.iter().any(|(_, n)| matches!(
        n.label(),
        Some("Mini Player Titlebar" | "Mini Player Controls")
    )));
}

#[test]
fn mini_player_layout_scrims_and_a11y_across_viewports_themes_and_dprs() {
    let ui = HybridUi::new();
    let viewports = [(300.0_f32, 170.0_f32), (480.0, 270.0), (960.0, 540.0)];
    let themes = [ThemeMode::Dark, ThemeMode::Oled, ThemeMode::Light];
    let dprs = [1.0_f32, 1.25, 1.5, 2.0];

    let required_targets = [
        HitTarget::TitlebarDrag,
        HitTarget::TitlebarMinimize,
        HitTarget::MiniPlayerToggle,
        HitTarget::TitlebarClose,
        HitTarget::MiniPlayerRewind10,
        HitTarget::PlayPause,
        HitTarget::MiniPlayerForward10,
        HitTarget::ProgressSeek,
        HitTarget::MiniPlayerScreenshot,
        HitTarget::MiniPlayerDeleteScreenshot,
        HitTarget::MiniPlayerRestoreScreenshot,
        HitTarget::MuteToggle,
        HitTarget::SubtitlesButton,
    ];

    let expected_a11y_buttons = [
        "Minimize",
        "Exit Mini Player",
        "Close",
        "Rewind 5s",
        "Play",
        "Forward 5s",
        "Take Screenshot",
        "Delete Latest Screenshot",
        "Restore Latest Screenshot",
        "Mute",
        "Subtitles",
    ];

    let rects_overlap = |a: hybrid_ui::primitives::RectPx, b: hybrid_ui::primitives::RectPx| {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    };

    for (vw, vh) in viewports {
        for theme in themes {
            for dpr in dprs {
                let ctx = format!("viewport={vw}x{vh}, theme={theme:?}, dpr={dpr}");
                let mut state = UiState {
                    viewport_w: vw,
                    viewport_h: vh,
                    dpr,
                    theme,
                    welcome_active: false,
                    mini_player: true,
                    playing: false,
                    seek_step_secs: 5,
                    current_secs: 5025.0,
                    duration_secs: 9296.0,
                    window_title:
                        "Very Long Episode Title That Must Clip Cleanly Without Overlapping Window Buttons — Hybrid Player"
                            .into(),
                    ..Default::default()
                };
                state.playlist.open = true;
                state.subtitle_tracks = vec![
                    hybrid_ui::state::TrackOption {
                        id: 1,
                        label: "English (SRT)".into(),
                        lang: "en".into(),
                        selected: true,
                        external: false,
                    },
                    hybrid_ui::state::TrackOption {
                        id: 2,
                        label: "Japanese (ASS)".into(),
                        lang: "ja".into(),
                        selected: false,
                        external: false,
                    },
                    hybrid_ui::state::TrackOption {
                        id: 3,
                        label: "Spanish".into(),
                        lang: "es".into(),
                        selected: false,
                        external: false,
                    },
                    hybrid_ui::state::TrackOption {
                        id: 4,
                        label: "French".into(),
                        lang: "fr".into(),
                        selected: false,
                        external: false,
                    },
                ];
                let frame = ui.build_frame(&state);

                // 1. Top and bottom dark gradient scrims span viewport width and remain dark across all themes
                let top_scrim = frame
                    .solid_rects
                    .iter()
                    .find(|r| r.id == "pip-top-scrim")
                    .unwrap_or_else(|| panic!("missing pip-top-scrim ({ctx})"));
                assert_eq!(top_scrim.rect.x, 0.0, "pip-top-scrim x ({ctx})");
                assert_eq!(top_scrim.rect.y, 0.0, "pip-top-scrim y ({ctx})");
                assert!(
                    (top_scrim.rect.width - vw).abs() < 0.01,
                    "pip-top-scrim width must span viewport ({ctx})"
                );
                assert!(
                    top_scrim.rect.height > 0.0 && top_scrim.rect.height <= vh,
                    "pip-top-scrim height out of bounds ({ctx})"
                );
                assert!(
                    top_scrim.color[0] == 0.0
                        && top_scrim.color[1] == 0.0
                        && top_scrim.color[2] == 0.0
                        && top_scrim.color[3] > 0.0,
                    "pip-top-scrim must use dark translucent start color ({ctx})"
                );
                assert!(
                    top_scrim.gradient.is_some_and(|(end, _)| end[3] == 0.0),
                    "pip-top-scrim must fade to transparent ({ctx})"
                );

                let bottom_scrim = frame
                    .solid_rects
                    .iter()
                    .find(|r| r.id == "pip-bottom-scrim")
                    .unwrap_or_else(|| panic!("missing pip-bottom-scrim ({ctx})"));
                assert_eq!(bottom_scrim.rect.x, 0.0, "pip-bottom-scrim x ({ctx})");
                assert!(
                    (bottom_scrim.rect.width - vw).abs() < 0.01,
                    "pip-bottom-scrim width must span viewport ({ctx})"
                );
                assert!(
                    (bottom_scrim.rect.y + bottom_scrim.rect.height - vh).abs() < 0.01,
                    "pip-bottom-scrim must anchor to bottom edge ({ctx})"
                );
                assert_eq!(
                    bottom_scrim.color[3], 0.0,
                    "pip-bottom-scrim top edge must be transparent ({ctx})"
                );
                assert!(
                    bottom_scrim.gradient.is_some_and(|(end, _)| {
                        end[0] == 0.0 && end[1] == 0.0 && end[2] == 0.0 && end[3] > 0.0
                    }),
                    "pip-bottom-scrim must fade into dark translucent bottom ({ctx})"
                );

                // 2. Hit targets exist, have valid in-bounds geometry, and do not overlap
                let find_hit = |target: HitTarget| {
                    frame
                        .hit_regions
                        .iter()
                        .find(|h| h.target == target)
                        .unwrap_or_else(|| panic!("missing hit target {target:?} ({ctx})"))
                        .rect
                };
                for target in &required_targets {
                    let r = find_hit(target.clone());
                    assert!(
                        r.x.is_finite()
                            && r.y.is_finite()
                            && r.width.is_finite()
                            && r.height.is_finite()
                            && r.width > 0.0
                            && r.height > 0.0
                            && r.x >= -0.01
                            && r.y >= -0.01
                            && r.x + r.width <= vw + 0.01
                            && r.y + r.height <= vh + 0.01,
                        "hit target {target:?} out of bounds: {r:?} ({ctx})"
                    );
                }

                // Top row: drag region + clipped title + 3 window buttons left-to-right without overlap
                let drag = find_hit(HitTarget::TitlebarDrag);
                let min_btn = find_hit(HitTarget::TitlebarMinimize);
                let exit_btn = find_hit(HitTarget::MiniPlayerToggle);
                let close_btn = find_hit(HitTarget::TitlebarClose);
                let pip_title = frame
                    .text_runs
                    .iter()
                    .find(|t| t.id == "pip-title")
                    .unwrap_or_else(|| panic!("missing pip-title ({ctx})"));
                let title_clip = pip_title
                    .clip_rect
                    .unwrap_or_else(|| panic!("pip-title must set clip_rect ({ctx})"));
                assert!(
                    title_clip.x >= 0.0 && title_clip.x + title_clip.width <= min_btn.x + 0.01,
                    "pip-title clip overlaps minimize button: clip={title_clip:?}, min={min_btn:?} ({ctx})"
                );
                assert!(
                    !rects_overlap(drag, min_btn),
                    "drag overlaps minimize ({ctx})"
                );
                assert!(
                    min_btn.x + min_btn.width <= exit_btn.x + 0.01
                        && exit_btn.x + exit_btn.width <= close_btn.x + 0.01,
                    "top buttons overlap or out of order ({ctx})"
                );

                // Center cluster: Rewind < Play < Forward, cleanly between top bar and seek bar
                let rew = find_hit(HitTarget::MiniPlayerRewind10);
                let play = find_hit(HitTarget::PlayPause);
                let fwd = find_hit(HitTarget::MiniPlayerForward10);
                let seek = find_hit(HitTarget::ProgressSeek);
                assert!(
                    rew.x + rew.width <= play.x + 0.01 && play.x + play.width <= fwd.x + 0.01,
                    "center playback cluster overlaps ({ctx})"
                );
                assert!(
                    play.y >= close_btn.y + close_btn.height - 0.01,
                    "center play button overlaps top bar ({ctx})"
                );
                assert!(
                    play.y + play.height <= seek.y + 0.01,
                    "center play button overlaps seek bar ({ctx})"
                );

                // Bottom row: time readout left of 5 action buttons, buttons left-to-right without overlap
                let time_run = frame
                    .text_runs
                    .iter()
                    .find(|t| t.id == "pip-time-text")
                    .unwrap_or_else(|| panic!("missing pip-time-text ({ctx})"));
                let shot = find_hit(HitTarget::MiniPlayerScreenshot);
                let del = find_hit(HitTarget::MiniPlayerDeleteScreenshot);
                let restore = find_hit(HitTarget::MiniPlayerRestoreScreenshot);
                let mute = find_hit(HitTarget::MuteToggle);
                let subs = find_hit(HitTarget::SubtitlesButton);
                assert!(
                    time_run.rect.x + time_run.rect.width <= shot.x + 0.01,
                    "pip-time-text overlaps screenshot button: time={:?}, shot={:?} ({ctx})",
                    time_run.rect,
                    shot
                );
                for pair in [(shot, del), (del, restore), (restore, mute), (mute, subs)] {
                    assert!(
                        pair.0.x + pair.0.width <= pair.1.x + 0.01,
                        "bottom buttons overlap: {:?} vs {:?} ({ctx})",
                        pair.0,
                        pair.1
                    );
                }

                // 3. AccessKit tree exposes mini-aware landmarks, slider, and buttons with valid bounds
                let mut found_labels = HashSet::new();
                for (_, node) in &frame.a11y_tree.nodes {
                    if let Some(label) = node.label() {
                        found_labels.insert(label);
                        if expected_a11y_buttons.contains(&label) || label == "Seek Progress" {
                            let bounds = node.bounds().unwrap_or_else(|| {
                                panic!("a11y node '{label}' missing bounds ({ctx})")
                            });
                            assert!(
                                bounds.x0.is_finite()
                                    && bounds.y0.is_finite()
                                    && bounds.x1 > bounds.x0
                                    && bounds.y1 > bounds.y0
                                    && bounds.x0 >= -0.01
                                    && bounds.y0 >= -0.01
                                    && bounds.x1 <= (vw as f64) + 0.01
                                    && bounds.y1 <= (vh as f64) + 0.01,
                                "a11y node '{label}' bounds out of viewport: {bounds:?} ({ctx})"
                            );
                        }
                        if label == "Seek Progress" {
                            assert_eq!(node.min_numeric_value(), Some(0.0));
                            assert_eq!(node.max_numeric_value(), Some(9296.0));
                            assert_eq!(node.numeric_value(), Some(5025.0));
                        }
                    }
                }
                assert!(
                    found_labels.contains("Mini Player Titlebar")
                        && found_labels.contains("Mini Player Controls")
                        && found_labels.contains("Seek Progress"),
                    "missing mini-player landmarks/slider ({ctx}): {found_labels:?}"
                );
                for expected in expected_a11y_buttons {
                    assert!(
                        found_labels.contains(expected),
                        "missing mini-player a11y button '{expected}' ({ctx})"
                    );
                }
                assert!(
                    !found_labels.contains("Maximize")
                        && !found_labels.contains("Titlebar")
                        && !found_labels.contains("Playlist Drawer"),
                    "full-mode titlebar/maximize/playlist leaked into mini-player a11y tree ({ctx})"
                );

                // 3b. MiniPlayerSubtitles dropdown stays strictly inside viewport even at 300x170
                state.active_dropdown = Some(DropdownKind::MiniPlayerSubtitles);
                let sub_dd_frame = ui.build_frame(&state);
                let dd_bg = sub_dd_frame
                    .solid_rects
                    .iter()
                    .find(|r| r.id == "dropdown-menu-bg")
                    .unwrap_or_else(|| panic!("missing dropdown-menu-bg ({ctx})"));
                assert!(
                    dd_bg.rect.x >= 0.0
                        && dd_bg.rect.y >= 0.0
                        && dd_bg.rect.x + dd_bg.rect.width <= vw + 0.01
                        && dd_bg.rect.y + dd_bg.rect.height <= vh + 0.01,
                    "MiniPlayerSubtitles dropdown out of viewport: {:?} ({ctx})",
                    dd_bg.rect
                );
                state.active_dropdown = None;

                // 4. Auto-hidden mini-player omits scrims, controls, and empty landmarks
                state.auto_hide_controls = true;
                state.anim.controls_t = 0.0;
                let hidden = ui.build_frame(&state);
                assert!(
                    !hidden
                        .solid_rects
                        .iter()
                        .any(|r| r.id == "pip-top-scrim" || r.id == "pip-bottom-scrim"),
                    "auto-hidden mini-player must omit scrims ({ctx})"
                );
                assert!(
                    !hidden.a11y_tree.nodes.iter().any(|(_, n)| matches!(
                        n.label(),
                        Some("Mini Player Titlebar" | "Mini Player Controls")
                    )),
                    "auto-hidden mini-player must omit empty landmarks ({ctx})"
                );
            }
        }
    }
}

#[test]
fn notification_redesign_12_cards_and_edge_cases() {
    let ui = HybridUi::new();
    let mut rast = SvgRasterizer::new();

    // Verify all 6 new notification/toast SVGs + redesigned UnlockPadlock & ToastSuccessCheck rasterize cleanly.
    for svg in [
        SvgId::UnlockPadlock,
        SvgId::ToastSuccessCheck,
        SvgId::ToastSpeedClock,
        SvgId::ToastErrorAlert,
        SvgId::ToastWarningAlert,
        SvgId::ToastSpinnerArc,
        SvgId::NoticeUndo,
        SvgId::NoticeCameraOff,
    ] {
        let img = rast
            .rasterize(svg, SvgVariant::Default, 24, 24, [255, 255, 255, 255])
            .unwrap_or_else(|e| panic!("failed rasterizing {svg:?}: {e}"));
        assert!(
            img.rgba.chunks_exact(4).any(|px| px[3] > 0),
            "{svg:?} produced empty transparent raster"
        );
    }

    // Card 02: Compact content-hugging Skip Forward / Backward pill (no fixed 134x52 void)
    let mut skip_s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    skip_s.skip_indicator.visible = true;
    skip_s.skip_indicator.forward = true;
    skip_s.skip_indicator.accumulated_secs = 5;
    let skip_5 = ui.build_frame(&skip_s);
    let skip_5_g = skip_5
        .glass_panels
        .iter()
        .find(|g| g.id == "skip-indicator")
        .expect("skip glass pill");
    assert_eq!(skip_5_g.glass.height, 40.0);
    assert!(
        skip_5_g.glass.width < 105.0,
        "+5s skip pill should hug content (got {})",
        skip_5_g.glass.width
    );
    skip_s.skip_indicator.accumulated_secs = 150;
    let skip_150 = ui.build_frame(&skip_s);
    let skip_150_g = skip_150
        .glass_panels
        .iter()
        .find(|g| g.id == "skip-indicator")
        .unwrap();
    assert!(skip_150_g.glass.width > skip_5_g.glass.width);

    // Card 03: VLC-style Volume OSD (0%, 10%, 85%, 150%)
    for pct in [0u32, 10, 85, 150] {
        let mut vs = UiState {
            viewport_w: 1280.0,
            viewport_h: 720.0,
            welcome_active: false,
            ..Default::default()
        };
        vs.volume_osd.visible = true;
        vs.volume_osd.percent = pct;
        let vf = ui.build_frame(&vs);
        let run = vf
            .text_runs
            .iter()
            .find(|t| t.id == "top-right-volume-osd-val")
            .unwrap();
        assert_eq!(run.text, format!("Volume {pct}%"));
        assert_eq!(run.color, [1.0, 1.0, 1.0, 1.0]);
        assert!(!vf
            .text_runs
            .iter()
            .any(|t| t.id == "top-right-volume-osd-pct"));
    }

    // Card 04: Clip Recording Saving bezel expands dynamically so "Saving clip..." never collides with button
    let mut cs = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        recording_indicator: RecordingIndicatorMode::ClipSaving,
        ..Default::default()
    };
    cs.anim.clip_folder_t = 0.25;
    let cf = ui.build_frame(&cs);
    let notch = cf
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-clip-bezel-tab")
        .unwrap();
    let saving_lbl = cf
        .text_runs
        .iter()
        .find(|t| t.id == "recording-clip-saving-lbl")
        .unwrap();
    let stop_btn = cf
        .solid_rects
        .iter()
        .find(|r| r.id == "recording-stop-btn-bg")
        .unwrap();
    assert!(notch.glass.width >= 146.0);
    assert!(
        saving_lbl.rect.x + saving_lbl.rect.width < stop_btn.rect.x,
        "Saving clip... must not collide with stop button"
    );

    // Card 05: Burst Saved pill has emerald folder icon on the left
    let mut bs = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        recording_indicator: RecordingIndicatorMode::Saved { label_frames: true },
        recording_saved_frame_count: 12,
        ..Default::default()
    };
    let bf = ui.build_frame(&bs);
    let folder = bf
        .svg_quads
        .iter()
        .find(|q| q.id == "recording-saved-folder" && q.svg == SvgId::RecordingSavedFolder)
        .expect("left folder icon on Burst Saved pill");
    let label = bf
        .text_runs
        .iter()
        .find(|t| t.id == "recording-saved-text")
        .unwrap();
    assert!(
        folder.rect.x < label.rect.x,
        "folder icon must be on the left"
    );

    // Card 06: Info toasts strip raw emoji, attach monochrome SVGs, widen & auto-height multi-line wrap
    let mut ts = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    ts.toasts.push(ToastItem {
        id: 10,
        kind: ToastKind::Info,
        message: "🔇 Muted".into(),
        ..Default::default()
    });
    ts.toasts.push(ToastItem {
        id: 11,
        kind: ToastKind::Info,
        message: "YouTube account linked — cookies saved and auto-refresh from now on".into(),
        ..Default::default()
    });
    let tf = ui.build_frame(&ts);
    let mute_txt = tf
        .text_runs
        .iter()
        .find(|t| t.id == "toast-msg-10")
        .unwrap();
    assert_eq!(mute_txt.text, "Muted");
    assert!(tf
        .svg_quads
        .iter()
        .any(|q| q.id == "toast-info-ico-10" && q.svg == SvgId::CtrlVolumeMute));
    let long_pill = tf.glass_panels.iter().find(|g| g.id == "toast-11").unwrap();
    let short_pill = tf.glass_panels.iter().find(|g| g.id == "toast-10").unwrap();
    assert!(long_pill.glass.width > 320.0 && long_pill.glass.width <= 440.0);
    assert!(
        long_pill.glass.height > 40.0,
        "multi-line Info toast must expand vertically instead of clipping at 40px (got {})",
        long_pill.glass.height
    );
    assert!(
        long_pill.glass.y + long_pill.glass.height <= short_pill.glass.y - 7.5,
        "stacked variable-height toasts must not collide"
    );

    // Card 07: Error toast crimson style + alert icon + FIXED left-to-right button order (Retry left of Update yt-dlp)
    let mut es = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    es.toasts.push(
        ToastItem {
            id: 20,
            kind: ToastKind::Error,
            message: "YouTube stream failed".into(),
            ..Default::default()
        }
        .with_actions([
            ToastAction::new("retry-youtube", "Retry"),
            ToastAction::new("ytdlp-update", "Update yt-dlp"),
        ]),
    );
    let ef = ui.build_frame(&es);
    let err_glass = ef.glass_panels.iter().find(|g| g.id == "toast-20").unwrap();
    assert!(err_glass.glass.border_color_0[0] > 0.8 && err_glass.glass.border_color_0[1] < 0.4);
    assert!(ef.svg_quads.iter().any(|q| q.id == "toast-err-ico-20"));
    let retry_btn = ef
        .solid_rects
        .iter()
        .find(|r| r.id == "toast-action-bg-20-0")
        .unwrap();
    let update_btn = ef
        .solid_rects
        .iter()
        .find(|r| r.id == "toast-action-bg-20-1")
        .unwrap();
    assert!(
        retry_btn.rect.x + retry_btn.rect.width < update_btn.rect.x,
        "Retry (idx 0) must sit to the LEFT of Update yt-dlp (idx 1): retry={:?}, update={:?}",
        retry_btn.rect,
        update_btn.rect
    );

    // Card 09: Seek Position Indicator splits current/total with NO progress bar
    let mut sk = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ..Default::default()
    };
    sk.seek_indicator.visible = true;
    sk.seek_indicator.label = "01:23 / 12:45".into();
    let skf = ui.build_frame(&sk);
    let cur = skf
        .text_runs
        .iter()
        .find(|t| t.id == "seek-indicator-label")
        .unwrap();
    let tot = skf
        .text_runs
        .iter()
        .find(|t| t.id == "seek-indicator-total")
        .unwrap();
    assert_eq!(cur.text, "01:23");
    assert_eq!(tot.text, "/ 12:45");
    assert!(cur.color[3] > tot.color[3]);
    assert!(
        !skf.solid_rects
            .iter()
            .any(|r| r.id.starts_with("seek-indicator-bar")),
        "Seek indicator must NOT render a progress bar"
    );

    // Card 11: Screenshot Restore uses Undo icon; Screenshot Delete uses Camera-Off icon
    bs.recording_indicator = RecordingIndicatorMode::Hidden;
    bs.screenshot_notice = Some("No screenshots to restore".into());
    let rf = ui.build_frame(&bs);
    assert!(rf
        .svg_quads
        .iter()
        .any(|q| q.id == "screenshot-notice-icon" && q.svg == SvgId::NoticeUndo));
    bs.screenshot_notice = Some("No screenshots to delete".into());
    let df = ui.build_frame(&bs);
    assert!(df
        .svg_quads
        .iter()
        .any(|q| q.id == "screenshot-notice-icon" && q.svg == SvgId::NoticeCameraOff));
}

#[test]
fn notification_redesign_review_edge_cases_error_wrap_narrow_update_playlist_and_clip_morph() {
    let ui = HybridUi::new();

    // 1. Long YouTube anti-bot error toast WITH 2 action buttons across desktop, mid, and narrow viewports:
    // must wrap multi-line (never silently truncate at 38px), preserve Retry-left / Update-right order,
    // and never overlap icon, message, action buttons, or close button.
    let long_err = "YouTube playback failed: 403 Forbidden. YouTube's anti-bot check is likely blocking this request — use \"Sign in to YouTube\" in Settings -> Streaming Engine to make access reliable.";
    for (vw, vh) in [(1280.0_f32, 720.0_f32), (640.0, 480.0), (320.0, 240.0)] {
        let mut s = UiState {
            viewport_w: vw,
            viewport_h: vh,
            welcome_active: false,
            ..Default::default()
        };
        s.toasts.push(
            ToastItem::new(99, ToastKind::Error, long_err).with_actions([
                ToastAction::new("retry-youtube", "Retry"),
                ToastAction::new("ytdlp-update", "Update yt-dlp"),
            ]),
        );
        let f = ui.build_frame(&s);
        let glass = f.glass_panels.iter().find(|g| g.id == "toast-99").unwrap();
        let msg = f.text_runs.iter().find(|t| t.id == "toast-msg-99").unwrap();
        let retry = f
            .solid_rects
            .iter()
            .find(|r| r.id == "toast-action-bg-99-0")
            .unwrap();
        let update = f
            .solid_rects
            .iter()
            .find(|r| r.id == "toast-action-bg-99-1")
            .unwrap();
        let close = f
            .hit_regions
            .iter()
            .find(|h| h.target == HitTarget::ToastDismiss(99))
            .unwrap();
        assert!(
            msg.allow_wrap && glass.glass.height > 44.0,
            "long error toast with actions must wrap multi-line at {vw}x{vh} (h={})",
            glass.glass.height
        );
        assert_eq!(
            glass.glass.corner_radii[0], 12.0,
            "wrapped error card must use 12px corner radius at {vw}x{vh}"
        );
        assert!(
            retry.rect.x + retry.rect.width < update.rect.x,
            "Retry must stay strictly LEFT of Update yt-dlp at {vw}x{vh}"
        );
        assert!(
            glass.glass.x >= 0.0 && glass.glass.x + glass.glass.width <= vw + 0.5,
            "error toast must fit inside viewport {vw}x{vh}"
        );
        let msg_overlaps_retry = msg.rect.x < retry.rect.x + retry.rect.width
            && msg.rect.x + msg.rect.width > retry.rect.x
            && msg.rect.y < retry.rect.y + retry.rect.height
            && msg.rect.y + msg.rect.height > retry.rect.y;
        assert!(
            !msg_overlaps_retry,
            "message {:?} must not overlap Retry button {:?} at {vw}x{vh}",
            msg.rect, retry.rect
        );
        assert!(
            msg.rect.x + msg.rect.width <= close.rect.x + 0.5,
            "message must not overlap close button at {vw}x{vh}"
        );
    }

    // 2. Narrow viewport UpdateAvailable toast while downloading must never let version chip overlap Updating button.
    let mut us = UiState {
        viewport_w: 320.0,
        viewport_h: 240.0,
        welcome_active: false,
        ..Default::default()
    };
    let mut upd = ToastItem::new(42, ToastKind::UpdateAvailable, "yt-dlp update available");
    upd.version_tag = Some("2026.12.20".into());
    upd.downloading = true;
    us.toasts.push(upd);
    let uf = ui.build_frame(&us);
    let u_msg = uf
        .text_runs
        .iter()
        .find(|t| t.id == "toast-msg-42")
        .unwrap();
    let u_act = uf
        .solid_rects
        .iter()
        .find(|r| r.id == "toast-update-btn-42")
        .unwrap();
    assert!(
        u_msg.rect.x + u_msg.rect.width <= u_act.rect.x + 0.5,
        "update message {:?} overlapped Updating button {:?}",
        u_msg.rect,
        u_act.rect
    );
    if let Some(ver_bg) = uf.solid_rects.iter().find(|r| r.id == "toast-ver-bg-42") {
        assert!(
            ver_bg.rect.x + ver_bg.rect.width <= u_act.rect.x + 0.5,
            "version chip {:?} overlapped Updating button {:?}",
            ver_bg.rect,
            u_act.rect
        );
    }

    // 3. Volume OSD (150%) + A-B Loop simultaneously with an open playlist sidebar:
    // right edges align cleanly to main_w - 28px, A-B sits above Volume, and 8-neighbor + drop shadow passes exist.
    let mut pv = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ab_loop: AbLoopState::Active(3_762_000, 4_535_000),
        ..Default::default()
    };
    pv.volume_osd.visible = true;
    pv.volume_osd.percent = 150;
    pv.playlist.open = true;
    pv.anim.playlist_t = 1.0;
    let pvf = ui.build_frame(&pv);
    let ab = pvf
        .glass_panels
        .iter()
        .find(|g| g.id == "ab-loop-indicator")
        .unwrap();
    let vol = pvf
        .text_runs
        .iter()
        .find(|t| t.id == "top-right-volume-osd-val")
        .unwrap();
    assert_eq!(vol.text, "Volume 150%");
    assert!(
        ab.glass.y + ab.glass.height < vol.rect.y,
        "A-B loop pill must sit cleanly above VLC Volume OSD"
    );
    let shadow_count = pvf
        .text_runs
        .iter()
        .filter(|t| t.id.starts_with("top-right-volume-osd-val-shadow"))
        .count();
    assert_eq!(
        shadow_count, 9,
        "VLC Volume OSD should emit 8-neighbor outline + drop shadow"
    );
    let playlist_panel = pvf
        .glass_panels
        .iter()
        .find(|g| g.id == "playlist-sidebar")
        .or_else(|| pvf.glass_panels.iter().find(|g| g.id.contains("playlist")));
    if let Some(pl) = playlist_panel {
        assert!(
            ab.glass.x + ab.glass.width <= pl.glass.x - 20.0,
            "A-B pill must clear open playlist sidebar"
        );
        assert!(
            vol.rect.x + vol.rect.width <= pl.glass.x - 20.0,
            "Volume OSD must clear open playlist sidebar"
        );
    }

    // 4. ClipSaving button stays crisp crimson (#e11d48) while spinner is active (clip_folder_t = 0.25),
    // switches to emerald folder at morph_t == 0.5 / 1.0, and clips cleanly at y >= 0 during exit slide.
    let mut cs = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        recording_indicator: RecordingIndicatorMode::ClipSaving,
        ..Default::default()
    };
    cs.anim.clip_folder_t = 0.25;
    let cf_saving = ui.build_frame(&cs);
    let btn_saving = cf_saving
        .solid_rects
        .iter()
        .find(|r| r.id == "recording-stop-btn-bg")
        .unwrap();
    assert!(
        btn_saving.color[0] > 0.85 && btn_saving.color[1] < 0.15,
        "ClipSaving button must stay crisp crimson while spinner is active (got {:?})",
        btn_saving.color
    );
    assert!(cf_saving
        .svg_quads
        .iter()
        .any(|q| q.id == "recording-clip-saving-spinner"));

    cs.anim.clip_folder_t = 0.175; // morph_t == 0.5 boundary
    let cf_mid = ui.build_frame(&cs);
    assert!(cf_mid
        .svg_quads
        .iter()
        .any(|q| q.id == "recording-stop-folder"));
    assert!(!cf_mid
        .svg_quads
        .iter()
        .any(|q| q.id == "recording-clip-saving-spinner"));

    cs.anim.clip_folder_t = 0.0;
    cs.anim.clip_exit_t = 0.175; // halfway sliding out top bezel
    let cf_exit = ui.build_frame(&cs);
    let exit_notch = cf_exit
        .glass_panels
        .iter()
        .find(|g| g.id == "recording-clip-bezel-tab")
        .unwrap();
    assert!(
        exit_notch.glass.y < 0.0,
        "exiting clip notch must slide upward"
    );
    assert!(
        exit_notch.clip_rect.is_some_and(|c| c.y >= 0.0),
        "exiting clip notch clip_rect must stay clamped at y >= 0"
    );
}

#[test]
fn playlist_resize_and_parting_wave_sharp_edge_drag_work() {
    use hybrid_core::db::PlaylistItemEntry;
    use hybrid_ui::primitives::CursorHint;
    use hybrid_ui::state::{PLAYLIST_MAX_WIDTH, PLAYLIST_MIN_WIDTH};

    let ui = HybridUi::new();
    let mut state = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        playing: true,
        ..Default::default()
    };
    state.playlist.open = true;
    state.playlist.items = vec![
        PlaylistItemEntry {
            path: "01.mkv".into(),
            name: "Episode 01.mkv".into(),
        },
        PlaylistItemEntry {
            path: "02.mkv".into(),
            name: "Episode 02.mkv".into(),
        },
        PlaylistItemEntry {
            path: "03.mkv".into(),
            name: "Episode 03.mkv".into(),
        },
        PlaylistItemEntry {
            path: "04.mkv".into(),
            name: "Episode 04.mkv".into(),
        },
    ];
    state.playlist.current_index = Some(0);

    // 1. Resize clamping and HitTarget::PlaylistResizeHandle
    state.playlist.clamp_width(999.0, 1280.0);
    assert_eq!(state.playlist.effective_width(1280.0), PLAYLIST_MAX_WIDTH);
    state.playlist.clamp_width(100.0, 1280.0);
    assert_eq!(state.playlist.effective_width(1280.0), PLAYLIST_MIN_WIDTH);
    state.playlist.clamp_width(420.0, 1280.0);

    let frame = ui.build_frame(&state);
    let resize_hit = frame
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::PlaylistResizeHandle)
        .expect("resize handle hit region missing");
    assert_eq!(resize_hit.cursor, CursorHint::ResizeEw);
    assert!((resize_hit.rect.x + resize_hit.rect.width * 0.5 - (1280.0 - 420.0)).abs() < 1.0);

    let grip_hit = frame
        .hit_regions
        .iter()
        .find(|h| h.target == HitTarget::PlaylistDragHandle(0))
        .expect("drag grip hit region missing");
    assert_eq!(grip_hit.cursor, CursorHint::Grab);

    // 2. Parting Wave drag: dragging row 0 to slot 1 parts rows 1 (above) and 2 (below)
    state.playlist.drag_orig_idx = Some(0);
    state.playlist.drag_target_vis_pos = Some(0);
    state.playlist.drag_pointer_y = 190.0;
    state.playlist.drag_grab_offset_y = 18.0;
    state.playlist.set_drag_target_pos(1);
    for _ in 0..30 {
        state.playlist.step_row_animations(1.0 / 60.0);
    }
    // Item 1 is now at slot 0 (right above pocket at slot 1 -> negative offset)
    assert!(
        state.playlist.row_offsets_y[1] < -2.0,
        "row above pocket should nudge upward, got {}",
        state.playlist.row_offsets_y[1]
    );
    // Item 2 is at slot 2 (right below pocket at slot 1 -> positive offset)
    assert!(
        state.playlist.row_offsets_y[2] > 2.0,
        "row below pocket should nudge downward, got {}",
        state.playlist.row_offsets_y[2]
    );
    // Item 3 is far from pocket -> settles near 0
    assert!(state.playlist.row_offsets_y[3].abs() < 0.2);

    assert_eq!(state.playlist.resolve_drag_destination(), Some((0, 1)));

    // 3. Sharp Edge floating card + clean borderless recessed pocket rendered
    let drag_frame = ui.build_frame(&state);
    assert!(drag_frame
        .solid_rects
        .iter()
        .any(|r| r.id == "playlist-drop-pocket"));
    let float_bg = drag_frame
        .solid_rects
        .iter()
        .find(|r| r.id == "playlist-drag-float-bg-0")
        .expect("Sharp Edge floating card background missing");
    assert_eq!(float_bg.corner_radii, [2.0; 4]);
    assert!(
        (float_bg.color[3] - 1.0).abs() < 1e-5,
        "floating card must be opaque"
    );
}

#[test]
fn audit_ui_fixes_regression_suite() {
    let ui = HybridUi::new();

    // F-06: clamp_width never panics on viewport_w < 240 or NaN
    let mut pl = PlaylistUiState::default();
    pl.clamp_width(320.0, 180.0);
    assert!(pl.width_px.is_finite() && pl.width_px <= 180.0);
    pl.clamp_width(f32::NAN, f32::NAN);
    assert!(pl.width_px.is_finite());

    // F-07: ModalId::Speed custom card does not overlap FAST row 2 at 640x360 and modal_scroll_max > 0
    let mut sp = UiState {
        viewport_w: 640.0,
        viewport_h: 360.0,
        ..Default::default()
    };
    sp.open_modal(ModalId::Speed);
    assert!(hybrid_ui::layout::modal_scroll_max(&sp) > 0.0);
    let spf = ui.build_frame(&sp);
    let fast_4x = spf
        .solid_rects
        .iter()
        .find(|r| r.id == "speed-fast-5")
        .unwrap();
    let custom_card = spf
        .solid_rects
        .iter()
        .find(|r| r.id == "speed-custom-card")
        .unwrap();
    assert!(
        custom_card.rect.y >= fast_4x.rect.y + fast_4x.rect.height,
        "custom speed card ({}) must sit below 4x button ({})",
        custom_card.rect.y,
        fast_4x.rect.y + fast_4x.rect.height
    );

    // F-08 & F-33: #bgAccordionPopover fits all 5 cards cleanly at 640x360 and clears controls at 1280x420
    for (vw, vh) in [(640.0_f32, 360.0_f32), (1280.0_f32, 420.0_f32)] {
        let mut acc = UiState {
            viewport_w: vw,
            viewport_h: vh,
            ..Default::default()
        };
        acc.open_modal(ModalId::BgSettings);
        acc.bg_accordion_open = true;
        let af = ui.build_frame(&acc);
        let pop = af
            .glass_panels
            .iter()
            .find(|g| g.id == "bg-accordion-popover")
            .unwrap();
        assert!(
            pop.glass.y + pop.glass.height <= vh - 70.0,
            "popover bottom {} overlaps bottom controls on {vw}x{vh}",
            pop.glass.y + pop.glass.height
        );
        for kind in ["Dither", "Particles", "Faulty", "Gridmotion", "None"] {
            let card = af
                .solid_rects
                .iter()
                .find(|r| r.id == format!("bg-card-frame-{kind}"))
                .unwrap();
            assert!(
                card.rect.y + card.rect.height <= pop.glass.y + pop.glass.height + 1.0,
                "card {kind} overflows popover on {vw}x{vh}"
            );
        }
    }

    // F-10: Light Mode Card Ratio select uses bright surface, not dark slate
    let mut bg_light = UiState {
        theme: ThemeMode::Light,
        welcome_background: WelcomeBackgroundKind::Gridmotion,
        ..Default::default()
    };
    bg_light.open_modal(ModalId::BgSettings);
    let bglf = ui.build_frame(&bg_light);
    let ratio_sel = bglf
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-ctrl-sel-bgGridmotionAspectRatio")
        .unwrap();
    assert!(ratio_sel.color[0] > 0.85 && ratio_sel.color[1] > 0.85 && ratio_sel.color[2] > 0.85);

    // F-16: text_field_insert enforces bounded char cap
    let mut tf = UiState::default();
    let huge = "a".repeat(20_000);
    tf.text_field_insert(FocusedTextField::NetworkStreamUrl, &huge);
    assert_eq!(tf.network_stream_url.chars().count(), 4096);
    tf.text_field_insert(FocusedTextField::PlaylistSearch, &huge);
    assert_eq!(tf.playlist.search_query.chars().count(), 256);

    // F-21: AccessKit uses real dropdown labels and stable NodeIds
    let mut ak = UiState::default();
    ak.open_modal(ModalId::Settings);
    ak.active_dropdown = Some(DropdownKind::SettingsTheme);
    let akf1 = ui.build_frame(&ak);
    let dark_opt = akf1
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Dark"))
        .expect("dropdown option should use real label 'Dark', not 'Option 1'");
    let dark_id_1 = dark_opt.0;
    let akf2 = ui.build_frame(&ak);
    let dark_id_2 = akf2
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Dark"))
        .unwrap()
        .0;
    assert_eq!(
        dark_id_1, dark_id_2,
        "NodeId must be deterministic across builds"
    );

    // F-27: Dropping a filtered playlist item back onto its own visual slot is a no-op
    let mut fpl = PlaylistUiState::default();
    for name in ["Alpha", "Beta", "Gamma", "Alps"] {
        fpl.items.push(PlaylistItemEntry {
            name: name.to_string(),
            path: format!("C:/{name}.mp4"),
        });
    }
    fpl.search_query = "al".to_string(); // matches 0 (Alpha) and 3 (Alps)
    fpl.drag_orig_idx = Some(0);
    fpl.drag_target_vis_pos = Some(0);
    assert_eq!(fpl.resolve_drag_destination(), Some((0, 0)));

    // F-49: Reduced motion freezes pulse phases & open_modal clears recording_shortcut_id
    let mut rm = UiState {
        motion_profile: MotionProfile::Reduced,
        ab_loop: AbLoopState::PointASet(1),
        recording_indicator: RecordingIndicatorMode::ClipActive { elapsed_ds: 2 },
        recording_shortcut_id: Some("play-pause".to_string()),
        ..Default::default()
    };
    rm.step_animations(0.5);
    assert_eq!(rm.anim.ab_pulse_phase, 0.0);
    assert_eq!(rm.anim.recording_pulse_phase, 0.0);
    rm.open_modal(ModalId::Speed);
    assert!(rm.recording_shortcut_id.is_none());

    // F-52: Light mode modal backdrop starts below TITLEBAR_HEIGHT
    let mut lm = UiState {
        theme: ThemeMode::Light,
        ..Default::default()
    };
    lm.open_modal(ModalId::Settings);
    let lmf = ui.build_frame(&lm);
    let backdrop = lmf
        .solid_rects
        .iter()
        .find(|r| r.id == "modal-backdrop")
        .unwrap();
    assert!(backdrop.rect.y >= 36.0);
}

#[test]
fn audit_ui_regressions_aud05_through_aud35() {
    use hybrid_core::db::PlaylistItemEntry;
    use hybrid_ui::fonts::FontRole;
    use hybrid_ui::layout::settings_scroll_max;
    use hybrid_ui::primitives::RectPx;
    use hybrid_ui::state::{FocusedTextField, ToastItem, ToastKind};
    use hybrid_ui::tokens::{
        composite_over, rgba8, wcag_contrast_ratio, SUBTITLE_FONT_SIZE_MAX, SUBTITLE_FONT_SIZE_MIN,
    };

    let ui = HybridUi::new();

    // AUD-05 & AUD-31: Light-mode Chameleon accents & accent_text_on_dim meet WCAG AA (>= 4.5:1)
    let light = ThemeTokens::for_mode(ThemeMode::Light);
    let light_panel_bg = rgba8(0xf8, 0xf9, 0xfc, 255);
    for bg in [
        WelcomeBackgroundKind::Dither,
        WelcomeBackgroundKind::Faulty,
        WelcomeBackgroundKind::Particles,
        WelcomeBackgroundKind::Gridmotion,
        WelcomeBackgroundKind::None,
    ] {
        let ch = ChameleonTokens::resolve(bg, &light, false, false);
        let ratio = wcag_contrast_ratio(ch.accent, light_panel_bg);
        assert!(
            ratio >= 4.5,
            "Light Chameleon accent for {bg:?} failed WCAG AA: {ratio:.2}:1"
        );
    }
    for mode in [ThemeMode::Dark, ThemeMode::Oled, ThemeMode::Light] {
        for hex in ["#e50914", "#22c55e", "#f59e0b", "#38bdf8"] {
            let t = ThemeTokens::for_mode(mode).with_accent_hex(hex);
            let eff_bg = composite_over(t.accent_dim, t.bg_secondary);
            let ratio = wcag_contrast_ratio(t.accent_text_on_dim(), eff_bg);
            assert!(
                ratio >= 4.5,
                "accent_text_on_dim failed WCAG AA for {mode:?}/{hex}: {ratio:.2}:1"
            );
        }
    }

    // AUD-05: Light BgSettings slider fill harmonizes with Light chameleon.accent
    let mut bg_light = UiState {
        theme: ThemeMode::Light,
        welcome_background: WelcomeBackgroundKind::Faulty,
        ..Default::default()
    };
    bg_light.open_modal(ModalId::BgSettings);
    let bg_f = ui.build_frame(&bg_light);
    let faulty_light =
        ChameleonTokens::resolve(WelcomeBackgroundKind::Faulty, &light, false, false);
    let fill = bg_f
        .solid_rects
        .iter()
        .find(|r| r.id == "bg-ctrl-fill-bgFaultyScale")
        .expect("bg-ctrl-fill-bgFaultyScale present");
    assert_eq!(fill.color, faulty_light.accent);

    // AUD-08: Toasts stay within main_w when Playlist is open and stay clear of modal controls at 640x360
    let mut toast_pl = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        toasts: vec![ToastItem {
            id: 1,
            kind: ToastKind::Info,
            message: "Saved playlist state".to_string(),
            version_tag: None,
            downloading: false,
            remaining_secs: 3.0,
            enter_t: 1.0,
            closing: false,
            exit_t: 0.0,
            actions: Vec::new(),
        }],
        ..Default::default()
    };
    toast_pl.playlist.open = true;
    let tpl_f = ui.build_frame(&toast_pl);
    let pl_w = toast_pl.playlist.width_px;
    let main_w = 1280.0 - pl_w;
    let toast_panel = tpl_f
        .glass_panels
        .iter()
        .find(|g| g.id == "toast-1")
        .expect("toast-1 present");
    assert!(
        toast_panel.glass.x + toast_panel.glass.width <= main_w + 0.5,
        "Toast must not cross Playlist seam main_w={main_w}: x={}, w={}",
        toast_panel.glass.x,
        toast_panel.glass.width
    );

    // AUD-08: Toast never overlaps the modal panel or titlebar window buttons at 640x360 or 1280x720
    let overlaps = |a: RectPx, b: RectPx| {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    };
    for (vw, vh, modal) in [
        (640.0, 360.0, ModalId::Speed),
        (640.0, 360.0, ModalId::Settings),
        (1280.0, 720.0, ModalId::Speed),
        (1280.0, 720.0, ModalId::Settings),
        (1280.0, 720.0, ModalId::BgSettings),
    ] {
        let mut toast_modal = UiState {
            viewport_w: vw,
            viewport_h: vh,
            welcome_active: false,
            toasts: vec![ToastItem {
                id: 2,
                kind: ToastKind::Info,
                message: "Playback speed updated".to_string(),
                version_tag: None,
                downloading: false,
                remaining_secs: 3.0,
                enter_t: 1.0,
                closing: false,
                exit_t: 0.0,
                actions: Vec::new(),
            }],
            ..Default::default()
        };
        toast_modal.open_modal(modal);
        let tm_f = ui.build_frame(&toast_modal);
        let tm_toast = tm_f
            .glass_panels
            .iter()
            .find(|g| g.id == "toast-2")
            .expect("toast-2 present");
        let tr = RectPx::new(
            tm_toast.glass.x,
            tm_toast.glass.y,
            tm_toast.glass.width,
            tm_toast.glass.height,
        );
        let mp = tm_f
            .glass_panels
            .iter()
            .find(|g| g.id == format!("modal-{modal:?}"))
            .expect("modal panel present");
        let mr = RectPx::new(mp.glass.x, mp.glass.y, mp.glass.width, mp.glass.height);
        assert!(
            !overlaps(tr, mr),
            "Toast {:?} must not overlap {modal:?} panel {:?} at {vw}x{vh}",
            tr,
            mr
        );
        for hit in &tm_f.hit_regions {
            if matches!(
                hit.target,
                HitTarget::TitlebarMinimize
                    | HitTarget::TitlebarMaximize
                    | HitTarget::TitlebarClose
            ) {
                assert!(
                    !overlaps(tr, hit.rect),
                    "Toast {:?} must not overlap titlebar button {:?} {:?}",
                    tr,
                    hit.target,
                    hit.rect
                );
            }
        }
    }

    // AUD-09: All modals stay strictly below 36px titlebar on short viewports, Dark/OLED backdrop
    // dims seamlessly from y=0 (preserving golden parity), Light Welcome starts at y=36, and all
    // themes keep TitlebarMinimize/Maximize/Close clickable.
    for (vw, vh) in [(640.0, 360.0), (1280.0, 420.0)] {
        for modal in [
            ModalId::Equalizer,
            ModalId::Speed,
            ModalId::Subtitles,
            ModalId::Audio,
            ModalId::Settings,
            ModalId::NetworkStream,
            ModalId::NetworkConfirmation,
            ModalId::BgSettings,
        ] {
            for mode in [ThemeMode::Dark, ThemeMode::Oled, ThemeMode::Light] {
                let mut ms = UiState {
                    viewport_w: vw,
                    viewport_h: vh,
                    theme: mode,
                    ..Default::default()
                };
                ms.open_modal(modal);
                let mf = ui.build_frame(&ms);
                let panel = mf
                    .glass_panels
                    .iter()
                    .find(|g| g.id == format!("modal-{modal:?}"))
                    .expect("modal panel present");
                assert!(
                    panel.glass.y >= 36.0,
                    "{modal:?} ({mode:?} {vw}x{vh}) must not overlap titlebar: y={}",
                    panel.glass.y
                );
                let backdrop = mf
                    .solid_rects
                    .iter()
                    .find(|r| r.id == "modal-backdrop")
                    .expect("modal-backdrop present");
                if mode == ThemeMode::Light {
                    assert!(backdrop.rect.y >= 36.0);
                } else {
                    assert_eq!(backdrop.rect.y, 0.0);
                }
                let close_hit = ui.hit_test(&mf, vw - 10.0, 12.0).unwrap();
                assert_eq!(
                    close_hit.target,
                    HitTarget::TitlebarClose,
                    "TitlebarClose must remain clickable with {modal:?} open in {mode:?}"
                );
            }
        }
    }

    // AUD-10: NetworkStream & NetworkConfirmation fit action buttons cleanly inside panel_rect at 320x240
    for (modal, primary_target, cancel_target) in [
        (
            ModalId::NetworkStream,
            HitTarget::NetworkStreamOpen,
            HitTarget::ModalClose,
        ),
        (
            ModalId::NetworkConfirmation,
            HitTarget::NetworkConfirmOpen,
            HitTarget::NetworkConfirmCancel,
        ),
    ] {
        let mut ns = UiState {
            viewport_w: 320.0,
            viewport_h: 240.0,
            ..Default::default()
        };
        ns.open_modal(modal);
        let nf = ui.build_frame(&ns);
        let panel = nf
            .glass_panels
            .iter()
            .find(|g| g.id == format!("modal-{modal:?}"))
            .unwrap();
        let p_bot = panel.glass.y + panel.glass.height;
        for target in [primary_target, cancel_target] {
            let hit = nf
                .hit_regions
                .iter()
                .rev()
                .find(|h| h.target == target)
                .unwrap_or_else(|| panic!("{target:?} missing in {modal:?} at 320x240"));
            assert!(
                hit.rect.y >= panel.glass.y && hit.rect.y + hit.rect.height <= p_bot + 0.5,
                "{target:?} {:?} clipped outside {modal:?} panel bottom {p_bot}",
                hit.rect
            );
        }
    }

    // AUD-11: Playback controls bar fits cleanly within 320px at 320x240
    let pb_tiny = UiState {
        viewport_w: 320.0,
        viewport_h: 240.0,
        welcome_active: false,
        playing: true,
        duration_secs: 600.0,
        current_secs: 120.0,
        ..Default::default()
    };
    let pb_f = ui.build_frame(&pb_tiny);
    for req in [
        HitTarget::PlayPause,
        HitTarget::MuteToggle,
        HitTarget::SettingsButton,
        HitTarget::FullscreenToggle,
    ] {
        let hit = pb_f
            .hit_regions
            .iter()
            .find(|h| h.target == req)
            .unwrap_or_else(|| panic!("{req:?} must remain mounted at 320x240"));
        assert!(
            hit.rect.x >= 0.0 && hit.rect.x + hit.rect.width <= 320.5,
            "{req:?} overflows 320px viewport: {:?}",
            hit.rect
        );
    }

    // AUD-12: Settings outer scrollbar rendered & scroll max matches youtube_extras_enabled delta (35px)
    let mut set_no_ext = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        youtube_extras_enabled: false,
        ..Default::default()
    };
    set_no_ext.open_modal(ModalId::Settings);
    let mut set_ext = set_no_ext.clone();
    set_ext.youtube_extras_enabled = true;
    let delta = settings_scroll_max(&set_ext) - settings_scroll_max(&set_no_ext);
    assert!(
        (delta - 35.0).abs() < 0.5,
        "Expected 35px delta for youtube_extras_enabled, got {delta}"
    );
    let set_f = ui.build_frame(&set_no_ext);
    assert!(
        set_f
            .solid_rects
            .iter()
            .any(|r| r.id == "settings-scroll-thumb"),
        "Settings modal must render an outer vertical scrollbar thumb when scrollable"
    );

    // AUD-13: Light-mode titlebar Minimize hover uses dark ink (not invisible white-on-white)
    let min_hov = UiState {
        theme: ThemeMode::Light,
        welcome_active: true,
        hovered_target: Some(HitTarget::TitlebarMinimize),
        ..Default::default()
    };
    let mh_f = ui.build_frame(&min_hov);
    let hov_rect = mh_f
        .solid_rects
        .iter()
        .find(|r| r.id == "btnMinimize-hover")
        .expect("btnMinimize-hover present");
    assert!(
        hov_rect.color[0] < 0.2 && hov_rect.color[3] > 0.04,
        "Light titlebar hover must be visible dark tint, got {:?}",
        hov_rect.color
    );

    // AUD-18: SubtitleFontSizeSlider spans 12..=96 (not 12..=64)
    let mut sub_96 = UiState {
        subtitle_font_size: SUBTITLE_FONT_SIZE_MAX,
        ..Default::default()
    };
    sub_96.open_modal(ModalId::Subtitles);
    let mut sub_64 = UiState {
        subtitle_font_size: 64,
        ..Default::default()
    };
    sub_64.open_modal(ModalId::Subtitles);
    let f96 = ui.build_frame(&sub_96);
    let f64 = ui.build_frame(&sub_64);
    let thumb96 = f96
        .solid_rects
        .iter()
        .find(|r| r.id == "sub-fs-thumb")
        .unwrap();
    let thumb64 = f64
        .solid_rects
        .iter()
        .find(|r| r.id == "sub-fs-thumb")
        .unwrap();
    assert!(
        thumb96.rect.x > thumb64.rect.x + 10.0,
        "Font size 96 thumb ({}) must sit further right than 64 ({}) when range is {}..={}",
        thumb96.rect.x,
        thumb64.rect.x,
        SUBTITLE_FONT_SIZE_MIN,
        SUBTITLE_FONT_SIZE_MAX
    );

    // AUD-25: IME preedit renders inline composition & underline, clears on focus loss
    let mut ime_s = UiState::default();
    ime_s.open_modal(ModalId::NetworkStream);
    ime_s.network_stream_url = "ab".to_string();
    ime_s.text_field_focus(Some(FocusedTextField::NetworkStreamUrl));
    ime_s.set_ime_preedit("日本".to_string(), None);
    let ime_f = ui.build_frame(&ime_s);
    let inp_txt = ime_f
        .text_runs
        .iter()
        .find(|t| t.id == "network-stream-input-text")
        .unwrap();
    assert!(
        inp_txt.text.contains("日本"),
        "Preedit must render inline: {}",
        inp_txt.text
    );
    assert!(ime_f
        .solid_rects
        .iter()
        .any(|r| r.id == "network-stream-input-ime-preedit-underline"));
    ime_s.text_field_focus(None);
    assert!(ime_s.ime_preedit.is_none());

    // AUD-26: ElasticVolumeSpring::step_dt is refresh-rate independent (10x 60Hz == 20x 120Hz)
    let mut sp60 = ElasticVolumeSpring::default();
    let mut sp120 = ElasticVolumeSpring::default();
    sp60.handle_drag(260.0, 100.0, 180.0, false);
    sp120.handle_drag(260.0, 100.0, 180.0, false);
    sp60.release();
    sp120.release();
    for _ in 0..10 {
        sp60.step_dt(1.0 / 60.0);
    }
    for _ in 0..20 {
        sp120.step_dt(1.0 / 120.0);
    }
    assert!(
        (sp60.overflow - sp120.overflow).abs() < 1e-3,
        "60Hz ({}) vs 120Hz ({}) spring overflow diverged",
        sp60.overflow,
        sp120.overflow
    );

    // AUD-32: Center network loading spinner draws dark translucent backing plate
    let net_load = UiState {
        welcome_active: false,
        network_loading_visible: true,
        ..Default::default()
    };
    let nl_f = ui.build_frame(&net_load);
    let ring = nl_f
        .solid_rects
        .iter()
        .find(|r| r.id == "network-loading-spinner")
        .expect("network-loading-spinner present");
    assert!(
        ring.color[3] >= 0.4,
        "Network spinner needs translucent dark backing scrim, got {:?}",
        ring.color
    );

    // AUD-33: Playback timer uses FontRole::Mono and keeps invariant width across 0:01 vs 0:08
    let t1 = UiState {
        welcome_active: false,
        current_secs: 1.0,
        duration_secs: 15.0,
        ..Default::default()
    };
    let t8 = UiState {
        current_secs: 8.0,
        ..t1.clone()
    };
    let f1 = ui.build_frame(&t1);
    let f8 = ui.build_frame(&t8);
    let td1 = f1
        .text_runs
        .iter()
        .find(|t| t.id == "time-display")
        .unwrap();
    let sep1 = f1
        .text_runs
        .iter()
        .find(|t| t.id == "time-separator")
        .unwrap();
    let sep8 = f8
        .text_runs
        .iter()
        .find(|t| t.id == "time-separator")
        .unwrap();
    assert_eq!(td1.font_role, FontRole::Mono);
    assert!(
        (sep1.rect.x - sep8.rect.x).abs() < 0.01,
        "Timer separator jittered between 0:01 ({}) and 0:08 ({})",
        sep1.rect.x,
        sep8.rect.x
    );

    // AUD-35: step_row_animations & has_row_animations return false once dragged rows settle
    let mut pl = PlaylistUiState::default();
    for i in 0..4 {
        pl.items.push(PlaylistItemEntry {
            name: format!("Track {i}"),
            path: format!("C:/t{i}.mp4"),
        });
    }
    pl.drag_orig_idx = Some(1);
    pl.drag_target_vis_pos = Some(2);
    for _ in 0..120 {
        pl.step_row_animations(1.0 / 60.0);
    }
    assert!(
        !pl.step_row_animations(1.0 / 60.0),
        "step_row_animations must stop spinning once drag offsets settle"
    );
    assert!(
        !pl.has_row_animations(),
        "has_row_animations must return false once drag offsets settle"
    );
}
