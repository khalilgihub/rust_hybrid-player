//! Taffy flex/box layout & UI frame builder for Hybrid Player.
//! Translates `.rust-migration/tokens-and-metrics.md` 1:1 into `UiFrameOutput` render primitives,
//! responsive visibility rules, hit regions, Chameleon skins, and AccessKit tree updates.

use std::cell::RefCell;

use hybrid_core::equalizer::EqualizerPreset;
use hybrid_core::shortcuts::{
    format_combo_compact, format_combo_for_display, ShortcutManager, SHORTCUT_CATEGORIES,
};
use hybrid_shaders::{
    parse_hex_rgb, ChameleonSkin, CssBackdropRule, GlassRect, GridAspectRatio, QualityTier,
    ThemeMode, WelcomeBackgroundKind,
};
use taffy::prelude::*;

use crate::a11y::build_accessibility_tree;
use crate::fonts::{FontRole, TextEngine};
use crate::icons::SvgVariant;
use crate::motion::{
    cubic_bezier, evaluate_keyframe, lerp, KeyframeId, KeyframeSample, MotionProfile,
};
use crate::primitives::{
    BreakpointState, CursorHint, HitRegion, HitTarget, RectPx, TextAlign, UiFrameOutput,
    UiGlassPrimitive, UiImageSlot, UiShaderSlot, UiSolidRect, UiSvgQuad, UiTextRun, VirtualSlice,
};
use crate::state::{
    AbLoopState, BgControlInputType, CarouselMode, ColorPickerTarget, DropdownKind,
    FocusedTextField, ModalId, RecordingIndicatorMode, RepeatMode, ToastKind, UiState,
    WindowMaximizeState, BG_CONTROLS_CATALOG, COLOR_PICKER_SWATCHES, HOVER_TOOLTIP_DELAY_SECS,
    MAX_VISIBLE_TOASTS, PLAYLIST_ITEM_HEIGHT, SPEED_PRESETS,
};
use crate::svg_catalog::SvgId;
use crate::tokens::{
    parse_hex_rgb_u8, rgba, rgba8, ChameleonTokens, FontConfig, RootTokens, ThemeTokens, ZIndex,
    SUBTITLE_FONT_SIZE_MAX, SUBTITLE_FONT_SIZE_MIN,
};

mod controls;
mod mini_player;
mod modals;
mod overlays;
mod playlist;
mod titlebar;
mod welcome;

pub use modals::{bg_settings_scroll_max, modal_scroll_max, settings_scroll_max};
pub(crate) use modals::dropdown_option_labels;

use controls::build_controls_bar;
use mini_player::build_mini_player_overlay;
use modals::{build_floating_popovers, build_modal, compute_modal_panel_rect};
use overlays::build_overlays;
use playlist::build_playlist_sidebar;
use titlebar::build_titlebar;
use welcome::build_welcome_screen;

const TITLEBAR_HEIGHT: f32 = 36.0;

thread_local! {
    static LAYOUT_TEXT_ENGINE: RefCell<TextEngine> = RefCell::new(TextEngine::new());
}

fn measure_text_width(
    text: &str,
    role: FontRole,
    font_size_px: f32,
    weight: u16,
    letter_spacing_px: f32,
    cfg: FontConfig,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let line_height_px = (font_size_px * 1.25).round();
    LAYOUT_TEXT_ENGINE.with(|cell| {
        let mut engine = cell.borrow_mut();
        engine
            .measure_with_options(
                text,
                font_size_px,
                line_height_px,
                None,
                role,
                weight,
                cfg,
                letter_spacing_px,
                false,
            )
            .width
    })
}

fn measure_wrapped_text(
    text: &str,
    role: FontRole,
    font_size_px: f32,
    line_height_px: f32,
    max_width: f32,
    weight: u16,
    cfg: FontConfig,
) -> (f32, f32, usize) {
    if text.is_empty() {
        return (0.0, line_height_px, 1);
    }
    LAYOUT_TEXT_ENGINE.with(|cell| {
        let mut engine = cell.borrow_mut();
        let m = engine.measure_with_options(
            text,
            font_size_px,
            line_height_px,
            Some(max_width.max(24.0)),
            role,
            weight,
            cfg,
            0.0,
            true,
        );
        (m.width, m.height, m.line_count.max(1))
    })
}

/// Style A (Frosted Cinema) HUD glass surface with clean erfc drop shadow and 1px specular rim.
fn hud_frosted_glass(
    rect: RectPx,
    corner_radii: [f32; 4],
    fill: [f32; 4],
    border: [f32; 4],
    is_notch: bool,
) -> GlassRect {
    let mut g = GlassRect::new(
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        0.0,
        ThemeMode::Dark,
    );
    g.corner_radii = corner_radii;
    g.blur_px = 22.0;
    g.saturation = 1.65;
    g.border_width = 1.0;
    g.fill_color_0 = fill;
    g.fill_color_1 = fill;
    g.border_color_0 = border;
    g.border_color_1 = border;
    g.border_color_2 = border;
    if is_notch {
        g.inset_highlight = [0.0; 4];
        g.shadow_offset = [0.0, 3.0];
        g.shadow_blur = 10.0;
        g.shadow_spread = -2.0;
        g.shadow_color = [0.0, 0.0, 0.0, 0.28];
    } else {
        g.inset_highlight = rgba(255, 255, 255, 0.14);
        g.shadow_offset = [0.0, 4.0];
        g.shadow_blur = 14.0;
        g.shadow_spread = -2.0;
        g.shadow_color = [0.0, 0.0, 0.0, 0.34];
    }
    g
}

#[inline]
fn rgba_f32_to_u8(c: [f32; 4]) -> [u8; 4] {
    [
        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

struct FrameBuilder {
    hovered: Option<HitTarget>,
    shader_slots: Vec<UiShaderSlot>,
    glass_panels: Vec<UiGlassPrimitive>,
    solid_rects: Vec<UiSolidRect>,
    image_slots: Vec<UiImageSlot>,
    text_runs: Vec<UiTextRun>,
    svg_quads: Vec<UiSvgQuad>,
    hit_regions: Vec<HitRegion>,
}

#[derive(Clone, Copy)]
struct FrameCheckpoint {
    shader: usize,
    glass: usize,
    solid: usize,
    img: usize,
    text: usize,
    svg: usize,
    hit: usize,
}

impl FrameBuilder {
    fn new(hovered: Option<HitTarget>) -> Self {
        Self {
            hovered,
            shader_slots: Vec::new(),
            glass_panels: Vec::new(),
            solid_rects: Vec::new(),
            image_slots: Vec::new(),
            text_runs: Vec::new(),
            svg_quads: Vec::new(),
            hit_regions: Vec::new(),
        }
    }

    fn checkpoint(&self) -> FrameCheckpoint {
        FrameCheckpoint {
            shader: self.shader_slots.len(),
            glass: self.glass_panels.len(),
            solid: self.solid_rects.len(),
            img: self.image_slots.len(),
            text: self.text_runs.len(),
            svg: self.svg_quads.len(),
            hit: self.hit_regions.len(),
        }
    }

    fn apply_subtree_anim(
        &mut self,
        cp: FrameCheckpoint,
        origin_x: f32,
        origin_y: f32,
        kf: KeyframeSample,
        apply_rotate: bool,
    ) {
        let sx = kf.scale_x;
        let sy = kf.scale_y;
        let tx = kf.translate_x;
        let ty = kf.translate_y;
        let op = kf.opacity.clamp(0.0, 1.0);
        let bright = kf.brightness.max(0.0);
        let rot_deg = if apply_rotate { kf.rotate_deg } else { 0.0 };
        let rot_rad = rot_deg.to_radians();
        if (sx - 1.0).abs() < 1e-4
            && (sy - 1.0).abs() < 1e-4
            && tx.abs() < 1e-3
            && ty.abs() < 1e-3
            && (op - 1.0).abs() < 1e-4
            && (bright - 1.0).abs() < 1e-4
            && rot_rad.abs() < 1e-6
        {
            return;
        }
        let (cos_r, sin_r) = (rot_rad.cos(), rot_rad.sin());

        // Scale about the subtree origin, then rotate each centre about that same
        // origin so the whole subtree tilts as one (CSS `transform` semantics).
        // Clip rectangles stay screen-space axis-aligned.
        let transform_center = |cx: f32, cy: f32| -> (f32, f32) {
            let scx = origin_x + (cx - origin_x) * sx;
            let scy = origin_y + (cy - origin_y) * sy;
            // CSS `transform: scale(s) rotate(r) translateY(t)` applies the
            // translation in the scaled/rotated local space: effective offset
            // is R * (t * s). Electron's computed matrix shows 24px * 0.75 = 18px.
            let stx = tx * sx;
            let sty = ty * sy;
            let (otx, oty) = if rot_rad.abs() < 1e-6 {
                (stx, sty)
            } else {
                (stx * cos_r - sty * sin_r, stx * sin_r + sty * cos_r)
            };
            if rot_rad.abs() < 1e-6 {
                (scx + otx, scy + oty)
            } else {
                let dx = scx - origin_x;
                let dy = scy - origin_y;
                (
                    origin_x + dx * cos_r - dy * sin_r + otx,
                    origin_y + dx * sin_r + dy * cos_r + oty,
                )
            }
        };
        let transform_rect = |r: RectPx| -> RectPx {
            let (cx, cy) = transform_center(r.x + r.width * 0.5, r.y + r.height * 0.5);
            let nw = r.width * sx;
            let nh = r.height * sy;
            RectPx::new(cx - nw * 0.5, cy - nh * 0.5, nw, nh)
        };
        let transform_clip = |r: RectPx| -> RectPx {
            let (cx, cy) = transform_center(r.x + r.width * 0.5, r.y + r.height * 0.5);
            let nw = r.width * sx;
            let nh = r.height * sy;
            RectPx::new(cx - nw * 0.5, cy - nh * 0.5, nw, nh)
        };
        fn apply_bright(c: &mut [f32; 4], b: f32) {
            c[0] = (c[0] * b).clamp(0.0, 1.0);
            c[1] = (c[1] * b).clamp(0.0, 1.0);
            c[2] = (c[2] * b).clamp(0.0, 1.0);
        }

        let font_scale = ((sx + sy) * 0.5).max(0.1);
        for slot in &mut self.shader_slots[cp.shader..] {
            slot.rect = transform_rect(slot.rect);
            slot.opacity *= op;
            slot.clip_rect = slot.clip_rect.map(transform_clip);
        }
        for g in &mut self.glass_panels[cp.glass..] {
            let r = transform_rect(RectPx::new(
                g.glass.x,
                g.glass.y,
                g.glass.width,
                g.glass.height,
            ));
            g.glass.x = r.x;
            g.glass.y = r.y;
            g.glass.width = r.width;
            g.glass.height = r.height;
            g.glass.rotation_deg += rot_deg;
            g.glass.opacity *= op;
            g.glass.shadow_color[3] *= op;
            apply_bright(&mut g.glass.fill_color_0, bright);
            apply_bright(&mut g.glass.fill_color_1, bright);
            apply_bright(&mut g.glass.border_color_0, bright);
            apply_bright(&mut g.glass.border_color_1, bright);
            apply_bright(&mut g.glass.border_color_2, bright);
            apply_bright(&mut g.glass.inset_highlight, bright);
            apply_bright(&mut g.glass.outer_ring_color, bright);
            apply_bright(&mut g.glass.shadow_color, bright);
            g.clip_rect = g.clip_rect.map(transform_clip);
        }
        for s in &mut self.solid_rects[cp.solid..] {
            s.rect = transform_rect(s.rect);
            s.rotation_deg += rot_deg;
            apply_bright(&mut s.color, bright);
            apply_bright(&mut s.border_color, bright);
            if let Some((ref mut grad, _)) = s.gradient {
                apply_bright(grad, bright);
                grad[3] *= op;
            }
            s.color[3] *= op;
            s.border_color[3] *= op;
            s.clip_rect = s.clip_rect.map(transform_clip);
        }
        for im in &mut self.image_slots[cp.img..] {
            im.rect = transform_rect(im.rect);
            im.rotation_deg += rot_deg;
            im.opacity *= op;
            im.brightness *= bright;
            im.clip_rect = im.clip_rect.map(transform_clip);
        }
        for t in &mut self.text_runs[cp.text..] {
            t.rect = transform_rect(t.rect);
            t.rotation_deg += rot_deg;
            t.font_size_px *= font_scale;
            t.line_height_px *= font_scale;
            apply_bright(&mut t.color, bright);
            t.color[3] *= op;
            t.clip_rect = t.clip_rect.map(transform_clip);
        }
        for q in &mut self.svg_quads[cp.svg..] {
            q.rect = transform_rect(q.rect);
            q.opacity *= op;
            q.rotation_deg += rot_deg;
            let b = bright.clamp(0.0, 2.0);
            for ch in &mut q.tint_rgba[..3] {
                *ch = ((*ch as f32) * b).round().clamp(0.0, 255.0) as u8;
            }
            q.clip_rect = q.clip_rect.map(transform_clip);
        }
        for h in &mut self.hit_regions[cp.hit..] {
            h.rect = transform_rect(h.rect);
        }
    }

    #[inline]
    fn is_hovered(&self, target: HitTarget) -> bool {
        self.hovered.as_ref() == Some(&target)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_glass(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        radius: f32,
        rule: Option<CssBackdropRule>,
        skin: ChameleonSkin,
        theme: &ThemeTokens,
        clip_rect: Option<RectPx>,
    ) {
        let mut glass = GlassRect::new(rect.x, rect.y, rect.width, rect.height, radius, theme.mode)
            .with_chameleon_skin(skin, theme.mode);
        if let Some(r) = rule {
            glass = glass.with_backdrop_rule(r, theme.mode);
        }
        self.glass_panels.push(UiGlassPrimitive {
            id: id.into(),
            z_index,
            glass,
            backdrop_rule: rule,
            chameleon_skin: skin,
            clip_rect,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_custom_glass(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        glass: GlassRect,
        backdrop_rule: Option<CssBackdropRule>,
        clip_rect: Option<RectPx>,
    ) {
        let skin = glass.skin;
        self.glass_panels.push(UiGlassPrimitive {
            id: id.into(),
            z_index,
            glass,
            backdrop_rule,
            chameleon_skin: skin,
            clip_rect,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_solid(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        color: [f32; 4],
        corner_radii: [f32; 4],
        border_width: f32,
        border_color: [f32; 4],
        clip_rect: Option<RectPx>,
    ) {
        self.solid_rects.push(UiSolidRect {
            id: id.into(),
            z_index,
            rect,
            color,
            gradient: None,
            corner_radii,
            border_width,
            border_color,
            clip_rect,
            rotation_deg: 0.0,
            brightness: 1.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_gradient(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        start_color: [f32; 4],
        end_color: [f32; 4],
        angle_deg: f32,
        corner_radii: [f32; 4],
        border_width: f32,
        border_color: [f32; 4],
        clip_rect: Option<RectPx>,
    ) {
        self.solid_rects.push(UiSolidRect {
            id: id.into(),
            z_index,
            rect,
            color: start_color,
            gradient: Some((end_color, angle_deg)),
            corner_radii,
            border_width,
            border_color,
            clip_rect,
            rotation_deg: 0.0,
            brightness: 1.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        text: impl Into<String>,
        font_role: FontRole,
        font_size_px: f32,
        weight: u16,
        color: [f32; 4],
        align: TextAlign,
        clip_rect: Option<RectPx>,
    ) {
        self.push_text_spaced(
            id,
            z_index,
            rect,
            text,
            font_role,
            font_size_px,
            weight,
            0.0,
            color,
            align,
            clip_rect,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_spaced(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        text: impl Into<String>,
        font_role: FontRole,
        font_size_px: f32,
        weight: u16,
        letter_spacing_px: f32,
        color: [f32; 4],
        align: TextAlign,
        clip_rect: Option<RectPx>,
    ) {
        self.text_runs.push(UiTextRun {
            id: id.into(),
            z_index,
            rect,
            text: text.into(),
            font_role,
            font_size_px,
            line_height_px: (font_size_px * 1.25).round(),
            weight,
            letter_spacing_px,
            color,
            align,
            allow_wrap: false,
            italic: false,
            clip_rect,
            rotation_deg: 0.0,
            brightness: 1.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_italic(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        text: impl Into<String>,
        font_role: FontRole,
        font_size_px: f32,
        weight: u16,
        color: [f32; 4],
        align: TextAlign,
        clip_rect: Option<RectPx>,
    ) {
        self.push_text(
            id,
            z_index,
            rect,
            text,
            font_role,
            font_size_px,
            weight,
            color,
            align,
            clip_rect,
        );
        if let Some(run) = self.text_runs.last_mut() {
            run.italic = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_wrapped(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        rect: RectPx,
        text: impl Into<String>,
        font_role: FontRole,
        font_size_px: f32,
        weight: u16,
        color: [f32; 4],
        align: TextAlign,
        clip_rect: Option<RectPx>,
    ) {
        self.text_runs.push(UiTextRun {
            id: id.into(),
            z_index,
            rect,
            text: text.into(),
            font_role,
            font_size_px,
            line_height_px: (font_size_px * 1.35).round(),
            weight,
            letter_spacing_px: 0.0,
            color,
            align,
            allow_wrap: true,
            italic: false,
            clip_rect,
            rotation_deg: 0.0,
            brightness: 1.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_svg(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        svg: SvgId,
        variant: SvgVariant,
        rect: RectPx,
        tint_rgba: [u8; 4],
        clip_rect: Option<RectPx>,
    ) {
        self.push_svg_rotated(id, z_index, svg, variant, rect, tint_rgba, 0.0, clip_rect);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_svg_rotated(
        &mut self,
        id: impl Into<String>,
        z_index: i32,
        svg: SvgId,
        variant: SvgVariant,
        rect: RectPx,
        tint_rgba: [u8; 4],
        rotation_deg: f32,
        clip_rect: Option<RectPx>,
    ) {
        self.svg_quads.push(UiSvgQuad {
            id: id.into(),
            z_index,
            svg,
            variant,
            rect,
            tint_rgba,
            opacity: 1.0,
            rotation_deg,
            brightness: 1.0,
            clip_rect,
        });
    }

    fn intersect_rect(a: RectPx, b: RectPx) -> Option<RectPx> {
        a.intersect(b)
    }

    fn push_hit(&mut self, target: HitTarget, z_index: i32, rect: RectPx, cursor: CursorHint) {
        self.hit_regions.push(HitRegion {
            target,
            z_index,
            rect,
            cursor,
            clip_rect: None,
        });
    }

    fn push_hit_clipped(
        &mut self,
        target: HitTarget,
        z_index: i32,
        rect: RectPx,
        clip: RectPx,
        cursor: CursorHint,
    ) {
        if Self::intersect_rect(rect, clip).is_some() {
            self.hit_regions.push(HitRegion {
                target,
                z_index,
                rect,
                cursor,
                clip_rect: Some(clip),
            });
        }
    }

    fn clip_hits_since(&mut self, hit_start: usize, clip: RectPx) {
        let mut idx = hit_start;
        while idx < self.hit_regions.len() {
            let effective_clip = match self.hit_regions[idx].clip_rect {
                Some(prev) => Self::intersect_rect(prev, clip),
                None => Some(clip),
            };
            if let Some(eff_clip) = effective_clip {
                if Self::intersect_rect(self.hit_regions[idx].rect, eff_clip).is_some() {
                    self.hit_regions[idx].clip_rect = Some(eff_clip);
                    idx += 1;
                    continue;
                }
            }
            self.hit_regions.remove(idx);
        }
    }

    fn scroll_and_clip_subtree(
        &mut self,
        cp: FrameCheckpoint,
        scroll_y: f32,
        clip: RectPx,
        panel_rect: RectPx,
    ) {
        // Stationary panel clips become `clip`; per-element child clips (e.g. track pill bounds)
        // must shift by `-scroll_y` before intersecting with `clip` so scrolled text stays visible.
        let clip_opt = |existing: Option<RectPx>| -> Option<RectPx> {
            match existing {
                Some(r) if r == panel_rect => Some(clip),
                Some(mut r) => {
                    r.y -= scroll_y;
                    Self::intersect_rect(r, clip).or(Some(RectPx::new(clip.x, clip.y, 0.0, 0.0)))
                }
                None => Some(clip),
            }
        };
        for slot in &mut self.shader_slots[cp.shader..] {
            slot.rect.y -= scroll_y;
            slot.clip_rect = clip_opt(slot.clip_rect);
        }
        for g in &mut self.glass_panels[cp.glass..] {
            g.glass.y -= scroll_y;
            g.clip_rect = clip_opt(g.clip_rect);
        }
        for s in &mut self.solid_rects[cp.solid..] {
            s.rect.y -= scroll_y;
            s.clip_rect = clip_opt(s.clip_rect);
        }
        for im in &mut self.image_slots[cp.img..] {
            im.rect.y -= scroll_y;
            im.clip_rect = clip_opt(im.clip_rect);
        }
        for q in &mut self.svg_quads[cp.svg..] {
            q.rect.y -= scroll_y;
            q.clip_rect = clip_opt(q.clip_rect);
        }
        for t in &mut self.text_runs[cp.text..] {
            t.rect.y -= scroll_y;
            t.clip_rect = clip_opt(t.clip_rect);
        }
        for h in &mut self.hit_regions[cp.hit..] {
            h.rect.y -= scroll_y;
            if let Some(ref mut hr_clip) = h.clip_rect {
                if *hr_clip != panel_rect {
                    hr_clip.y -= scroll_y;
                }
            }
        }
        self.clip_hits_since(cp.hit, clip);
    }
}

#[inline]
fn is_hovered(state: &UiState, target: &HitTarget) -> bool {
    state.hovered_target.as_ref() == Some(target)
}

#[inline]
fn parse_hex_rgba(hex: &str) -> Option<[f32; 4]> {
    parse_hex_rgb_u8(hex)
        .map(|[r, g, b]| [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
}

#[inline]
fn with_alpha(c: [f32; 4], alpha: f32) -> [f32; 4] {
    [c[0], c[1], c[2], alpha]
}

#[inline]
fn clamped_viewport(state: &UiState) -> (f32, f32) {
    if state.mini_player {
        (state.viewport_w.max(300.0), state.viewport_h.max(170.0))
    } else {
        (state.viewport_w.max(320.0), state.viewport_h.max(240.0))
    }
}

pub fn compute_main_viewport_width(state: &UiState) -> f32 {
    let (w, _h) = clamped_viewport(state);
    if state.mini_player {
        return w;
    }
    let raw_pw = state.playlist.effective_width(w);
    let playlist_eased = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.playlist_t);
    let playlist_w = if state.playlist.open {
        raw_pw * playlist_eased
    } else if state.anim.playlist_closing && state.anim.playlist_t < 1.0 {
        raw_pw * (1.0 - playlist_eased)
    } else {
        0.0
    };
    (w - playlist_w).max(0.0)
}

/// Computes the complete `UiFrameOutput` for one frame using `taffy` flexbox/box layout.
pub fn build_ui_frame(state: &UiState) -> UiFrameOutput {
    let (w, h) = clamped_viewport(state);
    let bp = BreakpointState::evaluate(w, h, state.playlist.open);
    let theme = state.theme_tokens();
    let mut b = FrameBuilder::new(state.hovered_target.clone());

    let raw_pw = state.playlist.effective_width(w);
    let playlist_eased = cubic_bezier(0.16, 1.0, 0.3, 1.0, state.anim.playlist_t);
    let playlist_w = if state.playlist.open {
        raw_pw * playlist_eased
    } else if state.anim.playlist_closing && state.anim.playlist_t < 1.0 {
        raw_pw * (1.0 - playlist_eased)
    } else {
        0.0
    };
    let main_w = (w - playlist_w).max(0.0);
    // Evaluate control-bar breakpoints against the actual main viewport width when the
    // playlist is widened beyond the default 320px sidebar so controls never overflow behind it.
    let ctrl_bp = if state.playlist.open && playlist_w > 320.0 {
        BreakpointState::evaluate((main_w + 320.0).min(w), h, true)
    } else {
        bp
    };

    // 1. Welcome Shader Backdrop (full window behind UI when welcome screen active)
    if state.welcome_active && state.welcome_background != WelcomeBackgroundKind::None {
        b.shader_slots.push(UiShaderSlot {
            id: "welcome-shader-backdrop".to_string(),
            z_index: ZIndex::ACTIVE_CANVAS,
            kind: state.welcome_background,
            rect: RectPx::new(0.0, 0.0, w, h),
            is_preview: false,
            opacity: 1.0,
            clip_rect: None,
        });
    }

    // Video Curtain & Paused Frame Overlay (behind active UI elements, above video surface)
    if !state.welcome_active {
        if state.paused_frame_visible {
            let rect = if state.video_aspect_ratio > 0.001 && h > 0.0 && main_w > 0.0 {
                let win_aspect = main_w / h;
                if win_aspect > state.video_aspect_ratio {
                    let fit_w = h * state.video_aspect_ratio;
                    let fit_x = (main_w - fit_w) * 0.5;
                    RectPx::new(fit_x, 0.0, fit_w, h)
                } else {
                    let fit_h = main_w / state.video_aspect_ratio;
                    let fit_y = (h - fit_h) * 0.5;
                    RectPx::new(0.0, fit_y, main_w, fit_h)
                }
            } else {
                RectPx::new(0.0, 0.0, main_w, h)
            };
            b.image_slots.push(UiImageSlot {
                id: "paused-frame-overlay".to_string(),
                z_index: ZIndex::PAUSED_FRAME_OVERLAY,
                rect,
                corner_radius: 0.0,
                opacity: 1.0,
                key: format!("paused-frame:{}", state.paused_frame_generation),
                clip_rect: None,
                rotation_deg: 0.0,
                brightness: 1.0,
            });
        }
        if state.video_curtain_visible {
            b.push_solid(
                "video-curtain",
                ZIndex::VIDEO_CURTAIN,
                RectPx::new(0.0, 0.0, main_w, h),
                [0.0, 0.0, 0.0, 1.0],
                [0.0; 4],
                0.0,
                [0.0; 4],
                None,
            );
        }
    }

    // 2. Titlebar (`height: 36px`, `right: playlist_w` when playlist open, `z: 1400`)
    // Matches `main.css:180-183, 264-269, 434-455, 1095-1100`: hidden when locked, always visible
    // when playlist open, and synced with `auto_hide_controls` + fullscreen/maximized slide-up.
    if !state.locked && !(state.mini_player && !state.welcome_active) {
        let tb_hidden = state.auto_hide_controls && !state.playlist.open;
        if !tb_hidden || state.anim.controls_t > 0.005 {
            let tb_cp = b.checkpoint();
            build_titlebar(&mut b, state, &bp, &theme, main_w);
            if tb_hidden && state.anim.controls_t < 0.999 {
                let tb_alpha = state.anim.controls_t.clamp(0.0, 1.0);
                let slide_y = if matches!(
                    state.window_maximize_state,
                    WindowMaximizeState::Fullscreen | WindowMaximizeState::Maximized
                ) {
                    -(1.0 - tb_alpha) * TITLEBAR_HEIGHT
                } else {
                    0.0
                };
                b.apply_subtree_anim(
                    tb_cp,
                    main_w * 0.5,
                    0.0,
                    KeyframeSample {
                        opacity: tb_alpha,
                        translate_y: slide_y,
                        ..Default::default()
                    },
                    false,
                );
                b.hit_regions.truncate(tb_cp.hit);
            } else if state.welcome_active && state.anim.welcome_t < 0.999 {
                // Electron `body.welcome-active .titlebar` -> welcomeTitlebarIn.
                let kf = evaluate_keyframe(
                    KeyframeId::WelcomeTitlebarIn,
                    state.anim.welcome_t,
                    state.motion_profile,
                );
                b.apply_subtree_anim(tb_cp, main_w * 0.5, TITLEBAR_HEIGHT * 0.5, kf, false);
            }
        }
    }

    // 3. Welcome Screen (`z: 15`, hidden `.welcome-content` when BG Settings drawer open per `main.css:2983-2986`)
    // Center welcome content in `main_w` (`w - playlist_w`) so `[Open Link]` is never occluded by the playlist drawer.
    if state.welcome_active && state.active_modal != Some(ModalId::BgSettings) {
        let welcome_cp = b.checkpoint();
        build_welcome_screen(&mut b, state, &bp, &theme, main_w, h);
        if state.anim.welcome_t < 0.999 {
            // Electron `.btn-primary/.btn-open-link/.welcome-recent` -> welcomeControlIn.
            let kf = evaluate_keyframe(
                KeyframeId::WelcomeControlIn,
                state.anim.welcome_t,
                state.motion_profile,
            );
            b.apply_subtree_anim(welcome_cp, main_w * 0.5, h * 0.72, kf, false);
        }
    }

    // 3b. Audio-Only Mode stage (`player.js:422-432`, `app.js:2335-2353`)
    if !state.welcome_active && state.is_audio_only && !state.loading_visible {
        let card_w = (main_w - 64.0)
            .clamp(120.0, 420.0)
            .min((main_w - 16.0).max(80.0));
        let card_h = 188.0;
        let card_rect = RectPx::new(
            (main_w - card_w) * 0.5,
            ((h - card_h) * 0.46).max(TITLEBAR_HEIGHT + 24.0),
            card_w,
            card_h,
        );
        b.push_glass(
            "audio-mode-stage",
            ZIndex::VIDEO_OVERLAY_BASE,
            card_rect,
            RootTokens::RADIUS_LG,
            None,
            ChameleonSkin::None,
            &theme,
            None,
        );
        let icon_box = RectPx::new(
            card_rect.x + (card_rect.width - 56.0) * 0.5,
            card_rect.y + 26.0,
            56.0,
            56.0,
        );
        b.push_solid(
            "audio-mode-icon-ring",
            ZIndex::VIDEO_OVERLAY_BASE,
            icon_box,
            with_alpha(theme.accent, 0.16),
            [28.0; 4],
            1.0,
            with_alpha(theme.accent, 0.45),
            None,
        );
        b.push_svg(
            "audio-mode-icon",
            ZIndex::VIDEO_OVERLAY_BASE,
            SvgId::CtrlAudioTrack,
            SvgVariant::Default,
            RectPx::new(icon_box.x + 15.0, icon_box.y + 15.0, 26.0, 26.0),
            rgba_f32_to_u8(theme.accent),
            None,
        );
        let title_text =
            if state.window_title.trim().is_empty() || state.window_title == "Hybrid Player" {
                "Audio Playback"
            } else {
                state.window_title.as_str()
            };
        b.push_text(
            "audio-mode-title",
            ZIndex::VIDEO_OVERLAY_BASE,
            RectPx::new(
                card_rect.x + 20.0,
                card_rect.y + 98.0,
                card_rect.width - 40.0,
                24.0,
            ),
            title_text,
            FontRole::Display,
            16.0,
            600,
            theme.text_primary,
            TextAlign::Center,
            Some(card_rect),
        );
        b.push_text(
            "audio-mode-badge",
            ZIndex::VIDEO_OVERLAY_BASE,
            RectPx::new(
                card_rect.x + 20.0,
                card_rect.y + 130.0,
                card_rect.width - 40.0,
                18.0,
            ),
            "AUDIO ONLY",
            FontRole::Mono,
            11.0,
            600,
            theme.text_secondary,
            TextAlign::Center,
            Some(card_rect),
        );
    }

    // 4. Control Bar & Progress Bar (`z: 1350`, or Unlock Pill `z: 56` when locked)
    // Control bar visible on BOTH welcome and playback (golden PNGs confirm welcome shows bar).
    if state.locked {
        if state.show_unlock_button && state.anim.unlock_t > 0.001 {
            let unlock_cp = b.checkpoint();
            let label_w =
                measure_text_width("Unlock", FontRole::Ui, 12.5, 600, 0.0, state.font_config);
            let pill_w = 14.0 + 14.0 + 8.0 + label_w + 14.0;
            let rect = RectPx::new(main_w - 18.0 - pill_w, 54.0, pill_w, 34.0);
            let hovered = b.is_hovered(HitTarget::UnlockControls);
            let unlock_glass = hud_frosted_glass(
                rect,
                [17.0; 4],
                if hovered {
                    rgba(20, 24, 34, 0.80)
                } else {
                    rgba(14, 17, 24, 0.72)
                },
                if hovered {
                    rgba(255, 255, 255, 0.24)
                } else {
                    rgba(255, 255, 255, 0.12)
                },
                false,
            );
            b.push_custom_glass(
                "unlock-overlay",
                ZIndex::UNLOCK_OVERLAY,
                unlock_glass,
                None,
                None,
            );
            b.push_svg(
                "unlock-icon",
                ZIndex::UNLOCK_OVERLAY,
                SvgId::UnlockPadlock,
                SvgVariant::Default,
                RectPx::new(rect.x + 14.0, rect.y + 10.0, 14.0, 14.0),
                [255, 255, 255, 245],
                None,
            );
            b.push_text(
                "unlock-label",
                ZIndex::UNLOCK_OVERLAY,
                RectPx::new(rect.x + 36.0, rect.y + 8.0, label_w + 2.0, 18.0),
                "Unlock",
                FontRole::Ui,
                12.5,
                600,
                rgba(255, 255, 255, 0.96),
                TextAlign::Left,
                None,
            );
            b.push_hit(
                HitTarget::UnlockControls,
                ZIndex::UNLOCK_OVERLAY,
                rect,
                CursorHint::Pointer,
            );
            let t = MotionProfile::ease_standard(state.anim.unlock_t);
            b.apply_subtree_anim(
                unlock_cp,
                rect.x + rect.width * 0.5,
                rect.y,
                KeyframeSample {
                    opacity: t,
                    translate_y: -8.0 * (1.0 - t),
                    ..Default::default()
                },
                false,
            );
        }
    } else if state.mini_player && !state.welcome_active {
        if !state.auto_hide_controls || state.anim.controls_t > 0.005 {
            let pip_cp = b.checkpoint();
            build_mini_player_overlay(&mut b, state, &theme, w, h);
            if state.anim.controls_t < 0.999 {
                let alpha = state.anim.controls_t.clamp(0.0, 1.0);
                b.apply_subtree_anim(
                    pip_cp,
                    w * 0.5,
                    h * 0.5,
                    KeyframeSample {
                        opacity: alpha,
                        ..Default::default()
                    },
                    false,
                );
                if state.auto_hide_controls {
                    b.hit_regions.truncate(pip_cp.hit);
                }
            }
        }
    } else if !state.auto_hide_controls || state.anim.controls_t > 0.005 {
        let ctrl_cp = b.checkpoint();
        build_controls_bar(&mut b, state, &ctrl_bp, &theme, main_w, h);
        if state.anim.controls_t < 0.999 {
            let ctrl_alpha = state.anim.controls_t.clamp(0.0, 1.0);
            b.apply_subtree_anim(
                ctrl_cp,
                main_w * 0.5,
                h,
                KeyframeSample {
                    opacity: ctrl_alpha,
                    translate_y: (1.0 - ctrl_alpha) * 8.0,
                    ..Default::default()
                },
                false,
            );
            if state.auto_hide_controls {
                b.hit_regions.truncate(ctrl_cp.hit);
            }
        }
    }

    // 5. Playlist Sidebar (`z: 1800`, width `320px` or `min(320, w)`, `40px` stride, `>80` virtualization)
    let playlist_slice = if !state.mini_player
        && (state.playlist.open || (state.anim.playlist_closing && state.anim.playlist_t < 1.0))
    {
        let pl_cp = b.checkpoint();
        let slice = build_playlist_sidebar(&mut b, state, &bp, &theme, w, h);
        let slide_x = if state.playlist.open {
            (1.0 - playlist_eased) * raw_pw
        } else {
            playlist_eased * raw_pw
        };
        if slide_x.abs() > 0.05 {
            b.apply_subtree_anim(
                pl_cp,
                w - raw_pw,
                0.0,
                KeyframeSample {
                    translate_x: slide_x,
                    ..Default::default()
                },
                false,
            );
        }
        if state.anim.playlist_closing {
            b.hit_regions.truncate(pl_cp.hit);
        }
        slice
    } else {
        VirtualSlice::default()
    };

    // 6. OSDs, Recording Indicator (burst vs flush bezel tab), Screenshot Preview / Carousel, Toasts, Drop
    build_overlays(&mut b, state, &bp, &theme, w, h, playlist_w);

    // 7. All 7 Modals + `#bgAccordionPopover` (`z: 2000` / `2100`)
    if !state.mini_player {
        if let Some(modal) =
            state
                .active_modal
                .or(if state.anim.modal_closing && state.anim.modal_t < 1.0 {
                    state.closing_modal
                } else {
                    None
                })
        {
            build_modal(&mut b, state, &bp, &theme, w, h, playlist_w, modal);
        }
    }

    // 7b. Floating select dropdowns & interactive color picker popovers
    build_floating_popovers(&mut b, state, &theme, w, h);

    // 7c. Keyboard :focus-visible outline ring & delayed hover tooltip pill
    build_focus_ring_and_tooltip(&mut b, state, &theme, w, h);

    // 8. AccessKit accessibility tree (respecting modal inertness & hit bounds)
    let a11y_tree = build_accessibility_tree(state, &b.hit_regions, &playlist_slice);

    // Ensure consistent font config usage (tracked in state)
    let _ = FontConfig::default();

    UiFrameOutput {
        clear_context: state.clear_context(),
        breakpoints: bp,
        playlist_slice,
        shader_slots: b.shader_slots,
        glass_panels: b.glass_panels,
        solid_rects: b.solid_rects,
        image_slots: b.image_slots,
        text_runs: b.text_runs,
        svg_quads: b.svg_quads,
        hit_regions: b.hit_regions,
        a11y_tree,
    }
}

/// Returns the highest-z-index `HitRegion` containing `(x, y)` (top-most modal/overlay wins).
pub fn hit_test_frame(frame: &UiFrameOutput, x: f32, y: f32) -> Option<&HitRegion> {
    frame.hit_test(x, y)
}

#[allow(clippy::too_many_arguments)]
fn draw_text_input_box(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    id_prefix: &str,
    z: i32,
    rect: RectPx,
    bg: [f32; 4],
    border_idle: [f32; 4],
    radius: f32,
    h_pad: f32,
    font_size: f32,
    placeholder: &str,
    field: FocusedTextField,
    hit_target: HitTarget,
    outer_clip: Option<RectPx>,
) {
    let is_focused = state.focused_text_field == Some(field);
    b.push_solid(
        format!("{id_prefix}-box"),
        z,
        rect,
        bg,
        [radius; 4],
        1.0,
        if is_focused {
            theme.accent
        } else {
            border_idle
        },
        outer_clip,
    );

    let inner_x = rect.x + h_pad;
    let inner_w = (rect.width - h_pad * 2.0).max(16.0);
    let inner_clip_raw = RectPx::new(
        inner_x,
        rect.y + 1.0,
        inner_w,
        (rect.height - 2.0).max(10.0),
    );
    let inner_clip = if let Some(oc) = outer_clip {
        let x0 = inner_clip_raw.x.max(oc.x);
        let y0 = inner_clip_raw.y.max(oc.y);
        let x1 = (inner_clip_raw.x + inner_clip_raw.width).min(oc.x + oc.width);
        let y1 = (inner_clip_raw.y + inner_clip_raw.height).min(oc.y + oc.height);
        if x1 > x0 && y1 > y0 {
            RectPx::new(x0, y0, x1 - x0, y1 - y0)
        } else {
            RectPx::new(x0, y0, 0.0, 0.0)
        }
    } else {
        inner_clip_raw
    };

    let (raw_val, cur) = state.text_field_parts(field);
    let preedit_active = is_focused
        .then_some(state.ime_preedit.as_ref())
        .flatten()
        .filter(|(t, _)| !t.is_empty());
    let mut composed_buf = String::new();
    let (val, preedit_byte_range): (&str, Option<(usize, usize)>) =
        if let Some((preedit, _)) = preedit_active {
            let mut ins = cur.cursor.min(raw_val.len());
            while ins > 0 && !raw_val.is_char_boundary(ins) {
                ins -= 1;
            }
            composed_buf.reserve(raw_val.len() + preedit.len());
            composed_buf.push_str(&raw_val[..ins]);
            let p_start = composed_buf.len();
            composed_buf.push_str(preedit);
            let p_end = composed_buf.len();
            composed_buf.push_str(&raw_val[ins..]);
            (composed_buf.as_str(), Some((p_start, p_end)))
        } else {
            (raw_val, None)
        };
    let text_y = rect.y + (rect.height - 20.0) * 0.5;
    let mut caret_x = inner_x;

    if val.is_empty() {
        b.push_text(
            format!("{id_prefix}-text"),
            z,
            RectPx::new(inner_x, text_y, inner_w, 20.0),
            placeholder.to_string(),
            FontRole::Ui,
            font_size,
            400,
            theme.text_tertiary,
            TextAlign::Left,
            Some(inner_clip),
        );
    } else {
        let mut cursor = if let Some((_, p_end)) = preedit_byte_range {
            p_end
        } else {
            cur.cursor.min(val.len())
        };
        while cursor > 0 && !val.is_char_boundary(cursor) {
            cursor -= 1;
        }
        let text_w = measure_text_width(val, FontRole::Ui, font_size, 400, 0.0, state.font_config);
        let caret_rel_w = measure_text_width(
            &val[..cursor],
            FontRole::Ui,
            font_size,
            400,
            0.0,
            state.font_config,
        );
        let scroll_x = if text_w <= inner_w {
            0.0
        } else {
            let lo = (caret_rel_w - (inner_w - 3.0)).max(0.0);
            let hi = caret_rel_w.min((text_w - inner_w + 3.0).max(0.0)).max(lo);
            cur.scroll_x.clamp(lo, hi)
        };

        if let Some((p_start, p_end)) = preedit_byte_range {
            let px0 = measure_text_width(
                &val[..p_start],
                FontRole::Ui,
                font_size,
                400,
                0.0,
                state.font_config,
            );
            let px1 = measure_text_width(
                &val[..p_end],
                FontRole::Ui,
                font_size,
                400,
                0.0,
                state.font_config,
            );
            b.push_solid(
                format!("{id_prefix}-ime-preedit-underline"),
                z,
                RectPx::new(
                    inner_x + px0 - scroll_x,
                    text_y + 18.0,
                    (px1 - px0).max(4.0),
                    1.5,
                ),
                theme.accent,
                [0.0; 4],
                0.0,
                [0.0; 4],
                Some(inner_clip),
            );
        } else if is_focused {
            if let Some(mut anc) = cur.anchor {
                anc = anc.min(val.len());
                while anc > 0 && !val.is_char_boundary(anc) {
                    anc -= 1;
                }
                if anc != cursor {
                    let (lo, hi) = if anc < cursor {
                        (anc, cursor)
                    } else {
                        (cursor, anc)
                    };
                    let sel_x0 = measure_text_width(
                        &val[..lo],
                        FontRole::Ui,
                        font_size,
                        400,
                        0.0,
                        state.font_config,
                    );
                    let sel_x1 = measure_text_width(
                        &val[..hi],
                        FontRole::Ui,
                        font_size,
                        400,
                        0.0,
                        state.font_config,
                    );
                    b.push_solid(
                        format!("{id_prefix}-selection"),
                        z,
                        RectPx::new(
                            inner_x + sel_x0 - scroll_x,
                            rect.y + 6.0,
                            (sel_x1 - sel_x0).max(2.0),
                            (rect.height - 12.0).max(12.0),
                        ),
                        [theme.accent[0], theme.accent[1], theme.accent[2], 0.32],
                        [2.0; 4],
                        0.0,
                        [0.0; 4],
                        Some(inner_clip),
                    );
                }
            }
        }

        b.push_text(
            format!("{id_prefix}-text"),
            z,
            RectPx::new(inner_x - scroll_x, text_y, text_w.max(inner_w) + 8.0, 20.0),
            val.to_string(),
            FontRole::Ui,
            font_size,
            400,
            theme.text_primary,
            TextAlign::Left,
            Some(inner_clip),
        );
        caret_x = (inner_x + caret_rel_w - scroll_x).clamp(inner_x, inner_x + inner_w - 1.5);
    }

    if is_focused {
        let caret_h = (rect.height - 16.0).clamp(14.0, 20.0);
        b.push_solid(
            format!("{id_prefix}-caret"),
            z,
            RectPx::new(
                caret_x,
                rect.y + (rect.height - caret_h) * 0.5,
                1.5,
                caret_h,
            ),
            theme.text_primary,
            [0.0; 4],
            0.0,
            [0.0; 4],
            Some(inner_clip),
        );
    }

    if let Some(clip) = outer_clip {
        b.push_hit_clipped(hit_target, z, rect, clip, CursorHint::Text);
    } else {
        b.push_hit(hit_target, z, rect, CursorHint::Text);
    }
}

fn shortcut_suffix(state: &UiState, action_id: &str) -> String {
    let raw = state
        .custom_shortcuts
        .get(action_id)
        .map(|s| s.as_str())
        .unwrap_or_else(|| ShortcutManager::get_default_binding(action_id));
    let compact = format_combo_compact(raw);
    if compact.is_empty() {
        String::new()
    } else {
        format!(" ({compact})")
    }
}

pub fn target_has_tooltip(state: &UiState, target: &HitTarget) -> bool {
    tooltip_text_for_target(state, target).is_some()
}

fn tooltip_text_for_target(state: &UiState, target: &HitTarget) -> Option<String> {
    match target {
        HitTarget::TitlebarMinimize => Some("Minimize".to_string()),
        HitTarget::TitlebarMaximize => Some(match state.window_maximize_state {
            WindowMaximizeState::Restored => "Maximize (F11)".to_string(),
            WindowMaximizeState::Maximized | WindowMaximizeState::Fullscreen => {
                "Restore (F11)".to_string()
            }
        }),
        HitTarget::TitlebarClose => Some("Close".to_string()),
        HitTarget::PlayPause => Some(format!(
            "{}{}",
            if state.playing { "Pause" } else { "Play" },
            shortcut_suffix(state, "toggle-play")
        )),
        HitTarget::PrevTrack => Some(format!(
            "Previous{}",
            shortcut_suffix(state, "previous-track")
        )),
        HitTarget::NextTrack => Some(format!("Next{}", shortcut_suffix(state, "next-track"))),
        HitTarget::MuteToggle => Some(format!("Volume{}", shortcut_suffix(state, "toggle-mute"))),
        HitTarget::BgSettingsToggle => Some(format!(
            "Background Settings{}",
            shortcut_suffix(state, "toggle-bg-settings")
        )),
        HitTarget::SpeedButton => Some("Playback Speed".to_string()),
        HitTarget::EqualizerButton => Some(format!(
            "Equalizer{}",
            shortcut_suffix(state, "toggle-equalizer")
        )),
        HitTarget::AudioTrackButton => Some(format!(
            "Subs / Dubs{}",
            shortcut_suffix(state, "cycle-audio")
        )),
        HitTarget::SubtitlesButton => Some(format!(
            "Subtitles{}",
            shortcut_suffix(state, "toggle-subtitles")
        )),
        HitTarget::PlaylistToggle => Some(format!(
            "Playlist{}",
            shortcut_suffix(state, "toggle-playlist")
        )),
        HitTarget::RepeatToggle => {
            let lbl = match state.repeat {
                RepeatMode::None => "Repeat Off",
                RepeatMode::All => "Repeat All",
                RepeatMode::One => "Repeat One",
            };
            Some(format!("{lbl}{}", shortcut_suffix(state, "toggle-repeat")))
        }
        HitTarget::ShuffleToggle => Some(if state.shuffle {
            "Shuffle On".to_string()
        } else {
            "Shuffle Off".to_string()
        }),
        HitTarget::AbLoopToggle => Some(format!(
            "A-B Loop{}",
            shortcut_suffix(state, "toggle-ab-loop")
        )),
        HitTarget::LockToggle => Some(format!(
            "Lock Controls{}",
            shortcut_suffix(state, "toggle-lock")
        )),
        HitTarget::UnlockControls => Some(format!("Unlock{}", shortcut_suffix(state, "unlock-ui"))),
        HitTarget::YoutubeQualityButton => Some("Quality".to_string()),
        HitTarget::SettingsButton => Some(format!(
            "Settings{}",
            shortcut_suffix(state, "toggle-settings")
        )),
        HitTarget::MiniPlayerToggle => Some(format!(
            "{}{}",
            if state.mini_player {
                "Back to Full Player"
            } else {
                "Picture-in-Picture"
            },
            shortcut_suffix(state, "toggle-mini-player")
        )),
        HitTarget::MiniPlayerRewind10 => Some(format!("Rewind {}s", state.seek_step_secs)),
        HitTarget::MiniPlayerForward10 => Some(format!("Forward {}s", state.seek_step_secs)),
        HitTarget::MiniPlayerScreenshot => Some(format!(
            "Screenshot{}",
            shortcut_suffix(state, "screenshot")
        )),
        HitTarget::MiniPlayerDeleteScreenshot => Some(format!(
            "Delete Screenshot{}",
            shortcut_suffix(state, "delete-latest-screenshot")
        )),
        HitTarget::MiniPlayerRestoreScreenshot => Some(format!(
            "Restore Screenshot{}",
            shortcut_suffix(state, "restore-latest-screenshot")
        )),
        HitTarget::FullscreenToggle => Some(format!(
            "Fullscreen{}",
            shortcut_suffix(state, "toggle-fullscreen")
        )),
        HitTarget::PlaylistClose => Some("Collapse Playlist".to_string()),
        HitTarget::PlaylistAddFiles => Some("Add Files".to_string()),
        HitTarget::PlaylistShuffle => Some(if state.shuffle {
            "Shuffle On".to_string()
        } else {
            "Shuffle".to_string()
        }),
        HitTarget::PlaylistRepeat => Some(match state.repeat {
            RepeatMode::None => "Repeat Off".to_string(),
            RepeatMode::All => "Repeat All".to_string(),
            RepeatMode::One => "Repeat One".to_string(),
        }),
        HitTarget::PlaylistClear => Some("Clear Playlist".to_string()),
        HitTarget::RecordingStopClip => Some(format!(
            "Stop Recording{}",
            shortcut_suffix(state, "toggle-recording")
        )),
        HitTarget::ChapterMarker(idx) => {
            let t_secs = state.chapter_times_secs.get(*idx).copied().or_else(|| {
                state
                    .chapter_positions_norm
                    .get(*idx)
                    .map(|norm| (*norm as f64) * state.duration_secs.max(0.0))
            });
            t_secs.map(|sec| {
                let title = state
                    .chapter_titles
                    .get(*idx)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("Chapter {}", idx + 1));
                format!("{title} - {}", UiState::format_time(sec))
            })
        }
        _ => None,
    }
}

fn build_focus_ring_and_tooltip(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    w: f32,
    h: f32,
) {
    if state.focus_visible {
        if let Some(target) = &state.focused_target {
            if !matches!(
                target,
                HitTarget::ModalBackdrop
                    | HitTarget::DropdownBackdrop
                    | HitTarget::ModalPanelSurface
                    | HitTarget::PopoverSurface
                    | HitTarget::BgAccordionSurface
                    | HitTarget::ControlsBarSurface
                    | HitTarget::PlaylistSurface
                    | HitTarget::PlaylistResizeHandle
                    | HitTarget::WelcomeContentSurface
                    | HitTarget::VolumeContainerSurface
                    | HitTarget::ShortcutScrollArea
                    | HitTarget::PlaylistSearch
                    | HitTarget::NetworkStreamInput
                    | HitTarget::ShortcutSearch
                    | HitTarget::DropdownOption(_)
            ) {
                if let Some(reg) = b.hit_regions.iter().rev().find(|r| &r.target == target) {
                    let is_1px_style = matches!(
                        target,
                        HitTarget::SettingsThemeSelect
                            | HitTarget::SettingsMotionSelect
                            | HitTarget::SettingsSeekStepSelect
                            | HitTarget::SettingsScreenshotFormatSelect
                            | HitTarget::SettingsMouseScreenshotSelect
                            | HitTarget::EqPresetSelect
                            | HitTarget::SettingsScreenshotDirPick
                            | HitTarget::SettingsScreenshotDirOpen
                            | HitTarget::SettingsScreenshotDirReset
                            | HitTarget::ShortcutResetAll
                            | HitTarget::ShortcutResetOne(_)
                            | HitTarget::ShortcutRebind(_)
                            | HitTarget::EqBandSlider(_)
                            | HitTarget::SpeedSlider
                            | HitTarget::SubDelaySlider
                            | HitTarget::SubtitleFontSizeSlider
                            | HitTarget::SubtitleBgOpacitySlider
                            | HitTarget::VolumeSlider
                            | HitTarget::ProgressSeek
                    );
                    let (ring_rect, stroke_w, radius) = if is_1px_style {
                        (reg.rect, 1.0, 8.0)
                    } else {
                        (
                            RectPx::new(
                                reg.rect.x - 2.0,
                                reg.rect.y - 2.0,
                                reg.rect.width + 4.0,
                                reg.rect.height + 4.0,
                            ),
                            2.0,
                            10.0,
                        )
                    };
                    let viewport_clip = RectPx::new(0.0, 0.0, w, h);
                    let ring_clip = match reg.clip_rect {
                        Some(hc) => {
                            FrameBuilder::intersect_rect(hc, viewport_clip).unwrap_or(viewport_clip)
                        }
                        None => viewport_clip,
                    };
                    b.push_solid(
                        "focus-visible-ring",
                        reg.z_index + 1,
                        ring_rect,
                        [0.0; 4],
                        [radius; 4],
                        stroke_w,
                        theme.accent,
                        Some(ring_clip),
                    );
                }
            }
        }
    }

    if state.hover_tooltip_elapsed_secs >= HOVER_TOOLTIP_DELAY_SECS {
        if let Some(target) = &state.hovered_target {
            if let Some(label) = tooltip_text_for_target(state, target) {
                if let Some(reg) = b.hit_regions.iter().rev().find(|r| &r.target == target) {
                    let z = ZIndex::BG_ACCORDION_POPOVER + 30;
                    let text_w =
                        measure_text_width(&label, FontRole::Ui, 11.5, 500, 0.0, state.font_config);
                    let tip_w = (text_w + 16.0).clamp(42.0, 280.0);
                    let tip_h = 24.0;
                    let anchor = reg.clipped_rect().unwrap_or(reg.rect);
                    let tx = (anchor.x + (anchor.width - tip_w) * 0.5)
                        .clamp(8.0, (w - tip_w - 8.0).max(8.0));
                    let above_y = anchor.y - tip_h - 6.0;
                    let ty = if above_y >= 8.0 {
                        above_y
                    } else {
                        (anchor.y + anchor.height + 6.0).min((h - tip_h - 8.0).max(8.0))
                    };
                    let tip_rect = RectPx::new(tx, ty, tip_w, tip_h);
                    let is_light = state.theme == ThemeMode::Light;
                    b.push_solid(
                        "hover-tooltip-bg",
                        z,
                        tip_rect,
                        if is_light {
                            rgba8(0xf4, 0xf6, 0xfa, 245)
                        } else {
                            rgba8(0x14, 0x16, 0x20, 245)
                        },
                        [6.0; 4],
                        1.0,
                        if is_light {
                            rgba(0, 0, 0, 0.14)
                        } else {
                            rgba(255, 255, 255, 0.14)
                        },
                        None,
                    );
                    b.push_text(
                        "hover-tooltip-text",
                        z,
                        RectPx::new(tip_rect.x + 8.0, tip_rect.y + 4.0, tip_w - 16.0, 16.0),
                        label,
                        FontRole::Ui,
                        11.5,
                        500,
                        theme.text_primary,
                        TextAlign::Center,
                        Some(tip_rect),
                    );
                }
            }
        }
    }
}
