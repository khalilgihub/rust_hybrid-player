use super::*;

#[inline]
fn rect_arr(r: RectPx) -> [f32; 4] {
    [r.x, r.y, r.width, r.height]
}

pub(super) fn to_shell_theme(theme: ThemeMode) -> ShellThemeMode {
    match theme {
        ThemeMode::Dark => ShellThemeMode::Dark,
        ThemeMode::Oled => ShellThemeMode::Oled,
        ThemeMode::Light => ShellThemeMode::Light,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SvgCacheKey {
    id: SvgId,
    variant: SvgVariant,
    w_px: u32,
    h_px: u32,
    tint: [u8; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextCacheKey {
    text: String,
    role_id: u8,
    font_size_bits: u32,
    line_height_bits: u32,
    weight: u16,
    letter_spacing_bits: u32,
    color_u8: [u8; 4],
    box_w_px: u32,
    box_h_px: u32,
    align_id: u8,
    allow_wrap: bool,
    italic: bool,
    brand_font: bool,
}

const MAX_TEXT_TEXTURES: usize = 256;
const MAX_SVG_TEXTURES: usize = 128;

type CachedTextTexture = (Option<(UiTextureId, u32, u32)>, u64);

/// Bridges `HybridUi` primitives (`TextEngine`, `SvgRasterizer`, `UiFrameOutput`) onto
/// `hybrid_shaders::FrameCompositor` (`SdfGlassRect` + `UiTexturedQuad`).
pub struct UiGpuBridge {
    pub compositor: FrameCompositor,
    pub text_engine: TextEngine,
    pub svg_rasterizer: SvgRasterizer,
    svg_textures: HashMap<SvgCacheKey, (UiTextureId, u64)>,
    text_textures: HashMap<TextCacheKey, CachedTextTexture>,
    cache_frame_tick: u64,
    image_textures: HashMap<String, (UiTextureId, u32, u32)>,
    image_key_order: VecDeque<String>,
    last_welcome_bg: Option<WelcomeBackgroundKind>,
    cached_custom_pictures: Vec<String>,
}

impl UiGpuBridge {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        present_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        instance: EffectInstanceConfig,
    ) -> Result<Self, String> {
        let compositor =
            FrameCompositor::new(device, queue, present_format, width, height, instance)
                .map_err(|e| format!("FrameCompositor::new: {e}"))?;
        Ok(Self {
            compositor,
            text_engine: TextEngine::new(),
            svg_rasterizer: SvgRasterizer::new(),
            svg_textures: HashMap::new(),
            text_textures: HashMap::new(),
            cache_frame_tick: 0,
            image_textures: HashMap::new(),
            image_key_order: VecDeque::new(),
            last_welcome_bg: None,
            cached_custom_pictures: Vec::new(),
        })
    }

    pub fn has_image(&self, key: &str) -> bool {
        self.image_textures.contains_key(key)
    }

    pub fn remove_image(&mut self, key: &str) {
        if let Some((old_id, _, _)) = self.image_textures.remove(key) {
            self.compositor.remove_texture(old_id);
        }
        self.image_key_order.retain(|k| k != key);
    }

    /// Uploads or replaces an RGBA8 image texture for a [`hybrid_ui::primitives::UiImageSlot`] key.
    /// Returns any image keys evicted from the GPU cache due to the 64-entry cap.
    pub fn set_image_rgba(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Vec<String> {
        let mut evicted = Vec::new();
        if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
            return evicted;
        }
        if let Some((old_id, _, _)) = self.image_textures.remove(key) {
            self.compositor.remove_texture(old_id);
        }
        self.image_key_order.retain(|k| k != key);
        let tex_id = self
            .compositor
            .upload_rgba8(device, queue, key, width, height, rgba);
        self.image_textures
            .insert(key.to_string(), (tex_id, width, height));
        self.image_key_order.push_back(key.to_string());
        while self.image_textures.len() > 64 {
            if let Some(evicted_key) = self.image_key_order.pop_front() {
                if let Some((old_id, _, _)) = self.image_textures.remove(&evicted_key) {
                    self.compositor.remove_texture(old_id);
                }
                evicted.push(evicted_key);
            }
        }
        evicted
    }

    /// Syncs live `UiState` shader configs and optional GridMotion custom pictures into `FrameCompositor`.
    pub fn sync_welcome_effects(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_state: &UiState,
        custom_pictures: &[String],
        custom_pics_dirty: bool,
    ) {
        if self
            .last_welcome_bg
            .is_some_and(|prev| prev != ui_state.welcome_background)
            && ui_state.welcome_background == WelcomeBackgroundKind::Faulty
        {
            self.compositor
                .graph
                .effects
                .faulty
                .restart_load_animation();
        }
        self.last_welcome_bg = Some(ui_state.welcome_background);

        let effects = &mut self.compositor.graph.effects;
        let mut faulty = ui_state.faulty_cfg.clone();
        faulty.page_load_progress = effects.faulty.config.page_load_progress;
        let mut gridmotion = ui_state.gridmotion_cfg.clone();
        gridmotion.brand_font_enabled = ui_state.font_config.brand_font_enabled;

        effects.apply_configs(
            device,
            queue,
            ui_state.dither_cfg.clone(),
            ui_state.particles_cfg.clone(),
            faulty,
            gridmotion,
        );

        if let Some(previews) = self.compositor.previews.as_mut() {
            let preview_bundle = &mut previews.bundle;
            preview_bundle.faulty.config.curvature = if ui_state.faulty_cfg.curvature > 0.0 {
                ui_state.faulty_cfg.curvature
            } else {
                0.14
            };
            preview_bundle.faulty.config.glitch_amount = ui_state.faulty_cfg.glitch_amount;
            preview_bundle.faulty.config.scanline_intensity =
                ui_state.faulty_cfg.scanline_intensity;
            preview_bundle.faulty.config.flicker_amount = ui_state.faulty_cfg.flicker_amount;
            preview_bundle.faulty.config.chromatic_aberration =
                ui_state.faulty_cfg.chromatic_aberration;
            preview_bundle.faulty.config.brightness = ui_state.faulty_cfg.brightness;
            preview_bundle.faulty.config.tint = ui_state.faulty_cfg.tint;
            preview_bundle.grid_motion.config.brand_font_enabled =
                ui_state.font_config.brand_font_enabled;
        }

        if custom_pics_dirty {
            self.cached_custom_pictures = custom_pictures.to_vec();
            if custom_pictures.is_empty() {
                effects.grid_motion.clear_custom_images();
                if let Some(previews) = self.compositor.previews.as_mut() {
                    previews.bundle.grid_motion.clear_custom_images();
                }
            } else {
                effects
                    .grid_motion
                    .load_image_sources_async(custom_pictures.to_vec());
                if let Some(previews) = self.compositor.previews.as_mut() {
                    previews
                        .bundle
                        .grid_motion
                        .load_image_sources_async(custom_pictures.to_vec());
                }
            }
        }
    }

    pub fn update_instance_dpr(&mut self, width: u32, height: u32, dpr: f32) {
        let effects = &mut self.compositor.graph.effects;
        effects.set_dpr(dpr);
        for inst in [
            &mut effects.dither.instance,
            &mut effects.particles.instance,
            &mut effects.faulty.instance,
            &mut effects.grid_motion.instance,
        ] {
            inst.width = width.max(1);
            inst.height = height.max(1);
        }
    }

    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let _ = self.compositor.resize(device, width.max(1), height.max(1));
    }

    /// Converts a logical `UiFrameOutput` at DPI factor `dpr` and encodes Pass 0..2 into `target_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        ui_state: &UiState,
        frame: &UiFrameOutput,
        scene_source: SceneSource<'_>,
        dpr: f32,
        now_secs: f64,
        dt_secs: f32,
    ) {
        if ui_state.welcome_active && dt_secs > 0.0 {
            self.compositor
                .graph
                .effects
                .update(ui_state.welcome_background, dt_secs);
        }
        if ui_state.bg_accordion_open
            || (ui_state.anim.bg_accordion_closing && ui_state.anim.bg_accordion_t < 1.0)
        {
            if self.compositor.previews.is_none() {
                let previews = self.compositor.ensure_previews(device, queue);
                let preview_bundle = &mut previews.bundle;
                preview_bundle.faulty.config.curvature = if ui_state.faulty_cfg.curvature > 0.0 {
                    ui_state.faulty_cfg.curvature
                } else {
                    0.14
                };
                preview_bundle.faulty.config.glitch_amount = ui_state.faulty_cfg.glitch_amount;
                preview_bundle.faulty.config.scanline_intensity =
                    ui_state.faulty_cfg.scanline_intensity;
                preview_bundle.faulty.config.flicker_amount = ui_state.faulty_cfg.flicker_amount;
                preview_bundle.faulty.config.chromatic_aberration =
                    ui_state.faulty_cfg.chromatic_aberration;
                preview_bundle.faulty.config.brightness = ui_state.faulty_cfg.brightness;
                preview_bundle.faulty.config.tint = ui_state.faulty_cfg.tint;
                preview_bundle.grid_motion.config.brand_font_enabled =
                    ui_state.font_config.brand_font_enabled;
                if !self.cached_custom_pictures.is_empty() {
                    preview_bundle
                        .grid_motion
                        .load_image_sources_async(self.cached_custom_pictures.clone());
                }
            }
            self.compositor.update_previews(
                device,
                queue,
                encoder,
                now_secs,
                dt_secs.max(1.0 / 60.0),
            );
        } else if self.compositor.previews.is_some() {
            self.compositor.release_previews();
        }

        let (glass_rects, ui_quads) =
            self.build_gpu_primitives(device, queue, ui_state, frame, dpr);
        let blur_req = BlurRequests::from_glass_rects(&glass_rects);
        self.compositor.compose(
            device,
            queue,
            encoder,
            target_view,
            frame.clear_context,
            scene_source,
            blur_req,
            &glass_rects,
            &ui_quads,
            now_secs as f32,
        );
    }

    fn evict_stale_ui_textures(&mut self) {
        let cur_tick = self.cache_frame_tick;
        if self.text_textures.len() > MAX_TEXT_TEXTURES {
            let excess = self.text_textures.len() - MAX_TEXT_TEXTURES;
            let mut candidates: Vec<(u64, TextCacheKey)> = self
                .text_textures
                .iter()
                .filter(|(_, &(_, last_used))| last_used < cur_tick)
                .map(|(k, &(_, last_used))| (last_used, k.clone()))
                .collect();
            candidates.sort_unstable_by_key(|(tick, _)| *tick);
            for (_, key) in candidates.into_iter().take(excess) {
                if let Some((Some((tex_id, _, _)), _)) = self.text_textures.remove(&key) {
                    self.compositor.remove_texture(tex_id);
                }
            }
        }
        if self.svg_textures.len() > MAX_SVG_TEXTURES {
            let excess = self.svg_textures.len() - MAX_SVG_TEXTURES;
            let mut candidates: Vec<(u64, SvgCacheKey)> = self
                .svg_textures
                .iter()
                .filter(|(_, &(_, last_used))| last_used < cur_tick)
                .map(|(k, &(_, last_used))| (last_used, k.clone()))
                .collect();
            candidates.sort_unstable_by_key(|(tick, _)| *tick);
            for (_, key) in candidates.into_iter().take(excess) {
                if let Some((tex_id, _)) = self.svg_textures.remove(&key) {
                    self.compositor.remove_texture(tex_id);
                }
            }
        }
    }

    fn build_gpu_primitives(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_state: &UiState,
        frame: &UiFrameOutput,
        dpr: f32,
    ) -> (Vec<SdfGlassRect>, Vec<UiTexturedQuad>) {
        self.cache_frame_tick = self.cache_frame_tick.wrapping_add(1);

        let glass_rects: Vec<SdfGlassRect> = frame
            .glass_panels
            .iter()
            .map(|p| {
                SdfGlassRect {
                    z_index: p.z_index,
                    glass: p.glass.clone(),
                    clip_rect: p.clip_rect.map(rect_arr),
                }
                .scaled(dpr)
            })
            .collect();

        let mut quads = Vec::with_capacity(
            frame.shader_slots.len()
                + frame.solid_rects.len()
                + frame.image_slots.len()
                + frame.svg_quads.len()
                + frame.text_runs.len(),
        );

        for slot in &frame.shader_slots {
            if slot.is_preview {
                let opacity = slot.opacity.clamp(0.0, 1.0);
                if opacity <= 0.001 {
                    continue;
                }
                if let Some(tex_id) = FrameCompositor::preview_texture_id(slot.kind) {
                    let rx = (slot.rect.x * dpr).round() / dpr;
                    let ry = (slot.rect.y * dpr).round() / dpr;
                    let border_1px = (1.0 * dpr).floor().max(1.0) / dpr;
                    let inner_r = (12.0 - border_1px).max(0.0);
                    let snapped = [rx, ry, slot.rect.width, slot.rect.height];
                    let mut q = UiTexturedQuad::textured(slot.z_index, snapped, tex_id)
                        .with_corner_radius(inner_r)
                        .with_tint([1.0, 1.0, 1.0, opacity]);
                    if let Some(clip) = slot.clip_rect {
                        q = q.with_rounded_clip(rect_arr(clip), [inner_r; 4]);
                    }
                    quads.push(q.scaled(dpr));
                }
            }
        }

        for r in &frame.solid_rects {
            let mut q = if let Some((end_color, angle_deg)) = r.gradient {
                UiTexturedQuad::gradient(r.z_index, rect_arr(r.rect), r.color, end_color, angle_deg)
            } else {
                UiTexturedQuad::solid(r.z_index, rect_arr(r.rect), r.color)
            }
            .with_corner_radii(r.corner_radii)
            .with_border(r.border_width, r.border_color)
            .with_rotation_deg(r.rotation_deg);
            if let Some(clip) = r.clip_rect {
                q = q.with_clip_rect(rect_arr(clip));
            }
            quads.push(q.scaled(dpr));
        }

        for slot in &frame.image_slots {
            let tex_entry = self.image_textures.get(&slot.key).or_else(|| {
                slot.key
                    .starts_with("hover-thumb:")
                    .then(|| self.image_textures.get("hover-thumb:latest"))
                    .flatten()
            });
            if let Some(&(tex_id, _, _)) = tex_entry {
                let b = slot.brightness.clamp(0.0, 2.0);
                let mut q = UiTexturedQuad::textured(slot.z_index, rect_arr(slot.rect), tex_id)
                    .with_tint([b, b, b, slot.opacity])
                    .with_corner_radius(slot.corner_radius)
                    .with_rotation_deg(slot.rotation_deg);
                if let Some(clip) = slot.clip_rect {
                    q = q.with_clip_rect(rect_arr(clip));
                }
                quads.push(q.scaled(dpr));
            }
        }

        for svg in &frame.svg_quads {
            let w_px = (svg.rect.width * dpr).round().max(1.0) as u32;
            let h_px = (svg.rect.height * dpr).round().max(1.0) as u32;
            let key = SvgCacheKey {
                id: svg.svg,
                variant: svg.variant,
                w_px,
                h_px,
                tint: svg.tint_rgba,
            };
            let tex_id = if let Some((cached, last_used)) = self.svg_textures.get_mut(&key) {
                *last_used = self.cache_frame_tick;
                *cached
            } else if let Ok(rasterized) =
                self.svg_rasterizer
                    .rasterize(svg.svg, svg.variant, w_px, h_px, svg.tint_rgba)
            {
                let id = self.compositor.upload_rgba8(
                    device,
                    queue,
                    &svg.id,
                    rasterized.width,
                    rasterized.height,
                    &rasterized.rgba,
                );
                self.svg_textures.insert(key, (id, self.cache_frame_tick));
                id
            } else {
                continue;
            };

            let mut q = UiTexturedQuad::premultiplied_svg(
                svg.z_index,
                rect_arr(svg.rect),
                tex_id,
                [1.0, 1.0, 1.0, svg.opacity],
            )
            .with_sample_mode(UiSampleMode::PremultipliedRgba)
            .with_rotation_deg(svg.rotation_deg);
            if let Some(clip) = svg.clip_rect {
                q = q.with_clip_rect(rect_arr(clip));
            }
            quads.push(q.scaled(dpr));
        }

        for run in &frame.text_runs {
            if let Some(mut q) = self.rasterize_text_run_quad(device, queue, ui_state, run, dpr) {
                if let Some(clip) = run.clip_rect {
                    let scaled_clip = [
                        clip.x * dpr,
                        clip.y * dpr,
                        clip.width * dpr,
                        clip.height * dpr,
                    ];
                    q = q.with_clip_rect(scaled_clip);
                }
                quads.push(q);
            }
        }

        self.evict_stale_ui_textures();

        (glass_rects, quads)
    }

    fn rasterize_text_run_quad(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_state: &UiState,
        run: &UiTextRun,
        dpr: f32,
    ) -> Option<UiTexturedQuad> {
        if run.text.is_empty() || run.rect.width <= 0.5 || run.rect.height <= 0.5 {
            return None;
        }
        let box_w_px = (run.rect.width * dpr).ceil().max(1.0) as u32;
        let box_h_px = (run.rect.height * dpr).ceil().max(1.0) as u32;
        let color_u8 = [
            (run.color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (run.color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (run.color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            (run.color[3].clamp(0.0, 1.0) * 255.0).round() as u8,
        ];
        if color_u8[3] == 0 {
            return None;
        }

        let role_id = match run.font_role {
            FontRole::Display => 0,
            FontRole::Ui => 1,
            FontRole::Mono => 2,
        };
        let align_id = match run.align {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        };
        let font_px = (run.font_size_px * dpr).max(1.0);
        let line_px = (run.line_height_px * dpr).max(1.0);
        let letter_spacing_scaled = run.letter_spacing_px * dpr;

        let key = TextCacheKey {
            text: run.text.clone(),
            role_id,
            font_size_bits: font_px.to_bits(),
            line_height_bits: line_px.to_bits(),
            weight: run.weight,
            letter_spacing_bits: letter_spacing_scaled.to_bits(),
            color_u8,
            box_w_px,
            box_h_px,
            align_id,
            allow_wrap: run.allow_wrap,
            italic: run.italic,
            brand_font: ui_state.font_config.brand_font_enabled,
        };

        let snapped_x = (run.rect.x * dpr).round();
        let snapped_y = (run.rect.y * dpr).round();

        if let Some((cached, last_used)) = self.text_textures.get_mut(&key) {
            *last_used = self.cache_frame_tick;
            let (tex_id, tw, th) = (*cached)?;
            return Some(
                UiTexturedQuad::textured(
                    run.z_index,
                    [snapped_x, snapped_y, tw as f32, th as f32],
                    tex_id,
                )
                .with_rotation_deg(run.rotation_deg),
            );
        }

        let max_w = if run.rect.width > 1.0 {
            Some(box_w_px as f32)
        } else {
            None
        };
        let metrics = self.text_engine.measure_with_options_styled(
            &run.text,
            font_px,
            line_px,
            max_w,
            run.font_role,
            run.weight,
            ui_state.font_config,
            letter_spacing_scaled,
            run.allow_wrap,
            run.italic,
        );
        let glyphs = self.text_engine.rasterize_with_options_styled(
            &run.text,
            font_px,
            line_px,
            max_w,
            run.font_role,
            run.weight,
            color_u8,
            ui_state.font_config,
            letter_spacing_scaled,
            run.allow_wrap,
            run.italic,
        );

        if glyphs.is_empty() {
            self.text_textures
                .insert(key, (None, self.cache_frame_tick));
            return None;
        }

        let x_offset = match run.align {
            TextAlign::Left => 0,
            TextAlign::Center => {
                (((box_w_px as f32 - metrics.width).max(0.0)) * 0.5).round() as i32
            }
            TextAlign::Right => (box_w_px as f32 - metrics.width).max(0.0).round() as i32,
        };
        // Center the visible glyphs, not the line box. `metrics.height` is
        // `line_count * line_height`, which is ~1px taller than the actual ink
        // for most strings (ascent/descent are asymmetric about the line box),
        // so centering on it leaves text sitting slightly low.
        let ink_min_y = glyphs.iter().map(|g| g.y).min().unwrap_or(0);
        let ink_max_y = glyphs
            .iter()
            .map(|g| g.y.saturating_add(g.height as i32))
            .max()
            .unwrap_or(0);
        let y_offset = ((box_h_px as i32 - ink_min_y - ink_max_y) as f32 * 0.5).round() as i32;

        let mut bitmap = vec![0u8; (box_w_px as usize) * (box_h_px as usize) * 4];
        for g in glyphs {
            let dst_x0 = g.x + x_offset;
            let dst_y0 = g.y + y_offset;
            for gy in 0..g.height as i32 {
                let py = dst_y0 + gy;
                if py < 0 || py >= box_h_px as i32 {
                    continue;
                }
                for gx in 0..g.width as i32 {
                    let px = dst_x0 + gx;
                    if px < 0 || px >= box_w_px as i32 {
                        continue;
                    }
                    let src_idx = ((gy as u32 * g.width + gx as u32) * 4) as usize;
                    let dst_idx = ((py as u32 * box_w_px + px as u32) * 4) as usize;
                    let sa = g.data[src_idx + 3];
                    if sa == 0 {
                        continue;
                    }
                    let da = bitmap[dst_idx + 3];
                    if g.is_color {
                        if da == 0 {
                            bitmap[dst_idx..dst_idx + 4]
                                .copy_from_slice(&g.data[src_idx..src_idx + 4]);
                        } else {
                            let sa_f = sa as f32 / 255.0;
                            let da_f = da as f32 / 255.0;
                            let out_a = sa_f + da_f * (1.0 - sa_f);
                            if out_a > 1e-4 {
                                for c in 0..3 {
                                    let sc = g.data[src_idx + c] as f32 / 255.0;
                                    let dc = bitmap[dst_idx + c] as f32 / 255.0;
                                    let out_c = (sc * sa_f + dc * da_f * (1.0 - sa_f)) / out_a;
                                    bitmap[dst_idx + c] =
                                        (out_c.clamp(0.0, 1.0) * 255.0).round() as u8;
                                }
                            }
                            bitmap[dst_idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
                        }
                    } else {
                        // Monochrome tinted glyphs share RGB = color_u8; composite coverage cleanly
                        let out_a = (sa as u16 + da as u16 - ((sa as u16 * da as u16) / 255))
                            .min(255) as u8;
                        bitmap[dst_idx] = g.data[src_idx];
                        bitmap[dst_idx + 1] = g.data[src_idx + 1];
                        bitmap[dst_idx + 2] = g.data[src_idx + 2];
                        bitmap[dst_idx + 3] = out_a;
                    }
                }
            }
        }

        let tex_id = self
            .compositor
            .upload_rgba8(device, queue, &run.id, box_w_px, box_h_px, &bitmap);
        self.text_textures.insert(
            key,
            (Some((tex_id, box_w_px, box_h_px)), self.cache_frame_tick),
        );
        Some(
            UiTexturedQuad::textured(
                run.z_index,
                [snapped_x, snapped_y, box_w_px as f32, box_h_px as f32],
                tex_id,
            )
            .with_rotation_deg(run.rotation_deg),
        )
    }
}

pub(super) fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    texture
}
