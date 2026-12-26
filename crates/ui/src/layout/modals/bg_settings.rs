use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_bg_settings_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    bp: &BreakpointState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
    playlist_w: f32,
    backdrop_alpha: f32,
    is_light: bool,
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    z: i32,
    panel_rect: RectPx,
    bg_section_cp: &mut Option<FrameCheckpoint>,
) {
    *bg_section_cp = Some(b.checkpoint());
    let bg_hits_start = b.hit_regions.len();
    let chameleon = ChameleonTokens::resolve(
        state.welcome_background,
        theme,
        state.welcome_quality == QualityTier::Low,
        state.welcome_quality == QualityTier::Medium,
    );
    let divider_col = if is_light {
        theme.border_color
    } else {
        rgba(255, 255, 255, 0.08)
    };
    let body_clip = RectPx::new(
        panel_rect.x,
        panel_rect.y + 89.0,
        panel_rect.width,
        (panel_rect.height - 99.0).max(40.0),
    );
    let scroll_y = state
        .bg_settings_scroll_y
        .clamp(0.0, bg_settings_scroll_max(state));
    let cx = panel_rect.x + 33.0;
    let cw = panel_rect.width - 68.0;
    let mut cy = body_clip.y + 21.0 - scroll_y;

    // Global Background picker row (`.bg-settings-global`, `settings.css:743-755, 1492-1561`)
    if cy + 36.0 > body_clip.y && cy < body_clip.y + body_clip.height {
        b.push_text(
            "bg-picker-row-lbl",
            z,
            RectPx::new(cx, cy + 7.0, 96.0, 16.0),
            "BACKGROUND",
            FontRole::Ui,
            10.0,
            700,
            chameleon.fg_dim,
            TextAlign::Left,
            Some(body_clip),
        );
        let picker_w = 170.0_f32.min((cw - 104.0).max(120.0));
        let picker_btn = RectPx::new(cx + cw - picker_w, cy, picker_w, 30.0);
        let picker_hovered = b.is_hovered(HitTarget::BgEffectPickerToggle);
        let picker_bg = if picker_hovered || state.bg_accordion_open {
            if is_light {
                rgba(0, 0, 0, 0.10)
            } else {
                rgba(255, 255, 255, 0.14)
            }
        } else if is_light {
            rgba(0, 0, 0, 0.05)
        } else {
            rgba(255, 255, 255, 0.07)
        };
        let (picker_bw, picker_br) = if state.bg_accordion_open {
            (2.0, chameleon.accent)
        } else if picker_hovered {
            (
                1.0,
                if is_light {
                    theme.border_focus
                } else {
                    rgba(255, 255, 255, 0.40)
                },
            )
        } else {
            (
                1.0,
                if is_light {
                    theme.border_color
                } else {
                    rgba(255, 255, 255, 0.14)
                },
            )
        };
        b.push_solid(
            "bg-effect-picker-btn",
            z,
            picker_btn,
            picker_bg,
            [12.0; 4],
            picker_bw,
            picker_br,
            Some(body_clip),
        );
        b.push_text(
            "bg-picker-btn-lbl",
            z,
            RectPx::new(
                picker_btn.x + 12.0,
                picker_btn.y + 6.0,
                picker_btn.width - 36.0,
                18.0,
            ),
            "Change Background",
            FontRole::Ui,
            12.0,
            600,
            theme.text_primary,
            TextAlign::Left,
            Some(body_clip),
        );
        b.push_svg(
            "bg-picker-chevron",
            z,
            SvgId::BgPickerChevron,
            if state.bg_accordion_open {
                SvgVariant::ChevronUp
            } else {
                SvgVariant::Default
            },
            RectPx::new(
                picker_btn.x + picker_btn.width - 24.0,
                picker_btn.y + 8.0,
                14.0,
                14.0,
            ),
            rgba_f32_to_u8(if state.bg_accordion_open {
                chameleon.accent
            } else {
                chameleon.fg_dim
            }),
            Some(body_clip),
        );
        b.push_hit(
            HitTarget::BgEffectPickerToggle,
            z,
            picker_btn,
            CursorHint::Pointer,
        );
    }
    cy += 30.0 + 24.0;
    if cy > body_clip.y && cy < body_clip.y + body_clip.height {
        b.push_solid(
            "bg-global-divider",
            z,
            RectPx::new(cx, cy, cw, 1.0),
            divider_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    }
    cy += 12.0;

    // Group Header (`.bg-group-head`, `index.html:1200-1356`, `settings.css:1096-1146`)
    let group_name = match state.welcome_background {
        WelcomeBackgroundKind::Dither => "DITHER",
        WelcomeBackgroundKind::Particles => "PARTICLES",
        WelcomeBackgroundKind::Faulty => "FAULTY TERMINAL",
        WelcomeBackgroundKind::Gridmotion => "GRID MOTION",
        WelcomeBackgroundKind::None => "DEFAULT",
    };
    if cy + 44.0 > body_clip.y && cy < body_clip.y + body_clip.height {
        b.push_text(
            "bg-group-head-tag",
            z,
            RectPx::new(cx, cy + 20.0, 180.0, 16.0),
            group_name,
            FontRole::Ui,
            11.0,
            700,
            theme.text_primary,
            TextAlign::Left,
            Some(body_clip),
        );
        if state.welcome_background != WelcomeBackgroundKind::None {
            let head_reset = RectPx::new(cx + cw - 54.0, cy + 14.0, 54.0, 28.0);
            let reset_hov = b.is_hovered(HitTarget::BgResetCurrent);
            b.push_solid(
                "bg-group-reset-bg",
                z,
                head_reset,
                if reset_hov {
                    rgba(255, 255, 255, 0.04)
                } else {
                    [0.0; 4]
                },
                [6.0; 4],
                1.0,
                if reset_hov {
                    chameleon.accent
                } else if is_light {
                    theme.border_color
                } else {
                    rgba(255, 255, 255, 0.14)
                },
                Some(body_clip),
            );
            b.push_text(
                "bg-group-reset-lbl",
                z,
                RectPx::new(head_reset.x, head_reset.y + 6.0, head_reset.width, 16.0),
                "RESET",
                FontRole::Ui,
                10.0,
                700,
                if reset_hov {
                    chameleon.accent
                } else {
                    chameleon.fg_dim
                },
                TextAlign::Center,
                Some(body_clip),
            );
            b.push_hit(
                HitTarget::BgResetCurrent,
                z,
                head_reset,
                CursorHint::Pointer,
            );
        }
    }
    if cy + 50.0 > body_clip.y && cy + 50.0 < body_clip.y + body_clip.height {
        b.push_solid(
            "bg-group-divider",
            z,
            RectPx::new(cx, cy + 50.0, cw, 1.0),
            divider_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    }
    cy += 52.0;

    let font_role = if chameleon.uses_monospace_body {
        FontRole::Mono
    } else {
        FontRole::Ui
    };
    let track_idle_col = if is_light {
        rgba(0, 0, 0, 0.14)
    } else {
        rgba(255, 255, 255, 0.14)
    };
    let subhdr_col = with_alpha(chameleon.fg_dim, chameleon.fg_dim[3] * 0.72);

    let push_subhdr = |b: &mut FrameBuilder, id: &str, cy_ref: &mut f32, title: &str| {
        if *cy_ref + 28.0 > body_clip.y && *cy_ref < body_clip.y + body_clip.height {
            b.push_text(
                format!("bg-subhdr-{id}"),
                z,
                RectPx::new(cx, *cy_ref + 21.0, cw, 14.0),
                title,
                font_role,
                10.0,
                700,
                subhdr_col,
                TextAlign::Left,
                Some(body_clip),
            );
        }
        *cy_ref += 33.0;
    };

    let push_bg_control = |b: &mut FrameBuilder, cy_ref: &mut f32, ctrl_id: &str| {
        let Some(ctrl) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return;
        };
        let row_h = if state.welcome_background == WelcomeBackgroundKind::Gridmotion {
            match ctrl.input_type {
                BgControlInputType::Color => 44.0,
                _ => 38.0,
            }
        } else {
            match ctrl.input_type {
                BgControlInputType::Color => 49.0,
                _ => 42.0,
            }
        };
        if *cy_ref + row_h > body_clip.y && *cy_ref < body_clip.y + body_clip.height {
            let row_lbl = ctrl.label.to_uppercase();
            match ctrl.input_type {
                BgControlInputType::Range { min, max, .. } => {
                    let val_f: f32 = match ctrl.id {
                        "bgDitherSpeed" => state.dither_cfg.wave_speed,
                        "bgDitherFrequency" => state.dither_cfg.wave_frequency,
                        "bgDitherAmplitude" => state.dither_cfg.wave_amplitude,
                        "bgDitherPixelSize" => state.dither_cfg.pixel_size,
                        "bgDitherColorNum" => state.dither_cfg.color_num,
                        "bgParticlesCount" => state.particles_cfg.particle_count as f32,
                        "bgParticlesSpeed" => state.particles_cfg.speed,
                        "bgParticlesSpread" => state.particles_cfg.particle_spread,
                        "bgParticlesSize" => state.particles_cfg.particle_base_size,
                        "bgFaultyScale" => state.faulty_cfg.scale,
                        "bgFaultyGlitch" => state.faulty_cfg.glitch_amount,
                        "bgFaultyScanlines" => state.faulty_cfg.scanline_intensity,
                        "bgFaultyFlicker" => state.faulty_cfg.flicker_amount,
                        "bgFaultyAberration" => state.faulty_cfg.chromatic_aberration,
                        "bgFaultyCurvature" => state.faulty_cfg.curvature,
                        "bgFaultyBrightness" => state.faulty_cfg.brightness,
                        "bgGridmotionScale" => state.gridmotion_cfg.scale,
                        "bgGridmotionSpeed" => state.gridmotion_cfg.speed,
                        "bgGridmotionMaxMove" => state.gridmotion_cfg.max_move,
                        _ => ctrl.default_display.parse().unwrap_or(0.0),
                    };
                    let min_f = min.parse::<f32>().unwrap_or(0.0);
                    let max_f = max.parse::<f32>().unwrap_or(1.0);
                    let norm =
                        ((val_f - min_f) / (max_f - min_f).max(1e-4)).clamp(0.0, 1.0);
                    let val_str = if (val_f - val_f.round()).abs() < 0.005 {
                        format!("{}", val_f.round() as i32)
                    } else {
                        let s = format!("{val_f:.2}");
                        if s.ends_with('0') && s.contains('.') {
                            s[..s.len() - 1].to_string()
                        } else {
                            s
                        }
                    };
                    b.push_text(
                        format!("bg-ctrl-label-{}", ctrl.id),
                        z,
                        RectPx::new(cx, *cy_ref + 20.0, 108.0, 16.0),
                        row_lbl,
                        font_role,
                        11.0,
                        600,
                        theme.text_primary,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    let track_x = cx + 118.0;
                    let track_w = (cw - 118.0 - 16.0 - 38.0).max(40.0);
                    let track_y = *cy_ref + 25.0;
                    b.push_solid(
                        format!("bg-ctrl-track-{}", ctrl.id),
                        z,
                        RectPx::new(track_x, track_y, track_w, 6.0),
                        track_idle_col,
                        [3.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(body_clip),
                    );
                    let thumb_off = (track_w - 16.0) * norm;
                    if norm > 0.001 {
                        b.push_solid(
                            format!("bg-ctrl-fill-{}", ctrl.id),
                            z,
                            RectPx::new(track_x, track_y, (8.0 + thumb_off).max(3.0), 6.0),
                            if is_light {
                                chameleon.accent
                            } else {
                                theme.accent
                            },
                            [3.0; 4],
                            0.0,
                            [0.0; 4],
                            Some(body_clip),
                        );
                    }
                    b.push_solid(
                        format!("bg-ctrl-thumb-{}", ctrl.id),
                        z,
                        RectPx::new(track_x + thumb_off, track_y - 5.0, 16.0, 16.0),
                        chameleon.accent,
                        [8.0; 4],
                        2.0,
                        rgba(255, 255, 255, 1.0),
                        Some(body_clip),
                    );
                    b.push_text(
                        format!("bg-ctrl-val-{}", ctrl.id),
                        z,
                        RectPx::new(cx + cw - 38.0, *cy_ref + 20.0, 38.0, 16.0),
                        val_str,
                        FontRole::Mono,
                        11.0,
                        500,
                        chameleon.fg_dim,
                        TextAlign::Right,
                        Some(body_clip),
                    );
                    b.push_hit(
                        HitTarget::BgControlInput(ctrl.id.to_string()),
                        z,
                        RectPx::new(track_x, *cy_ref, track_w, row_h),
                        CursorHint::Pointer,
                    );
                }
                BgControlInputType::Color => {
                    let rgb = match ctrl.id {
                        "bgDitherColor" => state.dither_cfg.wave_color,
                        "bgDitherBgColor" => state.dither_cfg.bg_color,
                        "bgParticlesColor" => state
                            .particles_cfg
                            .particle_colors
                            .first()
                            .copied()
                            .unwrap_or([1.0, 1.0, 1.0]),
                        "bgFaultyTint" => state.faulty_cfg.tint,
                        "bgGridmotionGradientColor" => state.gridmotion_cfg.gradient_color,
                        _ => [0.5, 0.5, 0.5],
                    };
                    let hex_label = format!(
                        "#{:02x}{:02x}{:02x}",
                        (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    );
                    b.push_text(
                        format!("bg-ctrl-label-{}", ctrl.id),
                        z,
                        RectPx::new(cx, *cy_ref + 24.0, cw - 114.0, 16.0),
                        row_lbl,
                        font_role,
                        11.0,
                        600,
                        theme.text_primary,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    let hex_x = cx + cw - 60.0;
                    let swatch_r =
                        RectPx::new(hex_x - 11.0 - 36.0, *cy_ref + 14.0, 36.0, 36.0);
                    let swatch_hovered =
                        b.is_hovered(HitTarget::BgControlInput(ctrl.id.to_string()));
                    let swatch_border = if swatch_hovered {
                        if is_light {
                            rgba(0, 0, 0, 0.35)
                        } else {
                            rgba(255, 255, 255, 0.40)
                        }
                    } else if is_light {
                        rgba(0, 0, 0, 0.16)
                    } else {
                        rgba(255, 255, 255, 0.20)
                    };
                    b.push_solid(
                        format!("bg-ctrl-swatch-{}", ctrl.id),
                        z,
                        swatch_r,
                        [rgb[0], rgb[1], rgb[2], 1.0],
                        [10.0; 4],
                        2.0,
                        swatch_border,
                        Some(body_clip),
                    );
                    b.push_text(
                        format!("bg-ctrl-hex-{}", ctrl.id),
                        z,
                        RectPx::new(hex_x, *cy_ref + 24.0, 60.0, 16.0),
                        hex_label,
                        FontRole::Mono,
                        11.0,
                        500,
                        chameleon.fg_dim,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    b.push_hit(
                        HitTarget::BgControlInput(ctrl.id.to_string()),
                        z,
                        RectPx::new(swatch_r.x, *cy_ref, 104.0, row_h),
                        CursorHint::Pointer,
                    );
                }
                BgControlInputType::Checkbox => {
                    let on = match ctrl.id {
                        "bgParticlesAlpha" => state.particles_cfg.alpha_particles,
                        "bgGridmotionAutoMove" => state.gridmotion_cfg.auto_move,
                        _ => false,
                    };
                    b.push_text(
                        format!("bg-ctrl-label-{}", ctrl.id),
                        z,
                        RectPx::new(cx, *cy_ref + 13.0, cw - 52.0, 16.0),
                        row_lbl,
                        font_role,
                        11.0,
                        600,
                        theme.text_primary,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    let sw_r = RectPx::new(cx + cw - 38.0, *cy_ref + 10.0, 38.0, 22.0);
                    b.push_solid(
                        format!("bg-ctrl-sw-{}", ctrl.id),
                        z,
                        sw_r,
                        if on { chameleon.accent } else { track_idle_col },
                        [11.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(body_clip),
                    );
                    let kx = if on { sw_r.x + 18.0 } else { sw_r.x + 2.0 };
                    b.push_solid(
                        format!("bg-ctrl-knob-{}", ctrl.id),
                        z,
                        RectPx::new(kx, sw_r.y + 2.0, 18.0, 18.0),
                        if on {
                            [1.0; 4]
                        } else {
                            rgba(255, 255, 255, 0.85)
                        },
                        [9.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(body_clip),
                    );
                    b.push_hit(
                        HitTarget::BgControlInput(ctrl.id.to_string()),
                        z,
                        sw_r,
                        CursorHint::Pointer,
                    );
                }
                BgControlInputType::Select => {
                    b.push_text(
                        format!("bg-ctrl-label-{}", ctrl.id),
                        z,
                        RectPx::new(cx, *cy_ref + 13.0, 108.0, 16.0),
                        row_lbl,
                        font_role,
                        11.0,
                        600,
                        theme.text_primary,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    let ratio_lbl = match state.gridmotion_cfg.aspect_ratio {
                        hybrid_shaders::GridAspectRatio::Ratio16x9 => "16:9 (Widescreen)",
                        hybrid_shaders::GridAspectRatio::Ratio1x1 => "1:1 (Square)",
                        hybrid_shaders::GridAspectRatio::Ratio3x4 => "3:4 (Portrait)",
                        hybrid_shaders::GridAspectRatio::Ratio4x3 => "4:3 (Standard)",
                        hybrid_shaders::GridAspectRatio::Auto => "Auto",
                    };
                    let sel_r = RectPx::new(
                        cx + 116.0,
                        *cy_ref + 3.0,
                        (cw - 116.0).max(96.0),
                        32.0,
                    );
                    let sel_bg = if is_light {
                        rgba(255, 255, 255, 0.90)
                    } else {
                        rgba(8, 12, 26, 0.68)
                    };
                    let sel_br = if is_light {
                        theme.border_focus
                    } else {
                        rgba(255, 255, 255, 0.22)
                    };
                    b.push_solid(
                        format!("bg-ctrl-sel-{}", ctrl.id),
                        z,
                        sel_r,
                        sel_bg,
                        [10.0; 4],
                        1.0,
                        sel_br,
                        Some(body_clip),
                    );
                    b.push_text(
                        format!("bg-ctrl-sel-val-{}", ctrl.id),
                        z,
                        RectPx::new(
                            sel_r.x + 12.0,
                            sel_r.y + 7.0,
                            sel_r.width - 36.0,
                            18.0,
                        ),
                        ratio_lbl,
                        FontRole::Ui,
                        12.0,
                        600,
                        theme.text_primary,
                        TextAlign::Left,
                        Some(body_clip),
                    );
                    b.push_svg(
                        format!("bg-ctrl-sel-chev-{}", ctrl.id),
                        z,
                        SvgId::BgPickerChevron,
                        SvgVariant::Default,
                        RectPx::new(
                            sel_r.x + sel_r.width - 24.0,
                            sel_r.y + 9.0,
                            14.0,
                            14.0,
                        ),
                        rgba_f32_to_u8(chameleon.fg_dim),
                        Some(body_clip),
                    );
                    b.push_hit(
                        HitTarget::BgControlInput(ctrl.id.to_string()),
                        z,
                        sel_r,
                        CursorHint::Pointer,
                    );
                }
            }
        }
        *cy_ref += row_h;
    };

    match state.welcome_background {
        WelcomeBackgroundKind::Dither => {
            push_subhdr(b, "dither-motion", &mut cy, "MOTION");
            push_bg_control(b, &mut cy, "bgDitherSpeed");
            push_bg_control(b, &mut cy, "bgDitherFrequency");
            push_bg_control(b, &mut cy, "bgDitherAmplitude");
            cy += 9.0;
            push_subhdr(b, "dither-render", &mut cy, "RENDER");
            push_bg_control(b, &mut cy, "bgDitherColor");
            push_bg_control(b, &mut cy, "bgDitherBgColor");
            push_bg_control(b, &mut cy, "bgDitherPixelSize");
            push_bg_control(b, &mut cy, "bgDitherColorNum");
        }
        WelcomeBackgroundKind::Particles => {
            push_subhdr(b, "particles-motion", &mut cy, "MOTION");
            push_bg_control(b, &mut cy, "bgParticlesCount");
            push_bg_control(b, &mut cy, "bgParticlesSpeed");
            push_bg_control(b, &mut cy, "bgParticlesSpread");
            cy += 8.0;
            push_subhdr(b, "particles-app", &mut cy, "APPEARANCE");
            push_bg_control(b, &mut cy, "bgParticlesColor");
            push_bg_control(b, &mut cy, "bgParticlesSize");
            push_bg_control(b, &mut cy, "bgParticlesAlpha");
        }
        WelcomeBackgroundKind::Faulty => {
            push_subhdr(b, "faulty-layout", &mut cy, "LAYOUT & GLITCH");
            push_bg_control(b, &mut cy, "bgFaultyScale");
            push_bg_control(b, &mut cy, "bgFaultyGlitch");
            push_bg_control(b, &mut cy, "bgFaultyFlicker");
            cy += 8.0;
            push_subhdr(b, "faulty-scan", &mut cy, "SCAN");
            push_bg_control(b, &mut cy, "bgFaultyScanlines");
            push_bg_control(b, &mut cy, "bgFaultyAberration");
            push_bg_control(b, &mut cy, "bgFaultyCurvature");
            cy += 8.0;
            push_subhdr(b, "faulty-render", &mut cy, "RENDER");
            push_bg_control(b, &mut cy, "bgFaultyTint");
            push_bg_control(b, &mut cy, "bgFaultyBrightness");
        }
        WelcomeBackgroundKind::Gridmotion => {
            push_subhdr(b, "grid-motion", &mut cy, "MOTION");
            push_bg_control(b, &mut cy, "bgGridmotionAutoMove");
            push_bg_control(b, &mut cy, "bgGridmotionScale");
            push_bg_control(b, &mut cy, "bgGridmotionSpeed");
            push_bg_control(b, &mut cy, "bgGridmotionMaxMove");
            cy += 8.0;
            push_subhdr(b, "grid-render", &mut cy, "RENDER");
            push_bg_control(b, &mut cy, "bgGridmotionAspectRatio");
            push_bg_control(b, &mut cy, "bgGridmotionGradientColor");
            if cy + 42.0 > body_clip.y && cy < body_clip.y + body_clip.height {
                b.push_text(
                    "bg-grid-pics-lbl",
                    z,
                    RectPx::new(cx, cy + 13.0, 108.0, 16.0),
                    "GRID PICTURES",
                    font_role,
                    11.0,
                    600,
                    theme.text_primary,
                    TextAlign::Left,
                    Some(body_clip),
                );
                let has_pics = !state.gridmotion_custom_pictures.is_empty();
                let add_w = if has_pics {
                    (cw - 124.0) * 0.52
                } else {
                    cw - 116.0
                };
                let add_r = RectPx::new(cx + 116.0, cy + 6.0, add_w, 30.0);
                b.push_solid(
                    "bg-grid-add-bg",
                    z,
                    add_r,
                    pill_idle_bg,
                    [7.0; 4],
                    1.0,
                    pill_idle_border,
                    Some(body_clip),
                );
                b.push_text(
                    "bg-grid-add-lbl",
                    z,
                    RectPx::new(add_r.x, add_r.y + 6.0, add_r.width, 18.0),
                    "Add Images...",
                    FontRole::Ui,
                    11.5,
                    600,
                    theme.text_primary,
                    TextAlign::Center,
                    Some(body_clip),
                );
                b.push_hit(
                    HitTarget::BgGridmotionAddImages,
                    z,
                    add_r,
                    CursorHint::Pointer,
                );

                if has_pics {
                    let clr_r = RectPx::new(
                        add_r.x + add_r.width + 8.0,
                        cy + 6.0,
                        cw - 116.0 - add_r.width - 8.0,
                        30.0,
                    );
                    b.push_solid(
                        "bg-grid-clr-bg",
                        z,
                        clr_r,
                        pill_idle_bg,
                        [7.0; 4],
                        1.0,
                        pill_idle_border,
                        Some(body_clip),
                    );
                    b.push_text(
                        "bg-grid-clr-lbl",
                        z,
                        RectPx::new(clr_r.x, clr_r.y + 6.0, clr_r.width, 18.0),
                        "Clear All",
                        FontRole::Ui,
                        11.5,
                        600,
                        theme.text_secondary,
                        TextAlign::Center,
                        Some(body_clip),
                    );
                    b.push_hit(
                        HitTarget::BgGridmotionClearImages,
                        z,
                        clr_r,
                        CursorHint::Pointer,
                    );
                }
            }
            cy += 42.0;
            if !state.gridmotion_custom_pictures.is_empty() {
                cy += 6.0;
                let cols = 4usize;
                let gap = 6.0;
                let thumb_w = ((cw - gap * ((cols - 1) as f32)) / (cols as f32)).max(24.0);
                let thumb_h = 44.0;
                for (idx, _path) in state.gridmotion_custom_pictures.iter().enumerate() {
                    let row = idx / cols;
                    let col = idx % cols;
                    let tx = cx + (col as f32) * (thumb_w + gap);
                    let ty = cy + (row as f32) * (thumb_h + gap);
                    if ty + thumb_h > body_clip.y && ty < body_clip.y + body_clip.height {
                        let tr = RectPx::new(tx, ty, thumb_w, thumb_h);
                        b.push_solid(
                            format!("bg-grid-thumb-bg-{idx}"),
                            z,
                            tr,
                            pill_idle_bg,
                            [6.0; 4],
                            1.0,
                            pill_idle_border,
                            Some(body_clip),
                        );
                        b.image_slots.push(UiImageSlot {
                            id: format!("bg-grid-thumb-img-{idx}"),
                            z_index: z,
                            rect: RectPx::new(
                                tr.x + 1.0,
                                tr.y + 1.0,
                                (tr.width - 2.0).max(4.0),
                                (tr.height - 2.0).max(4.0),
                            ),
                            corner_radius: 5.0,
                            opacity: 1.0,
                            key: format!("bg-thumb:{idx}"),
                            clip_rect: Some(body_clip),
                            rotation_deg: 0.0,
                            brightness: 1.0,
                        });
                        let rm_r =
                            RectPx::new(tr.x + tr.width - 18.0, tr.y + 2.0, 16.0, 16.0);
                        b.push_solid(
                            format!("bg-grid-thumb-rm-bg-{idx}"),
                            z + 1,
                            rm_r,
                            rgba(10, 12, 18, 0.78),
                            [8.0; 4],
                            0.0,
                            [0.0; 4],
                            Some(body_clip),
                        );
                        b.push_svg(
                            format!("bg-grid-thumb-rm-{idx}"),
                            z + 1,
                            SvgId::ModalCloseSubtitle,
                            SvgVariant::Default,
                            RectPx::new(rm_r.x + 3.5, rm_r.y + 3.5, 9.0, 9.0),
                            [255; 4],
                            Some(body_clip),
                        );
                        b.push_hit(
                            HitTarget::BgGridmotionRemoveImage(idx),
                            z + 1,
                            rm_r,
                            CursorHint::Pointer,
                        );
                    }
                }
            }
        }
        WelcomeBackgroundKind::None => {
            if cy + 36.0 > body_clip.y && cy < body_clip.y + body_clip.height {
                b.push_text(
                    "bg-none-hint",
                    z,
                    RectPx::new(cx, cy + 18.0, cw, 24.0),
                    "No effect applied — pure black backdrop.",
                    font_role,
                    12.0,
                    400,
                    chameleon.fg_dim,
                    TextAlign::Center,
                    Some(body_clip),
                );
            }
        }
    }

    b.clip_hits_since(bg_hits_start, body_clip);
    let bg_max_scroll = bg_settings_scroll_max(state);
    if bg_max_scroll > 0.5 {
        let track_h_sb = (body_clip.height - 12.0).max(20.0);
        let thumb_h = ((body_clip.height / (body_clip.height + bg_max_scroll))
            * track_h_sb)
            .clamp(24.0, track_h_sb);
        let thumb_y =
            body_clip.y + 6.0 + (scroll_y / bg_max_scroll) * (track_h_sb - thumb_h);
        b.push_solid(
            "bg-settings-scroll-thumb",
            z + 1,
            RectPx::new(panel_rect.x + panel_rect.width - 8.0, thumb_y, 4.0, thumb_h),
            if is_light {
                rgba(0, 0, 0, 0.22)
            } else {
                rgba(255, 255, 255, 0.22)
            },
            [2.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    }
    // Apply `bgSectionIn` BEFORE `#bgAccordionPopover` so the sibling popover is not captured
    // and live clicks are preserved during the enter transition.
    if state.anim.bg_section_t < 0.999 {
        if let Some(cp) = bg_section_cp.take() {
            let kf = evaluate_keyframe(
                KeyframeId::BgSectionIn,
                state.anim.bg_section_t,
                state.motion_profile,
            );
            b.apply_subtree_anim(
                cp,
                panel_rect.x + panel_rect.width * 0.5,
                panel_rect.y + 120.0,
                kf,
                false,
            );
        }
    }

    // `#bgAccordionPopover` (`z: 2100`, horizontal expanding flex cards 1.0 / 2.0 / 3.8 + top-right × + 22px red check circle)
    if state.bg_accordion_open
        || (state.anim.bg_accordion_closing && state.anim.bg_accordion_t < 1.0)
    {
        let acc_cp = b.checkpoint();
        let dpr = if state.dpr.is_finite() && state.dpr > 0.0 {
            state.dpr
        } else {
            1.0
        };
        let snap = |v: f32| -> f32 { (v * dpr).round() / dpr };
        let border_1px = (1.0 * dpr).floor().max(1.0) / dpr;
        let stacked_vertical = bp.max_w_640;
        let compact_hdr = stacked_vertical && h <= 420.0;
        let left_room = panel_rect.x - 30.0;
        let max_side_w = left_room.max(140.0);
        let pop_hdr_overhead = if compact_hdr { 62.0 } else { 97.6 };
        let (pop_x_raw, pop_w_raw, pop_bottom, gallery_h) = if stacked_vertical {
            // `@media (max-width: 640px)` (`settings.css:2276-2280`):
            // vertical column layout; keep side-by-side left of BgSettings when >=140px fits
            // and fit strictly between titlebar (`40px`) and bottom controls (`h - 76px`).
            let pw = if left_room >= 140.0 {
                left_room.min(260.0)
            } else {
                (w - playlist_w - 32.0).max(180.0)
            };
            let max_pop_h = (h - 78.0 - 40.0).max(150.0);
            let col_h = (5.0_f32 * 64.0 + 4.0 * 6.0 + 8.0)
                .min((max_pop_h - pop_hdr_overhead).max(110.0));
            (16.0, pw, 78.0, col_h)
        } else if bp.max_w_950 {
            let avail = if left_room >= 140.0 {
                left_room.min((w - playlist_w - panel_rect.width - 44.0).max(140.0))
            } else {
                (w - playlist_w - 32.0).max(180.0)
            };
            let max_gh = (h - 80.0 - 44.0 - pop_hdr_overhead).max(100.0);
            (16.0, avail, 78.0, 200.0_f32.min(max_gh))
        } else {
            let pw = (w - 410.0)
                .min(w - 32.0)
                .min(max_side_w)
                .clamp(140.0, 860.0);
            let px = (panel_rect.x - 14.0 - pw).max(16.0);
            // On short wide viewports (e.g. 1280x420), cap gallery_h so the popover stays
            // cleanly above the bottom playback controls while remaining 240px at 720p+.
            let max_gh = (h - 80.0 - 44.0 - pop_hdr_overhead).max(110.0);
            (px, pw, 80.0, 240.0_f32.min(max_gh))
        };
        let pop_x = snap(pop_x_raw);
        let pop_w = snap(pop_w_raw);
        let pop_h = pop_hdr_overhead + gallery_h;
        let pop_rect = RectPx::new(
            pop_x,
            snap((h - pop_bottom - pop_h).max(40.0)),
            pop_w,
            pop_h,
        );
        b.push_glass(
            "bg-accordion-popover",
            ZIndex::BG_ACCORDION_POPOVER,
            pop_rect,
            RootTokens::RADIUS_LG,
            Some(CssBackdropRule::BgAccordionPopover),
            ChameleonSkin::None,
            theme,
            None,
        );
        if let Some(last) = b.glass_panels.last_mut() {
            if let Some((bg, border, _)) = theme.bg_panel_light_override() {
                last.glass.fill_color_0 = bg;
                last.glass.fill_color_1 = bg;
                last.glass.border_color_0 = border;
                last.glass.border_color_1 = border;
                last.glass.border_color_2 = border;
                last.glass.inset_highlight = [0.0; 4];
            }
            last.glass.apply_backdrop_dim(backdrop_alpha);
            last.glass.border_width = border_1px;
        }
        b.push_hit(
            HitTarget::BgAccordionSurface,
            ZIndex::BG_ACCORDION_POPOVER,
            pop_rect,
            CursorHint::Default,
        );
        let content_left =
            pop_rect.x + border_1px + snap(if compact_hdr { 12.0 } else { 18.0 });
        b.push_text(
            "bg-pop-title",
            ZIndex::BG_ACCORDION_POPOVER,
            RectPx::new(
                content_left,
                pop_rect.y + if compact_hdr { 10.0 } else { 18.0 },
                pop_rect.width - 56.0,
                20.0,
            ),
            "Background Effects",
            FontRole::Display,
            if compact_hdr { 13.0 } else { 14.0 },
            700,
            theme.text_primary,
            TextAlign::Left,
            Some(pop_rect),
        );
        if !compact_hdr {
            b.push_text(
                "bg-pop-sub",
                ZIndex::BG_ACCORDION_POPOVER,
                RectPx::new(content_left, pop_rect.y + 40.5, pop_rect.width - 70.0, 16.0),
                "Select an effect to customize parameters",
                FontRole::Ui,
                11.0,
                400,
                chameleon.fg_dim,
                TextAlign::Left,
                Some(pop_rect),
            );
        }
        b.push_solid(
            "bg-pop-divider",
            ZIndex::BG_ACCORDION_POPOVER,
            RectPx::new(
                content_left,
                pop_rect.y + if compact_hdr { 38.0 } else { 64.0 },
                pop_rect.width - if compact_hdr { 24.0 } else { 36.0 },
                border_1px,
            ),
            divider_col,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(pop_rect),
        );
        let pop_close = RectPx::new(
            pop_rect.x + pop_rect.width - if compact_hdr { 34.0 } else { 44.0 },
            pop_rect.y + if compact_hdr { 7.0 } else { 21.0 },
            26.0,
            26.0,
        );
        let pop_close_hov = b.is_hovered(HitTarget::BgEffectPickerToggle);
        b.push_svg(
            "bg-pop-close-svg",
            ZIndex::BG_ACCORDION_POPOVER,
            SvgId::ModalCloseBgSettings,
            SvgVariant::Default,
            RectPx::new(pop_close.x + 7.0, pop_close.y + 7.0, 12.0, 12.0),
            rgba_f32_to_u8(if pop_close_hov {
                theme.text_primary
            } else {
                chameleon.fg_dim
            }),
            Some(pop_rect),
        );
        b.push_hit(
            HitTarget::BgEffectPickerToggle,
            ZIndex::BG_ACCORDION_POPOVER + 1,
            pop_close,
            CursorHint::Pointer,
        );

        let kinds = [
            (
                WelcomeBackgroundKind::Dither,
                SvgId::AccordionCheckDither,
                "Dither Waves",
                "Animated bayer dither",
            ),
            (
                WelcomeBackgroundKind::Particles,
                SvgId::AccordionCheckParticles,
                "Particles",
                "Drifting particle field",
            ),
            (
                WelcomeBackgroundKind::Faulty,
                SvgId::AccordionCheckFaulty,
                "Faulty Terminal",
                "CRT glitch & scanlines",
            ),
            (
                WelcomeBackgroundKind::Gridmotion,
                SvgId::AccordionCheckGridmotion,
                "Grid Motion",
                "Gliding item lattice",
            ),
            (
                WelcomeBackgroundKind::None,
                SvgId::AccordionCheckNone,
                "Default",
                "Pure black backdrop",
            ),
        ];
        let mut target_weights = [1.0_f32; 5];
        let mut target_reveals = [0.0_f32; 5];
        for (i, (kind, _, _, _)) in kinds.iter().enumerate() {
            let is_sel = *kind == state.welcome_background;
            let is_hov = b.is_hovered(HitTarget::BgAccordionCard(*kind));
            target_weights[i] = if is_sel {
                3.8
            } else if is_hov {
                2.0
            } else {
                1.0
            };
            target_reveals[i] = if is_sel || is_hov { 1.0 } else { 0.0 };
        }
        let weights = if state.anim.accordion_weights_initialized {
            state.anim.accordion_card_weights
        } else {
            target_weights
        };
        let reveals = if state.anim.accordion_weights_initialized {
            state.anim.accordion_card_reveal
        } else {
            target_reveals
        };
        let weight_sum: f32 = weights.iter().sum();
        let gap = if compact_hdr {
            4.0
        } else if stacked_vertical {
            6.0
        } else {
            8.0
        };
        let avail_w = (pop_rect.width - 38.0 - gap * 4.0).max(120.0);
        let content_avail = (avail_w - 2.0 * kinds.len() as f32).max(20.0);
        let horiz_card_h = snap((gallery_h - 8.0).max(80.0));
        let vert_pad_x = if compact_hdr { 24.0 } else { 38.0 };
        let vert_card_w = snap((pop_rect.width - vert_pad_x).max(120.0));
        let vert_card_h = snap(
            ((gallery_h - if compact_hdr { 4.0 } else { 8.0 } - gap * 4.0) / 5.0).max(24.0),
        );
        let card_y = snap(pop_rect.y + if compact_hdr { 46.0 } else { 83.2 });
        let mut cur_x = content_left;
        let mut cur_y = card_y;
        for (idx, ((kind, check_svg, name, desc), flex_w)) in
            kinds.into_iter().zip(weights).enumerate()
        {
            let (card_w, card_rect) = if stacked_vertical {
                let r = RectPx::new(content_left, snap(cur_y), vert_card_w, vert_card_h);
                cur_y += vert_card_h + gap;
                (vert_card_w, r)
            } else {
                let raw_card_w = (content_avail * (flex_w / weight_sum) + 2.0).max(24.0);
                let card_start = snap(cur_x);
                let card_end = snap(cur_x + raw_card_w);
                let cw = (card_end - card_start).max(24.0);
                let r = RectPx::new(card_start, card_y, cw, horiz_card_h);
                cur_x += raw_card_w + gap;
                (cw, r)
            };
            let is_sel = kind == state.welcome_background;
            let is_hov = b.is_hovered(HitTarget::BgAccordionCard(kind));
            let reveal = if stacked_vertical {
                1.0
            } else {
                reveals[idx].clamp(0.0, 1.0)
            };
            if is_sel {
                // CSS paints earlier box-shadow layers on top of later ones
                // (`0 10px 28px rgba(0,0,0,0.6), 0 0 16px rgba(229,9,20,0.35)`),
                // so emit the red glow first and the dark bottom drop shadow over it.
                let mut glow = GlassRect::new(
                    card_rect.x,
                    card_rect.y,
                    card_rect.width,
                    card_rect.height,
                    12.0,
                    theme.mode,
                );
                glow.blur_px = 0.0;
                glow.saturation = 1.0;
                glow.fill_color_0 = [0.0; 4];
                glow.fill_color_1 = [0.0; 4];
                glow.border_width = 0.0;
                glow.inset_highlight = [0.0; 4];
                glow.shadow_offset = [0.0, 0.0];
                glow.shadow_blur = 16.0;
                glow.shadow_spread = 0.0;
                glow.shadow_color = with_alpha(theme.accent, 0.32);
                b.push_custom_glass(
                    format!("bg-card-glow-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER,
                    glow,
                    None,
                    Some(pop_rect),
                );

                let mut drop_shadow = GlassRect::new(
                    card_rect.x,
                    card_rect.y,
                    card_rect.width,
                    card_rect.height,
                    12.0,
                    theme.mode,
                );
                drop_shadow.blur_px = 0.0;
                drop_shadow.saturation = 1.0;
                drop_shadow.fill_color_0 = [0.0; 4];
                drop_shadow.fill_color_1 = [0.0; 4];
                drop_shadow.border_width = 0.0;
                drop_shadow.inset_highlight = [0.0; 4];
                drop_shadow.shadow_offset = [0.0, 10.0];
                drop_shadow.shadow_blur = 28.0;
                drop_shadow.shadow_spread = 0.0;
                drop_shadow.shadow_color = rgba(0, 0, 0, 0.60);
                b.push_custom_glass(
                    format!("bg-card-drop-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER,
                    drop_shadow,
                    None,
                    Some(pop_rect),
                );
            }
            let card_border = if is_sel {
                theme.accent
            } else if is_hov {
                rgba(255, 255, 255, 0.45)
            } else {
                rgba(255, 255, 255, 0.14)
            };
            b.push_solid(
                format!("bg-card-frame-{kind:?}"),
                ZIndex::BG_ACCORDION_POPOVER,
                card_rect,
                rgba8(0x05, 0x05, 0x08, 255),
                [12.0; 4],
                border_1px,
                card_border,
                Some(pop_rect),
            );
            if kind != WelcomeBackgroundKind::None {
                // Procedural CSS preview gradient underneath live GPU canvas (`settings.css:1767-1827`)
                let (g0, g1, angle) = match kind {
                    WelcomeBackgroundKind::Dither => {
                        (rgba(26, 26, 46, 1.0), rgba(15, 52, 96, 1.0), 135.0)
                    }
                    WelcomeBackgroundKind::Particles => {
                        (rgba(13, 17, 23, 1.0), rgba(30, 58, 95, 1.0), 160.0)
                    }
                    WelcomeBackgroundKind::Faulty => {
                        (rgba(7, 24, 15, 1.0), rgba(16, 62, 34, 1.0), 135.0)
                    }
                    WelcomeBackgroundKind::Gridmotion => {
                        (rgba(45, 22, 28, 1.0), rgba(14, 14, 24, 1.0), 135.0)
                    }
                    WelcomeBackgroundKind::None => {
                        (rgba(5, 5, 8, 1.0), rgba(5, 5, 8, 1.0), 135.0)
                    }
                };
                // Render each effect's distinct preview gradient so unselected cards
                // remain visually distinguishable (A-09).
                b.push_gradient(
                    format!("bg-accordion-preview-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER,
                    RectPx::new(
                        card_rect.x + border_1px,
                        card_rect.y + border_1px,
                        (card_rect.width - 2.0 * border_1px).max(1.0),
                        (card_rect.height - 2.0 * border_1px).max(1.0),
                    ),
                    g0,
                    g1,
                    angle,
                    [11.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(pop_rect),
                );
                let inner_clip = RectPx::new(
                    card_rect.x + border_1px,
                    card_rect.y + border_1px,
                    (card_rect.width - 2.0 * border_1px).max(1.0),
                    (card_rect.height - 2.0 * border_1px).max(1.0),
                );
                // Electron's accordion preview canvases render at a fixed 400×240
                // (`renderWidth/renderHeight` in settings.js) with no extra zoom.
                let preview_scale = 1.0_f32;
                let pw = 400.0 * preview_scale;
                let ph = 240.0 * preview_scale;
                // Electron mounts a live preview only for the hovered/focused card
                // (settings.js `_mountAccordionPreview`), and the active background's
                // canvas is the one present at rest. Other cards stay flat `#050508`.
                if is_sel || is_hov {
                    b.shader_slots.push(UiShaderSlot {
                        id: format!("bg-preview-{kind:?}"),
                        z_index: ZIndex::BG_ACCORDION_POPOVER + 1,
                        kind,
                        rect: RectPx::new(
                            snap(card_rect.x + (card_rect.width - pw) * 0.5),
                            // Electron pins the live canvas to `top: 0` of
                            // `.bg-accordion-live-mount` (settings.css:1737), not
                            // vertically centered in the card.
                            snap(card_rect.y + border_1px),
                            pw,
                            ph,
                        ),
                        is_preview: true,
                        opacity: 0.85 + 0.15 * reveal,
                        clip_rect: Some(inner_clip),
                    });
                }
                b.push_solid(
                    format!("bg-card-border-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER + 2,
                    card_rect,
                    [0.0; 4],
                    [12.0; 4],
                    border_1px,
                    card_border,
                    Some(pop_rect),
                );
            }
            if reveal > 0.01 {
                let compact_card = card_rect.height < 58.0;
                let slide_y = if compact_card {
                    0.0
                } else {
                    (1.0 - reveal) * 8.0
                };
                let grad_h = if compact_card {
                    card_rect.height
                } else {
                    61.0_f32.min(card_rect.height)
                };
                let grad_rect = RectPx::new(
                    card_rect.x + border_1px,
                    card_rect.y + card_rect.height - grad_h,
                    card_rect.width - 2.0 * border_1px,
                    (grad_h - border_1px).max(1.0),
                );
                if compact_card {
                    b.push_gradient(
                        format!("bg-card-grad-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        grad_rect,
                        rgba(0, 0, 0, 0.65 * reveal),
                        rgba(0, 0, 0, 0.0),
                        0.0,
                        [0.0, 0.0, 11.0, 11.0],
                        0.0,
                        [0.0; 4],
                        Some(card_rect),
                    );
                } else {
                    // Exact 3-stop Electron CSS gradient (`settings.css:1805`):
                    // `linear-gradient(0deg, rgba(0,0,0,0.94) 0%, rgba(0,0,0,0.60) 70%, transparent 100%)`
                    let split_h = (grad_rect.height * 0.70).round().max(1.0);
                    let top_h = (grad_rect.height - split_h).max(1.0);
                    let bot_rect = RectPx::new(
                        grad_rect.x,
                        grad_rect.y + top_h,
                        grad_rect.width,
                        split_h,
                    );
                    let top_rect =
                        RectPx::new(grad_rect.x, grad_rect.y, grad_rect.width, top_h);
                    b.push_gradient(
                        format!("bg-card-grad-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        bot_rect,
                        rgba(0, 0, 0, 0.94 * reveal),
                        rgba(0, 0, 0, 0.60 * reveal),
                        0.0,
                        [0.0, 0.0, 11.0, 11.0],
                        0.0,
                        [0.0; 4],
                        Some(card_rect),
                    );
                    b.push_gradient(
                        format!("bg-card-grad-top-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        top_rect,
                        rgba(0, 0, 0, 0.60 * reveal),
                        rgba(0, 0, 0, 0.0),
                        0.0,
                        [0.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(card_rect),
                    );
                }
                if compact_card {
                    b.push_text(
                        format!("bg-card-name-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        RectPx::new(
                            card_rect.x + 10.0,
                            card_rect.y + (card_rect.height - 16.0) * 0.5,
                            (card_w - 38.0).max(16.0),
                            16.0,
                        ),
                        name,
                        FontRole::Display,
                        11.5,
                        700,
                        [1.0, 1.0, 1.0, reveal],
                        TextAlign::Left,
                        Some(card_rect),
                    );
                } else {
                    b.push_text(
                        format!("bg-card-name-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        RectPx::new(
                            card_rect.x + 14.0,
                            card_rect.y + card_rect.height - 50.0 + slide_y,
                            (card_w - 28.0).max(16.0),
                            18.0,
                        ),
                        name,
                        FontRole::Display,
                        13.0,
                        700,
                        [1.0, 1.0, 1.0, reveal],
                        TextAlign::Left,
                        Some(card_rect),
                    );
                    b.push_text(
                        format!("bg-card-desc-{kind:?}"),
                        ZIndex::BG_ACCORDION_POPOVER + 1,
                        RectPx::new(
                            card_rect.x + 14.0,
                            card_rect.y + card_rect.height - 27.6 + slide_y,
                            (card_w - 28.0).max(16.0),
                            16.0,
                        ),
                        desc,
                        FontRole::Ui,
                        11.0,
                        400,
                        rgba(255, 255, 255, 0.82 * reveal),
                        TextAlign::Left,
                        Some(card_rect),
                    );
                }
            } else {
                // Compact bottom scrim + label on unselected cards so every card is identifiable.
                let compact_h = 34.0_f32.min(card_rect.height);
                b.push_gradient(
                    format!("bg-card-compact-grad-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER + 1,
                    RectPx::new(
                        card_rect.x + border_1px,
                        card_rect.y + card_rect.height - compact_h,
                        (card_rect.width - 2.0 * border_1px).max(1.0),
                        (compact_h - border_1px).max(1.0),
                    ),
                    rgba(0, 0, 0, 0.82),
                    rgba(0, 0, 0, 0.0),
                    0.0,
                    [0.0, 0.0, 11.0, 11.0],
                    0.0,
                    [0.0; 4],
                    Some(card_rect),
                );
                b.push_text(
                    format!("bg-card-compact-name-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER + 1,
                    RectPx::new(
                        card_rect.x + 6.0,
                        card_rect.y + card_rect.height - 22.0,
                        (card_rect.width - 12.0).max(16.0),
                        16.0,
                    ),
                    name,
                    FontRole::Display,
                    10.5,
                    600,
                    rgba(255, 255, 255, 0.90),
                    TextAlign::Center,
                    Some(card_rect),
                );
            }
            if is_sel && reveal > 0.01 {
                let badge_sz = if card_rect.height < 42.0 { 18.0 } else { 22.0 };
                let badge_y = if card_rect.height < 42.0 {
                    card_rect.y + (card_rect.height - badge_sz) * 0.5
                } else {
                    card_rect.y + 8.0
                };
                let check_badge = RectPx::new(
                    card_rect.x + card_rect.width - badge_sz - 8.0,
                    badge_y,
                    badge_sz,
                    badge_sz,
                );
                b.push_solid(
                    format!("bg-check-badge-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER + 1,
                    check_badge,
                    with_alpha(theme.accent, reveal),
                    [badge_sz * 0.5; 4],
                    0.0,
                    [0.0; 4],
                    Some(card_rect),
                );
                let icon_sz = if card_rect.height < 42.0 { 11.0 } else { 14.0 };
                let icon_off = (badge_sz - icon_sz) * 0.5;
                b.push_svg(
                    format!("bg-check-{kind:?}"),
                    ZIndex::BG_ACCORDION_POPOVER + 1,
                    check_svg,
                    SvgVariant::Default,
                    RectPx::new(
                        check_badge.x + icon_off,
                        check_badge.y + icon_off,
                        icon_sz,
                        icon_sz,
                    ),
                    [
                        255,
                        255,
                        255,
                        (255.0 * reveal).round().clamp(0.0, 255.0) as u8,
                    ],
                    Some(card_rect),
                );
            }
            b.push_hit(
                HitTarget::BgAccordionCard(kind),
                ZIndex::BG_ACCORDION_POPOVER + 1,
                card_rect,
                CursorHint::Pointer,
            );
        }
        if state.anim.bg_accordion_t < 0.999 || state.anim.bg_accordion_closing {
            let t_acc = if state.anim.bg_accordion_closing {
                1.0 - MotionProfile::ease_standard(state.anim.bg_accordion_t)
            } else {
                MotionProfile::ease_emphasized(state.anim.bg_accordion_t)
            };
            let kf = evaluate_keyframe(
                KeyframeId::BgAccordionPopoverIn,
                t_acc,
                state.motion_profile,
            );
            b.apply_subtree_anim(
                acc_cp,
                pop_rect.x + pop_rect.width,
                pop_rect.y + pop_rect.height * 0.5,
                kf,
                false,
            );
            if state.anim.bg_accordion_closing {
                b.hit_regions.truncate(acc_cp.hit);
            }
        }
    }
}
