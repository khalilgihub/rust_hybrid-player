use std::io::Cursor;

use hybrid_shaders::{
    decode_and_resize_image, decode_image_file_async, default_gradients_rgb,
    AccordionPreviewGallery, BlurRequests, ChameleonSkin, ClearContext, CssBackdropRule,
    DitherWavesConfig, EffectInstanceConfig, EffectLifecycle, FaultyTerminalConfig,
    FrameCompositor, GlassInstanceGpu, GlassRect, GpuContext, GridAspectRatio, GridMotionConfig,
    OutputColorMode, ParticlesConfig, QualityTier, RenderGraph, SceneSource, SdfGlassRect,
    ThemeMode, UiQuadInstanceGpu, UiTextureId, UiTexturedQuad, VideoFitMode, VideoFrameTransform,
    WelcomeBackgroundKind, CARD_TEXTS, DEFAULT_GRADIENT_HEXES, MAX_IMAGE_DIM,
};
use image::{ImageFormat, Rgba, RgbaImage};

static GPU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(fut)
}

fn create_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn count_non_uniform_stats(rgba: &[u8]) -> (usize, usize) {
    let mut non_black = 0usize;
    let first = [rgba[0], rgba[1], rgba[2]];
    let mut diff_from_first = 0usize;
    for px in rgba.chunks_exact(4) {
        if px[0] > 4 || px[1] > 4 || px[2] > 4 {
            non_black += 1;
        }
        if px[0] != first[0] || px[1] != first[1] || px[2] != first[2] {
            diff_from_first += 1;
        }
    }
    (non_black, diff_from_first)
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

#[test]
fn uniform_alignment_and_css_backdrop_catalog() {
    assert_eq!(std::mem::size_of::<GlassInstanceGpu>() % 16, 0);
    assert_eq!(CssBackdropRule::ACTIVE_RULES.len(), 23);
    assert_eq!(CssBackdropRule::NONE_OVERRIDES.len(), 7);

    for rule in CssBackdropRule::ACTIVE_RULES {
        let spec = rule.spec(ThemeMode::Dark);
        assert!(!spec.is_none_override);
        assert!(
            (4.0..=32.0).contains(&spec.blur_px),
            "rule {rule:?} blur_px {} out of [4, 32]",
            spec.blur_px
        );
        assert!(
            (1.0..=1.9).contains(&spec.saturation),
            "rule {rule:?} saturation {} out of [1.0, 1.9]",
            spec.saturation
        );
    }

    for rule in CssBackdropRule::NONE_OVERRIDES {
        let spec = rule.spec(ThemeMode::Oled);
        assert!(spec.is_none_override);
        assert_eq!(spec.blur_px, 0.0);
    }

    assert_eq!(ThemeMode::Dark.glass_blur_px(), 20.0);
    assert_eq!(ThemeMode::Oled.glass_blur_px(), 25.0);
    assert_eq!(ThemeMode::Light.glass_blur_px(), 20.0);

    // DPR caps: low <= 0.8, medium <= 1.0, high <= 1.5
    assert!((QualityTier::Low.cap_dpr(2.0) - 0.8).abs() < 1e-6);
    assert!((QualityTier::Medium.cap_dpr(2.0) - 1.0).abs() < 1e-6);
    assert!((QualityTier::High.cap_dpr(2.0) - 1.5).abs() < 1e-6);

    assert_eq!(DEFAULT_GRADIENT_HEXES.len(), 28);
    assert_eq!(CARD_TEXTS.len(), 28);
    assert_eq!(default_gradients_rgb().len(), 28);
}

#[test]
fn lifecycle_auto_pause_and_30fps_pacing() {
    let preview_cfg = EffectInstanceConfig::preview_400x240();
    assert_eq!(preview_cfg.pixel_size(), (400, 240));
    let mut lc = EffectLifecycle::from_instance(&preview_cfg);

    assert!(lc.should_render(0.000));
    // 10ms later -> throttled by 30fps (33.33ms)
    assert!(!lc.should_render(0.010));
    // 34ms later -> allowed
    assert!(lc.should_render(0.034));

    // Unfocused -> paused
    lc.window_focused = false;
    assert!(lc.is_paused());
    assert!(!lc.should_render(1.0));
    lc.window_focused = true;

    // Hidden -> paused
    lc.window_visible = false;
    assert!(lc.is_paused());
    assert!(!lc.should_render(2.0));
    lc.window_visible = true;

    // Playing video -> paused
    lc.video_playing = true;
    assert!(lc.is_paused());
    assert!(!lc.should_render(3.0));
    lc.video_playing = false;

    // Motion paused -> paused
    lc.motion_paused = true;
    assert!(lc.is_paused());
    assert!(!lc.should_render(4.0));
    lc.motion_paused = false;

    assert!(lc.should_render(5.0));
}

#[test]
fn pass0_clear_colors_and_aspect_fit_video() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (160, 120); // 4:3 viewport
        let (target_tex, target_view) = create_target(&ctx.device, w, h);
        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("render graph");

        // Normal clear -> #0c0d12
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::ClearOnly,
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");
        assert_eq!(pixel_at(&pixels, w, 80, 60), [12, 13, 18, 255]);

        // welcome_active / app_cold_start / max_transition -> #000000
        for clear in [
            ClearContext {
                welcome_active: true,
                ..Default::default()
            },
            ClearContext {
                app_cold_start: true,
                ..Default::default()
            },
            ClearContext {
                max_transition: true,
                ..Default::default()
            },
        ] {
            let mut enc = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc,
                &target_view,
                clear,
                SceneSource::ClearOnly,
                &[],
                0.0,
            );
            ctx.queue.submit(Some(enc.finish()));
            let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");
            assert_eq!(pixel_at(&pixels, w, 80, 60), [0, 0, 0, 255]);
        }

        // Aspect-fit 16:9 solid green video inside 4:3 viewport -> top/bottom bars are #0c0d12, center is green
        let video_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mock-video"),
            size: wgpu::Extent3d {
                width: 16,
                height: 9,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let green = [20u8, 220, 60, 255].repeat(16 * 9);
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &video_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &green,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16 * 4),
                rows_per_image: Some(9),
            },
            wgpu::Extent3d {
                width: 16,
                height: 9,
                depth_or_array_layers: 1,
            },
        );
        let video_view = video_tex.create_view(&Default::default());

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &video_view,
                transform: VideoFrameTransform {
                    video_width: 16,
                    video_height: 9,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");
        // Top bar (y=2) -> #0c0d12
        assert_eq!(pixel_at(&pixels, w, 80, 2), [12, 13, 18, 255]);
        // Center (y=60) -> video green
        assert_eq!(pixel_at(&pixels, w, 80, 60), [20, 220, 60, 255]);
    });
}

#[test]
fn pass1_kawase_blur_pyramid_and_pass2_sdf_glass_chameleon() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (320, 240);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);
        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("render graph");
        graph.force_blur_pyramid = true;

        // Upload a split left-black / right-vivid-red/coral video texture to test Dual-Kawase blur + saturation
        let vid_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("split-test"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut raw = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                if x < w / 2 {
                    raw[idx..idx + 4].copy_from_slice(&[10, 10, 15, 255]);
                } else {
                    raw[idx..idx + 4].copy_from_slice(&[180, 90, 90, 255]);
                }
            }
        }
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &vid_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &raw,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let vid_view = vid_tex.create_view(&Default::default());

        // Glass rect 1 (left-center, blur 32px, saturate 190%, translucent fill so blur shows)
        let mut glass_blur32_sat190 =
            GlassRect::new(110.0, 20.0, 100.0, 80.0, 14.0, ThemeMode::Dark)
                .with_backdrop_rule(CssBackdropRule::RecordingIndicator, ThemeMode::Dark);
        glass_blur32_sat190.fill_color_0[3] = 0.05;
        glass_blur32_sat190.fill_color_1[3] = 0.05;

        // Glass rect 2 (right side over muted coral, saturate 190% vs 110%)
        let mut glass_sat110 = GlassRect::new(190.0, 130.0, 50.0, 60.0, 10.0, ThemeMode::Dark)
            .with_backdrop_rule(CssBackdropRule::WelcomeBgFaulty, ThemeMode::Dark);
        glass_sat110.fill_color_0[3] = 0.0;
        glass_sat110.fill_color_1[3] = 0.0;

        let mut glass_sat190 = GlassRect::new(250.0, 130.0, 50.0, 60.0, 10.0, ThemeMode::Dark)
            .with_backdrop_rule(CssBackdropRule::ToastUpdatePill, ThemeMode::Dark);
        glass_sat190.fill_color_0[3] = 0.0;
        glass_sat190.fill_color_1[3] = 0.0;

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &vid_view,
                transform: VideoFrameTransform {
                    video_width: w,
                    video_height: h,
                    fit_mode: VideoFitMode::Stretch,
                    opacity: 1.0,
                },
            },
            &[glass_blur32_sat190, glass_sat110, glass_sat190],
            0.5,
        );
        ctx.queue.submit(Some(enc.finish()));

        let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");
        // Verify blur diffused red across x = 160 boundary inside glass rect 1 (check x = 148, y = 60)
        let diffused_px = pixel_at(&pixels, w, 148, 60);
        assert!(
            diffused_px[0] > 25,
            "expected Dual-Kawase Blur32 diffusion across seam, got {diffused_px:?}"
        );

        // Verify saturate(190%) boosts chroma (R - G) strictly more than saturate(110%)
        let px_110 = pixel_at(&pixels, w, 215, 160);
        let px_190 = pixel_at(&pixels, w, 275, 160);
        let chroma_110 = px_110[0].saturating_sub(px_110[1]);
        let chroma_190 = px_190[0].saturating_sub(px_190[1]);
        assert!(
            chroma_190 > chroma_110,
            "expected saturate(190%) chroma {chroma_190} > saturate(110%) chroma {chroma_110}"
        );

        // Render all 5 Chameleon skins and confirm distinct, non-blank output
        let mut skin_samples = Vec::new();
        for skin in [
            ChameleonSkin::None,
            ChameleonSkin::Dither,
            ChameleonSkin::Faulty,
            ChameleonSkin::Particles,
            ChameleonSkin::Gridmotion,
        ] {
            let rect = GlassRect::new(40.0, 30.0, 240.0, 180.0, 16.0, ThemeMode::Dark)
                .with_backdrop_rule(CssBackdropRule::BgSettingsPanel, ThemeMode::Dark)
                .with_chameleon_skin(skin, ThemeMode::Dark);
            let mut enc = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc,
                &target_view,
                ClearContext {
                    welcome_active: true,
                    ..Default::default()
                },
                SceneSource::ClearOnly,
                &[rect],
                0.7,
            );
            ctx.queue.submit(Some(enc.finish()));
            let out = ctx.readback_texture(&target_tex, w, h).expect("readback");
            skin_samples.push(pixel_at(&out, w, 160, 120));
        }
        assert_ne!(skin_samples[2], skin_samples[3]); // Faulty != Particles
        assert_ne!(skin_samples[3], skin_samples[4]); // Particles != Gridmotion
    });
}

#[test]
fn all_four_welcome_effects_compile_render_and_determinism() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (320, 180);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);

        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig {
                width: w,
                height: h,
                dpr: 1.0,
                fps_limit: None,
                is_preview: false,
                pause_when_unfocused: true,
            },
        )
        .expect("render graph");

        graph.effects.dither.set_time(1.5);
        graph.effects.particles.set_time(1.5);
        graph
            .effects
            .faulty
            .set_time_and_mouse(2.0, [0.5, 0.5], 1.0);
        graph.effects.grid_motion.set_scroll_state(120.0, 0.0);

        for kind in [
            WelcomeBackgroundKind::Dither,
            WelcomeBackgroundKind::Particles,
            WelcomeBackgroundKind::Faulty,
            WelcomeBackgroundKind::Gridmotion,
        ] {
            let mut enc1 = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc1,
                &target_view,
                ClearContext {
                    welcome_active: true,
                    ..Default::default()
                },
                SceneSource::Welcome(kind),
                &[],
                0.0,
            );
            ctx.queue.submit(Some(enc1.finish()));
            let frame1 = ctx.readback_texture(&target_tex, w, h).expect("readback 1");
            let (non_black, diff) = count_non_uniform_stats(&frame1);
            assert!(
                non_black > 50 && diff > 50,
                "effect {kind:?} rendered blank or uniform frame (non_black={non_black}, diff={diff})"
            );

            // Second identical encode must be byte-for-byte deterministic
            let mut enc2 = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc2,
                &target_view,
                ClearContext {
                    welcome_active: true,
                    ..Default::default()
                },
                SceneSource::Welcome(kind),
                &[],
                0.0,
            );
            ctx.queue.submit(Some(enc2.finish()));
            let frame2 = ctx.readback_texture(&target_tex, w, h).expect("readback 2");
            assert_eq!(frame1, frame2, "effect {kind:?} was non-deterministic");
        }

        // Verify 400x240 @ 30fps AccordionPreviewGallery renders all 4 previews
        let mut gallery = AccordionPreviewGallery::new(&ctx.device, &ctx.queue);
        gallery.bundle.dither.set_time(1.0);
        gallery.bundle.particles.set_time(1.0);
        gallery
            .bundle
            .faulty
            .set_time_and_mouse(1.0, [0.5, 0.5], 1.0);
        gallery.bundle.grid_motion.set_scroll_state(80.0, 0.0);

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let rendered = gallery.render_due_previews(&ctx.device, &ctx.queue, &mut enc, 0.0, 0.016);
        assert_eq!(rendered, [true, true, true, true]);
        ctx.queue.submit(Some(enc.finish()));

        // Throttled 10ms later -> none due at 30fps
        let mut enc_skip = ctx.device.create_command_encoder(&Default::default());
        let skipped =
            gallery.render_due_previews(&ctx.device, &ctx.queue, &mut enc_skip, 0.010, 0.010);
        assert_eq!(skipped, [false, false, false, false]);

        for kind in [
            WelcomeBackgroundKind::Dither,
            WelcomeBackgroundKind::Particles,
            WelcomeBackgroundKind::Faulty,
            WelcomeBackgroundKind::Gridmotion,
        ] {
            let tex = gallery.texture(kind).expect("preview texture");
            let px = ctx
                .readback_texture(tex, 400, 240)
                .expect("preview readback");
            let (non_black, diff) = count_non_uniform_stats(&px);
            let min_pixels = if kind == WelcomeBackgroundKind::Particles {
                // Preview preset has 45 sparse particles with base_size=32 / dist -> ~1-3px dots
                8
            } else {
                50
            };
            assert!(
                non_black > min_pixels && diff > min_pixels,
                "400x240 preview {kind:?} rendered blank or uniform (non_black={non_black}, diff={diff})"
            );
        }
    });
}

#[test]
fn gridmotion_async_image_decode_1440px_cap_and_atlas_render() {
    block_on(async {
        // Synthesize a 2000x1000 PNG to verify max 1440px downscale
        let mut big = RgbaImage::new(2000, 1000);
        for px in big.pixels_mut() {
            *px = Rgba([30, 180, 240, 255]);
        }
        let mut png_bytes = Vec::new();
        big.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("encode png");

        let resized = decode_and_resize_image(&png_bytes, MAX_IMAGE_DIM).expect("resize");
        assert_eq!(resized.width(), 1440);
        assert_eq!(resized.height(), 720);

        let tmp = std::env::temp_dir().join("hybrid_shaders_grid_test.png");
        std::fs::write(&tmp, &png_bytes).expect("write temp png");
        let async_img = decode_image_file_async(tmp.clone(), MAX_IMAGE_DIM)
            .await
            .expect("async decode");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(async_img.width(), 1440);

        // Render GridMotion with uploaded custom picture across all aspect ratios
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (320, 180);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);
        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("render graph");

        graph
            .effects
            .grid_motion
            .upload_image_to_slot(&ctx.queue, 0, &async_img);
        assert_eq!(graph.effects.grid_motion.loaded_photo_count(), 1);

        for ratio in ["16:9", "1:1", "3:4", "4:3", "auto"] {
            graph.effects.grid_motion.config.aspect_ratio = GridAspectRatio::parse_str(ratio);
            let mut enc = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc,
                &target_view,
                ClearContext {
                    welcome_active: true,
                    ..Default::default()
                },
                SceneSource::Welcome(WelcomeBackgroundKind::Gridmotion),
                &[],
                0.0,
            );
            ctx.queue.submit(Some(enc.finish()));
            let px = ctx.readback_texture(&target_tex, w, h).expect("readback");
            let (non_black, _) = count_non_uniform_stats(&px);
            assert!(non_black > 100, "gridmotion ratio {ratio} rendered blank");
        }
    });
}

#[test]
fn presets_smoke_test() {
    let _ = DitherWavesConfig::for_quality(QualityTier::Low);
    let _ = ParticlesConfig::for_quality(QualityTier::Medium);
    let _ = FaultyTerminalConfig::for_quality(QualityTier::High);
    let _ = GridMotionConfig::for_quality(QualityTier::High);
    assert_eq!(std::mem::size_of::<UiQuadInstanceGpu>(), 128);
}

#[test]
fn frame_compositor_sdf_glass_ui_quads_and_z_ordering() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (320, 180);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);

        let mut compositor = FrameCompositor::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("FrameCompositor");

        // Upload an R8 glyph coverage mask (8x8 solid block) & test in-place update_r8
        let glyph_id =
            compositor.upload_r8(&ctx.device, &ctx.queue, "glyph-atlas", 8, 8, &[255u8; 64]);
        compositor.update_r8(&ctx.device, &ctx.queue, glyph_id, 8, 8, &[255u8; 64]);

        // Upload a premultiplied RGBA SVG texture (50% green premultiplied -> [0, 128, 0, 128])
        let mut svg_bytes = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            svg_bytes.extend_from_slice(&[0, 128, 0, 128]);
        }
        let svg_id =
            compositor.upload_rgba8(&ctx.device, &ctx.queue, "svg-icon", 16, 16, &svg_bytes);

        // Upload a straight-alpha RGBA texture (blue opaque)
        let mut img_bytes = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            img_bytes.extend_from_slice(&[30, 110, 255, 255]);
        }
        let img_id = compositor.upload_rgba8(&ctx.device, &ctx.queue, "thumb", 16, 16, &img_bytes);

        // Interleaved z-order test:
        // z=10: solid bright red background card covering (40,40, 240,100)
        // z=20: SdfGlassRect covering (80,50, 160,80) -> must draw OVER z=10 red card
        // z=30: glyph mask (yellow), premultiplied SVG (green), rounded bordered solid + RGBA thumb -> OVER z=20 glass
        let glass_rects = [SdfGlassRect::new(
            20,
            GlassRect::new(80.0, 50.0, 160.0, 80.0, 12.0, ThemeMode::Dark)
                .with_backdrop_rule(CssBackdropRule::ModalPanel, ThemeMode::Dark)
                .with_chameleon_skin(ChameleonSkin::Particles, ThemeMode::Dark),
        )];
        let ui_quads = [
            UiTexturedQuad::solid(10, [40.0, 40.0, 240.0, 100.0], [1.0, 0.0, 0.0, 1.0]),
            UiTexturedQuad::glyph_mask(
                30,
                [100.0, 70.0, 24.0, 24.0],
                [0.0, 0.0, 1.0, 1.0],
                glyph_id,
                [1.0, 0.9, 0.1, 1.0],
            ),
            UiTexturedQuad::premultiplied_svg(
                31,
                [140.0, 70.0, 24.0, 24.0],
                svg_id,
                [1.0, 1.0, 1.0, 1.0],
            ),
            UiTexturedQuad::textured(32, [180.0, 70.0, 24.0, 24.0], img_id).with_corner_radius(4.0),
            UiTexturedQuad::solid(33, [215.0, 70.0, 20.0, 20.0], [0.2, 0.2, 0.2, 1.0])
                .with_corner_radius(6.0)
                .with_border(2.0, [1.0, 1.0, 1.0, 1.0]),
        ];

        let blur_req = BlurRequests::from_glass_rects(&glass_rects);
        let mut enc1 = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc1,
            &target_view,
            ClearContext::default(),
            SceneSource::ClearOnly,
            blur_req,
            &glass_rects,
            &ui_quads,
            0.5,
        );
        ctx.queue.submit(Some(enc1.finish()));
        let frame1 = ctx.readback_texture(&target_tex, w, h).expect("readback 1");

        // Outside all rects -> clear #0c0d12
        assert_eq!(pixel_at(&frame1, w, 5, 5), [12, 13, 18, 255]);
        // At (42, 42) -> z=10 red card outside z=20 glass & its downward drop shadow
        let red_px = pixel_at(&frame1, w, 42, 42);
        assert!(
            red_px[0] > 230 && red_px[1] < 20,
            "z=10 solid expected red, got {red_px:?}"
        );
        // At (65, 80) -> z=20 glass downward/side drop shadow softens z=10 red underneath
        let shadow_px = pixel_at(&frame1, w, 65, 80);
        assert!(
            shadow_px[0] > 100 && shadow_px[0] < 235 && shadow_px[1] < 20,
            "expected z=20 drop shadow over z=10 red, got {shadow_px:?}"
        );
        // At (90, 80) -> z=20 glass over z=10 red (must be dark blue-tinted Chameleon, NOT pure red)
        let glass_px = pixel_at(&frame1, w, 90, 80);
        assert!(
            glass_px[0] < 80,
            "z=20 glass must occlude z=10 red, got {glass_px:?}"
        );
        // At (112, 82) -> z=30 yellow glyph mask on top of z=20 glass
        let glyph_px = pixel_at(&frame1, w, 112, 82);
        assert!(
            glyph_px[0] > 220 && glyph_px[1] > 200 && glyph_px[2] < 60,
            "z=30 glyph expected yellow, got {glyph_px:?}"
        );
        // At (152, 82) -> z=31 premultiplied SVG green blended cleanly (no black fringe)
        let svg_px = pixel_at(&frame1, w, 152, 82);
        assert!(
            svg_px[1] > 110 && svg_px[0] < 40,
            "z=31 SVG expected green, got {svg_px:?}"
        );
        // At (192, 82) -> z=32 straight RGBA blue thumb on top
        let img_px = pixel_at(&frame1, w, 192, 82);
        assert!(
            img_px[2] > 220 && img_px[0] < 50,
            "z=32 RGBA quad expected blue, got {img_px:?}"
        );

        // Determinism check
        let mut enc2 = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc2,
            &target_view,
            ClearContext::default(),
            SceneSource::ClearOnly,
            blur_req,
            &glass_rects,
            &ui_quads,
            0.5,
        );
        ctx.queue.submit(Some(enc2.finish()));
        let frame2 = ctx.readback_texture(&target_tex, w, h).expect("readback 2");
        assert_eq!(frame1, frame2);

        assert!(compositor.remove_texture(glyph_id));
        assert!(!compositor.remove_texture(UiTextureId::WHITE));
    });
}

#[test]
fn frame_compositor_clipping_and_accordion_preview_resize() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (mut w, mut h) = (320, 180);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);

        let mut compositor = FrameCompositor::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("FrameCompositor");

        // Render 400x240 @ 30fps previews
        compositor
            .ensure_previews(&ctx.device, &ctx.queue)
            .bundle
            .dither
            .set_time(1.0);
        let mut enc_prev = ctx.device.create_command_encoder(&Default::default());
        let due = compositor.update_previews(&ctx.device, &ctx.queue, &mut enc_prev, 0.0, 0.016);
        assert_eq!(due, [true, true, true, true]);
        ctx.queue.submit(Some(enc_prev.finish()));

        // Rounded clip around (60, 40, 120, 80) with r=24px, clipping both a larger solid rotated quad and an SdfGlassRect
        let clip_rect = [60.0, 40.0, 120.0, 80.0];
        let clip_radii = [24.0; 4];

        let glass_rects = [SdfGlassRect::new(
            5,
            GlassRect::new(20.0, 10.0, 260.0, 160.0, 0.0, ThemeMode::Light),
        )
        .with_clip_rect(clip_rect)];

        let dither_preview_id =
            FrameCompositor::preview_texture_id(WelcomeBackgroundKind::Dither).expect("preview id");
        let ui_quads = [
            UiTexturedQuad::solid(10, [20.0, 10.0, 260.0, 160.0], [1.0, 0.2, 0.2, 1.0])
                .with_rotation_deg(15.0)
                .with_rounded_clip(clip_rect, clip_radii),
            UiTexturedQuad::textured(20, [200.0, 20.0, 100.0, 60.0], dither_preview_id)
                .with_corner_radius(8.0),
        ];

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::ClearOnly,
            BlurRequests::none(),
            &glass_rects,
            &ui_quads,
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let px = ctx
            .readback_texture(&target_tex, w, h)
            .expect("readback clip");

        // Outside clip rect (e.g. x=30, y=20 inside the unclipped 20..280 box) must remain #0c0d12
        assert_eq!(pixel_at(&px, w, 30, 20), [12, 13, 18, 255]);
        // Top-left corner INSIDE rect (61, 41) is outside r=24 rounded clip corner, whereas SdfGlassRect at z=5 has rect scissor so (61,41) has glass, NOT z=10 red!
        let corner_px = pixel_at(&px, w, 61, 41);
        assert!(
            corner_px[1] > 180,
            "rounded clip on z=10 red must reveal z=5 light glass at corner, got {corner_px:?}"
        );
        // Center of clip region (120, 80) has z=10 red quad
        let center_px = pixel_at(&px, w, 120, 80);
        assert!(
            center_px[0] > 230 && center_px[1] < 80,
            "center inside clip must show z=10 red, got {center_px:?}"
        );

        // Preview quad rendered at (200..300, 20..80) must be non-blank
        let mut preview_non_clear = 0usize;
        for py in 24..76 {
            for px_x in 204..296 {
                if pixel_at(&px, w, px_x, py) != [12, 13, 18, 255] {
                    preview_non_clear += 1;
                }
            }
        }
        assert!(
            preview_non_clear > 200,
            "accordion preview quad rendered blank"
        );

        // Surface resize
        w = 360;
        h = 200;
        assert!(compositor.resize(&ctx.device, w, h).expect("resize"));
        assert!(!compositor
            .resize(&ctx.device, w, h)
            .expect("idempotent resize"));
        let (resized_tex, resized_view) = create_target(&ctx.device, w, h);
        let mut enc_res = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc_res,
            &resized_view,
            ClearContext {
                welcome_active: true,
                ..Default::default()
            },
            SceneSource::ClearOnly,
            BlurRequests::none(),
            &[],
            &[UiTexturedQuad::solid(
                0,
                [10.0, 10.0, 40.0, 40.0],
                [0.0, 1.0, 0.5, 1.0],
            )],
            0.0,
        );
        ctx.queue.submit(Some(enc_res.finish()));
        let px_res = ctx
            .readback_texture(&resized_tex, w, h)
            .expect("resized readback");
        assert_eq!(pixel_at(&px_res, w, 5, 5), [0, 0, 0, 255]);
        let green_px = pixel_at(&px_res, w, 25, 25);
        assert!(green_px[1] > 240 && green_px[2] > 110);
    });
}

#[test]
fn medium_defaults_faulty_orientation_and_live_updates() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (320, 180);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);

        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig {
                width: w,
                height: h,
                dpr: 1.0,
                fps_limit: None,
                is_preview: false,
                pause_when_unfocused: true,
            },
        )
        .expect("render graph");

        // 1. Default full-bleed presets must match Electron WELCOME_QUALITY_DEFAULT = 'medium'
        assert_eq!(graph.effects.dither.config.pixel_size, 3.0);
        assert!((graph.effects.dither.config.wave_frequency - 2.85).abs() < 1e-5);
        assert!((graph.effects.dither.config.wave_amplitude - 0.29).abs() < 1e-5);
        assert_eq!(graph.effects.particles.config.particle_count, 210);
        assert_eq!(graph.effects.particles.config.particle_base_size, 95.0);
        assert_eq!(graph.effects.faulty.config.scale, 1.2);
        assert!((graph.effects.faulty.config.glitch_amount - 0.85).abs() < 1e-5);
        assert!((graph.effects.faulty.config.scanline_intensity - 0.6).abs() < 1e-5);
        assert!((graph.effects.faulty.config.curvature - 0.18).abs() < 1e-5);
        assert!((graph.effects.faulty.config.brightness - 0.8).abs() < 1e-5);
        assert_eq!(graph.effects.grid_motion.config.speed, 1.0);
        assert_eq!(graph.effects.grid_motion.config.max_move, 300.0);

        // 2. FaultyTerminal bottom-up vUv parity (no double flip):
        // mouse_uv = [0.2, 0.85] (bottom-up Y -> upper-left) must illuminate top half > bottom half.
        graph.effects.faulty.config.curvature = 0.0;
        graph.effects.faulty.config.noise_amp = 0.0;
        graph.effects.faulty.config.mouse_react = true;
        graph.effects.faulty.config.mouse_strength = 0.8;
        graph
            .effects
            .faulty
            .set_time_and_mouse(1.0, [0.2, 0.85], 1.0);

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext {
                welcome_active: true,
                ..Default::default()
            },
            SceneSource::Welcome(WelcomeBackgroundKind::Faulty),
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let px = ctx
            .readback_texture(&target_tex, w, h)
            .expect("faulty readback");

        let mut top_left_sum: u64 = 0;
        let mut bottom_left_sum: u64 = 0;
        for y in 0..h {
            for x in 0..(w / 2) {
                let p = pixel_at(&px, w, x, y);
                let luma = p[0] as u64 + p[1] as u64 + p[2] as u64;
                if y < h / 2 {
                    top_left_sum += luma;
                } else {
                    bottom_left_sum += luma;
                }
            }
        }
        assert!(
            top_left_sum > bottom_left_sum * 3,
            "expected bottom-up mouse_uv [0.2, 0.85] to brighten top-left ({top_left_sum}) >> bottom-left ({bottom_left_sum})"
        );

        // 3. Live config update via apply_configs & particles rebuild
        let mut p_cfg = ParticlesConfig::for_quality(QualityTier::High);
        p_cfg.particle_colors = vec![[1.0, 0.2, 0.2]];
        graph.effects.apply_configs(
            &ctx.device,
            &ctx.queue,
            DitherWavesConfig::for_quality(QualityTier::Low),
            p_cfg,
            FaultyTerminalConfig::for_quality(QualityTier::Medium),
            GridMotionConfig::for_quality(QualityTier::High),
        );
        assert_eq!(graph.effects.particles.particle_count(), 300);
        assert_eq!(graph.effects.dither.config.pixel_size, 4.0);
        assert_eq!(graph.effects.grid_motion.config.max_move, 450.0);
    });
}

#[test]
fn workstream_d2_light_chameleon_particles_dpr_faulty_progress_and_grid_hit_test() {
    // 1. Light theme chameleon override applies across ALL chameleon skins
    for skin in [
        ChameleonSkin::Dither,
        ChameleonSkin::Faulty,
        ChameleonSkin::Particles,
        ChameleonSkin::Gridmotion,
    ] {
        let glass = GlassRect::new(0.0, 0.0, 200.0, 100.0, 16.0, ThemeMode::Light)
            .with_chameleon_skin(skin, ThemeMode::Light);
        assert!((glass.fill_color_0[0] - 248.0 / 255.0).abs() < 1e-4);
        assert!((glass.fill_color_0[1] - 249.0 / 255.0).abs() < 1e-4);
        assert!((glass.fill_color_0[2] - 252.0 / 255.0).abs() < 1e-4);
        assert!((glass.fill_color_0[3] - 0.94).abs() < 1e-4);
        assert!((glass.border_color_0[3] - 0.12).abs() < 1e-4);
    }

    // 2. Particles DPR cap (`particles.js:129` <= 0.8 / 1.0 / 1.4)
    assert!((QualityTier::Low.cap_particles_dpr(3.0) - 0.8).abs() < 1e-5);
    assert!((QualityTier::Medium.cap_particles_dpr(3.0) - 1.0).abs() < 1e-5);
    assert!((QualityTier::High.cap_particles_dpr(3.0) - 1.4).abs() < 1e-5);

    // 3. Faulty page_load_progress default, preview_preset, randomize, and GPU hit test
    let def = FaultyTerminalConfig::default();
    assert!((def.page_load_progress - 0.0).abs() < 1e-5);
    assert!(def.page_load_animation);
    assert!(
        (FaultyTerminalConfig::for_quality(QualityTier::Medium).page_load_progress - 0.0).abs()
            < 1e-5
    );
    assert!((FaultyTerminalConfig::preview_preset().page_load_progress - 1.0).abs() < 1e-5);

    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            1280,
            720,
            EffectInstanceConfig {
                width: 1280,
                height: 720,
                dpr: 1.0,
                fps_limit: None,
                is_preview: false,
                pause_when_unfocused: true,
            },
        )
        .expect("render graph");

        graph.effects.faulty.config.page_load_animation = true;
        graph.effects.faulty.randomize_time_offset();
        assert_eq!(graph.effects.faulty.config.page_load_progress, 0.0);

        // Even row count (4) places an inter-row gap at exact center `(640, 360)`,
        // while offsetting upward to row 1 hits a card directly.
        assert!(graph
            .effects
            .grid_motion
            .hit_test_card(640.0, 360.0, 1280.0, 720.0)
            .is_none());
        let hit = graph
            .effects
            .grid_motion
            .hit_test_card(640.0, 300.0, 1280.0, 720.0);
        assert!(
            hit.is_some(),
            "point inside row 1 of GridMotion should hit a card"
        );
    });
}

#[test]
fn c2_10bit_render_graph_and_subviewport_video_fit() {
    let tf = VideoFrameTransform {
        video_width: 3840,
        video_height: 2160,
        fit_mode: VideoFitMode::Contain,
        opacity: 1.0,
    };
    // Fullscreen 1280x720 -> full rect [1, 1, 0, 0]
    let full = tf.uv_rect_in_viewport(1280, 720, [0.0, 0.0, 1.0, 1.0]);
    assert!((full[0] - 1.0).abs() < 1e-4 && (full[1] - 1.0).abs() < 1e-4);

    // With 320px playlist open on 1280x720 (vp_w_norm = 0.75):
    // 16:9 video must fit within [0.0, 0.75] horizontally and center vertically (aspect 960/720 = 4/3).
    let sub = tf.uv_rect_in_viewport(1280, 720, [0.0, 0.0, 0.75, 1.0]);
    assert!(
        (sub[0] - 0.75).abs() < 1e-4,
        "scale_x must match main_w/w: {}",
        sub[0]
    );
    assert!(
        (sub[1] - 0.75).abs() < 1e-4,
        "scale_y must preserve 16:9 inside 4:3: {}",
        sub[1]
    );
    assert!(
        (sub[2] - 0.0).abs() < 1e-4,
        "offset_x must be 0: {}",
        sub[2]
    );
    assert!(
        (sub[3] - 0.125).abs() < 1e-4,
        "offset_y must vertically center: {}",
        sub[3]
    );

    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgb10a2Unorm,
            320,
            180,
            EffectInstanceConfig::default(),
        )
        .expect("10-bit Rgb10a2Unorm RenderGraph::new");
        assert_eq!(graph.scene.format(), wgpu::TextureFormat::Rgb10a2Unorm);
    });
}

#[test]
fn c1_mitchell_downscale_preserves_high_freq_and_1to1_is_pixel_exact() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");

        // 1) 1:1 exact copy test: alternating 1px red/green checkerboard must remain exact.
        let (w1, h1) = (64u32, 64u32);
        let mut src_1to1 = Vec::with_capacity((w1 * h1 * 4) as usize);
        for y in 0..h1 {
            for x in 0..w1 {
                if (x + y) % 2 == 0 {
                    src_1to1.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    src_1to1.extend_from_slice(&[0, 255, 0, 255]);
                }
            }
        }
        let tex_1to1 = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("c1-src-1to1"),
            size: wgpu::Extent3d {
                width: w1,
                height: h1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_1to1.as_image_copy(),
            &src_1to1,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w1 * 4),
                rows_per_image: Some(h1),
            },
            wgpu::Extent3d {
                width: w1,
                height: h1,
                depth_or_array_layers: 1,
            },
        );
        let view_1to1 = tex_1to1.create_view(&Default::default());
        let (_dst_1to1, dst_view_1to1) = create_target(&ctx.device, w1, h1);
        let mut graph_1to1 = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w1,
            h1,
            EffectInstanceConfig::default(),
        )
        .expect("render graph 1:1");
        let mut enc1 = ctx.device.create_command_encoder(&Default::default());
        graph_1to1.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc1,
            &dst_view_1to1,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_1to1,
                transform: VideoFrameTransform {
                    video_width: w1,
                    video_height: h1,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc1.finish()));
        let out_1to1 = ctx
            .readback_texture(&_dst_1to1, w1, h1)
            .expect("readback 1:1");
        assert_eq!(
            out_1to1, src_1to1,
            "1:1 copy_sampler path must be pixel-exact"
        );

        // 2) >2x downscaling (384x216 -> 128x72, i.e. 3x, matching 4K -> 720p ratio):
        // Columns where `x % 3 == 0` are white; others black. Single-mip bilinear at pixel
        // centers (1.5 + 3*i) samples strictly black texels and loses the signal completely,
        // whereas separable Mitchell-Netravali integrates the 4-tap window and preserves it.
        let (sw, sh) = (384u32, 216u32);
        let (dw, dh) = (128u32, 72u32);
        let mut src_3x = Vec::with_capacity((sw * sh * 4) as usize);
        for _y in 0..sh {
            for x in 0..sw {
                if x % 3 == 0 {
                    src_3x.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    src_3x.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        let tex_3x = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("c1-src-3x"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_3x.as_image_copy(),
            &src_3x,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        let view_3x = tex_3x.create_view(&Default::default());
        let (dst_3x, dst_view_3x) = create_target(&ctx.device, dw, dh);
        let mut graph_3x = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            dw,
            dh,
            EffectInstanceConfig::default(),
        )
        .expect("render graph 3x");
        let mut enc2 = ctx.device.create_command_encoder(&Default::default());
        graph_3x.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc2,
            &dst_view_3x,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_3x,
                transform: VideoFrameTransform {
                    video_width: sw,
                    video_height: sh,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc2.finish()));
        let out_3x = ctx.readback_texture(&dst_3x, dw, dh).expect("readback 3x");
        let center_px = &out_3x[((dh / 2 * dw + dw / 2) * 4) as usize..][..4];
        assert!(
            center_px[0] > 40 && center_px[1] > 40 && center_px[2] > 40,
            "3x Mitchell downscale dropped 1px line energy (got {:?})",
            center_px
        );

        // 3) Sub-viewport Mitchell downscaling with playlist open (vp_norm = [0, 0, 0.75, 1])
        //    on 10-bit Rgb10a2Unorm scene format: letterbox/playlist margin remains clear color
        //    while fitted video rect preserves downscaled signal.
        let (vp_w, vp_h) = (256u32, 144u32);
        let dst_sub = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("c1-target-10bit"),
            size: wgpu::Extent3d {
                width: vp_w,
                height: vp_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgb10a2Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view_sub = dst_sub.create_view(&wgpu::TextureViewDescriptor::default());
        let mut graph_sub = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgb10a2Unorm,
            vp_w,
            vp_h,
            EffectInstanceConfig::default(),
        )
        .expect("10-bit sub-viewport render graph");
        let mut enc3 = ctx.device.create_command_encoder(&Default::default());
        graph_sub.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc3,
            &dst_view_sub,
            ClearContext::default(),
            SceneSource::VideoViewport {
                texture_view: &view_3x,
                transform: VideoFrameTransform {
                    video_width: sw,
                    video_height: sh,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
                viewport_norm: [0.0, 0.0, 0.75, 1.0],
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc3.finish()));
        let out_sub = ctx
            .readback_texture(&dst_sub, vp_w, vp_h)
            .expect("readback sub");
        let unpack_10bit = |x: u32, y: u32| -> (u32, u32, u32) {
            let p = &out_sub[((y * vp_w + x) * 4) as usize..][..4];
            let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            (v & 0x3FF, (v >> 10) & 0x3FF, (v >> 20) & 0x3FF)
        };
        // Playlist area at x=220 (> 0.75 * 256 = 192) must stay dark clear #0c0d12 (~48, 52, 72 in 10-bit)
        let pl_px = unpack_10bit(220, vp_h / 2);
        assert!(
            pl_px.0 < 80 && pl_px.1 < 80 && pl_px.2 < 100,
            "playlist margin must stay clear #0c0d12 (got {pl_px:?})"
        );
        // Fitted video center at (96, 72) must preserve non-zero energy
        let sub_center = unpack_10bit(96, vp_h / 2);
        assert!(
            sub_center.0 > 160 && sub_center.1 > 160 && sub_center.2 > 160,
            "10-bit sub-viewport Mitchell downscale lost signal (got {sub_center:?})"
        );
    });
}

#[test]
fn audit_fixes_4k_b1_b2_b4_linear_mitchell_blend_none_and_bypass() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");

        // 1. 4K-B2: Rgb10a2Unorm with alpha=0 source texels must NOT bleed #0c0d12 clear color
        let (w, h) = (32u32, 32u32);
        let mut zero_alpha_red = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            zero_alpha_red.extend_from_slice(&[255, 0, 0, 0]);
        }
        let tex_zero_a = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("4k-b2-zero-alpha"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_zero_a.as_image_copy(),
            &zero_alpha_red,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let view_zero_a = tex_zero_a.create_view(&Default::default());
        let dst_10 = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("4k-b2-10bit-dst"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgb10a2Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view_10 = dst_10.create_view(&Default::default());
        let mut graph_10 = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgb10a2Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("10bit graph");
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph_10.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &dst_view_10,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_zero_a,
                transform: VideoFrameTransform {
                    video_width: w,
                    video_height: h,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let out_10 = ctx.readback_texture(&dst_10, w, h).expect("readback 10bit");
        let p0 = u32::from_le_bytes([out_10[0], out_10[1], out_10[2], out_10[3]]);
        let r10 = p0 & 0x3FF;
        let g10 = (p0 >> 10) & 0x3FF;
        let b10 = (p0 >> 20) & 0x3FF;
        let a2 = (p0 >> 30) & 0x3;
        assert_eq!(
            (r10, g10, b10, a2),
            (1023, 0, 0, 3),
            "Rgb10a2Unorm must output opaque pure red without #0c0d12 bleed"
        );

        // 2. 4K-B1: Linear-light Mitchell downscale of alternating white/black checkerboard
        // In sRGB gamma-encoded space, 50% white + 50% black averages to ~128;
        // in true linear light (EOTF -> Rgba16Float Mitchell -> OETF), 0.5 linear -> ~0.735 sRGB (~187).
        let (sw, sh) = (128u32, 128u32);
        let (dw, dh) = (64u32, 64u32);
        let mut checker = Vec::with_capacity((sw * sh * 4) as usize);
        for y in 0..sh {
            for x in 0..sw {
                let c = if (x + y) % 2 == 0 { 255u8 } else { 0u8 };
                checker.extend_from_slice(&[c, c, c, 255]);
            }
        }
        let tex_chk = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("4k-b1-checker"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_chk.as_image_copy(),
            &checker,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        let view_chk = tex_chk.create_view(&Default::default());
        let (dst_lin, dst_view_lin) = create_target(&ctx.device, dw, dh);
        let mut graph_lin = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            dw,
            dh,
            EffectInstanceConfig::default(),
        )
        .expect("linear mitchell graph");
        let mut enc_lin = ctx.device.create_command_encoder(&Default::default());
        graph_lin.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc_lin,
            &dst_view_lin,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_chk,
                transform: VideoFrameTransform {
                    video_width: sw,
                    video_height: sh,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc_lin.finish()));
        let out_lin = ctx
            .readback_texture(&dst_lin, dw, dh)
            .expect("readback linear");
        let mid = out_lin[((dh / 2 * dw + dw / 2) * 4) as usize];
        assert!(
            (170..=205).contains(&mid),
            "linear-light Mitchell checkerboard average must be ~187 sRGB, got {mid}"
        );

        // 3. 4K-B4: Bgra8Unorm present format (where scene_format=Rgba8Unorm != present_format)
        // bypasses SceneTex -> fs_copy_present cleanly when glass_rects is empty
        let mut bgra_src = Vec::with_capacity((dw * dh * 4) as usize);
        for i in 0..(dw * dh) {
            let v = (i % 251) as u8;
            bgra_src.extend_from_slice(&[v, 255 - v, (v / 2), 255]);
        }
        let tex_bgra_in = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("4k-b4-src"),
            size: wgpu::Extent3d {
                width: dw,
                height: dh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_bgra_in.as_image_copy(),
            &bgra_src,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(dw * 4),
                rows_per_image: Some(dh),
            },
            wgpu::Extent3d {
                width: dw,
                height: dh,
                depth_or_array_layers: 1,
            },
        );
        let view_bgra_in = tex_bgra_in.create_view(&Default::default());
        let dst_bgra = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("4k-b4-dst"),
            size: wgpu::Extent3d {
                width: dw,
                height: dh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view_bgra = dst_bgra.create_view(&Default::default());
        let mut graph_bgra = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Bgra8Unorm,
            dw,
            dh,
            EffectInstanceConfig::default(),
        )
        .expect("bgra graph");
        let mut enc_bgra = ctx.device.create_command_encoder(&Default::default());
        graph_bgra.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc_bgra,
            &dst_view_bgra,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_bgra_in,
                transform: VideoFrameTransform {
                    video_width: dw,
                    video_height: dh,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc_bgra.finish()));
        let out_bgra = ctx
            .readback_texture(&dst_bgra, dw, dh)
            .expect("readback bgra");
        assert_eq!(
            out_bgra, bgra_src,
            "direct present bypass must remain pixel-exact on Bgra8Unorm"
        );
    });
}

#[test]
fn hdr10_and_scrgb_encode_clear_bars_welcome_and_mitchell_large_downscale() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");

        // 1. HDR10 letterbox video clear bar on bypass path must match HDR10-encoded ClearOnly
        let (w, h) = (32u32, 32u32);
        let tex_src = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr-src-16x8"),
            size: wgpu::Extent3d {
                width: 16,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgb10a2Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view_src = tex_src.create_view(&Default::default());

        let make_10bit_target = |label: &str| {
            let tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgb10a2Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            (tex, view)
        };
        let (dst_clear, view_clear) = make_10bit_target("hdr-clear");
        let (dst_letterbox, view_letterbox) = make_10bit_target("hdr-letterbox");
        let (dst_welcome_sdr, view_welcome_sdr) = make_10bit_target("hdr-welcome-sdr");
        let (dst_welcome_pq, view_welcome_pq) = make_10bit_target("hdr-welcome-pq");

        let mut comp = FrameCompositor::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgb10a2Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("hdr10 compositor");

        // Render Welcome(Dither) in SDR first, then in HDR10 PQ -> must NOT bypass fs_copy_present
        let mut enc_wsdr = ctx.device.create_command_encoder(&Default::default());
        comp.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc_wsdr,
            &view_welcome_sdr,
            ClearContext::default(),
            SceneSource::Welcome(WelcomeBackgroundKind::Dither),
            BlurRequests::none(),
            &[],
            &[],
            0.5,
        );
        ctx.queue.submit(Some(enc_wsdr.finish()));

        comp.set_output_color_space(OutputColorMode::Hdr10Pq, 203.0);

        let mut enc_wpq = ctx.device.create_command_encoder(&Default::default());
        comp.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc_wpq,
            &view_welcome_pq,
            ClearContext::default(),
            SceneSource::Welcome(WelcomeBackgroundKind::Dither),
            BlurRequests::none(),
            &[],
            &[],
            0.5,
        );
        ctx.queue.submit(Some(enc_wpq.finish()));

        let mut enc_clear = ctx.device.create_command_encoder(&Default::default());
        comp.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc_clear,
            &view_clear,
            ClearContext::default(),
            SceneSource::ClearOnly,
            BlurRequests::none(),
            &[],
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc_clear.finish()));

        let mut enc_lb = ctx.device.create_command_encoder(&Default::default());
        comp.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc_lb,
            &view_letterbox,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_src,
                transform: VideoFrameTransform {
                    video_width: 16,
                    video_height: 8,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            BlurRequests::none(),
            &[],
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc_lb.finish()));

        let out_clear = ctx
            .readback_texture(&dst_clear, w, h)
            .expect("readback clear");
        let out_lb = ctx
            .readback_texture(&dst_letterbox, w, h)
            .expect("readback letterbox");
        let out_wsdr = ctx
            .readback_texture(&dst_welcome_sdr, w, h)
            .expect("readback wsdr");
        let out_wpq = ctx
            .readback_texture(&dst_welcome_pq, w, h)
            .expect("readback wpq");

        // Top row (y = 0) is letterbox clear bar in both ClearOnly and 16:8 Video
        assert_eq!(
            &out_clear[0..4],
            &out_lb[0..4],
            "HDR10 letterbox clear bar must match HDR10 ClearOnly color"
        );
        assert_ne!(
            out_wsdr, out_wpq,
            "Welcome shader in HDR10 PQ must go through fs_copy_present instead of bypassing as raw sRGB"
        );

        // 2. Mitchell scale > 8.0 (160x160 -> 16x16, 10x downscale) preserves edge values without 32x border clamping bias
        let (sw, sh) = (160u32, 160u32);
        let (dw, dh) = (16u32, 16u32);
        let mut solid = Vec::with_capacity((sw * sh * 4) as usize);
        for i in 0..(sw * sh) {
            let x = i % sw;
            let v = if x == 0 { 255u8 } else { 128u8 };
            solid.extend_from_slice(&[v, v, v, 255]);
        }
        let tex_wide = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mitchell-10x-src"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            tex_wide.as_image_copy(),
            &solid,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        let view_wide = tex_wide.create_view(&Default::default());
        let (dst_m10, view_m10) = create_target(&ctx.device, dw, dh);
        let mut graph_m10 = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            dw,
            dh,
            EffectInstanceConfig::default(),
        )
        .expect("m10 graph");
        let mut enc_m10 = ctx.device.create_command_encoder(&Default::default());
        graph_m10.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc_m10,
            &view_m10,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &view_wide,
                transform: VideoFrameTransform {
                    video_width: sw,
                    video_height: sh,
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
            },
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc_m10.finish()));
        let out_m10 = ctx
            .readback_texture(&dst_m10, dw, dh)
            .expect("readback m10");
        // Col 0 averages ~10 pixels mostly 128 plus single 255 pixel: must NOT blow up toward 255 by 32x edge clamping!
        let edge_r = pixel_at(&out_m10, dw, 0, 8)[0];
        assert!(
            (125..=170).contains(&edge_r),
            "scale > 8.0 Mitchell edge must not bias toward repeated x=0 border texel (got {edge_r})"
        );
    });
}

#[test]
fn parse_hex_rejects_non_ascii_without_panicking() {
    for bad in [
        "#動画",
        "#🔥🔥",
        "#あいう",
        "#12あ456",
        "🎉🎉",
        "#ab\u{00e9}",
    ] {
        assert_eq!(
            hybrid_shaders::parse_hex_rgba(bad),
            None,
            "expected None for {bad:?}"
        );
        assert_eq!(
            hybrid_shaders::parse_hex_rgb(bad),
            None,
            "expected None for {bad:?}"
        );
    }
    assert!(hybrid_shaders::parse_hex_rgba("#fff").is_some());
    assert!(hybrid_shaders::parse_hex_rgba("#11223344").is_some());
}

#[test]
fn effect_lifecycle_should_render_dt_accumulates_30fps_interval() {
    let mut lc = EffectLifecycle::default();
    lc.fps_limit = Some(30.0);
    let dt0 = lc.should_render_dt(0.0, 1.0 / 60.0);
    assert!(dt0.is_some());
    assert!(lc.should_render_dt(0.016, 1.0 / 60.0).is_none());
    let dt1 = lc
        .should_render_dt(0.034, 1.0 / 60.0)
        .expect("should render at 34ms");
    assert!(
        (dt1 - 0.034).abs() < 1e-4,
        "expected elapsed ~0.034s, got {dt1}"
    );
}

#[test]
fn dual_kawase_blur_radii_increase_monotonically_from_blur4_to_blur32() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless GPU");
        let (w, h) = (320u32, 180u32);

        // Sharp vertical black->red step at x = 160
        let scene_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blur-order-scene"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut raw = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                if x >= 160 {
                    raw[idx] = 255;
                    raw[idx + 3] = 255;
                } else {
                    raw[idx + 3] = 255;
                }
            }
        }
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &scene_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &raw,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let scene_view = scene_tex.create_view(&Default::default());

        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("graph");

        // Sample diffused red 14px left of the step edge (x = 146) at blur_px = 4, 8, 16, 32
        let mut samples = Vec::new();
        for blur_px in [4.0f32, 8.0, 16.0, 32.0] {
            let (target_tex, target_view) = create_target(&ctx.device, w, h);
            let mut glass = GlassRect::new(100.0, 20.0, 120.0, 140.0, 0.0, ThemeMode::Dark);
            glass.blur_px = blur_px;
            glass.saturation = 1.0;
            glass.fill_color_0 = [0.0; 4];
            glass.fill_color_1 = [0.0; 4];
            glass.border_width = 0.0;
            glass.shadow_blur = 0.0;
            glass.shadow_color = [0.0; 4];

            let mut enc = ctx.device.create_command_encoder(&Default::default());
            graph.encode(
                &ctx.device,
                &ctx.queue,
                &mut enc,
                &target_view,
                ClearContext::default(),
                SceneSource::Video {
                    texture_view: &scene_view,
                    transform: VideoFrameTransform {
                        video_width: w,
                        video_height: h,
                        fit_mode: VideoFitMode::Stretch,
                        opacity: 1.0,
                    },
                },
                &[glass],
                0.0,
            );
            ctx.queue.submit(Some(enc.finish()));
            let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");
            let r = pixel_at(&pixels, w, 146, 90)[0];
            samples.push((blur_px, r));
        }

        assert!(
            samples[0].1 < samples[1].1
                && samples[1].1 < samples[2].1
                && samples[2].1 < samples[3].1,
            "expected monotonic blur diffusion blur4 < blur8 < blur16 < blur32 at x=146, got {samples:?}"
        );
    });
}

#[test]
fn sdf_glass_erfc_shadow_tapers_cleanly_without_muddy_halo() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless GPU");
        let (w, h) = (256u32, 160u32);

        // Pure white scene so shadow darkness is directly measurable as (255 - channel) / 255.
        let white_rgba = vec![255u8; (w * h * 4) as usize];
        let scene_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("white-shadow-scene"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &scene_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &white_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let scene_view = scene_tex.create_view(&Default::default());

        let mut graph = RenderGraph::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("graph");

        let (target_tex, target_view) = create_target(&ctx.device, w, h);
        let mut glass = GlassRect::new(68.0, 50.0, 120.0, 40.0, 20.0, ThemeMode::Dark);
        glass.shadow_offset = [0.0, 0.0];
        glass.shadow_blur = 16.0;
        glass.shadow_spread = 0.0;
        glass.shadow_color = [0.0, 0.0, 0.0, 0.50];

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        graph.encode(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &scene_view,
                transform: VideoFrameTransform {
                    video_width: w,
                    video_height: h,
                    fit_mode: VideoFitMode::Stretch,
                    opacity: 1.0,
                },
            },
            &[glass],
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let pixels = ctx.readback_texture(&target_tex, w, h).expect("readback");

        // At 1px outside the bottom edge (y = 91, x = 128), erfc(1 / (8*sqrt(2))) * 0.5 * 0.50 ≈ 0.22.
        // At 1*sigma = 8px outside (y = 98, x = 128), erfc(1/sqrt(2)) * 0.5 * 0.50 ≈ 0.08 (old exp() gave ~0.30!).
        // At 2*sigma = 16px outside (y = 106, x = 128), erfc(sqrt(2)) * 0.5 * 0.50 ≈ 0.01 (nearly white).
        let near_edge_dark = 1.0 - (pixel_at(&pixels, w, 128, 91)[0] as f32 / 255.0);
        let one_sigma_dark = 1.0 - (pixel_at(&pixels, w, 128, 98)[0] as f32 / 255.0);
        let two_sigma_dark = 1.0 - (pixel_at(&pixels, w, 128, 106)[0] as f32 / 255.0);

        assert!(
            near_edge_dark > 0.14 && near_edge_dark < 0.29,
            "near-edge shadow darkness should be ~0.22 (erfc 50% at border), got {near_edge_dark}"
        );
        assert!(
            one_sigma_dark > 0.03 && one_sigma_dark < 0.14,
            "1-sigma shadow darkness should taper to ~0.08 (not old 0.30 muddy halo), got {one_sigma_dark}"
        );
        assert!(
            two_sigma_dark < 0.04,
            "2-sigma shadow darkness should nearly vanish (<0.04), got {two_sigma_dark}"
        );
    });
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let frac = (bits & 0x03FF) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign << 31)
        } else {
            let v = (frac as f32) * (2.0f32).powi(-24);
            if sign == 1 {
                -v
            } else {
                v
            }
        }
    } else if exp == 31 {
        if frac == 0 {
            if sign == 1 {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            }
        } else {
            f32::NAN
        }
    } else {
        let f32_exp = (exp - 15 + 127) as u32;
        f32::from_bits((sign << 31) | (f32_exp << 23) | (frac << 13))
    }
}

#[test]
fn scrgb_pq_video_decode_preserves_1000_nit_highlights_and_clears_video_cache() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let w = 64u32;
        let h = 64u32;

        // Encode 1000-nit neutral white in ST.2084 PQ:
        // L = 1000/10000 = 0.1 -> PQ(0.1) ≈ 0.751827 -> 192/255 ≈ 0.752941 (≈1014 nits -> ~12.67 scRGB).
        let pq_1000_byte = 192u8;
        let make_video_tex = |vw: u32, vh: u32| {
            let tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pq-video-test"),
                size: wgpu::Extent3d {
                    width: vw,
                    height: vh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let data = vec![pq_1000_byte; (vw * vh * 4) as usize];
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(vw * 4),
                    rows_per_image: Some(vh),
                },
                wgpu::Extent3d {
                    width: vw,
                    height: vh,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&Default::default());
            (tex, view)
        };

        let mut compositor = FrameCompositor::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba16Float,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("scRGB compositor");
        compositor.set_output_color_space(OutputColorMode::ScRgbLinear, 203.0);

        let target_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scrgb-target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&Default::default());

        let read_center_f16 = |tex: &wgpu::Texture| -> [f32; 4] {
            let bpp = 8u32;
            let row_bytes = w * bpp;
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let padded_row = row_bytes.div_ceil(align) * align;
            let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scrgb-readback"),
                size: (padded_row * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = ctx.device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_row),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            ctx.queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().expect("get_mapped_range");
            let off = ((h / 2) * padded_row + (w / 2) * bpp) as usize;
            let out = [
                f16_bits_to_f32(u16::from_le_bytes([mapped[off], mapped[off + 1]])),
                f16_bits_to_f32(u16::from_le_bytes([mapped[off + 2], mapped[off + 3]])),
                f16_bits_to_f32(u16::from_le_bytes([mapped[off + 4], mapped[off + 5]])),
                f16_bits_to_f32(u16::from_le_bytes([mapped[off + 6], mapped[off + 7]])),
            ];
            drop(mapped);
            buf.unmap();
            out
        };

        // 1. Exact 1:1 path (`fs_scene_blit`)
        let (_v1_tex, v1_view) = make_video_tex(w, h);
        let mut enc1 = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc1,
            &target_view,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &v1_view,
                transform: VideoFrameTransform {
                    video_width: w,
                    video_height: h,
                    fit_mode: VideoFitMode::Stretch,
                    opacity: 1.0,
                },
            },
            BlurRequests::none(),
            &[],
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc1.finish()));
        let px_1to1 = read_center_f16(&target_tex);
        assert!(
            px_1to1[0] > 11.0 && px_1to1[0] < 14.5,
            "1:1 PQ->scRGB 1000-nit highlight should decode to ~12.5 linear scRGB, got {px_1to1:?}"
        );

        // 2. Scaled Mitchell path (`fs_mitchell_h` + `fs_mitchell_v`) — also allocates `inter_target`
        let (_v2_tex, v2_view) = make_video_tex(w * 2, h * 2);
        let mut enc2 = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc2,
            &target_view,
            ClearContext::default(),
            SceneSource::Video {
                texture_view: &v2_view,
                transform: VideoFrameTransform {
                    video_width: w * 2,
                    video_height: h * 2,
                    fit_mode: VideoFitMode::Stretch,
                    opacity: 1.0,
                },
            },
            BlurRequests::none(),
            &[],
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc2.finish()));
        let px_scaled = read_center_f16(&target_tex);
        assert!(
            px_scaled[0] > 11.0 && px_scaled[0] < 14.5,
            "Mitchell PQ->scRGB 1000-nit highlight should decode to ~12.5 linear scRGB, got {px_scaled:?}"
        );
        assert!(
            compositor.has_scene_video_cache(),
            "video bind groups and Mitchell inter_target should be cached after scaled video compose"
        );

        // 3. AUD-16: Returning to Welcome screen drops both video cache and Mitchell inter_target
        let mut enc3 = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc3,
            &target_view,
            ClearContext::default(),
            SceneSource::Welcome(WelcomeBackgroundKind::None),
            BlurRequests::none(),
            &[],
            &[],
            0.0,
        );
        ctx.queue.submit(Some(enc3.finish()));
        assert!(
            !compositor.has_scene_video_cache(),
            "returning to Welcome must clear both video_bg_cache and inter_target"
        );
    });
}

#[test]
fn aud34_ui_quad_brightness_boost_renders_brighter_than_1_0() {
    block_on(async {
        let ctx = GpuContext::new_headless().await.expect("headless wgpu");
        let (w, h) = (64, 64);
        let (target_tex, target_view) = create_target(&ctx.device, w, h);

        let mut compositor = FrameCompositor::new(
            &ctx.device,
            &ctx.queue,
            wgpu::TextureFormat::Rgba8Unorm,
            w,
            h,
            EffectInstanceConfig::default(),
        )
        .expect("FrameCompositor");

        let mid_gray = [128u8, 128, 128, 255].repeat(4 * 4);
        let tex_id =
            compositor.upload_rgba8(&ctx.device, &ctx.queue, "aud34-midgray", 4, 4, &mid_gray);

        let ui_quads = [
            UiTexturedQuad::textured(10, [4.0, 4.0, 24.0, 56.0], tex_id)
                .with_tint([1.0, 1.0, 1.0, 1.0]),
            UiTexturedQuad::textured(10, [36.0, 4.0, 24.0, 56.0], tex_id)
                .with_tint([1.15, 1.15, 1.15, 1.0]),
        ];

        let mut enc = ctx.device.create_command_encoder(&Default::default());
        compositor.compose(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            &target_view,
            ClearContext::default(),
            SceneSource::ClearOnly,
            BlurRequests::none(),
            &[],
            &ui_quads,
            0.0,
        );
        ctx.queue.submit(Some(enc.finish()));
        let px = ctx
            .readback_texture(&target_tex, w, h)
            .expect("readback AUD-34");

        let base = pixel_at(&px, w, 16, 32);
        let boosted = pixel_at(&px, w, 48, 32);
        assert!(
            boosted[0] >= base[0] + 15 && boosted[1] >= base[1] + 15 && boosted[2] >= base[2] + 15,
            "AUD-34 brightness 1.15x ({boosted:?}) must render visibly brighter than 1.0x ({base:?})"
        );
    });
}
