use super::*;

#[test]
fn dropdown_fade_keeps_the_frame_loop_awake() {
    let mut ui = UiState::default();
    // Nothing animating in the idle default state.
    assert!(!has_active_ui_animations(&ui));

    // Opening a dropdown resets dropdown_t to 0 on the next animation step.
    ui.active_dropdown = Some(DropdownKind::SettingsTheme);
    ui.step_animations(1.0 / 60.0);
    assert!(ui.anim.dropdown_t < 1.0);
    assert!(
        has_active_ui_animations(&ui),
        "an open dropdown must schedule redraws so its fade can advance while paused"
    );

    // Once the fade completes, no animation work remains.
    for _ in 0..12 {
        ui.step_animations(0.1);
    }
    assert_eq!(ui.anim.dropdown_t, 1.0);
    assert!(!has_active_ui_animations(&ui));
}

#[test]
fn dropdown_closed_mid_fade_stops_the_frame_loop() {
    let mut ui = UiState {
        active_dropdown: Some(DropdownKind::SettingsTheme),
        ..Default::default()
    };
    ui.step_animations(1.0 / 60.0);
    assert!(ui.anim.dropdown_t < 1.0);
    assert!(has_active_ui_animations(&ui));

    // Dismiss while the fade is still in progress (Escape / click-outside).
    ui.active_dropdown = None;
    ui.step_animations(1.0 / 60.0);
    assert_eq!(ui.anim.dropdown_t, 1.0);
    // Let the unrelated first-frame background-section animation settle too.
    for _ in 0..12 {
        ui.step_animations(0.1);
    }
    assert!(
        !has_active_ui_animations(&ui),
        "a dismissed dropdown must not keep the frame loop awake forever"
    );
}

#[test]
fn hdr_surface_negotiation_selects_hdr10_or_scrgb_only_when_display_hdr_active() {
    let adapter_hw = wgpu::AdapterInfo {
        name: "Mock DX12 GPU".into(),
        vendor: 0x10DE,
        device: 0,
        device_type: wgpu::DeviceType::DiscreteGpu,
        device_pci_bus_id: String::new(),
        driver: String::new(),
        driver_info: String::new(),
        backend: wgpu::Backend::Dx12,
        subgroup_min_size: 32,
        subgroup_max_size: 32,
        transient_saves_memory: Some(false),
        limit_bucket: Default::default(),
    };
    let caps = wgpu::SurfaceCapabilities {
        formats: vec![
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgb10a2Unorm,
        ],
        format_capabilities: vec![
            wgpu::SurfaceFormatCapabilities {
                format: wgpu::TextureFormat::Rgb10a2Unorm,
                color_spaces: wgpu::SurfaceColorSpaces::SRGB
                    | wgpu::SurfaceColorSpaces::BT2100_PQ,
            },
            wgpu::SurfaceFormatCapabilities {
                format: wgpu::TextureFormat::Rgba16Float,
                color_spaces: wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR,
            },
        ],
        present_modes: vec![wgpu::PresentMode::Fifo],
        alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque],
        usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
    };

    // 1. OS HDR OFF -> stays Auto SDR (10-bit Rgb10a2Unorm SDR)
    let sdr_hdr = wgpu::DisplayHdrInfo {
        coarse: Some(wgpu::DisplayCoarseRange {
            high_dynamic_range: Some(false),
            gamut: None,
        }),
        ..Default::default()
    };
    let neg_sdr = negotiate_surface_color_config(&caps, &adapter_hw, &sdr_hdr);
    assert_eq!(neg_sdr.color_space, wgpu::SurfaceColorSpace::Auto);
    assert_eq!(neg_sdr.output_mode, OutputColorMode::Sdr);
    assert_eq!(neg_sdr.format, wgpu::TextureFormat::Rgb10a2Unorm);

    // 2. OS HDR ON + BT2100_PQ supported -> HDR10 PQ
    let hdr_on = wgpu::DisplayHdrInfo {
        coarse: Some(wgpu::DisplayCoarseRange {
            high_dynamic_range: Some(true),
            gamut: Some(wgpu::DisplayGamut::Rec2020),
        }),
        luminance: Some(wgpu::DisplayLuminance {
            max_nits: Some(1000.0),
            sdr_white_nits: Some(240.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let neg_pq = negotiate_surface_color_config(&caps, &adapter_hw, &hdr_on);
    assert_eq!(neg_pq.color_space, wgpu::SurfaceColorSpace::Bt2100Pq);
    assert_eq!(neg_pq.output_mode, OutputColorMode::Hdr10Pq);
    assert_eq!(neg_pq.format, wgpu::TextureFormat::Rgb10a2Unorm);
    assert_eq!(neg_pq.sdr_white_nits, 240.0);
    assert_eq!(neg_pq.peak_nits, Some(1000.0));

    // 3. Only ExtendedSrgbLinear advertised -> scRGB linear fallback
    let scrgb_caps = wgpu::SurfaceCapabilities {
        formats: vec![wgpu::TextureFormat::Bgra8Unorm],
        format_capabilities: vec![wgpu::SurfaceFormatCapabilities {
            format: wgpu::TextureFormat::Rgba16Float,
            color_spaces: wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR,
        }],
        present_modes: vec![wgpu::PresentMode::Fifo],
        alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque],
        usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
    };
    let neg_scrgb = negotiate_surface_color_config(&scrgb_caps, &adapter_hw, &hdr_on);
    assert_eq!(
        neg_scrgb.color_space,
        wgpu::SurfaceColorSpace::ExtendedSrgbLinear
    );
    assert_eq!(neg_scrgb.output_mode, OutputColorMode::ScRgbLinear);
    assert_eq!(neg_scrgb.format, wgpu::TextureFormat::Rgba16Float);
}

#[test]
fn spinner_and_recording_flags_keep_frame_loop_awake() {
    let mut ui = UiState::default();
    ui.anim.controls_t = 1.0;
    assert!(!has_active_ui_animations(&ui));

    ui.network_loading_visible = true;
    assert!(has_active_ui_animations(&ui));
    ui.network_loading_visible = false;

    // F-14: hover_thumb_loading only animates when hover_thumb_norm is active.
    ui.hover_thumb_loading = true;
    assert!(!has_active_ui_animations(&ui));
    ui.hover_thumb_norm = Some(0.4);
    assert!(has_active_ui_animations(&ui));
    ui.hover_thumb_loading = false;
    ui.hover_thumb_norm = None;

    // F-14: newly covered animations must keep the frame loop awake.
    ui.recording_indicator = RecordingIndicatorMode::ClipSaving;
    assert!(has_active_ui_animations(&ui));
    ui.recording_indicator = RecordingIndicatorMode::Hidden;

    ui.anim.recording_pill_t = 0.5;
    assert!(has_active_ui_animations(&ui));
    ui.anim.recording_pill_t = 1.0;

    ui.anim.recording_digit_t = 0.1;
    assert!(has_active_ui_animations(&ui));
    ui.anim.recording_digit_t = 0.0;

    ui.anim.welcome_t = 0.5;
    assert!(has_active_ui_animations(&ui));
    ui.anim.welcome_t = 1.0;

    ui.ab_loop = hybrid_ui::state::AbLoopState::PointASet(2_000);
    assert!(has_active_ui_animations(&ui));
    ui.ab_loop = hybrid_ui::state::AbLoopState::Off;

    // F-14: static-label async flags must not spin 60fps when idle.
    ui.recording_shortcut_id = Some("toggle-play".into());
    assert!(!has_active_ui_animations(&ui));
    ui.recording_shortcut_id = None;

    ui.youtube_auth_in_flight = true;
    assert!(!has_active_ui_animations(&ui));
    ui.youtube_auth_in_flight = false;

    ui.youtube_import_in_flight = true;
    assert!(!has_active_ui_animations(&ui));
    ui.youtube_import_in_flight = false;

    ui.ytdlp_checking = true;
    assert!(!has_active_ui_animations(&ui));
    ui.ytdlp_checking = false;

    ui.ytdlp_updating = true;
    assert!(!has_active_ui_animations(&ui));
}

#[test]
fn aud04_and_aud14_mpv_hdr_options_use_pq_for_scrgb_and_reset_target_peak_on_sdr() {
    let hdr10 = SurfaceHdrNegotiation {
        format: wgpu::TextureFormat::Rgb10a2Unorm,
        color_space: wgpu::SurfaceColorSpace::Bt2100Pq,
        output_mode: OutputColorMode::Hdr10Pq,
        sdr_white_nits: 200.0,
        peak_nits: Some(1000.0),
    };
    assert_eq!(
        mpv_hdr_property_pairs(hdr10),
        [
            ("target-prim", "bt.2020".to_string()),
            ("target-trc", "pq".to_string()),
            ("target-peak", "1000".to_string()),
        ]
    );

    let scrgb = SurfaceHdrNegotiation {
        format: wgpu::TextureFormat::Rgba16Float,
        color_space: wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
        output_mode: OutputColorMode::ScRgbLinear,
        sdr_white_nits: 240.0,
        peak_nits: None,
    };
    assert_eq!(
        mpv_hdr_property_pairs(scrgb),
        [
            ("target-prim", "bt.2020".to_string()),
            ("target-trc", "pq".to_string()),
            ("target-peak", "auto".to_string()),
        ]
    );

    let sdr = SurfaceHdrNegotiation {
        format: wgpu::TextureFormat::Bgra8Unorm,
        color_space: wgpu::SurfaceColorSpace::Auto,
        output_mode: OutputColorMode::Sdr,
        sdr_white_nits: 80.0,
        peak_nits: Some(1000.0),
    };
    assert_eq!(
        mpv_hdr_property_pairs(sdr),
        [
            ("target-prim", "auto".to_string()),
            ("target-trc", "auto".to_string()),
            ("target-peak", "auto".to_string()),
        ]
    );
}

#[test]
fn aud06_tab_navigates_non_modal_landmarks_and_auto_scrolls_settings_modal() {
    let ui_engine = HybridUi::new();

    // Non-modal Welcome Tab traversal visits OpenFile and controls bar targets.
    let mut welcome_ui = UiState {
        welcome_active: true,
        ..Default::default()
    };
    let mut visited = Vec::new();
    for _ in 0..16 {
        let frame = ui_engine.build_frame(&welcome_ui);
        let next = advance_focus_tab(&ui_engine, &mut welcome_ui, &frame, false)
            .expect("non-modal Tab must find focusable target");
        welcome_ui.focused_target = Some(next.clone());
        welcome_ui.focus_visible = true;
        visited.push(next);
    }
    assert!(
        visited.contains(&HitTarget::OpenFile),
        "non-modal Tab must reach OpenFile: {visited:?}"
    );
    assert!(
        visited.contains(&HitTarget::SettingsButton),
        "non-modal Tab must reach SettingsButton: {visited:?}"
    );

    // Modal Tab auto-scrolls Settings modal past the fold so controls below y=viewport_h become focused.
    let mut set_ui = UiState {
        viewport_w: 1280.0,
        viewport_h: 500.0,
        ..Default::default()
    };
    set_ui.open_modal(ModalId::Settings);
    assert_eq!(set_ui.settings_scroll_y, 0.0);
    let mut scrolled_down = false;
    for _ in 0..45 {
        let frame = ui_engine.build_frame(&set_ui);
        if let Some(next) = advance_focus_tab(&ui_engine, &mut set_ui, &frame, false) {
            set_ui.focused_target = Some(next);
            set_ui.focus_visible = true;
            if set_ui.settings_scroll_y > 0.0 {
                scrolled_down = true;
                break;
            }
        }
    }
    assert!(
        scrolled_down,
        "Tabbing through Settings modal must auto-scroll past the fold"
    );

    // Shift+Tab from header ModalClose (index 0) while scrolled down wraps to bottom of modal.
    set_ui.focused_target = Some(HitTarget::ModalClose);
    let mid_scroll = set_ui.settings_scroll_y;
    let frame_mid = ui_engine.build_frame(&set_ui);
    let wrapped = advance_focus_tab(&ui_engine, &mut set_ui, &frame_mid, true)
        .expect("Shift+Tab from ModalClose must wrap to bottom");
    assert_ne!(wrapped, HitTarget::ModalClose);
    assert!(
        set_ui.settings_scroll_y >= mid_scroll,
        "Shift+Tab from ModalClose must wrap to bottom (max_scroll), not scroll upward"
    );
}

#[test]
fn aud43_map_mouse_button_maps_left_click_for_bare_video_logic() {
    assert_eq!(map_mouse_button(MouseButton::Left), Some(0));
    assert_eq!(map_mouse_button(MouseButton::Middle), Some(1));
    assert_eq!(map_mouse_button(MouseButton::Back), Some(3));
    assert_eq!(map_mouse_button(MouseButton::Forward), Some(4));
}
