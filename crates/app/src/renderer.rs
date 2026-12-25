//! `winit` desktop window + `wgpu`/`FrameCompositor` UI/video/shader compositing,
//! AccessKit tree bridging, Win32 subclass hit-test sync, and `--headless-snapshot` PNG export.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accesskit::{Action, ActionData, ActionRequest};
use accesskit_winit::Adapter as AccessKitAdapter;
use hybrid_core::binary_resolver::BinarySearchPaths;
use hybrid_shaders::{
    BlurRequests, EffectInstanceConfig, FrameCompositor, GpuContext, OutputColorMode, SceneSource,
    SdfGlassRect, ThemeMode, UiSampleMode, UiTextureId, UiTexturedQuad, VideoFitMode,
    VideoFrameTransform, WelcomeBackgroundKind,
};
use hybrid_ui::fonts::{FontRole, TextEngine};
use hybrid_ui::icons::{SvgRasterizer, SvgVariant};
use hybrid_ui::primitives::{
    CursorHint, HitRegion, HitTarget, RectPx, TextAlign, UiFrameOutput, UiTextRun,
};
use hybrid_ui::state::{
    BgControlInputType, CarouselMode, DropdownKind, ModalId, RecordingIndicatorMode, ToastItem,
    ToastKind, UiState, WindowMaximizeState, BG_CONTROLS_CATALOG, PLAYLIST_ITEM_HEIGHT,
};
use hybrid_ui::svg_catalog::SvgId;
use hybrid_ui::tokens::ZIndex;
use hybrid_ui::HybridUi;
use hybrid_win32_shell::{
    apply_null_brush, extract_hwnd_from_winit, DipRect, DisplaySleepInhibitor, ShellWindowEvent,
    SingleInstanceServer, ThemeMode as ShellThemeMode, WindowSubclass,
};
use tokio::runtime::Runtime;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use crate::cli::{AppCliArgs, HeadlessSnapshotOptions, SnapshotOverlayKind};
use crate::input::{
    build_combo_string, classify_dropped_files, DroppedFilesPlan, InputAction, InputContext,
    InputController, KeyModifiers,
};
use crate::media_bridge::{FocusedTextField, MediaBridge};
use crate::network_monitor::{has_online_network_adapter, spawn_network_change_listener_with_wake};
use crate::perf_probe;

#[inline]
fn rect_arr(r: RectPx) -> [f32; 4] {
    [r.x, r.y, r.width, r.height]
}

fn to_shell_theme(theme: ThemeMode) -> ShellThemeMode {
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
                let b = slot.brightness.clamp(0.0, 1.0);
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

fn upload_rgba_texture(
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
        ui_state.center_play_visible = false;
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

/// Custom event loop messages routed through `winit::event_loop::EventLoopProxy`.
#[derive(Debug)]
pub enum AppUserEvent {
    Wake,
    SingleInstanceArgs(Vec<String>),
    Shell(ShellWindowEvent),
    AccessKit(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for AppUserEvent {
    fn from(ev: accesskit_winit::Event) -> Self {
        Self::AccessKit(ev)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SurfaceHdrNegotiation {
    format: wgpu::TextureFormat,
    color_space: wgpu::SurfaceColorSpace,
    output_mode: OutputColorMode,
    sdr_white_nits: f32,
    peak_nits: Option<f32>,
}

fn negotiate_surface_color_config(
    caps: &wgpu::SurfaceCapabilities,
    adapter_info: &wgpu::AdapterInfo,
    hdr_info: &wgpu::DisplayHdrInfo,
) -> SurfaceHdrNegotiation {
    let display_hdr_active = hdr_info.coarse.and_then(|c| c.high_dynamic_range) == Some(true);
    let sdr_white_nits = hdr_info
        .luminance
        .and_then(|l| l.sdr_white_nits)
        .filter(|v| v.is_finite() && *v >= 80.0)
        .unwrap_or(203.0);
    let peak_nits = hdr_info
        .luminance
        .and_then(|l| l.max_nits)
        .filter(|v| v.is_finite() && *v >= 100.0);

    let is_dx12_hw = adapter_info.backend == wgpu::Backend::Dx12
        && adapter_info.device_type != wgpu::DeviceType::Cpu;

    if is_dx12_hw && display_hdr_active {
        if caps
            .color_spaces(wgpu::TextureFormat::Rgb10a2Unorm)
            .contains(wgpu::SurfaceColorSpaces::BT2100_PQ)
        {
            return SurfaceHdrNegotiation {
                format: wgpu::TextureFormat::Rgb10a2Unorm,
                color_space: wgpu::SurfaceColorSpace::Bt2100Pq,
                output_mode: OutputColorMode::Hdr10Pq,
                sdr_white_nits,
                peak_nits,
            };
        }
        if caps
            .color_spaces(wgpu::TextureFormat::Rgba16Float)
            .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        {
            return SurfaceHdrNegotiation {
                format: wgpu::TextureFormat::Rgba16Float,
                color_space: wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
                output_mode: OutputColorMode::ScRgbLinear,
                sdr_white_nits,
                peak_nits,
            };
        }
    }

    let prefer_10bit_sdr = is_dx12_hw && caps.formats.contains(&wgpu::TextureFormat::Rgb10a2Unorm);
    let format = if prefer_10bit_sdr {
        wgpu::TextureFormat::Rgb10a2Unorm
    } else {
        caps.formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
    };
    SurfaceHdrNegotiation {
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        output_mode: OutputColorMode::Sdr,
        sdr_white_nits,
        peak_nits,
    }
}

fn sync_mpv_hdr_options(
    mpv: &hybrid_mpv_engine::MpvClient,
    neg: SurfaceHdrNegotiation,
    _effective_10bit: bool,
) {
    // Keep tone-mapping/dithering at mpv defaults to match the Electron oracle; only
    // target primaries/transfer/peak are set for the negotiated HDR surface.
    match neg.output_mode {
        OutputColorMode::Hdr10Pq => {
            let _ = mpv.set_property_string("target-prim", "bt.2020");
            let _ = mpv.set_property_string("target-trc", "pq");
            if let Some(peak) = neg.peak_nits {
                let _ = mpv.set_property_string("target-peak", &format!("{}", peak.round() as u32));
            }
        }
        OutputColorMode::ScRgbLinear => {
            let _ = mpv.set_property_string("target-prim", "bt.709");
            let _ = mpv.set_property_string("target-trc", "linear");
        }
        OutputColorMode::Sdr => {
            let _ = mpv.set_property_string("target-prim", "auto");
            let _ = mpv.set_property_string("target-trc", "auto");
        }
    }
}

fn refresh_surface_hdr_if_needed(
    st: &mut DesktopSurfaceState,
    bridge: &mut MediaBridge,
) -> (bool, bool) {
    let caps = st.surface.get_capabilities(&st.adapter);
    let adapter_info = st.adapter.get_info();
    let hdr_info = st.surface.display_hdr_info(&st.adapter);
    let next_neg = negotiate_surface_color_config(&caps, &adapter_info, &hdr_info);
    let format_changed = next_neg.format != st.surface_config.format;
    if format_changed {
        let dpr = st.window.scale_factor().max(0.5) as f32;
        let logical_w = ((st.surface_config.width as f32) / dpr).round().max(320.0) as u32;
        let logical_h = ((st.surface_config.height as f32) / dpr).round().max(240.0) as u32;
        let Ok(mut rebuilt) = UiGpuBridge::new(
            &st.device,
            &st.queue,
            next_neg.format,
            st.surface_config.width.max(1),
            st.surface_config.height.max(1),
            EffectInstanceConfig {
                width: logical_w,
                height: logical_h,
                dpr,
                ..EffectInstanceConfig::default()
            },
        ) else {
            return (false, false);
        };
        rebuilt
            .compositor
            .set_output_color_space(next_neg.output_mode, next_neg.sdr_white_nits);
        st.gpu_bridge = rebuilt;
        st.uploaded_image_sources.clear();
        if !bridge.ui.gridmotion_custom_pictures.is_empty() {
            bridge.gridmotion_pictures_gen = bridge.gridmotion_pictures_gen.wrapping_add(1);
        }
        st.surface_config.format = next_neg.format;
        st.surface_config.color_space = next_neg.color_space;
        st.hdr_negotiation = next_neg;
        bridge.hdr_output = next_neg.output_mode != OutputColorMode::Sdr;
        if let Some(mpv) = &bridge.mpv {
            sync_mpv_hdr_options(mpv, next_neg, st.last_dx_10bit);
        }
        return (true, true);
    }
    let changed = next_neg.color_space != st.surface_config.color_space
        || next_neg.output_mode != st.hdr_negotiation.output_mode
        || (next_neg.sdr_white_nits - st.hdr_negotiation.sdr_white_nits).abs() > 0.5
        || next_neg.peak_nits != st.hdr_negotiation.peak_nits;
    if !changed {
        return (false, false);
    }
    let needs_reconfigure = next_neg.color_space != st.surface_config.color_space;
    st.surface_config.color_space = next_neg.color_space;
    st.hdr_negotiation = next_neg;
    st.gpu_bridge
        .compositor
        .set_output_color_space(next_neg.output_mode, next_neg.sdr_white_nits);
    bridge.hdr_output = next_neg.output_mode != OutputColorMode::Sdr;
    if let Some(mpv) = &bridge.mpv {
        sync_mpv_hdr_options(mpv, next_neg, st.last_dx_10bit);
    }
    (true, needs_reconfigure)
}

fn resize_idle_dx_bridge(st: &DesktopSurfaceState, width: u32, height: u32) {
    if let Some(dx) = &st.dx_bridge {
        let max_dim = st.device.limits().max_texture_dimension_2d.clamp(1, 16384);
        if let Some((tw, th)) = hybrid_mpv_engine::clamp_dx_dimensions(width, height, max_dim) {
            dx.resize(tw, th);
        }
    }
}

struct DesktopSurfaceState {
    // Drop dx_bridge (which holds Arc<Window> in its callback) and GPU resources
    // before subclass and window teardown.
    dx_bridge: Option<hybrid_mpv_engine::DxBridge>,
    last_dx_video_dims: Option<(u32, u32)>,
    last_dx_10bit: bool,
    hdr_negotiation: SurfaceHdrNegotiation,
    last_frame_output: Option<UiFrameOutput>,
    uploaded_image_sources: HashMap<String, String>,
    gpu_bridge: UiGpuBridge,
    accesskit: AccessKitAdapter,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    adapter: wgpu::Adapter,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    subclass: WindowSubclass,
    window: Arc<Window>,
}

#[derive(Debug, Clone, Copy)]
struct PlaylistRowDragState {
    orig_idx: usize,
    start_x: f32,
    start_y: f32,
    grab_offset_y: f32,
    from_handle: bool,
    active: bool,
}

struct DesktopApp {
    rt: Arc<Runtime>,
    cli: AppCliArgs,
    bridge: MediaBridge,
    input: InputController,
    ui_engine: HybridUi,
    proxy: EventLoopProxy<AppUserEvent>,
    single_instance: Option<SingleInstanceServer>,
    sleep_inhibitor: DisplaySleepInhibitor,
    state: Option<DesktopSurfaceState>,
    network_rx: std::sync::mpsc::Receiver<()>,
    last_network_online: bool,
    mods: ModifiersState,
    cursor_dip: (f32, f32),
    mouse_down: bool,
    active_slider_drag: Option<(HitTarget, RectPx)>,
    playlist_resize_drag: Option<(f32, f32)>,
    playlist_row_drag: Option<PlaylistRowDragState>,
    last_left_release: Option<(Instant, (f32, f32))>,
    last_mini_drag_press: Option<(Instant, (f32, f32))>,
    suppress_next_left_release: bool,
    pending_video_click: Option<Instant>,
    pending_drop_paths: Vec<PathBuf>,
    drop_flush_at: Option<Instant>,
    pending_companion_subtitles: Vec<PathBuf>,
    companion_subtitle_flush_at: Option<Instant>,
    started_at: Instant,
    last_tick: Instant,
    last_shell_theme: ThemeMode,
    last_window_title: String,
    last_gridmotion_gen: u64,
    last_auto_hide: bool,
    window_focused: bool,
    last_ime_allowed: bool,
    fatal_tdr_notified: bool,
    ui_dirty: bool,
}

impl DesktopApp {
    fn cancel_active_playlist_drag(&mut self) {
        self.playlist_resize_drag = None;
        self.playlist_row_drag = None;
        self.bridge.ui.playlist.resizing = false;
        self.bridge.ui.playlist.clear_drag();
    }

    fn begin_playlist_drag_if_hit(&mut self, region: &HitRegion) -> bool {
        if region.target == HitTarget::PlaylistResizeHandle {
            let cur_w = self
                .bridge
                .ui
                .playlist
                .effective_width(self.bridge.ui.viewport_w);
            self.playlist_resize_drag = Some((self.cursor_dip.0, cur_w));
            self.bridge.ui.playlist.resizing = true;
            return true;
        }
        if let HitTarget::PlaylistDragHandle(orig_idx) | HitTarget::PlaylistRow(orig_idx) =
            &region.target
        {
            let grab_offset_y = (self.cursor_dip.1 - region.rect.y).clamp(0.0, 39.0);
            self.playlist_row_drag = Some(PlaylistRowDragState {
                orig_idx: *orig_idx,
                start_x: self.cursor_dip.0,
                start_y: self.cursor_dip.1,
                grab_offset_y,
                from_handle: matches!(region.target, HitTarget::PlaylistDragHandle(_)),
                active: false,
            });
            return true;
        }
        false
    }

    fn update_playlist_drag_at_cursor(&mut self) -> bool {
        if let Some((start_x, start_w)) = self.playlist_resize_drag {
            let next_w = start_w + (start_x - self.cursor_dip.0);
            self.bridge
                .ui
                .playlist
                .clamp_width(next_w, self.bridge.ui.viewport_w);
            return true;
        }
        if let Some(mut drag) = self.playlist_row_drag {
            let dy = self.cursor_dip.1 - drag.start_y;
            let dx = self.cursor_dip.0 - drag.start_x;
            let threshold = if drag.from_handle { 2.0 } else { 5.0 };
            if !drag.active && dy.hypot(dx) >= threshold {
                drag.active = true;
                let filtered = self.bridge.ui.playlist.filtered_items();
                let init_pos = filtered
                    .iter()
                    .position(|(orig, _)| *orig == drag.orig_idx)
                    .unwrap_or(0);
                self.bridge.ui.playlist.drag_orig_idx = Some(drag.orig_idx);
                self.bridge.ui.playlist.drag_target_vis_pos = Some(init_pos);
                self.bridge.ui.playlist.drag_grab_offset_y = drag.grab_offset_y;
                self.bridge.ui.playlist.drag_pointer_y = self.cursor_dip.1;
                self.playlist_row_drag = Some(drag);
            }
            if drag.active {
                let list_y = 138.0;
                let list_h = (self.bridge.ui.viewport_h - list_y - 36.0).max(40.0);
                self.bridge.ui.playlist.drag_pointer_y = self.cursor_dip.1;

                let total = self.bridge.ui.playlist.filtered_items().len();
                let max_scroll = ((total as f32) * PLAYLIST_ITEM_HEIGHT - list_h).max(0.0);
                if max_scroll > 0.0 {
                    if self.cursor_dip.1 < list_y + 28.0 {
                        self.bridge.ui.playlist.scroll_top_px =
                            (self.bridge.ui.playlist.scroll_top_px - 8.0).clamp(0.0, max_scroll);
                    } else if self.cursor_dip.1 > list_y + list_h - 28.0 {
                        self.bridge.ui.playlist.scroll_top_px =
                            (self.bridge.ui.playlist.scroll_top_px + 8.0).clamp(0.0, max_scroll);
                    }
                }

                let pointer_content_y = (self.cursor_dip.1 - list_y)
                    + self.bridge.ui.playlist.scroll_top_px
                    + (PLAYLIST_ITEM_HEIGHT * 0.5 - drag.grab_offset_y);
                let target_pos =
                    (pointer_content_y / PLAYLIST_ITEM_HEIGHT).floor().max(0.0) as usize;
                self.bridge.ui.playlist.set_drag_target_pos(target_pos);
                return true;
            }
        }
        false
    }

    fn finish_playlist_drag(&mut self) -> bool {
        if !self.bridge.ui.playlist.open {
            if self.playlist_resize_drag.is_some() || self.playlist_row_drag.is_some() {
                self.cancel_active_playlist_drag();
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                }
                return true;
            }
            return false;
        }
        if self.playlist_resize_drag.take().is_some() {
            self.bridge.ui.playlist.resizing = false;
            self.bridge.persist_playlist_width();
            self.ui_dirty = true;
            if let Some(st) = &self.state {
                st.window.set_cursor(CursorIcon::Default);
                st.window.request_redraw();
            }
            return true;
        }
        if let Some(drag) = self.playlist_row_drag.take() {
            if drag.active {
                if let Some((from_orig, to_orig)) =
                    self.bridge.ui.playlist.resolve_drag_destination()
                {
                    let len = self.bridge.ui.playlist.items.len();
                    let mut old_offsets = self.bridge.ui.playlist.row_offsets_y.clone();
                    old_offsets.resize(len, 0.0);
                    if from_orig < len && to_orig < len && from_orig != to_orig {
                        let moved_off = old_offsets.remove(from_orig);
                        old_offsets.insert(to_orig, moved_off);
                    }
                    self.bridge.reorder_playlist_item(from_orig, to_orig);
                    self.bridge.ui.playlist.row_offsets_y = old_offsets;
                }
                self.bridge.ui.playlist.clear_drag();
                self.pending_video_click = None;
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                    st.window.request_redraw();
                }
                return true;
            }
        }
        false
    }

    fn current_input_context(&self) -> InputContext {
        let (x, y) = self.cursor_dip;
        let hover_target = self
            .state
            .as_ref()
            .and_then(|s| s.last_frame_output.as_ref())
            .and_then(|f| self.ui_engine.hit_test(f, x, y))
            .map(|r| r.target.clone());
        let hovering_controls = hover_target.as_ref().is_some_and(|t| {
            !matches!(
                t,
                HitTarget::ModalBackdrop
                    | HitTarget::DropdownBackdrop
                    | HitTarget::SinglePreviewOpenFolder
                    | HitTarget::CarouselPrev
                    | HitTarget::CarouselNext
                    | HitTarget::CarouselConfirm
                    | HitTarget::CarouselClose
                    | HitTarget::RecordingOpenFolder
            )
        });
        let in_wheel_exclusion_zone = hover_target.is_some();

        let is_fs = self
            .state
            .as_ref()
            .is_some_and(|s| s.subclass.is_fullscreen());

        InputContext {
            has_active_media: !self.bridge.ui.welcome_active || self.bridge.current_file.is_some(),
            is_playing: self.bridge.ui.playing,
            is_fullscreen: is_fs,
            mini_player: self.bridge.ui.mini_player,
            prevent_exit_fullscreen: self.bridge.prevent_exit_fullscreen,
            is_locked: self.bridge.ui.locked,
            modal_open: self.bridge.ui.active_modal.is_some(),
            bg_accordion_open: self.bridge.ui.bg_accordion_open,
            dropdown_open: self.bridge.ui.active_dropdown.is_some()
                || self.bridge.ui.active_color_picker.is_some(),
            playlist_open: self.bridge.ui.playlist.open,
            text_input_focused: self.bridge.focused_input.is_some(),
            recording_shortcut: self.bridge.ui.recording_shortcut_id.is_some(),
            carousel_open: matches!(
                self.bridge.ui.carousel_mode,
                CarouselMode::DeleteCarousel | CarouselMode::RestoreCarousel
            ),
            carousel_restore_mode: self.bridge.ui.carousel_mode == CarouselMode::RestoreCarousel,
            hovering_controls,
            dragging_slider: self.active_slider_drag.is_some(),
            in_wheel_exclusion_zone,
            mouse_button_down: self.mouse_down,
            interactive_control_focused: self
                .bridge
                .ui
                .focused_target
                .as_ref()
                .is_some_and(is_interactive_control_for_space),
        }
    }

    fn clear_mini_player_overlays(&mut self, entering: bool) {
        self.bridge.ui.active_dropdown = None;
        self.bridge.ui.dropdown_scroll_y = 0.0;
        self.last_mini_drag_press = None;
        self.pending_video_click = None;
        if entering {
            self.cancel_active_playlist_drag();
            if self.bridge.ui.playlist.open {
                self.bridge.toggle_playlist();
            }
            self.bridge.ui.active_color_picker = None;
            self.bridge.ui.bg_accordion_open = false;
            self.bridge.ui.carousel_mode = CarouselMode::Hidden;
            if self.bridge.ui.active_modal.is_some() {
                self.bridge.ui.close_modals();
            }
            self.bridge.focused_input = None;
        }
    }

    fn set_mini_player(&mut self, enabled: bool) {
        if enabled && self.bridge.ui.welcome_active {
            return;
        }
        if let Some(st) = &self.state {
            match st.subclass.set_mini_player(enabled) {
                Ok(actual) => {
                    self.bridge.ui.mini_player = actual;
                    self.clear_mini_player_overlays(actual);
                }
                Err(err) => {
                    eprintln!("[hybrid-app] set_mini_player({enabled}) failed: {err}");
                    self.bridge.ui.mini_player = st.subclass.is_mini_player();
                }
            }
        } else {
            self.bridge.ui.mini_player = enabled;
            self.clear_mini_player_overlays(enabled);
        }
        self.sync_window_maximize_state();
        self.ui_dirty = true;
    }

    fn exit_mini_player_to_fullscreen(&mut self) {
        if let Some(st) = &self.state {
            match st.subclass.exit_mini_player_to_fullscreen() {
                Ok(_) => {
                    let is_mini = st.subclass.is_mini_player();
                    self.bridge.ui.mini_player = is_mini;
                    if !is_mini {
                        self.clear_mini_player_overlays(false);
                    }
                }
                Err(err) => {
                    eprintln!("[hybrid-app] exit_mini_player_to_fullscreen failed: {err}");
                    self.bridge.ui.mini_player = st.subclass.is_mini_player();
                }
            }
        } else {
            self.bridge.ui.mini_player = false;
            self.clear_mini_player_overlays(false);
        }
        self.sync_window_maximize_state();
        self.ui_dirty = true;
    }

    fn dispatch_input_actions(&mut self, actions: Vec<InputAction>, event_loop: &ActiveEventLoop) {
        for action in actions {
            match action {
                InputAction::ShortcutAction(id) => match id.as_str() {
                    "toggle-mini-player" => {
                        self.set_mini_player(!self.bridge.ui.mini_player);
                    }
                    "toggle-fullscreen" => {
                        if self.bridge.ui.mini_player {
                            self.exit_mini_player_to_fullscreen();
                        } else {
                            if let Some(st) = &self.state {
                                let next = !st.subclass.is_fullscreen();
                                let _ = st.subclass.set_fullscreen(next);
                            }
                            self.sync_window_maximize_state();
                            self.ui_dirty = true;
                        }
                    }
                    "exit-fullscreen" => {
                        if self.bridge.ui.mini_player {
                            self.set_mini_player(false);
                        } else {
                            if let Some(st) = &self.state {
                                let _ = st.subclass.set_fullscreen(false);
                            }
                            self.sync_window_maximize_state();
                            self.ui_dirty = true;
                        }
                    }
                    "quit" => {
                        self.bridge.shutdown_for_exit();
                        event_loop.exit();
                    }
                    other => self.bridge.execute_shortcut_action(other),
                },
                InputAction::TakeSingleScreenshot => self.bridge.take_single_screenshot(None),
                InputAction::TakePngScreenshot => {
                    self.bridge
                        .take_single_screenshot(Some(hybrid_mpv_engine::ScreenshotFormat::Png));
                }
                InputAction::StartBurstCapture => self.bridge.start_burst_capture(),
                InputAction::StopBurstCapture => self.bridge.stop_burst_capture(),
                InputAction::BurstTickCapture => self.bridge.burst_tick_frame(),
                InputAction::CarouselNavigate(dir) => self.bridge.navigate_carousel(dir),
                InputAction::CarouselClose => {
                    self.bridge.ui.carousel_mode = CarouselMode::Hidden;
                }
                InputAction::CarouselConfirmAction => self.bridge.confirm_carousel_action(),
                InputAction::DismissModalOrPopover => {
                    if self.bridge.ui.active_dropdown.is_some() {
                        self.bridge.ui.active_dropdown = None;
                    } else if self.bridge.ui.active_color_picker.is_some() {
                        self.bridge.ui.active_color_picker = None;
                    } else if self.bridge.ui.bg_accordion_open {
                        self.bridge.ui.bg_accordion_open = false;
                        self.bridge.ui.anim.trigger_bg_accordion_out();
                    } else if self.bridge.ui.active_modal.is_some() {
                        self.bridge.ui.close_modals_animated();
                    }
                    self.bridge.focused_input = None;
                }
                InputAction::TogglePlaylistDrawer => {
                    self.cancel_active_playlist_drag();
                    self.bridge.toggle_playlist();
                }
                InputAction::ExitMiniPlayer => self.set_mini_player(false),
                InputAction::ExitFullscreen => {
                    if self.bridge.ui.mini_player {
                        self.set_mini_player(false);
                    } else if let Some(st) = &self.state {
                        if st.subclass.is_fullscreen() {
                            log_fullscreen_event(
                                "exit",
                                "reason=escape_or_shortcut",
                                &self.bridge.user_data_dir,
                            );
                            let _ = st.subclass.set_fullscreen(false);
                        }
                    }
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                }
                InputAction::AdjustVolumeDelta(step) => self.bridge.adjust_volume(step),
            }
            // Cancel any active playlist drag if an action (e.g. P, L, M, Esc) closed the sidebar.
            if !self.bridge.ui.playlist.open
                && (self.playlist_resize_drag.is_some() || self.playlist_row_drag.is_some())
            {
                self.cancel_active_playlist_drag();
                if let Some(st) = &self.state {
                    st.window.set_cursor(CursorIcon::Default);
                }
            }
        }
    }

    fn handle_hit_action(
        &mut self,
        target: &HitTarget,
        rect: Option<RectPx>,
        pointer_dip: Option<(f32, f32)>,
        event_loop: &ActiveEventLoop,
    ) {
        match target {
            HitTarget::TitlebarMinimize => {
                if let Some(st) = &self.state {
                    st.subclass.minimize();
                }
            }
            HitTarget::TitlebarMaximize => {
                if let Some(st) = &self.state {
                    if st.subclass.is_fullscreen() {
                        let _ = st.subclass.exit_fullscreen_to_windowed();
                    } else {
                        st.subclass.toggle_maximize();
                    }
                }
                self.sync_window_maximize_state();
                self.ui_dirty = true;
            }
            HitTarget::TitlebarClose => {
                self.bridge.shutdown_for_exit();
                event_loop.exit();
            }
            HitTarget::MiniPlayerToggle => {
                self.set_mini_player(!self.bridge.ui.mini_player);
            }
            HitTarget::MiniPlayerRewind10 => {
                let step = self.bridge.ui.seek_step_secs as f64;
                self.bridge.seek_relative(-step);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerForward10 => {
                let step = self.bridge.ui.seek_step_secs as f64;
                self.bridge.seek_relative(step);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerScreenshot => {
                self.bridge.take_single_screenshot(None);
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerDeleteScreenshot => {
                self.bridge.delete_latest_screenshot();
                self.ui_dirty = true;
            }
            HitTarget::MiniPlayerRestoreScreenshot => {
                self.bridge.restore_latest_screenshot();
                self.ui_dirty = true;
            }
            HitTarget::SubtitlesButton if self.bridge.ui.mini_player => {
                self.bridge
                    .toggle_dropdown(DropdownKind::MiniPlayerSubtitles);
                self.ui_dirty = true;
            }
            HitTarget::FullscreenToggle => {
                if self.bridge.ui.mini_player {
                    log_fullscreen_event(
                        "toggle",
                        "target_fullscreen=true (from_mini_player)",
                        &self.bridge.user_data_dir,
                    );
                    self.exit_mini_player_to_fullscreen();
                } else {
                    if let Some(st) = &self.state {
                        let next = !st.subclass.is_fullscreen();
                        log_fullscreen_event(
                            "toggle",
                            &format!("target_fullscreen={next}"),
                            &self.bridge.user_data_dir,
                        );
                        let _ = st.subclass.set_fullscreen(next);
                    }
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                }
            }
            other => {
                if let (Some(r), Some((px, py))) = (rect, pointer_dip) {
                    let rx = if r.width > 0.0 {
                        ((px - r.x) / r.width).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let ry = if r.height > 0.0 {
                        ((py - r.y) / r.height).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    self.bridge.apply_hit_with_ratio(other, Some(rx), Some(ry));
                } else {
                    self.bridge.handle_hit_target(other);
                }
                if matches!(
                    other,
                    HitTarget::ShortcutResetOne(_) | HitTarget::ShortcutResetAll
                ) {
                    self.input
                        .shortcuts
                        .apply_custom_shortcuts(&self.bridge.ui.custom_shortcuts);
                } else if matches!(
                    other,
                    HitTarget::SettingsMouseScreenshotSelect | HitTarget::DropdownOption(_)
                ) {
                    self.input
                        .shortcuts
                        .set_screenshot_mouse_button(self.bridge.ui.screenshot_mouse_button);
                }
                if self.bridge.quit_requested {
                    event_loop.exit();
                }
            }
        }
    }

    fn sync_window_maximize_state(&mut self) {
        if let Some(st) = &self.state {
            self.bridge.ui.mini_player = st.subclass.is_mini_player();
            self.bridge.ui.window_maximize_state = if st.subclass.is_fullscreen() {
                WindowMaximizeState::Fullscreen
            } else if st.subclass.is_maximized() {
                WindowMaximizeState::Maximized
            } else {
                WindowMaximizeState::Restored
            };
        }
    }

    fn render_frame(&mut self) {
        perf_probe::note_ui_frame();
        let rf_started = Instant::now();
        self.sync_window_maximize_state();
        if self.bridge.ui.mini_player && self.bridge.ui.welcome_active {
            self.set_mini_player(false);
        }
        let Some(st) = &mut self.state else {
            return;
        };

        let dpr = st.window.scale_factor() as f32;
        let size = st.window.inner_size();
        self.bridge.ui.viewport_w = (size.width as f32 / dpr).max(240.0);
        self.bridge.ui.viewport_h = (size.height as f32 / dpr).max(140.0);
        self.bridge.ui.dpr = dpr;

        if self.bridge.ui.theme != self.last_shell_theme {
            let _ = st.subclass.set_theme(to_shell_theme(self.bridge.ui.theme));
            self.last_shell_theme = self.bridge.ui.theme;
        }
        if self.bridge.ui.window_title != self.last_window_title {
            st.window.set_title(&self.bridge.ui.window_title);
            self.last_window_title = self.bridge.ui.window_title.clone();
        }

        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.1);
        self.last_tick = now;
        let elapsed = now.duration_since(self.started_at).as_secs_f64();

        let _ = self.bridge.ui.step_animations(dt);

        let custom_pics_dirty = self.last_gridmotion_gen != self.bridge.gridmotion_pictures_gen;
        if custom_pics_dirty {
            self.last_gridmotion_gen = self.bridge.gridmotion_pictures_gen;
        }
        st.gpu_bridge.sync_welcome_effects(
            &st.device,
            &st.queue,
            &self.bridge.ui,
            &self.bridge.gridmotion_custom_pictures,
            custom_pics_dirty,
        );
        st.gpu_bridge
            .compositor
            .graph
            .effects
            .set_quality(self.bridge.ui.welcome_quality);

        self.bridge.ui.focused_text_field = self.bridge.focused_input;
        let frame = self.ui_engine.build_frame(&self.bridge.ui);
        if self.bridge.ui.active_modal.is_some() && self.bridge.ui.focused_target.is_none() {
            if let Some(first) = collect_modal_focusables(&frame).into_iter().next() {
                self.bridge.ui.focused_target = Some(first);
            }
        }
        sync_hit_test_regions(&st.subclass, &frame);

        let a11y_dpr = dpr as f64;
        st.accesskit
            .update_if_active(|| scale_a11y_tree_for_window(&frame.a11y_tree, a11y_dpr));

        if !self.bridge.ui.paused_frame_visible {
            if let Some(key) = st
                .uploaded_image_sources
                .keys()
                .find(|key| key.starts_with("paused-frame:"))
                .cloned()
            {
                st.uploaded_image_sources.remove(&key);
                st.gpu_bridge.remove_image(&key);
            }
        }

        let cur_file_prefix = format!("{}|", self.bridge.current_file.as_deref().unwrap_or(""));
        let keep_latest_hover = self.bridge.ui.hover_thumb_has_frame
            && self.bridge.ui.hover_thumb_norm.is_some()
            && st
                .uploaded_image_sources
                .get("hover-thumb:latest")
                .is_some_and(|prev| prev.starts_with(&cur_file_prefix));
        if !keep_latest_hover
            && st
                .uploaded_image_sources
                .remove("hover-thumb:latest")
                .is_some()
        {
            st.gpu_bridge.remove_image("hover-thumb:latest");
        }

        let upload_and_track = |gpu_bridge: &mut UiGpuBridge,
                                uploaded_sources: &mut HashMap<String, String>,
                                device: &wgpu::Device,
                                queue: &wgpu::Queue,
                                key: &str,
                                src_id: String,
                                w: u32,
                                h: u32,
                                rgba: &[u8]| {
            let evicted = gpu_bridge.set_image_rgba(device, queue, key, w, h, rgba);
            for k in evicted {
                uploaded_sources.remove(&k);
            }
            uploaded_sources.insert(key.to_string(), src_id);
        };

        for slot in &frame.image_slots {
            if let Some(generation_str) = slot.key.strip_prefix("paused-frame:") {
                let source_id = format!("paused-frame:{generation_str}");
                let needs_upload = !st.gpu_bridge.has_image(&slot.key)
                    || st
                        .uploaded_image_sources
                        .get(&slot.key)
                        .is_none_or(|previous| previous != &source_id);
                if needs_upload {
                    if let Some((width, height, rgba)) = self.bridge.paused_frame_data.as_ref() {
                        upload_and_track(
                            &mut st.gpu_bridge,
                            &mut st.uploaded_image_sources,
                            &st.device,
                            &st.queue,
                            &slot.key,
                            source_id,
                            *width,
                            *height,
                            rgba,
                        );
                    }
                }
            } else if let Some(norm_str) = slot.key.strip_prefix("hover-thumb:") {
                if let Ok(norm) = norm_str.parse::<f32>() {
                    let src_id = format!(
                        "{}|{}",
                        self.bridge.current_file.as_deref().unwrap_or(""),
                        norm_str
                    );
                    let needs_upload = !st.gpu_bridge.has_image(&slot.key)
                        || st
                            .uploaded_image_sources
                            .get(&slot.key)
                            .is_none_or(|prev| prev != &src_id);
                    let needs_latest = !st.gpu_bridge.has_image("hover-thumb:latest")
                        || st
                            .uploaded_image_sources
                            .get("hover-thumb:latest")
                            .is_none_or(|prev| prev != &src_id);
                    if needs_upload || needs_latest {
                        let thumb_norm = self.bridge.ui.hover_thumb_norm.unwrap_or(norm);
                        if let Some((w, h, rgba)) = self.bridge.get_seek_thumbnail_rgba(thumb_norm)
                        {
                            if needs_upload {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    &slot.key,
                                    src_id.clone(),
                                    *w,
                                    *h,
                                    rgba,
                                );
                            }
                            if needs_latest {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    "hover-thumb:latest",
                                    src_id,
                                    *w,
                                    *h,
                                    rgba,
                                );
                            }
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("screenshot-deleted:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .deleted_screenshot_stack
                        .get(idx)
                        .map(|r| r.staged_path.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_screenshot_rgba(&slot.key, idx, true)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        } else {
                            st.gpu_bridge.remove_image(&slot.key);
                            st.uploaded_image_sources.remove(&slot.key);
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("screenshot:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .session_screenshots
                        .get(idx)
                        .map(|s| s.file_path.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_screenshot_rgba(&slot.key, idx, false)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        } else {
                            st.gpu_bridge.remove_image(&slot.key);
                            st.uploaded_image_sources.remove(&slot.key);
                        }
                    }
                }
            } else if let Some(rest) = slot.key.strip_prefix("carousel:") {
                if let Some((idx_str, _)) = rest.split_once(':') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        let restore_mode =
                            self.bridge.ui.carousel_mode == CarouselMode::RestoreCarousel;
                        let path_id = if restore_mode {
                            self.bridge
                                .deleted_screenshot_stack
                                .get(idx)
                                .map(|r| r.staged_path.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        } else {
                            self.bridge
                                .session_screenshots
                                .get(idx)
                                .map(|s| s.file_path.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        };
                        let needs_upload = !path_id.is_empty()
                            && (!st.gpu_bridge.has_image(&slot.key)
                                || st
                                    .uploaded_image_sources
                                    .get(&slot.key)
                                    .is_none_or(|prev| prev != &path_id));
                        if needs_upload {
                            if let Some((w, h, rgba)) = self
                                .bridge
                                .resolve_or_request_screenshot_rgba(&slot.key, idx, restore_mode)
                            {
                                upload_and_track(
                                    &mut st.gpu_bridge,
                                    &mut st.uploaded_image_sources,
                                    &st.device,
                                    &st.queue,
                                    &slot.key,
                                    path_id,
                                    w,
                                    h,
                                    &rgba,
                                );
                            } else {
                                st.gpu_bridge.remove_image(&slot.key);
                                st.uploaded_image_sources.remove(&slot.key);
                            }
                        }
                    }
                }
            } else if let Some(idx_str) = slot.key.strip_prefix("bg-thumb:") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    let path_id = self
                        .bridge
                        .gridmotion_custom_pictures
                        .get(idx)
                        .cloned()
                        .unwrap_or_default();
                    let needs_upload = !path_id.is_empty()
                        && (!st.gpu_bridge.has_image(&slot.key)
                            || st
                                .uploaded_image_sources
                                .get(&slot.key)
                                .is_none_or(|prev| prev != &path_id));
                    if needs_upload {
                        if let Some((w, h, rgba)) = self
                            .bridge
                            .resolve_or_request_gridmotion_thumb_rgba(&slot.key, idx)
                        {
                            upload_and_track(
                                &mut st.gpu_bridge,
                                &mut st.uploaded_image_sources,
                                &st.device,
                                &st.queue,
                                &slot.key,
                                path_id,
                                w,
                                h,
                                &rgba,
                            );
                        }
                    }
                }
            }
        }

        let surf_started = Instant::now();
        let surface_tex = match st.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => tex,
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
                drop(tex);
                st.surface.configure(&st.device, &st.surface_config);
                self.ui_dirty = true;
                st.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                let cur_size = st.window.inner_size();
                if cur_size.width > 0 && cur_size.height > 0 {
                    st.surface_config.width = cur_size.width;
                    st.surface_config.height = cur_size.height;
                    st.surface.configure(&st.device, &st.surface_config);
                    st.gpu_bridge
                        .resize(&st.device, cur_size.width, cur_size.height);
                    if let Some(dx) = &st.dx_bridge {
                        dx.request_recreate();
                    }
                    self.ui_dirty = true;
                    st.window.request_redraw();
                }
                return;
            }
            _ => return,
        };
        perf_probe::phase("ui.surface", surf_started, 10_000);
        let encode_started = Instant::now();
        let target_view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        if let Some(dx) = &st.dx_bridge {
            let is_10bit_surface = matches!(
                st.surface_config.format,
                wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
            );
            let effective_10bit = is_10bit_surface && dx.is_10bit();
            if effective_10bit != st.last_dx_10bit {
                if let Some(mpv) = &self.bridge.mpv {
                    sync_mpv_hdr_options(mpv, st.hdr_negotiation, effective_10bit);
                }
                st.last_dx_10bit = effective_10bit;
            }
        }

        if let (Some(dx), Some((vw, vh))) = (&st.dx_bridge, self.bridge.video_dimensions) {
            let max_dim = st.device.limits().max_texture_dimension_2d.clamp(1, 16384);
            let (tw, th) =
                hybrid_mpv_engine::clamp_dx_dimensions(vw, vh, max_dim).unwrap_or((1, 1));
            if st.last_dx_video_dims != Some((tw, th)) {
                dx.resize(tw, th);
                st.last_dx_video_dims = Some((tw, th));
            }
        } else if self.bridge.video_dimensions.is_none() {
            st.last_dx_video_dims = None;
        }

        let acquire_started = Instant::now();
        let acquired_video = if !self.bridge.ui.welcome_active
            && !self.bridge.ui.is_audio_only
            && self.bridge.video_dimensions.is_some()
        {
            st.dx_bridge
                .as_ref()
                .and_then(|dx| dx.acquire_frame_for_submit())
        } else {
            if let Some(dx) = &st.dx_bridge {
                dx.clear_retained_frame();
            }
            None
        };
        perf_probe::phase("ui.acquire", acquire_started, 5_000);

        let main_w = hybrid_ui::layout::compute_main_viewport_width(&self.bridge.ui);
        let vp_w_norm = (main_w / self.bridge.ui.viewport_w.max(1.0)).clamp(0.01, 1.0);
        let scene_source = if let Some((ref video_frame, _)) = acquired_video {
            SceneSource::VideoViewport {
                texture_view: &video_frame.view,
                transform: VideoFrameTransform {
                    video_width: video_frame.width.max(1),
                    video_height: video_frame.height.max(1),
                    fit_mode: VideoFitMode::Contain,
                    opacity: 1.0,
                },
                viewport_norm: [0.0, 0.0, vp_w_norm, 1.0],
            }
        } else if self.bridge.ui.welcome_active {
            SceneSource::Welcome(self.bridge.ui.welcome_background)
        } else {
            SceneSource::ClearOnly
        };

        let mut encoder = st
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hybrid-main-encoder"),
            });

        st.gpu_bridge.encode_frame(
            &st.device,
            &st.queue,
            &mut encoder,
            &target_view,
            &self.bridge.ui,
            &frame,
            scene_source,
            dpr,
            elapsed,
            dt,
        );

        if let (Some(dx), Some((ref video_frame, _))) =
            (st.dx_bridge.as_ref(), acquired_video.as_ref())
        {
            dx.stage_wgpu_done_signal(video_frame);
        }

        perf_probe::phase("ui.encode", encode_started, 15_000);
        let submit_started = Instant::now();
        st.queue.submit(Some(encoder.finish()));
        perf_probe::phase("ui.submit", submit_started, 8_000);
        let present_started = Instant::now();
        st.queue.present(surface_tex);
        perf_probe::phase("ui.present", present_started, 8_000);
        perf_probe::phase("ui.frame", rf_started, 25_000);
        st.last_frame_output = Some(frame);
        self.ui_dirty = false;
    }

    fn process_drop_batch(&mut self) {
        let paths = std::mem::take(&mut self.pending_drop_paths);
        if paths.is_empty() {
            return;
        }
        let has_media = !self.bridge.ui.welcome_active || self.bridge.current_file.is_some();
        match classify_dropped_files(&paths, has_media) {
            DroppedFilesPlan::LoadSubtitlesOnly(subs) => {
                self.bridge.add_companion_subtitles(&subs);
            }
            DroppedFilesPlan::SubtitlesWithoutMedia => {
                self.bridge.push_toast(
                    ToastKind::Info,
                    "Open a video first before loading subtitles",
                );
            }
            DroppedFilesPlan::OpenMedia {
                media_files,
                companion_subtitles,
                replace_playlist,
            } => {
                if !companion_subtitles.is_empty() {
                    self.pending_companion_subtitles.extend(companion_subtitles);
                    self.companion_subtitle_flush_at =
                        Some(Instant::now() + Duration::from_millis(300));
                }
                self.bridge.open_files(&media_files, replace_playlist, true);
            }
            DroppedFilesPlan::Empty => {}
        }
        self.ui_dirty = true;
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }
}

fn load_app_window_icon() -> Option<winit::window::Icon> {
    let bytes = include_bytes!("../../../assets/icons/icon.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn is_network_media_arg(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
}

fn dropdown_meta(kind: DropdownKind, ui: &UiState) -> (HitTarget, usize) {
    match kind {
        DropdownKind::SettingsTheme => (HitTarget::SettingsThemeSelect, 3),
        DropdownKind::SettingsMotion => (HitTarget::SettingsMotionSelect, 3),
        DropdownKind::SettingsSeekStep => (HitTarget::SettingsSeekStepSelect, 3),
        DropdownKind::SettingsScreenshotFormat => (HitTarget::SettingsScreenshotFormatSelect, 3),
        DropdownKind::SettingsMouseScreenshot => (HitTarget::SettingsMouseScreenshotSelect, 4),
        DropdownKind::EqPreset => (HitTarget::EqPresetSelect, 10),
        DropdownKind::YoutubeQuality => {
            let enabled_count = ui
                .youtube_quality_options
                .iter()
                .filter(|q| {
                    !q.eq_ignore_ascii_case("loading...") && !q.eq_ignore_ascii_case("loading")
                })
                .count()
                .max(2);
            (HitTarget::YoutubeQualityButton, enabled_count)
        }
        DropdownKind::MiniPlayerSubtitles => {
            (HitTarget::SubtitlesButton, ui.subtitle_tracks.len() + 1)
        }
        DropdownKind::BgGridmotionAspectRatio => (
            HitTarget::BgControlInput("bgGridmotionAspectRatio".to_string()),
            5,
        ),
    }
}

fn dropdown_total_items(kind: DropdownKind, ui: &UiState) -> usize {
    match kind {
        DropdownKind::YoutubeQuality => ui.youtube_quality_options.len().max(2),
        DropdownKind::MiniPlayerSubtitles => ui.subtitle_tracks.len() + 1,
        _ => dropdown_meta(kind, ui).1,
    }
}

fn clamp_dropdown_scroll_to_focus(ui: &mut UiState, kind: DropdownKind, focused_idx: usize) {
    let total = dropdown_total_items(kind, ui);
    let row_h = 30.0_f32;
    let full_h = 12.0 + (total as f32) * row_h;
    let menu_h = full_h.min(240.0).min((ui.viewport_h - 48.0).max(96.0));
    let max_scroll = (full_h - menu_h).max(0.0);
    if max_scroll <= 0.5 {
        ui.dropdown_scroll_y = 0.0;
        return;
    }
    let visible_h = (menu_h - 12.0).max(row_h);
    let top = (focused_idx as f32) * row_h;
    let bottom = top + row_h;
    if top < ui.dropdown_scroll_y {
        ui.dropdown_scroll_y = top.clamp(0.0, max_scroll);
    } else if bottom > ui.dropdown_scroll_y + visible_h {
        ui.dropdown_scroll_y = (bottom - visible_h).clamp(0.0, max_scroll);
    }
}

fn log_fullscreen_event(event: &str, details: &str, user_data_dir: &std::path::Path) {
    if std::env::var("HYBRID_FS_DEBUG")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let line = format!("[{ts}ms] [FULLSCREEN-LOG] {event} | {details}\n");
        eprint!("{line}");
        let log_path = user_data_dir.join("fullscreen-debug.log");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    }
}

fn show_startup_error_dialog(title: &str, message: &str) {
    eprintln!("[hybrid-app] {title}: {message}");
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let msg_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(msg_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

impl ApplicationHandler<AppUserEvent> for DesktopApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }

        let attrs = WindowAttributes::default()
            .with_title("Hybrid Player")
            .with_decorations(false)
            .with_transparent(false)
            .with_window_icon(load_app_window_icon())
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_min_inner_size(LogicalSize::new(640.0, 360.0))
            .with_visible(false);

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to create application window: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let accesskit =
            AccessKitAdapter::with_event_loop_proxy(event_loop, &window, self.proxy.clone());

        let hwnd = match extract_hwnd_from_winit(&window) {
            Ok(h) => h,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to extract Win32 window handle: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let _ = apply_null_brush(hwnd);
        let subclass = match WindowSubclass::install(hwnd, to_shell_theme(self.bridge.ui.theme)) {
            Ok(sc) => sc,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to install Win32 window subclass: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let proxy_clone = self.proxy.clone();
        subclass.set_event_callback(move |ev| {
            let _ = proxy_clone.send_event(AppUserEvent::Shell(ev));
        });

        self.bridge.attach_smtc(hwnd);
        if self.bridge.mpv.is_none() {
            let _ = self.bridge.init_mpv_engine_with_wid(Some(hwnd.0 as isize));
        }

        // Try hardware DX12 first, then WARP software DX12, then any available wgpu backend.
        let acquire_gpu = |backends: wgpu::Backends,
                           force_fallback: bool|
         -> Result<(wgpu::Surface<'static>, wgpu::Adapter), String> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                flags: wgpu::InstanceFlags::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                backend_options: wgpu::BackendOptions::default(),
                display: None,
            });
            let surface = instance
                .create_surface(Arc::clone(&window))
                .map_err(|e| format!("create wgpu surface: {e}"))?;
            let adapter = self
                .rt
                .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: if force_fallback {
                        wgpu::PowerPreference::LowPower
                    } else {
                        wgpu::PowerPreference::HighPerformance
                    },
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: force_fallback,
                    apply_limit_buckets: true,
                }))
                .map_err(|e| format!("request adapter: {e}"))?;
            Ok((surface, adapter))
        };

        let (surface, adapter) = match acquire_gpu(wgpu::Backends::DX12, false)
            .or_else(|e1| {
                eprintln!(
                    "[hybrid-app] Hardware DX12 adapter unavailable ({e1}); trying WARP fallback"
                );
                acquire_gpu(wgpu::Backends::DX12, true)
            })
            .or_else(|e2| {
                eprintln!("[hybrid-app] DX12 WARP unavailable ({e2}); trying all wgpu backends");
                acquire_gpu(wgpu::Backends::all(), false)
            })
            .or_else(|e3| {
                eprintln!(
                    "[hybrid-app] Hardware backends unavailable ({e3}); trying software fallback"
                );
                acquire_gpu(wgpu::Backends::all(), true)
            }) {
            Ok(pair) => pair,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Graphics Error",
                    &format!(
                        "Could not initialize Direct3D 12 or fallback graphics adapter.\n\nDetails: {err}"
                    ),
                );
                event_loop.exit();
                return;
            }
        };

        let (device, queue) =
            match self
                .rt
                .block_on(
                    adapter.request_device(&wgpu::DeviceDescriptor {
                        label: Some("hybrid-app-device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                            .using_resolution(adapter.limits()),
                        memory_hints: wgpu::MemoryHints::MemoryUsage,
                        ..Default::default()
                    }),
                ) {
                Ok(pair) => pair,
                Err(err) => {
                    show_startup_error_dialog(
                        "Hybrid Player Graphics Error",
                        &format!("Failed to initialize GPU device: {err}"),
                    );
                    event_loop.exit();
                    return;
                }
            };
        let device = Arc::new(device);
        let queue = Arc::new(queue);

        let size = window.inner_size();
        let dpr = window.scale_factor() as f32;
        let logical_w = ((size.width as f32) / dpr).round().max(320.0) as u32;
        let logical_h = ((size.height as f32) / dpr).round().max(240.0) as u32;

        let caps = surface.get_capabilities(&adapter);
        let adapter_info = adapter.get_info();
        if perf_probe::enabled() {
            perf_probe::log("gpu.adapter", &format!("{adapter_info:?}"));
        }
        let hdr_info = surface.display_hdr_info(&adapter);
        let hdr_negotiation = negotiate_surface_color_config(&caps, &adapter_info, &hdr_info);
        let format = hdr_negotiation.format;
        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
            .or_else(|| caps.alpha_modes.first().copied())
            .unwrap_or(wgpu::CompositeAlphaMode::Opaque);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: hdr_negotiation.color_space,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);
        self.bridge.hdr_output = hdr_negotiation.output_mode != OutputColorMode::Sdr;

        let mut gpu_bridge = match UiGpuBridge::new(
            &device,
            &queue,
            format,
            surface_config.width,
            surface_config.height,
            EffectInstanceConfig {
                width: logical_w,
                height: logical_h,
                dpr,
                ..EffectInstanceConfig::default()
            },
        ) {
            Ok(gb) => gb,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Graphics Error",
                    &format!("Failed to initialize UI compositor: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        gpu_bridge
            .compositor
            .set_output_color_space(hdr_negotiation.output_mode, hdr_negotiation.sdr_white_nits);
        gpu_bridge
            .compositor
            .graph
            .effects
            .faulty
            .randomize_time_offset();

        let (dx_init_w, dx_init_h) = self
            .bridge
            .video_dimensions
            .unwrap_or((surface_config.width, surface_config.height));
        let dx_bridge = if let Some(mpv) = &self.bridge.mpv {
            let win_clone = Arc::clone(&window);
            match hybrid_mpv_engine::DxBridge::new(
                Arc::clone(mpv),
                Arc::clone(&device),
                Arc::clone(&queue),
                &adapter,
                dx_init_w,
                dx_init_h,
                // mpv's FLIP_Y is for rendering into the OpenGL *default*
                // framebuffer. We render into an FBO whose texture is later
                // sampled by our own top-left-UV blit, so flipping here would
                // display the video upside down.
                false,
                Some(Arc::new(move |_| win_clone.request_redraw())),
            ) {
                Ok(dx) => {
                    let is_10bit_surface = matches!(
                        surface_config.format,
                        wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
                    );
                    sync_mpv_hdr_options(mpv, hdr_negotiation, is_10bit_surface && dx.is_10bit());
                    Some(dx)
                }
                Err(err) => {
                    if !mpv.is_subprocess() {
                        eprintln!(
                            "[hybrid-app] DxBridge unavailable ({err}); trying mpv --wid subprocess fallback"
                        );
                        if let Err(sub_err) =
                            self.bridge.fallback_to_mpv_subprocess(hwnd.0 as isize)
                        {
                            eprintln!("[hybrid-app] mpv --wid fallback unavailable: {sub_err}");
                        }
                    }
                    None
                }
            }
        } else {
            None
        };

        if let Some(server) = &self.single_instance {
            let proxy = self.proxy.clone();
            server.start_listener(Some(hwnd), move |args| {
                let _ = proxy.send_event(AppUserEvent::SingleInstanceArgs(args));
            });
        }

        if !self.cli.focus_only && !self.cli.media_inputs.is_empty() {
            let first_url = self
                .cli
                .media_inputs
                .iter()
                .find(|s| is_network_media_arg(s))
                .cloned();
            let paths: Vec<PathBuf> = self
                .cli
                .media_inputs
                .iter()
                .filter(|s| !is_network_media_arg(s))
                .map(PathBuf::from)
                .collect();
            if !paths.is_empty() {
                self.bridge.open_files(&paths, true, true);
            } else if let Some(url) = first_url {
                self.bridge.open_url_or_path(&url);
            }
        }

        self.last_shell_theme = self.bridge.ui.theme;
        self.last_window_title = self.bridge.ui.window_title.clone();
        window.set_title(&self.bridge.ui.window_title);

        let last_dx_10bit = matches!(
            surface_config.format,
            wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
        ) && dx_bridge.as_ref().is_some_and(|dx| dx.is_10bit());

        self.state = Some(DesktopSurfaceState {
            window: Arc::clone(&window),
            surface,
            surface_config,
            adapter,
            device,
            queue,
            gpu_bridge,
            subclass,
            accesskit,
            dx_bridge,
            last_dx_video_dims: self.bridge.video_dimensions,
            last_dx_10bit,
            hdr_negotiation,
            last_frame_output: None,
            uploaded_image_sources: HashMap::new(),
        });

        // Cloak in DWM before ShowWindow(SW_MAXIMIZE) so the window is never revealed
        // unpainted while maximizing, resizing the swapchain, and rendering the first frame.
        let _ = hybrid_win32_shell::set_window_cloaked(hwnd, true);
        if let Some(st) = &self.state {
            st.subclass.maximize();
            let sz = st.window.inner_size();
            let dpr = st.window.scale_factor() as f32;
            let lw = ((sz.width as f32) / dpr).round().max(320.0);
            let lh = ((sz.height as f32) / dpr).round().max(240.0);
            self.bridge.ui.viewport_w = lw;
            self.bridge.ui.viewport_h = lh;
            self.bridge.ui.dpr = dpr;
        }
        if let Some(st) = &mut self.state {
            let sz = st.window.inner_size();
            if sz.width > 0
                && sz.height > 0
                && (st.surface_config.width != sz.width || st.surface_config.height != sz.height)
            {
                st.surface_config.width = sz.width;
                st.surface_config.height = sz.height;
                st.surface.configure(&st.device, &st.surface_config);
                st.gpu_bridge.resize(&st.device, sz.width, sz.height);
                resize_idle_dx_bridge(st, sz.width, sz.height);
            }
        }
        self.sync_window_maximize_state();
        self.render_frame();
        window.set_visible(true);
        let _ = hybrid_win32_shell::set_window_cloaked(hwnd, false);
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppUserEvent) {
        match event {
            AppUserEvent::Wake => {}
            AppUserEvent::SingleInstanceArgs(args) => {
                let mut paths = Vec::new();
                let mut first_url = None;
                for raw in args {
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed == "--focus"
                        || (trimmed.starts_with("--") && !std::path::Path::new(trimmed).exists())
                    {
                        continue;
                    }
                    if is_network_media_arg(trimmed) {
                        if first_url.is_none() {
                            first_url = Some(trimmed.to_string());
                        }
                    } else {
                        paths.push(PathBuf::from(trimmed));
                    }
                }
                if !paths.is_empty() {
                    self.bridge.open_files(&paths, true, true);
                } else if let Some(url) = first_url {
                    self.bridge.open_url_or_path(&url);
                }
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    if st.window.is_minimized() == Some(true) {
                        st.window.set_minimized(false);
                    }
                    st.window.focus_window();
                    st.window.request_redraw();
                }
            }
            AppUserEvent::Shell(ev) => match ev {
                ShellWindowEvent::MaxButtonHovered(hovered) => {
                    let mut changed = false;
                    if hovered {
                        if self.bridge.ui.hovered_target != Some(HitTarget::TitlebarMaximize) {
                            self.bridge.ui.hovered_target = Some(HitTarget::TitlebarMaximize);
                            changed = true;
                        }
                    } else if self.bridge.ui.hovered_target == Some(HitTarget::TitlebarMaximize) {
                        self.bridge.ui.hovered_target = None;
                        changed = true;
                    }
                    if let Some(st) = &self.state {
                        if hovered {
                            st.window.set_cursor(CursorIcon::Pointer);
                        }
                        if changed {
                            self.ui_dirty = true;
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::MaxButtonClicked => {
                    self.handle_hit_action(&HitTarget::TitlebarMaximize, None, None, event_loop);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
                ShellWindowEvent::MiniPlayerDoubleClicked => {
                    if self.bridge.ui.mini_player {
                        self.set_mini_player(false);
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::DpiChanged { scale_factor, .. } => {
                    if let Some(st) = &mut self.state {
                        let dpr = scale_factor as f32;
                        let size = st.window.inner_size();
                        if size.width > 0 && size.height > 0 {
                            let lw = ((size.width as f32) / dpr).round().max(320.0) as u32;
                            let lh = ((size.height as f32) / dpr).round().max(240.0) as u32;
                            let _ = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                            st.surface_config.width = size.width;
                            st.surface_config.height = size.height;
                            st.surface.configure(&st.device, &st.surface_config);
                            st.gpu_bridge.resize(&st.device, size.width, size.height);
                            st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                            if self.bridge.video_dimensions.is_none() {
                                resize_idle_dx_bridge(st, size.width, size.height);
                            }
                            self.ui_dirty = true;
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::FullscreenChanged(fs) => {
                    log_fullscreen_event(
                        "changed",
                        &format!("is_fullscreen={fs}"),
                        &self.bridge.user_data_dir,
                    );
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
                ShellWindowEvent::MaximizedChanged(_) | ShellWindowEvent::BoundsAnimating(_) => {
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            },
            AppUserEvent::AccessKit(ak_ev) => match ak_ev.window_event {
                accesskit_winit::WindowEvent::InitialTreeRequested => {
                    let frame = self.ui_engine.build_frame(&self.bridge.ui);
                    if let Some(st) = &mut self.state {
                        let a11y_dpr = st.window.scale_factor();
                        st.accesskit.update_if_active(|| {
                            scale_a11y_tree_for_window(&frame.a11y_tree, a11y_dpr)
                        });
                        st.last_frame_output = Some(frame);
                        st.window.request_redraw();
                    }
                }
                accesskit_winit::WindowEvent::ActionRequested(req) => {
                    let frame = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.clone())
                        .unwrap_or_else(|| self.ui_engine.build_frame(&self.bridge.ui));

                    if req.action == Action::Click {
                        if let Some(target) =
                            find_hit_target_for_accesskit_node(&frame, req.target_node)
                        {
                            if matches!(
                                target,
                                HitTarget::TitlebarMinimize
                                    | HitTarget::TitlebarMaximize
                                    | HitTarget::TitlebarClose
                                    | HitTarget::MiniPlayerToggle
                                    | HitTarget::FullscreenToggle
                            ) {
                                self.handle_hit_action(&target, None, None, event_loop);
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    if dispatch_accesskit_request(&mut self.bridge, &mut self.input, &frame, &req) {
                        self.ui_dirty = true;
                        if self.bridge.quit_requested {
                            event_loop.exit();
                        }
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                    }
                }
                accesskit_winit::WindowEvent::AccessibilityDeactivated => {}
            },
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(st) = &mut self.state {
            st.accesskit.process_event(&st.window, &event);
        }

        match event {
            WindowEvent::CloseRequested => {
                self.bridge.shutdown_for_exit();
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(st) = &mut self.state {
                    if new_size.width > 0 && new_size.height > 0 {
                        let dpr = st.window.scale_factor() as f32;
                        let lw = ((new_size.width as f32) / dpr).round().max(320.0) as u32;
                        let lh = ((new_size.height as f32) / dpr).round().max(240.0) as u32;
                        st.surface_config.width = new_size.width;
                        st.surface_config.height = new_size.height;
                        st.surface.configure(&st.device, &st.surface_config);
                        st.gpu_bridge
                            .resize(&st.device, new_size.width, new_size.height);
                        st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                        if self.bridge.video_dimensions.is_none() {
                            resize_idle_dx_bridge(st, new_size.width, new_size.height);
                        }
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Moved(_) => {
                if let Some(st) = &mut self.state {
                    let (changed, reconfig) = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                    if reconfig {
                        st.surface.configure(&st.device, &st.surface_config);
                    }
                    if changed {
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(st) = &mut self.state {
                    let dpr = scale_factor as f32;
                    let size = st.window.inner_size();
                    if size.width > 0 && size.height > 0 {
                        let lw = ((size.width as f32) / dpr).round().max(320.0) as u32;
                        let lh = ((size.height as f32) / dpr).round().max(240.0) as u32;
                        let _ = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                        st.surface_config.width = size.width;
                        st.surface_config.height = size.height;
                        st.surface.configure(&st.device, &st.surface_config);
                        st.gpu_bridge.resize(&st.device, size.width, size.height);
                        st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                        if self.bridge.video_dimensions.is_none() {
                            resize_idle_dx_bridge(st, size.width, size.height);
                        }
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor())
                    .unwrap_or(1.0);
                self.cursor_dip = ((position.x / dpr) as f32, (position.y / dpr) as f32);
                self.input.cursor_tracker.record_activity(Instant::now());
                self.input.chrome_hide.record_activity(Instant::now());
                self.bridge.ui.notify_activity();

                let mut needs_redraw = false;

                if self.update_playlist_drag_at_cursor() {
                    needs_redraw = true;
                } else if let Some((ref slider_target, rect)) = self.active_slider_drag.clone() {
                    if *slider_target == HitTarget::VolumeSlider {
                        let boost = self.bridge.ui.volume_boost_enabled;
                        // Track is drawn inset 4px from the slider rect on each
                        // side (layout.rs), so use the same inset bounds here or
                        // the thumb and drag position won't line up (~4px drift).
                        let pct = self.bridge.ui.volume_spring.handle_drag(
                            self.cursor_dip.0,
                            rect.x + 4.0,
                            rect.x + rect.width - 4.0,
                            boost,
                        );
                        self.bridge.set_volume_pct(pct);
                    } else {
                        let rx = if rect.width > 0.0 {
                            ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        let ry = if rect.height > 0.0 {
                            ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        if *slider_target == HitTarget::ProgressSeek {
                            self.bridge.preview_seek_normalized(rx as f64);
                        } else {
                            self.bridge
                                .apply_hit_with_ratio(slider_target, Some(rx), Some(ry));
                        }
                    }
                    needs_redraw = true;
                }

                // Forward pointer coordinates to interactive welcome shaders
                if self.bridge.ui.welcome_active {
                    let vw = self.bridge.ui.viewport_w.max(1.0);
                    let vh = self.bridge.ui.viewport_h.max(1.0);
                    self.bridge.ui.dither_cfg.mouse_pos_px = [self.cursor_dip.0, self.cursor_dip.1];
                    self.bridge.ui.particles_cfg.mouse_ndc = [
                        (self.cursor_dip.0 / vw) * 2.0 - 1.0,
                        -((self.cursor_dip.1 / vh) * 2.0 - 1.0),
                    ];
                    self.bridge.ui.faulty_cfg.mouse_uv = [
                        (self.cursor_dip.0 / vw).clamp(0.0, 1.0),
                        (1.0 - (self.cursor_dip.1 / vh)).clamp(0.0, 1.0),
                    ];
                    self.bridge.ui.gridmotion_cfg.pointer_x = self.cursor_dip.0;
                    needs_redraw = true;
                }

                let hit_region = self
                    .state
                    .as_ref()
                    .and_then(|s| s.last_frame_output.as_ref())
                    .and_then(|f| {
                        self.ui_engine
                            .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                            .cloned()
                    });

                let next_hover = hit_region.as_ref().map(|r| r.target.clone());
                if self.bridge.ui.hovered_target != next_hover {
                    self.bridge.ui.hovered_target = next_hover.clone();
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                    if next_hover == Some(HitTarget::UnlockControls) {
                        self.bridge.ui.set_unlock_hovered(true);
                    }
                    needs_redraw = true;
                }
                if self.bridge.ui.hovered_target != Some(HitTarget::UnlockControls) {
                    self.bridge.ui.set_unlock_hovered(false);
                }

                let next_grid_card = if self.bridge.ui.welcome_active
                    && self.bridge.ui.welcome_background == WelcomeBackgroundKind::Gridmotion
                    && self.bridge.ui.active_modal.is_none()
                    && next_hover.is_none()
                {
                    self.state.as_ref().and_then(|st| {
                        st.gpu_bridge
                            .compositor
                            .graph
                            .effects
                            .grid_motion
                            .hit_test_card(
                                self.cursor_dip.0,
                                self.cursor_dip.1,
                                self.bridge.ui.viewport_w,
                                self.bridge.ui.viewport_h,
                            )
                    })
                } else {
                    None
                };
                if self.bridge.ui.gridmotion_cfg.hovered_card != next_grid_card {
                    self.bridge.ui.gridmotion_cfg.hovered_card = next_grid_card;
                    needs_redraw = true;
                }

                // Update seekbar hover thumbnail norm & async thumbnail extraction (suppressed while dragging)
                let next_thumb = if self.active_slider_drag.is_none() {
                    hit_region.as_ref().and_then(|region| {
                        if (region.target == HitTarget::ProgressSeek
                            || matches!(region.target, HitTarget::ChapterMarker(_)))
                            && !self.bridge.ui.welcome_active
                            && !self.bridge.ui.is_live_stream
                            && self.bridge.ui.duration_secs > 0.0
                            && self.bridge.has_local_seek_thumbnails()
                            && region.rect.width > 0.0
                        {
                            if let Some(prog_reg) = self
                                .state
                                .as_ref()
                                .and_then(|s| s.last_frame_output.as_ref())
                                .and_then(|f| {
                                    f.hit_regions
                                        .iter()
                                        .find(|r| r.target == HitTarget::ProgressSeek)
                                })
                            {
                                if prog_reg.rect.width > 0.0 {
                                    return Some(
                                        ((self.cursor_dip.0 - prog_reg.rect.x)
                                            / prog_reg.rect.width)
                                            .clamp(0.0, 1.0),
                                    );
                                }
                            }
                            Some(
                                ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                    .clamp(0.0, 1.0),
                            )
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };
                if self.bridge.ui.hover_thumb_norm != next_thumb {
                    let was_has_frame = self.bridge.ui.hover_thumb_has_frame;
                    let entered_seekbar = self.bridge.ui.hover_thumb_norm.is_none();
                    self.bridge.ui.hover_thumb_norm = next_thumb;
                    if let Some(norm) = next_thumb {
                        self.bridge.request_seek_thumbnail(norm);
                        let has_cur = self.bridge.get_seek_thumbnail_rgba(norm).is_some();
                        if has_cur {
                            self.bridge.ui.hover_thumb_has_frame = true;
                            if !was_has_frame {
                                self.bridge.ui.anim.trigger_hover_thumb_in();
                            }
                        } else if entered_seekbar {
                            self.bridge.ui.hover_thumb_has_frame = false;
                        }
                        self.bridge.ui.hover_thumb_loading =
                            !has_cur && self.bridge.is_seek_thumb_pending(norm);
                    } else {
                        self.bridge.ui.hover_thumb_has_frame = false;
                        self.bridge.ui.hover_thumb_loading = false;
                    }
                    needs_redraw = true;
                }

                if self.bridge.ui.auto_hide_controls {
                    self.bridge.ui.auto_hide_controls = false;
                    needs_redraw = true;
                }

                if let Some(st) = &self.state {
                    st.window.set_cursor_visible(true);
                    let icon = if self.playlist_resize_drag.is_some() {
                        CursorIcon::EwResize
                    } else if self.active_slider_drag.is_some()
                        || self.playlist_row_drag.is_some_and(|d| d.active)
                    {
                        CursorIcon::Grabbing
                    } else {
                        match hit_region.as_ref().map(|r| r.cursor) {
                            Some(CursorHint::Pointer) => CursorIcon::Pointer,
                            Some(CursorHint::Text) => CursorIcon::Text,
                            Some(CursorHint::Grab) => {
                                if self.mouse_down {
                                    CursorIcon::Grabbing
                                } else {
                                    CursorIcon::Grab
                                }
                            }
                            Some(CursorHint::ResizeEw) => CursorIcon::EwResize,
                            Some(CursorHint::Default) | None => CursorIcon::Default,
                        }
                    };
                    st.window.set_cursor(icon);
                    if needs_redraw {
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.bridge.ui.hovered_target.is_some()
                    || self.bridge.ui.hover_thumb_norm.is_some()
                {
                    self.bridge.ui.hovered_target = None;
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                    self.bridge.ui.hover_thumb_norm = None;
                    self.bridge.ui.hover_thumb_has_frame = false;
                    self.bridge.ui.hover_thumb_loading = false;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.mouse_down = state == ElementState::Pressed;
                if state == ElementState::Pressed {
                    self.bridge.ui.focus_visible = false;
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                }
                let ctx = self.current_input_context();
                if let Some(btn_code) = map_mouse_button(button) {
                    let actions = match state {
                        ElementState::Pressed => {
                            self.input
                                .on_mouse_button_down(Instant::now(), btn_code, &ctx)
                        }
                        ElementState::Released => self.input.on_mouse_button_up(btn_code),
                    };
                    self.dispatch_input_actions(actions, event_loop);
                }

                if button == MouseButton::Left && state == ElementState::Pressed {
                    self.suppress_next_left_release = false;
                    let hit = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .and_then(|f| {
                            self.ui_engine
                                .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                .cloned()
                        });
                    if let Some(region) = hit {
                        self.pending_video_click = None;
                        if !(self.bridge.ui.mini_player
                            && self.bridge.ui.active_dropdown.is_none()
                            && region.target == HitTarget::TitlebarDrag)
                        {
                            self.last_mini_drag_press = None;
                        }
                        if self.bridge.ui.mini_player
                            && self.bridge.ui.active_dropdown.is_none()
                            && region.target == HitTarget::TitlebarDrag
                        {
                            let now = Instant::now();
                            let is_double_click = self.last_mini_drag_press.take().is_some_and(
                                |(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                },
                            );
                            if is_double_click {
                                self.suppress_next_left_release = true;
                                self.set_mini_player(false);
                            } else {
                                self.last_mini_drag_press = Some((now, self.cursor_dip));
                                self.suppress_next_left_release = true;
                                if let Some(st) = &self.state {
                                    let pos_before = st.window.outer_position().ok();
                                    let _ = st.window.drag_window();
                                    if st.window.outer_position().ok() != pos_before {
                                        self.last_mini_drag_press = None;
                                    }
                                }
                            }
                            self.mouse_down = false;
                        } else if self.begin_playlist_drag_if_hit(&region) {
                        } else if is_slider_target(&region.target) {
                            self.active_slider_drag = Some((region.target.clone(), region.rect));
                            if region.target == HitTarget::ProgressSeek {
                                let rx = if region.rect.width > 0.0 {
                                    ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                self.bridge.is_dragging_progress = true;
                                self.bridge.ui.is_dragging_progress = true;
                                self.bridge.ui.hover_thumb_norm = None;
                                self.bridge.ui.hover_thumb_has_frame = false;
                                self.bridge.ui.hover_thumb_loading = false;
                                if !self.bridge.ui.is_live_stream
                                    && self.bridge.ui.duration_secs > 0.0
                                {
                                    self.bridge.seek_normalized(rx as f64);
                                }
                            } else if region.target == HitTarget::VolumeSlider {
                                self.bridge.ui.volume_spring.dragging = true;
                                let boost = self.bridge.ui.volume_boost_enabled;
                                // Match the inset track geometry (layout.rs).
                                let pct = self.bridge.ui.volume_spring.handle_drag(
                                    self.cursor_dip.0,
                                    region.rect.x + 4.0,
                                    region.rect.x + region.rect.width - 4.0,
                                    boost,
                                );
                                self.bridge.set_volume_pct(pct);
                            } else {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    } else if self.bridge.ui.mini_player && self.bridge.ui.active_dropdown.is_none()
                    {
                        self.pending_video_click = None;
                        let now = Instant::now();
                        let is_double_click =
                            self.last_mini_drag_press
                                .take()
                                .is_some_and(|(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                });
                        if is_double_click {
                            self.suppress_next_left_release = true;
                            self.set_mini_player(false);
                        } else {
                            self.last_mini_drag_press = Some((now, self.cursor_dip));
                            self.suppress_next_left_release = true;
                            if let Some(st) = &self.state {
                                let pos_before = st.window.outer_position().ok();
                                let _ = st.window.drag_window();
                                if st.window.outer_position().ok() != pos_before {
                                    self.last_mini_drag_press = None;
                                }
                            }
                        }
                        self.mouse_down = false;
                    }
                } else if button == MouseButton::Left && state == ElementState::Released {
                    if self.suppress_next_left_release {
                        self.suppress_next_left_release = false;
                        self.pending_video_click = None;
                        self.ui_dirty = true;
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                        return;
                    }
                    if self.finish_playlist_drag() {
                        return;
                    }
                    if let Some((slider_target, rect)) = self.active_slider_drag.take() {
                        if slider_target == HitTarget::ProgressSeek {
                            self.bridge.is_dragging_progress = false;
                            self.bridge.ui.is_dragging_progress = false;
                        }
                        if slider_target == HitTarget::VolumeSlider {
                            self.bridge.ui.volume_spring.release();
                        } else if matches!(slider_target, HitTarget::EqBandSlider(_)) {
                            self.handle_hit_action(
                                &slider_target,
                                Some(rect),
                                Some(self.cursor_dip),
                                event_loop,
                            );
                            self.bridge.flush_eq_debounce();
                        } else {
                            self.handle_hit_action(
                                &slider_target,
                                Some(rect),
                                Some(self.cursor_dip),
                                event_loop,
                            );
                        }
                        self.ui_dirty = true;
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                        return;
                    }

                    let hit = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .and_then(|f| {
                            self.ui_engine
                                .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                .cloned()
                        });
                    if let Some(region) = hit {
                        self.pending_video_click = None;
                        if !matches!(
                            region.target,
                            HitTarget::PlaylistSearch
                                | HitTarget::NetworkStreamInput
                                | HitTarget::ShortcutSearch
                        ) {
                            self.bridge.set_focused_input(None);
                        }
                        if !matches!(
                            region.target,
                            HitTarget::ModalBackdrop
                                | HitTarget::ModalPanelSurface
                                | HitTarget::DropdownBackdrop
                                | HitTarget::PopoverSurface
                                | HitTarget::BgAccordionSurface
                                | HitTarget::ControlsBarSurface
                                | HitTarget::PlaylistSurface
                                | HitTarget::WelcomeContentSurface
                                | HitTarget::VolumeContainerSurface
                                | HitTarget::ShortcutScrollArea
                        ) {
                            self.bridge.ui.focused_target = Some(region.target.clone());
                        }
                        if self.bridge.ui.mini_player && region.target == HitTarget::TitlebarDrag {
                            let now = Instant::now();
                            let is_double_click =
                                self.last_left_release
                                    .take()
                                    .is_some_and(|(prev_at, (px, py))| {
                                        now.saturating_duration_since(prev_at)
                                            <= Duration::from_millis(450)
                                            && (self.cursor_dip.0 - px).abs() <= 6.0
                                            && (self.cursor_dip.1 - py).abs() <= 6.0
                                    });
                            if is_double_click {
                                self.set_mini_player(false);
                            } else {
                                self.last_left_release = Some((now, self.cursor_dip));
                            }
                        } else {
                            self.last_left_release = None;
                            if region.target == HitTarget::WelcomeContentSurface {
                                if self.bridge.ui.playlist.open && !self.bridge.ui.locked {
                                    self.bridge.toggle_playlist();
                                }
                            } else {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    } else {
                        self.bridge.set_focused_input(None);
                        self.bridge.ui.focused_target = None;
                        let now = Instant::now();
                        let is_double_click =
                            self.last_left_release
                                .take()
                                .is_some_and(|(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                });
                        if is_double_click {
                            self.pending_video_click = None;
                            if self.bridge.ui.mini_player {
                                self.set_mini_player(false);
                            } else if self.bridge.ui.double_click_fullscreen
                                && !self.bridge.ui.locked
                                && self.bridge.ui.active_modal.is_none()
                            {
                                if let Some(st) = &self.state {
                                    let next = !st.subclass.is_fullscreen();
                                    let _ = st.subclass.set_fullscreen(next);
                                }
                                self.sync_window_maximize_state();
                                self.ui_dirty = true;
                            }
                        } else {
                            self.last_left_release = Some((now, self.cursor_dip));
                            if !self.bridge.ui.mini_player
                                && !self.bridge.ui.locked
                                && self.bridge.ui.active_modal.is_none()
                            {
                                if self.bridge.ui.playlist.open {
                                    self.bridge.toggle_playlist();
                                } else if !self.bridge.ui.welcome_active
                                    && self.bridge.current_file.is_some()
                                {
                                    if !self.bridge.ui.double_click_fullscreen {
                                        self.bridge.toggle_play();
                                    } else {
                                        self.pending_video_click =
                                            Some(now + Duration::from_millis(250));
                                    }
                                }
                            }
                        }
                    }
                }

                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor() as f32)
                    .unwrap_or(1.0)
                    .max(0.5);
                let scroll_dy = match delta {
                    MouseScrollDelta::LineDelta(_x, y) => -y * 42.0,
                    MouseScrollDelta::PixelDelta(PhysicalPosition { x: _, y }) => -(y as f32) / dpr,
                };

                let hovered_target = self
                    .state
                    .as_ref()
                    .and_then(|s| s.last_frame_output.as_ref())
                    .and_then(|f| {
                        self.ui_engine
                            .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                    })
                    .map(|r| r.target.clone());
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => (x as f32, y as f32),
                };

                if let Some(kind) = self.bridge.ui.active_dropdown {
                    let total = dropdown_total_items(kind, &self.bridge.ui);
                    let full_h = 12.0 + (total as f32) * 30.0;
                    let menu_h = full_h
                        .min(240.0)
                        .min((self.bridge.ui.viewport_h - 48.0).max(96.0));
                    let max_scroll = (full_h - menu_h).max(0.0);
                    if max_scroll > 0.5
                        && matches!(
                            hovered_target,
                            Some(HitTarget::PopoverSurface | HitTarget::DropdownOption(_))
                        )
                    {
                        self.bridge.ui.dropdown_scroll_y =
                            (self.bridge.ui.dropdown_scroll_y + scroll_dy).clamp(0.0, max_scroll);
                    }
                } else if self.bridge.ui.active_modal == Some(ModalId::Settings) {
                    let over_shortcuts = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .is_some_and(|f| {
                            f.hit_regions.iter().any(|r| {
                                matches!(
                                    r.target,
                                    HitTarget::ShortcutScrollArea
                                        | HitTarget::ShortcutRebind(_)
                                        | HitTarget::ShortcutResetOne(_)
                                ) && r.contains(self.cursor_dip.0, self.cursor_dip.1)
                            })
                        });
                    if over_shortcuts {
                        let max_scroll = self.bridge.ui.shortcut_scroll_max();
                        self.bridge.ui.shortcut_scroll_y =
                            (self.bridge.ui.shortcut_scroll_y + scroll_dy).clamp(0.0, max_scroll);
                    } else {
                        self.bridge.scroll_settings_modal(scroll_dy);
                    }
                } else if self.bridge.ui.active_modal == Some(ModalId::BgSettings) {
                    self.bridge.scroll_bg_settings_modal(scroll_dy);
                } else if self.bridge.ui.active_modal.is_some() {
                    self.bridge.scroll_compact_modal(scroll_dy);
                } else if self.bridge.ui.playlist.open
                    && self.cursor_dip.0
                        >= (self.bridge.ui.viewport_w
                            - self
                                .bridge
                                .ui
                                .playlist
                                .effective_width(self.bridge.ui.viewport_w))
                        .max(0.0)
                {
                    let total = self.bridge.ui.playlist.filtered_items().len();
                    let client_h = (self.bridge.ui.viewport_h - 174.0).max(120.0);
                    let max_scroll = ((total as f32) * PLAYLIST_ITEM_HEIGHT - client_h).max(0.0);
                    self.bridge.ui.playlist.scroll_top_px =
                        (self.bridge.ui.playlist.scroll_top_px + scroll_dy).clamp(0.0, max_scroll);
                } else if !self.bridge.ui.locked
                    && matches!(
                        hovered_target,
                        Some(
                            HitTarget::VolumeSlider
                                | HitTarget::MuteToggle
                                | HitTarget::VolumeContainerSurface
                        )
                    )
                {
                    if dy.abs() >= 1.0 && dx.abs() <= dy.abs() {
                        let step = if dy > 0.0 { 5 } else { -5 };
                        self.bridge.adjust_volume(step);
                    }
                } else if self.bridge.ui.welcome_active
                    && self.bridge.ui.welcome_background == WelcomeBackgroundKind::Gridmotion
                    && !self.bridge.ui.bg_accordion_open
                    && hovered_target.is_none()
                {
                    if self.mods.control_key() {
                        let step = if scroll_dy < 0.0 { 0.05 } else { -0.05 };
                        let next_scale = self.bridge.ui.gridmotion_cfg.scale + step;
                        self.bridge.update_gridmotion_scale_from_wheel(next_scale);
                    } else if let Some(st) = &mut self.state {
                        st.gpu_bridge
                            .compositor
                            .graph
                            .effects
                            .grid_motion
                            .apply_wheel_scroll(scroll_dy);
                    }
                } else {
                    let ctx = self.current_input_context();
                    if let Some(act) = self.input.on_mouse_wheel(Instant::now(), dx, dy, &ctx) {
                        self.dispatch_input_actions(vec![act], event_loop);
                    }
                }

                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let web_code = map_key_code(code);
                    let mods = KeyModifiers {
                        ctrl: self.mods.control_key(),
                        alt: self.mods.alt_key(),
                        shift: self.mods.shift_key(),
                        meta: self.mods.super_key(),
                    };

                    // 1. Recording a shortcut rebind in Settings (`settings.js:1920-2184`)
                    if let Some(action_id) = self.bridge.ui.recording_shortcut_id.clone() {
                        let is_pure_mod = matches!(
                            code,
                            KeyCode::ControlLeft
                                | KeyCode::ControlRight
                                | KeyCode::AltLeft
                                | KeyCode::AltRight
                                | KeyCode::ShiftLeft
                                | KeyCode::ShiftRight
                                | KeyCode::SuperLeft
                                | KeyCode::SuperRight
                        );
                        if is_pure_mod {
                            let mut parts = Vec::new();
                            if mods.ctrl {
                                parts.push("Ctrl");
                            }
                            if mods.alt {
                                parts.push("Alt");
                            }
                            if mods.shift {
                                parts.push("Shift");
                            }
                            if mods.meta {
                                parts.push("Meta");
                            }
                            self.bridge.ui.recording_shortcut_preview = if parts.is_empty() {
                                None
                            } else {
                                Some(format!("{} + ...", parts.join(" + ")))
                            };
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                            return;
                        }
                        if event.state == ElementState::Pressed && !event.repeat {
                            if code == KeyCode::Escape && action_id != "exit-fullscreen" {
                                self.bridge.ui.recording_shortcut_id = None;
                                self.bridge.ui.recording_shortcut_preview = None;
                            } else if !web_code.is_empty() {
                                let combo = build_combo_string(web_code, mods);
                                self.bridge.commit_shortcut_rebind(&action_id, &combo);
                                self.input
                                    .shortcuts
                                    .apply_custom_shortcuts(&self.bridge.ui.custom_shortcuts);
                            }
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 1.5. Active dropdown keyboard navigation (`settings.js:1620-1655`)
                    if let Some(kind) = self.bridge.ui.active_dropdown {
                        if event.state == ElementState::Pressed {
                            let (trigger, count) = dropdown_meta(kind, &self.bridge.ui);
                            match code {
                                KeyCode::Escape => {
                                    self.bridge.ui.active_dropdown = None;
                                    self.bridge.ui.focused_target = Some(trigger);
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::Tab => {
                                    self.bridge.ui.active_dropdown = None;
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::ArrowDown => {
                                    let cur = match self.bridge.ui.focused_target {
                                        Some(HitTarget::DropdownOption(i)) => (i + 1) % count,
                                        _ => 0,
                                    };
                                    self.bridge.ui.focused_target =
                                        Some(HitTarget::DropdownOption(cur));
                                    self.bridge.ui.focus_visible = true;
                                    clamp_dropdown_scroll_to_focus(&mut self.bridge.ui, kind, cur);
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::ArrowUp => {
                                    let cur = match self.bridge.ui.focused_target {
                                        Some(HitTarget::DropdownOption(i)) => {
                                            if i == 0 {
                                                count.saturating_sub(1)
                                            } else {
                                                i - 1
                                            }
                                        }
                                        _ => count.saturating_sub(1),
                                    };
                                    self.bridge.ui.focused_target =
                                        Some(HitTarget::DropdownOption(cur));
                                    self.bridge.ui.focus_visible = true;
                                    clamp_dropdown_scroll_to_focus(&mut self.bridge.ui, kind, cur);
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                                    if let Some(HitTarget::DropdownOption(idx)) =
                                        self.bridge.ui.focused_target
                                    {
                                        self.bridge.apply_dropdown_option(idx);
                                        self.input.shortcuts.set_screenshot_mouse_button(
                                            self.bridge.db.preferences.screenshot_mouse_button,
                                        );
                                    } else {
                                        self.bridge.ui.active_dropdown = None;
                                    }
                                    self.bridge.ui.focused_target = Some(trigger);
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }

                    // 1.6. Focused slider keyboard adjustment (covers all interactive sliders)
                    if let Some(target) = self.bridge.ui.focused_target.clone() {
                        if event.state == ElementState::Pressed
                            && matches!(
                                code,
                                KeyCode::ArrowLeft
                                    | KeyCode::ArrowRight
                                    | KeyCode::ArrowUp
                                    | KeyCode::ArrowDown
                            )
                        {
                            let dir = match code {
                                KeyCode::ArrowLeft | KeyCode::ArrowDown => -1.0_f64,
                                _ => 1.0_f64,
                            };
                            let handled_slider = match target {
                                HitTarget::ProgressSeek => {
                                    self.bridge.seek_relative(
                                        dir * (self.bridge.ui.seek_step_secs as f64),
                                    );
                                    true
                                }
                                HitTarget::VolumeSlider => {
                                    self.bridge.adjust_volume((dir as i32) * 5);
                                    true
                                }
                                HitTarget::EqBandSlider(idx) => {
                                    let cur = self
                                        .bridge
                                        .equalizer
                                        .bands
                                        .get(idx)
                                        .copied()
                                        .unwrap_or(0.0);
                                    self.bridge.set_eq_band_debounced(idx, cur + dir * 0.5);
                                    true
                                }
                                HitTarget::SpeedSlider => {
                                    self.bridge.set_speed(self.bridge.ui.speed + dir * 0.25);
                                    true
                                }
                                HitTarget::SubDelaySlider => {
                                    self.bridge.adjust_subtitle_delay(dir * 0.1);
                                    true
                                }
                                HitTarget::SubtitleFontSizeSlider => {
                                    let next = (self.bridge.ui.subtitle_font_size as i32
                                        + (dir as i32) * 2)
                                        .clamp(12, 96)
                                        as u32;
                                    self.bridge.set_subtitle_font_size(next);
                                    true
                                }
                                HitTarget::SubtitleBgOpacitySlider => {
                                    let next = ((self.bridge.ui.subtitle_bg_opacity_pct as f64)
                                        / 100.0
                                        + dir * 0.05)
                                        .clamp(0.0, 1.0);
                                    self.bridge.set_subtitle_bg_opacity(next);
                                    true
                                }
                                HitTarget::BgControlInput(ref id) => {
                                    if let Some(ctrl) = BG_CONTROLS_CATALOG.iter().find(|c| {
                                        c.id == id
                                            && matches!(
                                                c.input_type,
                                                BgControlInputType::Range { .. }
                                            )
                                    }) {
                                        if let BgControlInputType::Range { step, .. } =
                                            ctrl.input_type
                                        {
                                            let step_f =
                                                step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                                            if let Some(cur) =
                                                self.bridge.current_bg_control_range_value(id)
                                            {
                                                self.bridge.set_bg_control_value(
                                                    id,
                                                    cur + (dir as f32) * step_f,
                                                )
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        }
                                    } else {
                                        false
                                    }
                                }
                                HitTarget::ColorPickerChannel(ch) => {
                                    if ch == 0 {
                                        let next_h = (self.bridge.ui.color_picker_hue
                                            + (dir as f32) * 5.0)
                                            .clamp(0.0, 360.0);
                                        self.bridge.apply_color_picker_channel(0, next_h / 360.0);
                                    } else {
                                        let rgb = self.bridge.current_color_picker_rgb();
                                        let idx = (ch - 1).min(2) as usize;
                                        let next_c = ((rgb[idx] * 255.0).round()
                                            + (dir as f32) * 5.0)
                                            .clamp(0.0, 255.0);
                                        self.bridge.apply_color_picker_channel(ch, next_c / 255.0);
                                    }
                                    true
                                }
                                _ => false,
                            };
                            if handled_slider {
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    // 2. Modal Tab / Shift+Tab focus trap (`settings.js:382-516`)
                    if code == KeyCode::Tab
                        && event.state == ElementState::Pressed
                        && self.bridge.ui.active_modal.is_some()
                    {
                        let focusables = self
                            .state
                            .as_ref()
                            .and_then(|s| s.last_frame_output.as_ref())
                            .map(collect_modal_focusables)
                            .unwrap_or_default();
                        if !focusables.is_empty() {
                            let cur_idx = self
                                .bridge
                                .ui
                                .focused_target
                                .as_ref()
                                .and_then(|cur| focusables.iter().position(|t| t == cur));
                            let next_idx = if mods.shift {
                                match cur_idx {
                                    Some(0) | None => focusables.len() - 1,
                                    Some(i) => i - 1,
                                }
                            } else {
                                match cur_idx {
                                    Some(i) => (i + 1) % focusables.len(),
                                    None => 0,
                                }
                            };
                            let next_target = focusables[next_idx].clone();
                            let next_input = match next_target {
                                HitTarget::PlaylistSearch => Some(FocusedTextField::PlaylistSearch),
                                HitTarget::NetworkStreamInput => {
                                    Some(FocusedTextField::NetworkStreamUrl)
                                }
                                HitTarget::ShortcutSearch => Some(FocusedTextField::ShortcutSearch),
                                _ => None,
                            };
                            self.bridge.set_focused_input(next_input);
                            self.bridge.ui.focused_target = Some(next_target);
                            self.bridge.ui.focus_visible = true;
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 3. Typing into focused UI text fields (Playlist search, Network URL, Shortcut search)
                    if let Some(focused) = self.bridge.focused_input {
                        if event.state == ElementState::Pressed {
                            match code {
                                KeyCode::Escape => {
                                    self.bridge.set_focused_input(None);
                                    if self.bridge.ui.active_modal.is_some()
                                        || self.bridge.ui.active_dropdown.is_some()
                                        || self.bridge.ui.active_color_picker.is_some()
                                        || self.bridge.ui.bg_accordion_open
                                    {
                                        self.dispatch_input_actions(
                                            vec![InputAction::DismissModalOrPopover],
                                            event_loop,
                                        );
                                    }
                                }
                                KeyCode::Backspace => {
                                    self.bridge.backspace_focused_input();
                                }
                                KeyCode::Delete => {
                                    self.bridge.delete_focused_input();
                                }
                                KeyCode::ArrowLeft => {
                                    self.bridge.move_focused_input_left(mods.shift);
                                }
                                KeyCode::ArrowRight => {
                                    self.bridge.move_focused_input_right(mods.shift);
                                }
                                KeyCode::Home => {
                                    self.bridge.home_focused_input(mods.shift);
                                }
                                KeyCode::End => {
                                    self.bridge.end_focused_input(mods.shift);
                                }
                                KeyCode::KeyA if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.select_all_focused_input();
                                }
                                KeyCode::KeyC if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.copy_focused_input();
                                }
                                KeyCode::KeyX if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.cut_focused_input();
                                }
                                KeyCode::KeyV if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.paste_focused_input();
                                }
                                KeyCode::Enter | KeyCode::NumpadEnter
                                    if focused == FocusedTextField::NetworkStreamUrl =>
                                {
                                    self.bridge.handle_hit_target(&HitTarget::NetworkStreamOpen);
                                }
                                _ if !mods.ctrl && !mods.alt && !mods.meta => {
                                    if let Some(text) = event.text.as_deref() {
                                        self.bridge.append_text_to_focused_input(text);
                                    }
                                }
                                _ => {}
                            }
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 4. Keyboard activation (Enter / Space) on focused interactive modal controls
                    if self.bridge.ui.active_modal.is_some()
                        && event.state == ElementState::Pressed
                        && !event.repeat
                        && !mods.ctrl
                        && !mods.alt
                        && !mods.meta
                        && matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space)
                    {
                        if let Some(target) = self.bridge.ui.focused_target.clone() {
                            if is_interactive_control_for_space(&target) {
                                self.handle_hit_action(&target, None, None, event_loop);
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    let ctx = self.current_input_context();
                    let actions = match event.state {
                        ElementState::Pressed => self.input.on_key_down(
                            Instant::now(),
                            web_code,
                            code as u32,
                            mods,
                            event.repeat,
                            &ctx,
                        ),
                        ElementState::Released => {
                            self.input.on_key_up(web_code, code as u32, mods, &ctx)
                        }
                    };
                    self.dispatch_input_actions(actions, event_loop);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::HoveredFile(_) => {
                if !self.bridge.ui.drop_overlay_active {
                    self.bridge.ui.drop_overlay_active = true;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::HoveredFileCancelled => {
                if self.bridge.ui.drop_overlay_active {
                    self.bridge.ui.drop_overlay_active = false;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.bridge.ui.drop_overlay_active = false;
                self.pending_drop_paths.push(path);
                self.drop_flush_at = Some(Instant::now() + Duration::from_millis(100));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Touch(touch) => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor())
                    .unwrap_or(1.0);
                self.cursor_dip = (
                    (touch.location.x / dpr) as f32,
                    (touch.location.y / dpr) as f32,
                );
                self.input.cursor_tracker.record_activity(Instant::now());
                self.input.chrome_hide.record_activity(Instant::now());
                self.bridge.ui.notify_activity();
                match touch.phase {
                    TouchPhase::Started => {
                        self.mouse_down = true;
                        let hit = self
                            .state
                            .as_ref()
                            .and_then(|s| s.last_frame_output.as_ref())
                            .and_then(|f| {
                                self.ui_engine
                                    .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                    .cloned()
                            });
                        if let Some(region) = hit {
                            self.pending_video_click = None;
                            if self.begin_playlist_drag_if_hit(&region) {
                            } else if is_slider_target(&region.target) {
                                self.active_slider_drag =
                                    Some((region.target.clone(), region.rect));
                                let rx = if region.rect.width > 0.0 {
                                    ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                let ry = if region.rect.height > 0.0 {
                                    ((self.cursor_dip.1 - region.rect.y) / region.rect.height)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                if region.target == HitTarget::ProgressSeek {
                                    self.bridge.is_dragging_progress = true;
                                    self.bridge.ui.is_dragging_progress = true;
                                    if !self.bridge.ui.is_live_stream
                                        && self.bridge.ui.duration_secs > 0.0
                                    {
                                        self.bridge.seek_normalized(rx as f64);
                                    }
                                } else {
                                    self.bridge.apply_hit_with_ratio(
                                        &region.target,
                                        Some(rx),
                                        Some(ry),
                                    );
                                }
                            }
                        }
                    }
                    TouchPhase::Moved => {
                        if self.update_playlist_drag_at_cursor() {
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        } else if let Some((ref slider_target, rect)) =
                            self.active_slider_drag.clone()
                        {
                            let rx = if rect.width > 0.0 {
                                ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let ry = if rect.height > 0.0 {
                                ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            if *slider_target == HitTarget::ProgressSeek {
                                self.bridge.preview_seek_normalized(rx as f64);
                            } else {
                                self.bridge
                                    .apply_hit_with_ratio(slider_target, Some(rx), Some(ry));
                            }
                        }
                    }
                    TouchPhase::Ended => {
                        self.mouse_down = false;
                        if self.finish_playlist_drag() {
                            return;
                        }
                        if let Some((slider_target, rect)) = self.active_slider_drag.take() {
                            let rx = if rect.width > 0.0 {
                                ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let ry = if rect.height > 0.0 {
                                ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            if slider_target == HitTarget::ProgressSeek {
                                self.bridge.seek_normalized(rx as f64);
                                self.bridge.is_dragging_progress = false;
                                self.bridge.ui.is_dragging_progress = false;
                            } else {
                                self.bridge.apply_hit_with_ratio(
                                    &slider_target,
                                    Some(rx),
                                    Some(ry),
                                );
                            }
                        } else {
                            let hit = self
                                .state
                                .as_ref()
                                .and_then(|s| s.last_frame_output.as_ref())
                                .and_then(|f| {
                                    self.ui_engine
                                        .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                        .cloned()
                                });
                            if let Some(region) = hit {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    }
                    TouchPhase::Cancelled => {
                        self.mouse_down = false;
                        self.playlist_resize_drag = None;
                        self.playlist_row_drag = None;
                        self.bridge.ui.playlist.resizing = false;
                        self.bridge.ui.playlist.clear_drag();
                        if let Some((slider_target, _)) = self.active_slider_drag.take() {
                            if slider_target == HitTarget::ProgressSeek {
                                self.bridge.is_dragging_progress = false;
                                self.bridge.ui.is_dragging_progress = false;
                            }
                        }
                    }
                }
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) => {
                if self.bridge.focused_input.is_some() && !text.is_empty() {
                    self.bridge.append_text_to_focused_input(&text);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(true) => {
                self.window_focused = true;
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(80));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                self.window_focused = false;
                self.mouse_down = false;
                self.active_slider_drag = None;
                self.playlist_resize_drag = None;
                self.playlist_row_drag = None;
                self.bridge.ui.playlist.resizing = false;
                self.bridge.ui.playlist.clear_drag();
                self.bridge.is_dragging_progress = false;
                self.bridge.ui.is_dragging_progress = false;
                self.bridge.flush_eq_debounce();
                self.bridge.ui.volume_spring.release();
                self.bridge.ui.hovered_target = None;
                self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                self.bridge.ui.hover_thumb_norm = None;
                self.bridge.ui.hover_thumb_has_frame = false;
                self.bridge.ui.hover_thumb_loading = false;
                self.pending_video_click = None;
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(120));
                let actions = self.input.on_focus_lost();
                self.dispatch_input_actions(actions, event_loop);
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Occluded(false) => {
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(120));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let atw_started = Instant::now();
        let now = Instant::now();
        if self.drop_flush_at.is_some_and(|deadline| now >= deadline) {
            self.drop_flush_at = None;
            self.process_drop_batch();
        }
        if self
            .companion_subtitle_flush_at
            .is_some_and(|deadline| now >= deadline)
        {
            self.companion_subtitle_flush_at = None;
            let subs = std::mem::take(&mut self.pending_companion_subtitles);
            if !subs.is_empty() {
                self.bridge.add_companion_subtitles(&subs);
            }
        }
        let mut dirty_bridge = self.bridge.poll_events();
        if self.bridge.quit_requested {
            event_loop.exit();
            return;
        }

        if self.bridge.pending_fullscreen_toggle {
            self.bridge.pending_fullscreen_toggle = false;
            if self.bridge.ui.mini_player {
                self.exit_mini_player_to_fullscreen();
            } else if let Some(st) = self.state.as_mut() {
                let next = !st.subclass.is_fullscreen();
                log_fullscreen_event(
                    "native_mpv_toggle_fullscreen",
                    &format!("target_fullscreen={next}"),
                    &self.bridge.user_data_dir,
                );
                let _ = st.subclass.set_fullscreen(next);
                self.ui_dirty = true;
            }
        }
        if self.bridge.pending_fullscreen_exit {
            self.bridge.pending_fullscreen_exit = false;
            if self.bridge.ui.mini_player {
                self.set_mini_player(false);
            } else if let Some(st) = self.state.as_mut() {
                if st.subclass.is_fullscreen() {
                    log_fullscreen_event(
                        "native_mpv_exit_fullscreen",
                        "target_fullscreen=false",
                        &self.bridge.user_data_dir,
                    );
                    let _ = st.subclass.set_fullscreen(false);
                    self.ui_dirty = true;
                }
            }
        }

        let mut network_changed = false;
        while self.network_rx.try_recv().is_ok() {
            network_changed = true;
        }
        if network_changed {
            let online = has_online_network_adapter();
            if online != self.last_network_online {
                self.bridge.handle_network_connectivity(online);
                self.last_network_online = online;
                dirty_bridge = true;
            }
        }

        if let Some(deadline) = self.pending_video_click {
            if now >= deadline {
                self.pending_video_click = None;
                if !self.bridge.ui.locked
                    && self.bridge.ui.active_modal.is_none()
                    && !self.bridge.ui.bg_accordion_open
                    && !self.bridge.ui.welcome_active
                {
                    self.bridge.toggle_play();
                    self.ui_dirty = true;
                }
            }
        }

        self.input.burst_in_flight = self.bridge.burst_in_flight;
        if let Some(fps) = self.bridge.video_fps {
            self.input.set_burst_fps(fps);
        }
        let ctx = self.current_input_context();
        let (actions, hide_cursor, hide_chrome) = self.input.tick(now, &ctx);
        let had_actions = !actions.is_empty();
        self.dispatch_input_actions(actions, event_loop);

        let auto_hide_changed = self.last_auto_hide != hide_chrome;
        self.last_auto_hide = hide_chrome;
        self.bridge.ui.auto_hide_controls = hide_chrome;
        if auto_hide_changed && hide_chrome {
            self.bridge.ui.hovered_target = None;
            self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
            self.bridge.ui.hover_thumb_norm = None;
            self.bridge.ui.hover_thumb_has_frame = false;
            self.bridge.ui.hover_thumb_loading = false;
        }

        let should_inhibit_sleep = self.bridge.ui.playing
            && !self.bridge.ui.welcome_active
            && !self.bridge.ui.is_audio_only
            && self.bridge.current_file.is_some();
        self.sleep_inhibitor.set_inhibited(should_inhibit_sleep);

        // Keep OS IME enabled whenever a text input has focus (enables CJK & dead-key composition).
        let want_ime = self.bridge.focused_input.is_some();
        if want_ime != self.last_ime_allowed {
            if let Some(st) = &self.state {
                st.window.set_ime_allowed(want_ime);
                self.last_ime_allowed = want_ime;
            }
        }

        // Surface fatal D3D11/WGL TDR stoppage as a visible UI notification once.
        if !self.fatal_tdr_notified
            && self
                .state
                .as_ref()
                .and_then(|s| s.dx_bridge.as_ref())
                .is_some_and(|dx| dx.is_fatal_tdr())
        {
            self.fatal_tdr_notified = true;
            self.bridge.push_toast(
                ToastKind::Error,
                "GPU video rendering stopped after repeated driver resets. Please reopen the file or restart.",
            );
            self.ui_dirty = true;
        }

        // Keep auto-scrolling playlist when dragging a row and holding cursor in the top/bottom edge zone.
        let mut drag_edge_scrolling = false;
        if self.playlist_row_drag.is_some_and(|d| d.active) {
            let list_y = 138.0;
            let list_h = (self.bridge.ui.viewport_h - list_y - 36.0).max(40.0);
            if (self.cursor_dip.1 < list_y + 28.0 || self.cursor_dip.1 > list_y + list_h - 28.0)
                && self.update_playlist_drag_at_cursor()
            {
                drag_edge_scrolling = true;
                self.ui_dirty = true;
            }
        }

        let anim_active = has_active_ui_animations(&self.bridge.ui) || drag_edge_scrolling;
        let is_minimized = self
            .state
            .as_ref()
            .and_then(|s| s.window.is_minimized())
            .unwrap_or(false);
        let welcome_shader_running = self.bridge.ui.welcome_active
            && self.bridge.ui.welcome_background != WelcomeBackgroundKind::None
            && self.window_focused
            && !is_minimized
            && self.bridge.ui.motion_profile != hybrid_ui::motion::MotionProfile::Reduced;

        if let Some(st) = &self.state {
            st.window.set_cursor_visible(!hide_cursor);
            if dirty_bridge
                || had_actions
                || self.ui_dirty
                || auto_hide_changed
                || anim_active
                || welcome_shader_running
                || (self.bridge.ui.playing && self.bridge.ui.is_audio_only)
                || self.bridge.clip_started_at.is_some()
            {
                st.window.request_redraw();
            }
        }

        let mut next_wake = self.input.next_wake_deadline(now, &ctx);
        for candidate in [
            self.pending_video_click,
            self.drop_flush_at,
            self.companion_subtitle_flush_at,
            self.bridge.next_deadline(),
        ]
        .into_iter()
        .flatten()
        {
            next_wake = Some(match next_wake {
                Some(d) => d.min(candidate),
                None => candidate,
            });
        }
        if anim_active || welcome_shader_running {
            let anim_deadline = now + Duration::from_millis(16);
            next_wake = Some(match next_wake {
                Some(d) => d.min(anim_deadline),
                None => anim_deadline,
            });
        }

        perf_probe::phase("ui.atw", atw_started, 12_000);
        if let Some(deadline) = next_wake {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline.max(now)));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn has_active_ui_animations(ui: &UiState) -> bool {
    let controls_target = if ui.auto_hide_controls || ui.locked {
        0.0
    } else {
        1.0
    };
    let unlock_target = if ui.locked
        && ui.show_unlock_button
        && (ui.anim.unlock_ttl_secs > 0.0 || ui.unlock_hovered)
    {
        1.0
    } else {
        0.0
    };
    let unlock_ttl_active =
        ui.locked && ui.show_unlock_button && ui.anim.unlock_ttl_secs > 0.0 && !ui.unlock_hovered;
    let target_progress = if ui.is_live_stream {
        1.0
    } else if ui.duration_secs > 0.0 {
        (ui.current_secs / ui.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let target_buffer = if ui.duration_secs > 0.0 {
        (ui.buffered_secs / ui.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let reduced = ui.motion_profile == hybrid_ui::motion::MotionProfile::Reduced;
    ui.volume_spring.overflow.abs() > 0.05
        || ui.volume_spring.velocity.abs() > 0.05
        || ui.anim.modal_t < 1.0
        || ui.anim.modal_closing
        || ui.anim.playlist_t < 1.0
        || ui.anim.playlist_closing
        || ui.anim.dropdown_t < 1.0
        || ui.anim.bg_section_t < 1.0
        || ui.anim.bg_accordion_t < 1.0
        || ui.anim.bg_accordion_closing
        || ui.anim.accordion_card_animating()
        || (ui.anim.controls_t - controls_target).abs() > 0.002
        || unlock_ttl_active
        || (ui.anim.unlock_t - unlock_target).abs() > 0.002
        || ui.anim.recording_pill_t < 1.0
        || ui.anim.recording_digit_t > 0.0
        || ui.anim.welcome_t < 1.0
        || (!ui.welcome_active
            && !ui.locked
            && ((ui.anim.progress_fill_ratio - target_progress).abs() > 0.001
                || (ui.anim.progress_buffer_ratio - target_buffer).abs() > 0.001))
        || ui.anim.hover_thumb_t < 1.0
        || ui.anim.toast_t < 1.0
        || ui
            .toasts
            .iter()
            .any(|t| t.downloading || t.remaining_secs > 0.0 || t.enter_t < 1.0 || t.closing)
        || ui.anim.skip_t < 1.0
        || ui.anim.screenshot_t < 1.0
        || (ui.carousel_mode != CarouselMode::Hidden
            && (ui.anim.screenshot_ttl_secs > 0.0
                || ui.anim.screenshot_hiding
                || ui.anim.screenshot_deleting))
        || (ui.screenshot_notice.is_some()
            && (ui.anim.screenshot_notice_ttl_secs > 0.0
                || ui.anim.screenshot_notice_t < 1.0
                || ui.anim.screenshot_notice_hiding))
        || ui.skip_indicator.visible
        || ui.volume_osd.visible
        || ui.loading_visible
        || ui.network_loading_visible
        || (ui.hover_thumb_loading && ui.hover_thumb_norm.is_some())
        || matches!(
            ui.recording_indicator,
            RecordingIndicatorMode::BurstActive { .. }
                | RecordingIndicatorMode::ClipActive { .. }
                | RecordingIndicatorMode::ClipSaving
                | RecordingIndicatorMode::Saved { .. }
        )
        || (ui.playlist.open && ui.playing && ui.playlist.current_index.is_some() && !reduced)
        || ui.playlist.has_row_animations()
        || (ui.ab_loop != hybrid_ui::state::AbLoopState::Off && !reduced)
        || (ui.hover_tooltip_elapsed_secs < hybrid_ui::state::HOVER_TOOLTIP_DELAY_SECS
            && ui
                .hovered_target
                .as_ref()
                .is_some_and(|t| hybrid_ui::layout::target_has_tooltip(ui, t)))
}

fn is_slider_target(target: &HitTarget) -> bool {
    match target {
        HitTarget::ProgressSeek
        | HitTarget::VolumeSlider
        | HitTarget::EqBandSlider(_)
        | HitTarget::SpeedSlider
        | HitTarget::SubDelaySlider
        | HitTarget::SubtitleFontSizeSlider
        | HitTarget::SubtitleBgOpacitySlider
        | HitTarget::ColorPickerSpectrum
        | HitTarget::ColorPickerChannel(_) => true,
        HitTarget::BgControlInput(id) => BG_CONTROLS_CATALOG
            .iter()
            .any(|c| c.id == id && matches!(c.input_type, BgControlInputType::Range { .. })),
        _ => false,
    }
}

pub fn scale_a11y_tree_for_window(tree: &accesskit::TreeUpdate, dpr: f64) -> accesskit::TreeUpdate {
    let mut scaled = tree.clone();
    if dpr.is_finite() && (dpr - 1.0).abs() > 1e-3 && dpr > 0.0 {
        for (_, node) in &mut scaled.nodes {
            if let Some(b) = node.bounds() {
                node.set_bounds(accesskit::Rect {
                    x0: b.x0 * dpr,
                    y0: b.y0 * dpr,
                    x1: b.x1 * dpr,
                    y1: b.y1 * dpr,
                });
            }
        }
    }
    scaled
}

/// Resolves an AccessKit `NodeId` back to its backing UI [`HitTarget`] via matching `bounds`.
pub fn find_hit_target_for_accesskit_node(
    frame: &UiFrameOutput,
    node_id: accesskit::NodeId,
) -> Option<HitTarget> {
    let (_, node) = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(id, _)| *id == node_id)?;
    let b = node.bounds()?;
    let cx = ((b.x0 + b.x1) * 0.5) as f32;
    let cy = ((b.y0 + b.y1) * 0.5) as f32;

    if let Some(exact) = frame.hit_regions.iter().find(|r| {
        r.clipped_rect().is_some_and(|vis| {
            (vis.x as f64 - b.x0).abs() < 0.5
                && (vis.y as f64 - b.y0).abs() < 0.5
                && ((vis.x + vis.width) as f64 - b.x1).abs() < 0.5
                && ((vis.y + vis.height) as f64 - b.y1).abs() < 0.5
        })
    }) {
        return Some(exact.target.clone());
    }

    frame
        .hit_regions
        .iter()
        .filter(|r| r.contains(cx, cy))
        .max_by_key(|r| r.z_index)
        .map(|r| r.target.clone())
}

/// Dispatches an AccessKit `ActionRequest` against `MediaBridge` and `InputController`.
pub fn dispatch_accesskit_request(
    bridge: &mut MediaBridge,
    input: &mut InputController,
    frame: &UiFrameOutput,
    req: &ActionRequest,
) -> bool {
    let Some(target) = find_hit_target_for_accesskit_node(frame, req.target_node) else {
        return false;
    };

    match req.action {
        Action::Focus => {
            match target {
                HitTarget::PlaylistSearch => {
                    bridge.set_focused_input(Some(FocusedTextField::PlaylistSearch));
                }
                HitTarget::NetworkStreamInput => {
                    bridge.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
                }
                HitTarget::ShortcutSearch => {
                    bridge.set_focused_input(Some(FocusedTextField::ShortcutSearch));
                }
                _ => {
                    bridge.set_focused_input(None);
                }
            }
            bridge.ui.focused_target = Some(target);
            bridge.ui.focus_visible = true;
            true
        }
        Action::Click => {
            bridge.handle_hit_target(&target);
            if matches!(
                target,
                HitTarget::ShortcutResetOne(_) | HitTarget::ShortcutResetAll
            ) {
                input
                    .shortcuts
                    .apply_custom_shortcuts(&bridge.ui.custom_shortcuts);
            } else if matches!(
                target,
                HitTarget::SettingsMouseScreenshotSelect | HitTarget::DropdownOption(_)
            ) {
                input
                    .shortcuts
                    .set_screenshot_mouse_button(bridge.ui.screenshot_mouse_button);
            }
            true
        }
        Action::SetValue => match req.data.as_ref() {
            Some(ActionData::NumericValue(v)) => match target {
                HitTarget::ProgressSeek => {
                    bridge.ui.current_secs = v.clamp(0.0, bridge.ui.duration_secs.max(1.0));
                    if let Some(mpv) = &bridge.mpv {
                        let _ = mpv.seek(bridge.ui.current_secs, "absolute");
                    }
                    true
                }
                HitTarget::VolumeSlider => {
                    let max_vol = if bridge.ui.volume_boost_enabled {
                        200.0
                    } else {
                        100.0
                    };
                    bridge.set_volume_pct(v.round().clamp(0.0, max_vol) as u32);
                    true
                }
                HitTarget::EqBandSlider(idx) => {
                    bridge.set_eq_band(idx, *v);
                    true
                }
                HitTarget::SpeedSlider => {
                    bridge.set_speed(*v);
                    true
                }
                HitTarget::SubDelaySlider => {
                    bridge.set_subtitle_delay(*v);
                    true
                }
                HitTarget::SubtitleFontSizeSlider => {
                    bridge.set_subtitle_font_size(v.round().clamp(12.0, 96.0) as u32);
                    true
                }
                HitTarget::SubtitleBgOpacitySlider => {
                    bridge.set_subtitle_bg_opacity((v / 100.0).clamp(0.0, 1.0));
                    true
                }
                HitTarget::BgControlInput(ref id) => bridge.set_bg_control_value(id, *v as f32),
                HitTarget::ColorPickerChannel(ch) => {
                    let rx = if ch == 0 {
                        ((*v as f32) / 360.0).clamp(0.0, 1.0)
                    } else {
                        ((*v as f32) / 255.0).clamp(0.0, 1.0)
                    };
                    bridge.apply_color_picker_channel(ch, rx);
                    true
                }
                _ => false,
            },
            Some(ActionData::Value(text)) => match target {
                HitTarget::PlaylistSearch => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::PlaylistSearch, text);
                    bridge.playlist.search_query = bridge.ui.playlist.search_query.clone();
                    true
                }
                HitTarget::NetworkStreamInput => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::NetworkStreamUrl, text);
                    true
                }
                HitTarget::ShortcutSearch => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::ShortcutSearch, text);
                    true
                }
                _ => false,
            },
            _ => false,
        },
        Action::Increment | Action::Decrement => {
            let dir = if req.action == Action::Increment {
                1.0
            } else {
                -1.0
            };
            match target {
                HitTarget::ProgressSeek => {
                    bridge.seek_relative(dir * (bridge.ui.seek_step_secs as f64));
                    true
                }
                HitTarget::VolumeSlider => {
                    bridge.adjust_volume((dir as i32) * 5);
                    true
                }
                HitTarget::EqBandSlider(idx) => {
                    let cur = bridge.equalizer.bands.get(idx).copied().unwrap_or(0.0);
                    bridge.set_eq_band(idx, cur + dir * 0.5);
                    true
                }
                HitTarget::SpeedSlider => {
                    bridge.set_speed(bridge.ui.speed + dir * 0.25);
                    true
                }
                HitTarget::SubDelaySlider => {
                    bridge.adjust_subtitle_delay(dir * 0.1);
                    true
                }
                HitTarget::SubtitleFontSizeSlider => {
                    let next =
                        (bridge.ui.subtitle_font_size as i32 + dir as i32).clamp(12, 96) as u32;
                    bridge.set_subtitle_font_size(next);
                    true
                }
                HitTarget::SubtitleBgOpacitySlider => {
                    let next = (bridge.subtitle_style.bg_opacity + dir * 0.05).clamp(0.0, 1.0);
                    bridge.set_subtitle_bg_opacity(next);
                    true
                }
                HitTarget::BgControlInput(ref id) => {
                    if let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == id) {
                        if let BgControlInputType::Range { step, .. } = desc.input_type {
                            let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                            if let Some(cur) = bridge.current_bg_control_range_value(id) {
                                return bridge.set_bg_control_value(id, cur + (dir as f32) * st);
                            }
                        }
                    }
                    false
                }
                HitTarget::ColorPickerChannel(ch) => {
                    if ch == 0 {
                        let next_h =
                            (bridge.ui.color_picker_hue + (dir as f32) * 5.0).clamp(0.0, 360.0);
                        bridge.apply_color_picker_channel(0, next_h / 360.0);
                    } else {
                        let rgb = bridge.current_color_picker_rgb();
                        let idx = (ch - 1).min(2) as usize;
                        let next_c =
                            ((rgb[idx] * 255.0).round() + (dir as f32) * 5.0).clamp(0.0, 255.0);
                        bridge.apply_color_picker_channel(ch, next_c / 255.0);
                    }
                    true
                }
                _ => false,
            }
        }
        _ => false,
    }
}

fn rects_overlap(a: DipRect, b: DipRect) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

fn sync_hit_test_regions(subclass: &WindowSubclass, frame: &UiFrameOutput) {
    let is_fullscreen = subclass.is_fullscreen();
    let is_mini_player = subclass.is_mini_player();
    let mut max_rect_with_z: Option<(i32, DipRect)> = None;
    let mut drag_rect_with_z: Option<(i32, DipRect)> = None;
    let mut prioritized_exclusions: Vec<(i32, DipRect)> = Vec::new();
    let mut has_blocking_overlay = false;

    for region in &frame.hit_regions {
        let Some(vis_rect) = region.clipped_rect() else {
            continue;
        };
        let dr = DipRect::new(
            vis_rect.x.round() as i32,
            vis_rect.y.round() as i32,
            vis_rect.width.round() as i32,
            vis_rect.height.round() as i32,
        );
        match region.target {
            HitTarget::TitlebarMaximize => max_rect_with_z = Some((region.z_index, dr)),
            HitTarget::TitlebarDrag => drag_rect_with_z = Some((region.z_index, dr)),
            HitTarget::TitlebarMinimize | HitTarget::TitlebarClose => {
                prioritized_exclusions.push((region.z_index, dr));
            }
            HitTarget::ModalBackdrop
            | HitTarget::DropdownBackdrop
            | HitTarget::CarouselClose
            | HitTarget::CarouselConfirm => {
                has_blocking_overlay = true;
                if is_mini_player || vis_rect.y < 40.0 {
                    prioritized_exclusions.push((region.z_index, dr));
                }
            }
            _ => {
                if is_mini_player || vis_rect.y < 40.0 {
                    prioritized_exclusions.push((region.z_index, dr));
                }
            }
        }
    }

    if is_mini_player {
        // Keep mini-player interior as HTCLIENT so WM_MOUSEMOVE / winit CursorMoved always
        // fires on hover to wake the PiP controls; dragging is handled via `window.drag_window()`.
        drag_rect_with_z = None;
    }

    // Sort highest Z-index first so RecordingStopClip (Z=2501) and modals are never starved.
    prioritized_exclusions.sort_by_key(|a| std::cmp::Reverse(a.0));

    // Suppress maximize button hit-testing when a blocking modal/overlay or higher-Z control
    // (e.g. RecordingStopClip Z=2501) covers it. When the hover titlebar is visible in fullscreen
    // with no modal/overlay, keep max_rect so clicking Restore exits fullscreen cleanly.
    let max_rect = if has_blocking_overlay {
        None
    } else {
        max_rect_with_z.and_then(|(max_z, mr)| {
            let occluded = prioritized_exclusions
                .iter()
                .any(|(ez, er)| *ez > max_z && rects_overlap(mr, *er));
            (!occluded).then_some(mr)
        })
    };

    let drag_rect = if is_fullscreen || has_blocking_overlay {
        None
    } else {
        drag_rect_with_z.map(|(_, dr)| dr)
    };

    let exclusions: Vec<DipRect> = prioritized_exclusions.into_iter().map(|(_, r)| r).collect();
    subclass.set_maximize_button_rect(max_rect);
    subclass.set_titlebar_drag_rect(drag_rect);
    subclass.set_hit_test_exclusions(exclusions);
}

fn map_mouse_button(btn: MouseButton) -> Option<i32> {
    match btn {
        MouseButton::Middle => Some(1),
        MouseButton::Back => Some(3),
        MouseButton::Forward => Some(4),
        _ => None,
    }
}

/// Maps `winit::keyboard::KeyCode` to Web `KeyboardEvent.code` strings used by `ShortcutManager`.
pub fn map_key_code(code: KeyCode) -> &'static str {
    match code {
        KeyCode::Space => "Space",
        KeyCode::Enter => "Enter",
        KeyCode::Escape => "Escape",
        KeyCode::Tab => "Tab",
        KeyCode::Backspace => "Backspace",
        KeyCode::Delete => "Delete",
        KeyCode::Insert => "Insert",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PageUp",
        KeyCode::PageDown => "PageDown",
        KeyCode::ArrowLeft => "ArrowLeft",
        KeyCode::ArrowRight => "ArrowRight",
        KeyCode::ArrowUp => "ArrowUp",
        KeyCode::ArrowDown => "ArrowDown",
        KeyCode::KeyA => "KeyA",
        KeyCode::KeyB => "KeyB",
        KeyCode::KeyC => "KeyC",
        KeyCode::KeyD => "KeyD",
        KeyCode::KeyE => "KeyE",
        KeyCode::KeyF => "KeyF",
        KeyCode::KeyG => "KeyG",
        KeyCode::KeyH => "KeyH",
        KeyCode::KeyI => "KeyI",
        KeyCode::KeyJ => "KeyJ",
        KeyCode::KeyK => "KeyK",
        KeyCode::KeyL => "KeyL",
        KeyCode::KeyM => "KeyM",
        KeyCode::KeyN => "KeyN",
        KeyCode::KeyO => "KeyO",
        KeyCode::KeyP => "KeyP",
        KeyCode::KeyQ => "KeyQ",
        KeyCode::KeyR => "KeyR",
        KeyCode::KeyS => "KeyS",
        KeyCode::KeyT => "KeyT",
        KeyCode::KeyU => "KeyU",
        KeyCode::KeyV => "KeyV",
        KeyCode::KeyW => "KeyW",
        KeyCode::KeyX => "KeyX",
        KeyCode::KeyY => "KeyY",
        KeyCode::KeyZ => "KeyZ",
        KeyCode::Digit0 => "Digit0",
        KeyCode::Digit1 => "Digit1",
        KeyCode::Digit2 => "Digit2",
        KeyCode::Digit3 => "Digit3",
        KeyCode::Digit4 => "Digit4",
        KeyCode::Digit5 => "Digit5",
        KeyCode::Digit6 => "Digit6",
        KeyCode::Digit7 => "Digit7",
        KeyCode::Digit8 => "Digit8",
        KeyCode::Digit9 => "Digit9",
        KeyCode::Numpad0 => "Numpad0",
        KeyCode::Numpad1 => "Numpad1",
        KeyCode::Numpad2 => "Numpad2",
        KeyCode::Numpad3 => "Numpad3",
        KeyCode::Numpad4 => "Numpad4",
        KeyCode::Numpad5 => "Numpad5",
        KeyCode::Numpad6 => "Numpad6",
        KeyCode::Numpad7 => "Numpad7",
        KeyCode::Numpad8 => "Numpad8",
        KeyCode::Numpad9 => "Numpad9",
        KeyCode::NumpadEnter => "NumpadEnter",
        KeyCode::NumpadAdd => "NumpadAdd",
        KeyCode::NumpadSubtract => "NumpadSubtract",
        KeyCode::NumpadMultiply => "NumpadMultiply",
        KeyCode::NumpadDivide => "NumpadDivide",
        KeyCode::NumpadDecimal => "NumpadDecimal",
        KeyCode::NumpadEqual => "NumpadEqual",
        KeyCode::CapsLock => "CapsLock",
        KeyCode::NumLock => "NumLock",
        KeyCode::ScrollLock => "ScrollLock",
        KeyCode::PrintScreen => "PrintScreen",
        KeyCode::Pause => "Pause",
        KeyCode::ContextMenu => "ContextMenu",
        KeyCode::F1 => "F1",
        KeyCode::F2 => "F2",
        KeyCode::F3 => "F3",
        KeyCode::F4 => "F4",
        KeyCode::F5 => "F5",
        KeyCode::F6 => "F6",
        KeyCode::F7 => "F7",
        KeyCode::F8 => "F8",
        KeyCode::F9 => "F9",
        KeyCode::F10 => "F10",
        KeyCode::F11 => "F11",
        KeyCode::F12 => "F12",
        KeyCode::Period => "Period",
        KeyCode::Comma => "Comma",
        KeyCode::Slash => "Slash",
        KeyCode::Backslash => "Backslash",
        KeyCode::Semicolon => "Semicolon",
        KeyCode::Quote => "Quote",
        KeyCode::Backquote => "Backquote",
        KeyCode::BracketLeft => "BracketLeft",
        KeyCode::BracketRight => "BracketRight",
        KeyCode::Equal => "Equal",
        KeyCode::Minus => "Minus",
        _ => "",
    }
}

/// Launches the live `winit` desktop player event loop.
pub fn run_desktop_app(
    cli: AppCliArgs,
    single_instance: SingleInstanceServer,
    user_data_dir: PathBuf,
) -> Result<(), String> {
    let rt = Arc::new(Runtime::new().map_err(|e| format!("tokio runtime failed: {e}"))?);
    run_desktop_app_with_runtime(cli, single_instance, user_data_dir, rt)
}

/// Launches the live `winit` desktop player event loop using a caller-owned shared Tokio runtime.
pub fn run_desktop_app_with_runtime(
    cli: AppCliArgs,
    single_instance: SingleInstanceServer,
    user_data_dir: PathBuf,
    rt: Arc<Runtime>,
) -> Result<(), String> {
    let mut bridge = MediaBridge::new(user_data_dir, Arc::clone(&rt));
    if let Err(err) = bridge.init_mpv_engine() {
        eprintln!("[hybrid-app] mpv init deferred/unavailable: {err}");
    }

    let input = InputController::new(
        bridge.db.preferences.custom_shortcuts.clone(),
        bridge.db.preferences.screenshot_mouse_button,
    );

    let event_loop = EventLoop::<AppUserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("winit EventLoop::build: {e}"))?;
    let proxy = event_loop.create_proxy();
    let wake_proxy = proxy.clone();
    bridge.set_wake_callback(Arc::new(move || {
        let _ = wake_proxy.send_event(AppUserEvent::Wake);
    }));
    let net_wake_proxy = proxy.clone();

    let initial_theme = bridge.ui.theme;
    let initial_title = bridge.ui.window_title.clone();
    let mut app = DesktopApp {
        rt,
        cli,
        bridge,
        input,
        ui_engine: HybridUi::new(),
        proxy,
        single_instance: Some(single_instance),
        sleep_inhibitor: DisplaySleepInhibitor::new(),
        state: None,
        network_rx: spawn_network_change_listener_with_wake(Some(Arc::new(move || {
            let _ = net_wake_proxy.send_event(AppUserEvent::Wake);
        }))),
        last_network_online: has_online_network_adapter(),
        mods: ModifiersState::default(),
        cursor_dip: (0.0, 0.0),
        mouse_down: false,
        active_slider_drag: None,
        playlist_resize_drag: None,
        playlist_row_drag: None,
        last_left_release: None,
        last_mini_drag_press: None,
        suppress_next_left_release: false,
        pending_video_click: None,
        pending_drop_paths: Vec::new(),
        drop_flush_at: None,
        pending_companion_subtitles: Vec::new(),
        companion_subtitle_flush_at: None,
        started_at: Instant::now(),
        last_tick: Instant::now(),
        last_shell_theme: initial_theme,
        last_window_title: initial_title,
        last_gridmotion_gen: 0,
        last_auto_hide: false,
        window_focused: true,
        last_ime_allowed: false,
        fatal_tdr_notified: false,
        ui_dirty: true,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("winit run_app: {e}"))
}

fn is_focusable_modal_target(target: &HitTarget) -> bool {
    !matches!(
        target,
        HitTarget::ModalBackdrop
            | HitTarget::ModalPanelSurface
            | HitTarget::DropdownBackdrop
            | HitTarget::PopoverSurface
            | HitTarget::BgAccordionSurface
            | HitTarget::ControlsBarSurface
            | HitTarget::PlaylistSurface
            | HitTarget::PlaylistResizeHandle
            | HitTarget::WelcomeContentSurface
            | HitTarget::VolumeContainerSurface
            | HitTarget::ShortcutScrollArea
            | HitTarget::ToastDismiss(_)
            | HitTarget::ToastUpdateNow
            | HitTarget::SinglePreviewOpenFolder
            | HitTarget::CarouselPrev
            | HitTarget::CarouselNext
            | HitTarget::CarouselConfirm
            | HitTarget::CarouselClose
            | HitTarget::RecordingStopClip
            | HitTarget::RecordingOpenFolder
    )
}

fn collect_modal_focusables(frame: &UiFrameOutput) -> Vec<HitTarget> {
    let mut focusables = Vec::new();
    for region in &frame.hit_regions {
        if region.z_index >= ZIndex::MODAL_OVERLAY
            && region.z_index < ZIndex::TOAST_CONTAINER
            && is_focusable_modal_target(&region.target)
            && !focusables.contains(&region.target)
        {
            focusables.push(region.target.clone());
        }
    }
    focusables
}

fn is_interactive_control_for_space(target: &HitTarget) -> bool {
    match target {
        HitTarget::ModalBackdrop
        | HitTarget::ModalPanelSurface
        | HitTarget::DropdownBackdrop
        | HitTarget::PopoverSurface
        | HitTarget::BgAccordionSurface
        | HitTarget::ControlsBarSurface
        | HitTarget::PlaylistSurface
        | HitTarget::PlaylistResizeHandle
        | HitTarget::WelcomeContentSurface
        | HitTarget::VolumeContainerSurface
        | HitTarget::ShortcutScrollArea
        | HitTarget::ProgressSeek
        | HitTarget::VolumeSlider
        | HitTarget::EqBandSlider(_)
        | HitTarget::SpeedSlider
        | HitTarget::SubDelaySlider
        | HitTarget::SubtitleFontSizeSlider
        | HitTarget::SubtitleBgOpacitySlider
        | HitTarget::PlaylistSearch
        | HitTarget::NetworkStreamInput
        | HitTarget::ShortcutSearch
        | HitTarget::ColorPickerSpectrum
        | HitTarget::ColorPickerChannel(_) => false,
        HitTarget::BgControlInput(id) => !BG_CONTROLS_CATALOG
            .iter()
            .any(|c| c.id == id && matches!(c.input_type, BgControlInputType::Range { .. })),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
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
}
