use super::*;

fn create_smpte_sample_rgba(width: u32, height: u32) -> Vec<u8> {
    const TOP_BARS: [[u8; 4]; 7] = [
        [191, 191, 191, 255],
        [191, 191, 0, 255],
        [0, 191, 191, 255],
        [0, 191, 0, 255],
        [191, 0, 191, 255],
        [191, 0, 0, 255],
        [0, 0, 191, 255],
    ];
    const MID_BARS: [[u8; 4]; 7] = [
        [0, 0, 191, 255],
        [19, 19, 19, 255],
        [191, 0, 191, 255],
        [19, 19, 19, 255],
        [0, 191, 191, 255],
        [19, 19, 19, 255],
        [191, 191, 191, 255],
    ];

    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let top_h = (height * 2) / 3;
    let mid_h = (height * 3) / 4;

    for y in 0..height {
        for x in 0..width {
            let col = ((x * 7) / width.max(1)).min(6) as usize;
            let px = if y < top_h {
                TOP_BARS[col]
            } else if y < mid_h {
                MID_BARS[col]
            } else {
                let ramp = ((x * 255) / width.max(1)) as u8;
                match (x * 4) / width.max(1) {
                    0 => [0, 33, 76, 255],
                    1 => [255, 255, 255, 255],
                    2 => [50, 0, 106, 255],
                    _ => [ramp, ramp, ramp, 255],
                }
            };
            let idx = ((y * width + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }
    rgba
}

fn find_sample_media_path(snapshot_media: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(p) = snapshot_media {
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = cur {
                roots.push(dir.to_path_buf());
                cur = dir.parent();
            }
        }
    }
    for root in roots {
        let candidate = root.join("hybrid-player").join("test-sample.mp4");
        if candidate.exists() {
            return Some(candidate);
        }
        let direct = root.join("test-sample.mp4");
        if direct.exists() {
            return Some(direct);
        }
    }
    None
}

fn find_ffmpeg_for_snapshot() -> Option<PathBuf> {
    let search = BinarySearchPaths::from_env();
    if let Some(bin) = hybrid_core::binary_resolver::resolve_ffmpeg_binary(
        search.resources_dir.as_deref(),
        search.exec_path.as_deref(),
        search.app_dir.as_deref(),
        hybrid_core::binary_resolver::ResolveOptions::for_runtime(),
    ) {
        return Some(bin);
    }

    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let mut roots = Vec::new();
    if let Some(c) = cwd {
        roots.push(c);
    }
    if let Some(mut dir) = exe.as_deref().and_then(|p| p.parent()) {
        for _ in 0..5 {
            roots.push(dir.to_path_buf());
            match dir.parent() {
                Some(parent) => dir = parent,
                None => break,
            }
        }
    }
    for root in roots {
        for rel in [
            "hybrid-player/dist/win-unpacked/resources/ffmpeg/ffmpeg.exe",
            "hybrid-player/node_modules/ffmpeg-static/ffmpeg.exe",
        ] {
            let p = root.join(rel);
            if p.exists() {
                return Some(p);
            }
        }
    }
    Some(PathBuf::from("ffmpeg"))
}

fn decode_sample_video_frame_rgba(
    media_path: &std::path::Path,
    time_secs: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    let ffmpeg = find_ffmpeg_for_snapshot()?;
    let ts = format!("{:.3}", time_secs.max(0.0));
    let output = std::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-ss", &ts, "-i"])
        .arg(media_path)
        .args([
            "-vf",
            "scale=in_color_matrix=bt709:in_range=tv:flags=accurate_rnd+full_chroma_int",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }
    let img = image::load_from_memory(&output.stdout).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h, img.into_raw()))
}

fn create_carousel_sample_rgba(text_engine: &mut TextEngine, width: u32, height: u32) -> Vec<u8> {
    const STRIPES: [[u8; 3]; 5] = [
        [200, 30, 70],
        [224, 148, 24],
        [14, 156, 100],
        [11, 136, 198],
        [110, 68, 204],
    ];
    let w = width.max(1);
    let h = height.max(1);
    let mut rgba = vec![0u8; (w * h * 4) as usize];

    let band_y0 = (h * 34) / 100;
    let band_y1 = (h * 66) / 100;
    let band_x0 = (w * 12) / 100;
    let band_x1 = (w * 88) / 100;

    for y in 0..h {
        for x in 0..w {
            let col = ((x * 5) / w).min(4) as usize;
            let [mut r, mut g, mut b] = STRIPES[col];
            if y >= band_y0 && y <= band_y1 && x >= band_x0 && x <= band_x1 {
                r = ((r as u16 * 45) / 100) as u8;
                g = ((g as u16 * 45) / 100) as u8;
                b = ((b as u16 * 45) / 100) as u8;
            }
            let idx = ((y * w + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    let font_cfg = hybrid_ui::tokens::FontConfig::default();
    let label = "PHASE 0 SHOT";
    let font_px = 18.0;
    let line_px = 22.0;
    let metrics = text_engine.measure(
        label,
        font_px,
        line_px,
        Some(w as f32),
        FontRole::Ui,
        700,
        font_cfg,
    );
    let glyphs = text_engine.rasterize(
        label,
        font_px,
        line_px,
        Some(w as f32),
        FontRole::Ui,
        700,
        [255, 255, 255, 255],
        font_cfg,
    );
    let x_offset = (((w as f32 - metrics.width).max(0.0)) * 0.5).round() as i32;
    let y_offset = (((h as f32 - metrics.height).max(0.0)) * 0.5).round() as i32;
    for g in glyphs {
        let dst_x0 = g.x + x_offset;
        let dst_y0 = g.y + y_offset;
        for gy in 0..g.height as i32 {
            let py = dst_y0 + gy;
            if py < 0 || py >= h as i32 {
                continue;
            }
            for gx in 0..g.width as i32 {
                let px = dst_x0 + gx;
                if px < 0 || px >= w as i32 {
                    continue;
                }
                let src_idx = ((gy as u32 * g.width + gx as u32) * 4) as usize;
                let sa = g.data[src_idx + 3] as u16;
                if sa == 0 {
                    continue;
                }
                let dst_idx = ((py as u32 * w + px as u32) * 4) as usize;
                let inv = 255 - sa;
                rgba[dst_idx] =
                    ((g.data[src_idx] as u16 * sa + rgba[dst_idx] as u16 * inv) / 255) as u8;
                rgba[dst_idx + 1] = ((g.data[src_idx + 1] as u16 * sa
                    + rgba[dst_idx + 1] as u16 * inv)
                    / 255) as u8;
                rgba[dst_idx + 2] = ((g.data[src_idx + 2] as u16 * sa
                    + rgba[dst_idx + 2] as u16 * inv)
                    / 255) as u8;
            }
        }
    }

    rgba
}

/// Renders an offscreen `UiState` snapshot (`--headless-snapshot`) and writes a PNG to `opts.output_path`.
pub fn render_headless_snapshot(opts: &HeadlessSnapshotOptions) -> Result<(), String> {
    let rt = Runtime::new().map_err(|e| format!("tokio runtime failed: {e}"))?;
    let gpu = rt
        .block_on(GpuContext::new_headless())
        .map_err(|e| format!("GpuContext::new_headless: {e}"))?;

    let lw = opts.width.clamp(320, 7680);
    let lh = opts.height.clamp(240, 4320);
    let dpr = if opts.dpr.is_finite() {
        opts.dpr.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let phys_w = ((lw as f32) * dpr).round().max(1.0) as u32;
    let phys_h = ((lh as f32) * dpr).round().max(1.0) as u32;

    let mut ui_state = UiState {
        viewport_w: lw as f32,
        viewport_h: lh as f32,
        theme: opts.theme,
        welcome_background: opts.welcome_bg,
        active_modal: opts.modal,
        bg_accordion_open: opts.bg_accordion_open,
        ..Default::default()
    };
    ui_state.playlist.open = opts.playlist_open;
    ui_state.loading_visible = opts.loading;
    ui_state.network_loading_visible = opts.network_loading;
    if opts.quality_dropdown {
        ui_state.welcome_active = false;
        ui_state.is_youtube = true;
        ui_state.active_dropdown = Some(DropdownKind::YoutubeQuality);
        ui_state.youtube_quality_options = vec![
            "auto".into(),
            "audio".into(),
            "1440".into(),
            "1080".into(),
            "720".into(),
            "480".into(),
            "360".into(),
            "240".into(),
            "144".into(),
        ];
        ui_state.youtube_quality_label = "auto".into();
        ui_state.anim.dropdown_t = 1.0;
    }

    if let Some(t) = opts.screenshot_anim_t {
        ui_state.carousel_mode = CarouselMode::SinglePreview;
        ui_state.screenshot_badge = Some(("DELETED".into(), true));
        ui_state.anim.trigger_screenshot_delete();
        ui_state.anim.screenshot_t = t;
    }

    match opts.overlay {
        SnapshotOverlayKind::None => {}
        SnapshotOverlayKind::BurstPill => {
            ui_state.recording_indicator = RecordingIndicatorMode::BurstActive {
                count: opts.burst_count,
            };
        }
        SnapshotOverlayKind::ClipBezel => {
            ui_state.recording_indicator = RecordingIndicatorMode::ClipActive {
                elapsed_ds: (opts.clip_time_secs * 10.0).round() as u64,
            };
        }
        SnapshotOverlayKind::Carousel => {
            ui_state.carousel_mode = CarouselMode::DeleteCarousel;
            ui_state.carousel_total = opts.carousel_index.saturating_add(1).max(2);
            ui_state.carousel_index = opts.carousel_index.min(ui_state.carousel_total - 1);
        }
    }

    if opts.playback_sample {
        ui_state.welcome_active = false;
        ui_state.playing = true;
        ui_state.duration_secs = 15.0;
        ui_state.current_secs = opts.time_secs as f64;
        ui_state.window_title = "test-sample.mp4 — Hybrid Player".to_string();
        ui_state.push_toast(ToastItem::new(1, ToastKind::Info, "Loaded 1 file(s)"));
        // Snap headless snapshot toasts to fully visible so they are not invisible at enter_t=0.
        for t in &mut ui_state.toasts {
            t.enter_t = 1.0;
        }
        ui_state.anim.toast_t = 1.0;
    }

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless-snapshot-target"),
        size: wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut sample_video_dims = (phys_w, phys_h);
    let sample_video_tex = if opts.playback_sample {
        let decoded = find_sample_media_path(opts.snapshot_media.as_deref())
            .and_then(|p| decode_sample_video_frame_rgba(&p, opts.time_secs));
        let (vw, vh, rgba) = match decoded {
            Some(frame_data) => frame_data,
            None => (phys_w, phys_h, create_smpte_sample_rgba(phys_w, phys_h)),
        };
        sample_video_dims = (vw, vh);
        Some(upload_rgba_texture(
            &gpu.device,
            &gpu.queue,
            "sample-video-frame",
            vw,
            vh,
            &rgba,
        ))
    } else {
        None
    };
    let sample_video_view = sample_video_tex
        .as_ref()
        .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));

    let effect_cfg = EffectInstanceConfig {
        width: lw,
        height: lh,
        dpr,
        fps_limit: Some(60.0),
        ..EffectInstanceConfig::default()
    };

    ui_state.dpr = dpr;
    ui_state.gridmotion_cfg.pointer_x = (lw as f32) * 0.5;
    let mut gpu_bridge =
        UiGpuBridge::new(&gpu.device, &gpu.queue, format, phys_w, phys_h, effect_cfg)?;
    gpu_bridge.sync_welcome_effects(&gpu.device, &gpu.queue, &ui_state, &[], false);
    gpu_bridge.update_instance_dpr(lw, lh, dpr);
    {
        let effects = &mut gpu_bridge.compositor.graph.effects;
        effects.dither.set_time(opts.time_secs);
        effects.particles.set_time(opts.time_secs);
        effects
            .faulty
            .set_time_and_mouse(opts.time_secs, ui_state.faulty_cfg.mouse_uv, 1.0);
        effects.grid_motion.set_scroll_state(0.0, 0.0);
        if opts.bg_accordion_open {
            let ptime = opts.preview_time_secs.unwrap_or(opts.time_secs);
            let pbundle = &mut gpu_bridge
                .compositor
                .ensure_previews(&gpu.device, &gpu.queue)
                .bundle;
            pbundle.dither.set_time(ptime);
            pbundle.particles.set_time(ptime);
            pbundle
                .faulty
                .set_time_and_mouse(ptime, pbundle.faulty.config.mouse_uv, 1.0);
        }
    }
    let hybrid_ui = HybridUi::new();
    let frame = hybrid_ui.build_frame(&ui_state);

    for slot in &frame.image_slots {
        let sw = (slot.rect.width * dpr).round().max(1.0) as u32;
        let sh = (slot.rect.height * dpr).round().max(1.0) as u32;
        let sample_rgba = create_carousel_sample_rgba(&mut gpu_bridge.text_engine, sw, sh);
        gpu_bridge.set_image_rgba(&gpu.device, &gpu.queue, &slot.key, sw, sh, &sample_rgba);
    }

    let scene_source = if let Some(ref view) = sample_video_view {
        let transform = VideoFrameTransform {
            video_width: sample_video_dims.0,
            video_height: sample_video_dims.1,
            fit_mode: VideoFitMode::Contain,
            opacity: 1.0,
        };
        if ui_state.playlist.open {
            let pw = ui_state.playlist.effective_width(lw as f32);
            let main_frac = (((lw as f32) - pw) / (lw as f32).max(1.0)).clamp(0.0, 1.0);
            SceneSource::VideoViewport {
                texture_view: view,
                transform,
                viewport_norm: [0.0, 0.0, main_frac, 1.0],
            }
        } else {
            SceneSource::Video {
                texture_view: view,
                transform,
            }
        }
    } else if ui_state.welcome_active {
        SceneSource::Welcome(ui_state.welcome_background)
    } else {
        SceneSource::ClearOnly
    };

    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("headless-snapshot-encoder"),
        });

    gpu_bridge.encode_frame(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        &target_view,
        &ui_state,
        &frame,
        scene_source,
        dpr,
        opts.time_secs as f64,
        0.0,
    );
    gpu.queue.submit(Some(encoder.finish()));

    let pixels = gpu
        .readback_texture(&target, phys_w, phys_h)
        .map_err(|e| format!("readback_texture: {e}"))?;
    let img = image::RgbaImage::from_raw(phys_w, phys_h, pixels)
        .ok_or_else(|| "invalid RGBA buffer dimensions".to_string())?;

    if let Some(parent) = opts
        .output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        let _ = std::fs::create_dir_all(parent);
    }
    img.save(&opts.output_path)
        .map_err(|e| format!("failed to write snapshot PNG: {e}"))?;
    Ok(())
}
