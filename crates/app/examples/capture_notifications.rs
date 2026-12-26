//! Captures real headless GPU screenshots (full 1280x720 frame + tight zoomed crop)
//! of every notification, OSD, toast, badge, indicator, and overlay in Hybrid Player.
//!
//! Run with:
//!   cargo run -p hybrid-app --example capture_notifications

use std::path::PathBuf;

use hybrid_app::renderer::UiGpuBridge;
use hybrid_shaders::{
    EffectInstanceConfig, GpuContext, SceneSource, ThemeMode, VideoFitMode, VideoFrameTransform,
};
use hybrid_ui::primitives::HitTarget;
use hybrid_ui::state::{
    AbLoopState, CarouselMode, RecordingIndicatorMode, SeekIndicatorState, SkipIndicatorState,
    StatsOverlayState, ToastAction, ToastItem, ToastKind, UiState, VolumeOsdState,
};
use hybrid_ui::HybridUi;
use serde::Serialize;
use tokio::runtime::Runtime;

#[derive(Serialize)]
struct ShotMeta {
    id: String,
    title: String,
    category: String,
    trigger: String,
    position: String,
    z_index: String,
    theme: String,
    source_ref: String,
    notes: String,
    full_image: String,
    crop_image: String,
    crop_rect_logical: [u32; 4],
}

struct ShotSpec {
    id: &'static str,
    title: &'static str,
    category: &'static str,
    trigger: &'static str,
    position: &'static str,
    z_index: &'static str,
    theme: ThemeMode,
    source_ref: &'static str,
    notes: &'static str,
    /// Logical [x, y, w, h] crop region on the 1280x720 canvas.
    crop_logical: [u32; 4],
    configure: Box<dyn Fn(&mut UiState)>,
}

fn base_playback_state(theme: ThemeMode) -> UiState {
    let mut s = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        dpr: 1.5,
        theme,
        welcome_active: false,
        playing: true,
        duration_secs: 765.0,
        current_secs: 83.0,
        buffered_secs: 240.0,
        speed: 1.0,
        volume_pct: 85,
        window_title: "Blade.Runner.2049.2160p.HDR.mkv — Hybrid Player".to_string(),
        ..Default::default()
    };
    s.anim.controls_t = 1.0;
    s.anim.welcome_t = 1.0;
    s.anim.toast_t = 1.0;
    s.anim.skip_t = 1.0;
    s.anim.recording_pill_t = 1.0;
    s.anim.screenshot_t = 1.0;
    s.anim.screenshot_notice_t = 1.0;
    s.anim.unlock_t = 1.0;
    s.anim.elapsed_secs = 0.15;
    s.anim.spinner_phase = 0.22;
    s
}

fn add_settled_toast(s: &mut UiState, mut toast: ToastItem) {
    toast.enter_t = 1.0;
    toast.closing = false;
    toast.exit_t = 0.0;
    s.toasts.push(toast);
    s.anim.toast_t = 1.0;
}

/// Generates a realistic cinematic twilight film frame (varied dark & bright bands)
/// so glassmorphism, contrast, shadows, and text legibility look authentic.
fn create_cinematic_frame_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let wf = w as f32;
    let hf = h as f32;
    for y in 0..h {
        let ny = y as f32 / hf;
        for x in 0..w {
            let nx = x as f32 / wf;

            // Atmospheric sky -> warm amber horizon -> moody deep teal water
            let (mut r, mut g, mut b) = if ny < 0.56 {
                let t = (ny / 0.56).powf(1.35);
                (14.0 + t * 52.0, 20.0 + t * 38.0, 36.0 + t * 34.0)
            } else {
                let t = ((ny - 0.56) / 0.44).clamp(0.0, 1.0);
                (
                    52.0 * (1.0 - t) + 12.0 * t,
                    42.0 * (1.0 - t) + 22.0 * t,
                    48.0 * (1.0 - t) + 32.0 * t,
                )
            };

            // Warm sunset glow off-center right near the horizon
            let dx_sun = (nx - 0.64) * 1.6;
            let dy_sun = (ny - 0.54) * 2.8;
            let sun_d2 = dx_sun * dx_sun + dy_sun * dy_sun;
            let sun_glow = (-sun_d2 * 2.6).exp();
            r += sun_glow * 155.0;
            g += sun_glow * 88.0;
            b += sun_glow * 36.0;

            // Secondary cool cyan-blue rim light top-left for contrast under top-left overlays
            let dx_cool = (nx - 0.16) * 1.5;
            let dy_cool = (ny - 0.22) * 1.9;
            let cool_glow = (-(dx_cool * dx_cool + dy_cool * dy_cool) * 2.4).exp();
            r += cool_glow * 24.0;
            g += cool_glow * 58.0;
            b += cool_glow * 92.0;

            // Mountain silhouette ridge along horizon
            let ridge = 0.56
                - 0.065 * (nx * 5.2 + 0.4).sin().abs()
                - 0.03 * (nx * 13.7 + 1.1).cos()
                - 0.014 * (nx * 29.0).sin();
            if ny > ridge && ny < 0.60 {
                let blend = ((ny - ridge) / 0.015).clamp(0.0, 1.0);
                r *= 1.0 - 0.72 * blend;
                g *= 1.0 - 0.70 * blend;
                b *= 1.0 - 0.62 * blend;
            }

            // Subtle shimmering water reflections below horizon
            if ny >= 0.58 {
                let shimmer = ((nx * 46.0 + (ny * 90.0).sin() * 1.5).sin() * 0.5 + 0.5)
                    * (-(nx - 0.64).powi(2) * 10.0).exp()
                    * (1.0 - ((ny - 0.58) / 0.42)).powf(0.8);
                r += shimmer * 96.0;
                g += shimmer * 54.0;
                b += shimmer * 24.0;
            }

            // Subtle soft bokeh circles in mid-ground
            for (bx, by, br, cr, cg, cb) in [
                (
                    0.28_f32, 0.48_f32, 0.045_f32, 90.0_f32, 140.0_f32, 185.0_f32,
                ),
                (0.79, 0.34, 0.055, 220.0, 140.0, 75.0),
                (0.47, 0.50, 0.035, 175.0, 120.0, 95.0),
            ] {
                let d = (((nx - bx) * 1.77).powi(2) + (ny - by).powi(2)).sqrt();
                let k = (1.0 - (d / br)).clamp(0.0, 1.0);
                let soft = k * k * (3.0 - 2.0 * k) * 0.22;
                r += soft * cr;
                g += soft * cg;
                b += soft * cb;
            }

            // Gentle cinematic vignette
            let vx = (nx - 0.5) * 1.45;
            let vy = (ny - 0.5) * 1.35;
            let vig = (1.0 - (vx * vx + vy * vy) * 0.35).clamp(0.45, 1.0);
            r *= vig;
            g *= vig;
            b *= vig;

            let idx = ((y * w + x) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }
    rgba
}

fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    w: u32,
    h: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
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
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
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
    tex
}

fn build_shots() -> Vec<ShotSpec> {
    vec![
        // ─── 1. SEEK & SKIP OSDs ─────────────────────────────────────────────
        ShotSpec {
            id: "skip_forward_5s",
            title: "Skip Forward (+5s)",
            category: "Seek & Skip",
            trigger: "Right Arrow / L (single press)",
            position: "Center • auto-width × 40px",
            z_index: "ZIndex::SKIP_INDICATOR (55)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4552-4655",
            notes: "Compact content-hugging Frosted Cinema pill with 26×26 circular arrow badge and mono +5s label.",
            crop_logical: [460, 265, 360, 190],
            configure: Box::new(|s| {
                s.skip_indicator = SkipIndicatorState {
                    visible: true,
                    forward: true,
                    accumulated_secs: 5,
                };
            }),
        },
        ShotSpec {
            id: "skip_forward_15s",
            title: "Skip Forward Accumulated (+15s)",
            category: "Seek & Skip",
            trigger: "Right Arrow ×3 rapidly",
            position: "Center • auto-width × 40px",
            z_index: "ZIndex::SKIP_INDICATOR (55)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4552-4655",
            notes: "Auto-expanding Frosted Cinema pill accumulating repeated skip presses into +15s.",
            crop_logical: [460, 265, 360, 190],
            configure: Box::new(|s| {
                s.skip_indicator = SkipIndicatorState {
                    visible: true,
                    forward: true,
                    accumulated_secs: 15,
                };
            }),
        },
        ShotSpec {
            id: "skip_backward_5s",
            title: "Skip Backward (-5s)",
            category: "Seek & Skip",
            trigger: "Left Arrow / J (single press)",
            position: "Center • auto-width × 40px",
            z_index: "ZIndex::SKIP_INDICATOR (55)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4552-4655",
            notes: "Backward Frosted Cinema skip pill with mirrored double-chevron SVG and mono -5s label.",
            crop_logical: [460, 265, 360, 190],
            configure: Box::new(|s| {
                s.skip_indicator = SkipIndicatorState {
                    visible: true,
                    forward: false,
                    accumulated_secs: 5,
                };
            }),
        },
        ShotSpec {
            id: "skip_backward_15s",
            title: "Skip Backward Accumulated (-15s)",
            category: "Seek & Skip",
            trigger: "Left Arrow ×3 rapidly",
            position: "Center • auto-width × 40px",
            z_index: "ZIndex::SKIP_INDICATOR (55)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4552-4655",
            notes: "Accumulated backward Frosted Cinema skip pill showing -15s.",
            crop_logical: [460, 265, 360, 190],
            configure: Box::new(|s| {
                s.skip_indicator = SkipIndicatorState {
                    visible: true,
                    forward: false,
                    accumulated_secs: 15,
                };
            }),
        },
        ShotSpec {
            id: "seek_indicator",
            title: "Seek Position Indicator",
            category: "Seek & Skip",
            trigger: "Seek target display (seek_indicator)",
            position: "Upper-center (top: 25%) • auto-width × 36px",
            z_index: "ZIndex::SEEK_INDICATOR (30)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4472-4550",
            notes: "Compact Frosted Cinema pill (no progress bar) with bright white current time and dimmed / total duration.",
            crop_logical: [450, 125, 380, 155],
            configure: Box::new(|s| {
                s.seek_indicator = SeekIndicatorState {
                    visible: true,
                    target_secs: 83.0,
                    duration_secs: 765.0,
                    label: "01:23 / 12:45".to_string(),
                };
            }),
        },
        ShotSpec {
            id: "progress_hover_thumb",
            title: "Timeline Hover Preview Card",
            category: "Seek & Skip",
            trigger: "Hover mouse over timeline scrub bar",
            position: "Above progress bar • 192×108px",
            z_index: "ZIndex::PROGRESS_HOVER_THUMB (1380)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:2596-2701",
            notes: "Floating video thumbnail + timestamp preview pill above the scrub track.",
            crop_logical: [340, 470, 420, 240],
            configure: Box::new(|s| {
                s.hover_thumb_norm = Some(0.42);
                s.hover_thumb_has_frame = true;
                s.hover_thumb_loading = false;
            }),
        },
        ShotSpec {
            id: "progress_hover_thumb_loading",
            title: "Timeline Hover Preview — Loading Shimmer",
            category: "Seek & Skip",
            trigger: "Hover scrub bar while FFmpeg decodes seek frame",
            position: "Above progress bar • 192×108px",
            z_index: "ZIndex::PROGRESS_HOVER_THUMB (1380)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:2618-2648",
            notes: "Dimmed 62% opacity thumbnail with sweeping white shimmer bar while frame loads.",
            crop_logical: [340, 470, 420, 240],
            configure: Box::new(|s| {
                s.hover_thumb_norm = Some(0.42);
                s.hover_thumb_has_frame = true;
                s.hover_thumb_loading = true;
                s.hover_thumb_shimmer_phase = 0.45;
            }),
        },

        // ─── 2. VOLUME, LOOP & LOCK OSDs ─────────────────────────────────────
        ShotSpec {
            id: "volume_osd_85",
            title: "Volume OSD (85%)",
            category: "Volume & Playback OSD",
            trigger: "Up / Down Arrow or Mouse Wheel",
            position: "Top-right (right: 28px, top: 48px)",
            z_index: "ZIndex::TOP_RIGHT_VOLUME_OSD (60)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4330-4388",
            notes: "VLC-style crisp white 'Volume 85%' text with 8-neighbor dark outline + drop-shadow, no pill or cyan %.",
            crop_logical: [1000, 16, 275, 130],
            configure: Box::new(|s| {
                s.volume_osd = VolumeOsdState {
                    visible: true,
                    percent: 85,
                };
            }),
        },
        ShotSpec {
            id: "volume_osd_150",
            title: "Volume OSD Boosted (150%)",
            category: "Volume & Playback OSD",
            trigger: "Volume Up above 100% (boost enabled)",
            position: "Top-right (right: 28px, top: 48px)",
            z_index: "ZIndex::TOP_RIGHT_VOLUME_OSD (60)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4330-4388",
            notes: "VLC-style boosted 'Volume 150%' crisp white outlined top-right OSD.",
            crop_logical: [1000, 16, 275, 130],
            configure: Box::new(|s| {
                s.volume_boost_enabled = true;
                s.volume_pct = 150;
                s.volume_osd = VolumeOsdState {
                    visible: true,
                    percent: 150,
                };
            }),
        },
        ShotSpec {
            id: "volume_osd_0",
            title: "Volume OSD Zero (0%)",
            category: "Volume & Playback OSD",
            trigger: "Volume Down to 0%",
            position: "Top-right (right: 28px, top: 48px)",
            z_index: "ZIndex::TOP_RIGHT_VOLUME_OSD (60)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4330-4388",
            notes: "VLC-style 'Volume 0%' crisp white outlined top-right OSD.",
            crop_logical: [1000, 16, 275, 130],
            configure: Box::new(|s| {
                s.volume_pct = 0;
                s.volume_osd = VolumeOsdState {
                    visible: true,
                    percent: 0,
                };
            }),
        },
        ShotSpec {
            id: "ab_loop_point_a",
            title: "A-B Loop Indicator — Point A Set",
            category: "Volume & Playback OSD",
            trigger: "Press [ or A-B Loop button (1st press)",
            position: "Top-right (right: 28px, top: 102px) • h: 30px",
            z_index: "ZIndex::STATS_AND_AB_LOOP (50)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4746-4849",
            notes: "Dark Frosted Cinema pill with glowing accent dot + dimmed 'A:' prefix and mono timestamp.",
            crop_logical: [990, 62, 285, 120],
            configure: Box::new(|s| {
                s.ab_loop = AbLoopState::PointASet(42_000);
            }),
        },
        ShotSpec {
            id: "ab_loop_active",
            title: "A-B Loop Indicator — Active Range",
            category: "Volume & Playback OSD",
            trigger: "Press [ or A-B Loop button (2nd press)",
            position: "Top-right (right: 28px, top: 102px) • h: 30px",
            z_index: "ZIndex::STATS_AND_AB_LOOP (50)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4746-4849",
            notes: "Dark Frosted Cinema pill with glowing accent dot + 'A–B 0:42 → 1:35', harmonized above VLC Volume OSD (top: 140px).",
            crop_logical: [960, 62, 315, 130],
            configure: Box::new(|s| {
                s.ab_loop = AbLoopState::Active(42_000, 95_000);
                s.volume_osd = VolumeOsdState {
                    visible: true,
                    percent: 85,
                };
            }),
        },
        ShotSpec {
            id: "unlock_controls_pill",
            title: "Unlock Controls Pill (Locked Mode)",
            category: "Volume & Playback OSD",
            trigger: "Lock Controls (Ctrl+L) + move mouse",
            position: "Top-right (right: 18px, top: 54px) • h: 34px",
            z_index: "ZIndex::UNLOCK_OVERLAY (56)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:1141-1210",
            notes: "Clean Minimal Frosted Cinema pill with open-padlock SVG + 'Unlock' label (no Ctrl+L keycap).",
            crop_logical: [1010, 18, 265, 120],
            configure: Box::new(|s| {
                s.locked = true;
                s.show_unlock_button = true;
                s.anim.unlock_t = 1.0;
            }),
        },

        // ─── 3. BOTTOM TOASTS ────────────────────────────────────────────────
        ShotSpec {
            id: "toast_info_speed",
            title: "Info Toast — Playback Speed",
            category: "Bottom Toasts",
            trigger: "Speed Up / Down (] / [)",
            position: "Bottom-center (bottom: 80px) • h: 36px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6076-6700",
            notes: "Unified Frosted Cinema Info toast with monochrome clock SVG icon and crisp 13px text.",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Speed: 1.5x"));
            }),
        },
        ShotSpec {
            id: "toast_info_muted",
            title: "Info Toast — Mute (Monochrome SVG Icon)",
            category: "Bottom Toasts",
            trigger: "Mute shortcut (M)",
            position: "Bottom-center (bottom: 80px) • h: 36px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:4028-4038",
            notes: "Frosted Cinema pill with rose mute SVG icon and crisp 'Muted' label (no OS emoji).",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Muted"));
            }),
        },
        ShotSpec {
            id: "toast_info_unmuted",
            title: "Info Toast — Unmute (Monochrome SVG Icon)",
            category: "Bottom Toasts",
            trigger: "Unmute shortcut (M)",
            position: "Bottom-center (bottom: 80px) • h: 36px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:4028-4038",
            notes: "Frosted Cinema pill with monochrome speaker SVG icon and crisp 'Unmuted' label.",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Unmuted"));
            }),
        },
        ShotSpec {
            id: "toast_info_frame_step",
            title: "Info Toast — Frame Forward",
            category: "Bottom Toasts",
            trigger: "Frame Forward (.)",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:4043-4049",
            notes: "Shows 'Frame →' as a generic bottom toast pill.",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Frame →"));
            }),
        },
        ShotSpec {
            id: "toast_info_frame_back",
            title: "Info Toast — Frame Backward",
            category: "Bottom Toasts",
            trigger: "Frame Backward (,)",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:4050-4056",
            notes: "Shows '← Frame' as a generic bottom toast pill.",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "← Frame"));
            }),
        },
        ShotSpec {
            id: "toast_info_controls_locked",
            title: "Info Toast — Controls Locked",
            category: "Bottom Toasts",
            trigger: "Toggle Lock (Ctrl+L)",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:5588-5593",
            notes: "Shown when locking UI controls ('Controls locked (Ctrl+L to unlock)').",
            crop_logical: [390, 565, 500, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(1, ToastKind::Info, "Controls locked (Ctrl+L to unlock)"),
                );
            }),
        },
        ShotSpec {
            id: "toast_info_subtitle_delay",
            title: "Info Toast — Subtitle Delay / Track",
            category: "Bottom Toasts",
            trigger: "Sub Delay (+/-) or Repeat/Shuffle toggle",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/app/src/media_bridge.rs:6387",
            notes: "Typical medium-length status toast ('Subtitle delay: +0.3s').",
            crop_logical: [410, 565, 460, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(1, ToastKind::Info, "Subtitle delay: +0.3s"),
                );
            }),
        },
        ShotSpec {
            id: "toast_info_long_wrap",
            title: "Info Toast — Long Message (320px Clamp)",
            category: "Bottom Toasts",
            trigger: "Show Shortcuts (H) / About / Long status",
            position: "Bottom-center (bottom: 80px) • max-w: 440px, auto-height",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6188-6217",
            notes: "Widened 440px max-width Frosted Cinema Info toast fits long shortcut strings cleanly without clipping.",
            crop_logical: [390, 565, 500, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(
                        1,
                        ToastKind::Info,
                        "Shortcuts: Space=Play, F=Fullscreen, M=Mute, S=Screenshot",
                    ),
                );
            }),
        },
        ShotSpec {
            id: "toast_info_yt_linked_overflow",
            title: "Info Toast — Very Long Message Overflow",
            category: "Bottom Toasts",
            trigger: "YouTube account sign-in completes (5s TTL)",
            position: "Bottom-center (bottom: 80px) • max-w: 440px, dynamic auto-height",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6188-6217",
            notes: "Emerald-tinted Frosted Cinema success toast wraps cleanly onto 2 lines with 12px card radius and check SVG.",
            crop_logical: [390, 565, 500, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(
                        1,
                        ToastKind::Info,
                        "YouTube account linked — cookies saved and auto-refresh from now on",
                    ),
                );
            }),
        },
        ShotSpec {
            id: "toast_info_network_offline",
            title: "Info Toast — Network Disconnected",
            category: "Bottom Toasts",
            trigger: "Internet drops during network/YouTube playback",
            position: "Bottom-center (bottom: 80px) • h: 36px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:233-237",
            notes: "Amber-tinted Frosted Cinema warning toast with triangle-exclamation SVG icon.",
            crop_logical: [400, 565, 480, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(1, ToastKind::Info, "Network disconnected. Playback paused."),
                );
            }),
        },
        ShotSpec {
            id: "toast_stack_3",
            title: "Toast Stack — 3 Simultaneous Toasts",
            category: "Bottom Toasts",
            trigger: "Rapid multiple actions (MAX_VISIBLE_TOASTS = 3)",
            position: "Bottom-center, stacked 48px apart",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5722, 5791",
            notes: "Up to 3 toasts stack vertically upward from bottom: 80px with 8px gap between 40px pills.",
            crop_logical: [410, 465, 460, 225],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Loaded 1 file(s)"));
                add_settled_toast(s, ToastItem::new(2, ToastKind::Info, "Speed: 1.25x"));
                add_settled_toast(s, ToastItem::new(3, ToastKind::Info, "Repeat all"));
            }),
        },
        ShotSpec {
            id: "toast_error_simple",
            title: "Error Toast — Simple (With Close)",
            category: "Bottom Toasts",
            trigger: "File not found / Screenshot failed / Clip error",
            position: "Bottom-center (bottom: 80px) • h: 38px+",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6451-6620",
            notes: "Semantic crimson-tinted Frosted Cinema error toast with circle-alert SVG icon and dismiss ×.",
            crop_logical: [380, 565, 520, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(1, ToastKind::Error, "File not found: sample_video.mkv"),
                );
            }),
        },
        ShotSpec {
            id: "toast_error_actions",
            title: "Error Toast — With Action Buttons",
            category: "Bottom Toasts",
            trigger: "YouTube playback / yt-dlp failure",
            position: "Bottom-center (bottom: 80px) • h: 38px+",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6451-6620",
            notes: "Crimson-tinted Frosted Cinema error toast with alert SVG and left-to-right actions ('Retry' accent pill first, 'Update yt-dlp' ghost pill second) + ×.",
            crop_logical: [320, 565, 640, 130],
            configure: Box::new(|s| {
                let toast = ToastItem::new(1, ToastKind::Error, "YouTube stream failed")
                    .with_actions([
                        ToastAction::new("retry-youtube", "Retry"),
                        ToastAction::new("ytdlp-update", "Update yt-dlp"),
                    ]);
                add_settled_toast(s, toast);
            }),
        },
        ShotSpec {
            id: "toast_update_available",
            title: "Update Toast — Available (Glass Pill)",
            category: "Bottom Toasts",
            trigger: "yt-dlp newer version detected on startup",
            position: "Bottom-center (bottom: 80px) • h: 38px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6241-6395",
            notes: "Tighter Frosted Cinema update pill with accent download SVG (no sky-blue pulse dot), mono version chip, 'Update' CTA, and ×.",
            crop_logical: [310, 565, 660, 130],
            configure: Box::new(|s| {
                let mut toast =
                    ToastItem::new(1, ToastKind::UpdateAvailable, "yt-dlp update available");
                toast.version_tag = Some("2026.12.20".to_string());
                add_settled_toast(s, toast);
            }),
        },
        ShotSpec {
            id: "toast_update_downloading",
            title: "Update Toast — Downloading State",
            category: "Bottom Toasts",
            trigger: "Click 'Update Now' on Update Available toast",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5910-5978",
            notes: "Disabled dimmed accent CTA with inline mini spinner and 'Updating...' label.",
            crop_logical: [310, 565, 660, 130],
            configure: Box::new(|s| {
                let mut toast =
                    ToastItem::new(1, ToastKind::UpdateAvailable, "yt-dlp update available");
                toast.version_tag = Some("2026.12.20".to_string());
                toast.downloading = true;
                add_settled_toast(s, toast);
            }),
        },
        ShotSpec {
            id: "toast_update_success",
            title: "Update Toast — Success",
            category: "Bottom Toasts",
            trigger: "yt-dlp update completes",
            position: "Bottom-center (bottom: 80px) • h: 40px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6001-6038",
            notes: "Glass pill with green checkmark icon, centered message, and close ×.",
            crop_logical: [390, 565, 500, 130],
            configure: Box::new(|s| {
                add_settled_toast(
                    s,
                    ToastItem::new(1, ToastKind::UpdateSuccess, "yt-dlp updated to v2026.12.20"),
                );
            }),
        },

        // ─── 4. RECORDING & BURST INDICATORS ─────────────────────────────────
        ShotSpec {
            id: "recording_burst_active",
            title: "Recording — Burst Capturing Pill",
            category: "Recording & Capture",
            trigger: "Hold Screenshot key / mouse button (Burst mode)",
            position: "Top-center (top: 48px) • h: 32px",
            z_index: "ZIndex::RECORDING_BURST_PILL (54)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4859-5019",
            notes: "Frosted Cinema pill with red camera SVG on left, optional PTS timestamp, and frame counter chip.",
            crop_logical: [420, 16, 440, 115],
            configure: Box::new(|s| {
                s.recording_indicator = RecordingIndicatorMode::BurstActive { count: 12 };
                s.recording_pts = Some("01:23.4".to_string());
            }),
        },
        ShotSpec {
            id: "recording_burst_saved",
            title: "Recording — Burst Saved Pill",
            category: "Recording & Capture",
            trigger: "Release Burst capture",
            position: "Top-center (top: 48px) • auto-width × 32px",
            z_index: "ZIndex::RECORDING_BURST_PILL (54)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5232-5324",
            notes: "Clickable Frosted Cinema pill with emerald folder SVG on left, 'Saved to Screenshots', and emerald '12 Frames' chip.",
            crop_logical: [450, 16, 380, 115],
            configure: Box::new(|s| {
                s.recording_indicator = RecordingIndicatorMode::Saved { label_frames: true };
                s.recording_saved_frame_count = 12;
            }),
        },
        ShotSpec {
            id: "recording_clip_active",
            title: "Recording — Clip Active Bezel Tab",
            category: "Recording & Capture",
            trigger: "Toggle Clip Recording (R)",
            position: "Top-center flush notch (top: 0px) • auto-width × 30px",
            z_index: "ZIndex::MODAL_OVERLAY (2000) / STOP_BTN (2501)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5020-5135",
            notes: "Single-layer Frosted Cinema flush bezel notch with pulsing REC dot, mono MM:SS.d timer, divider, and crimson stop button.",
            crop_logical: [510, 0, 260, 100],
            configure: Box::new(|s| {
                s.recording_indicator = RecordingIndicatorMode::ClipActive { elapsed_ds: 147 };
            }),
        },
        ShotSpec {
            id: "recording_clip_saving",
            title: "Recording — Clip Saving Bezel Tab",
            category: "Recording & Capture",
            trigger: "Stop Clip Recording while FFmpeg exports",
            position: "Top-center flush notch (top: 0px) • auto-width (≥146px) × 30px",
            z_index: "ZIndex::MODAL_OVERLAY (2000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5136-5231",
            notes: "Auto-expanding single-layer flush bezel showing 'Saving clip...' with crisp crimson spinner button (zero text collision).",
            crop_logical: [510, 0, 260, 100],
            configure: Box::new(|s| {
                s.recording_indicator = RecordingIndicatorMode::ClipSaving;
                s.anim.clip_folder_t = 0.25;
            }),
        },
        ShotSpec {
            id: "recording_clip_saved",
            title: "Recording — Clip Saved Bezel Tab",
            category: "Recording & Capture",
            trigger: "FFmpeg clip export finishes",
            position: "Top-center flush notch (top: 0px) • auto-width × 30px",
            z_index: "ZIndex::MODAL_OVERLAY (2000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5325-5399",
            notes: "Emerald-bordered single-layer flush bezel with 'Saved' label and emerald folder-open button.",
            crop_logical: [510, 0, 260, 100],
            configure: Box::new(|s| {
                s.recording_indicator = RecordingIndicatorMode::Saved {
                    label_frames: false,
                };
            }),
        },

        // ─── 5. SCREENSHOT PREVIEWS & NOTICES ────────────────────────────────
        ShotSpec {
            id: "screenshot_single_preview",
            title: "Screenshot — Single Preview Card",
            category: "Screenshot Feedback",
            trigger: "Take Screenshot (S / mouse button)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_PREVIEW (2200)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5110-5358",
            notes: "Floating thumbnail card in top-left corner; clicking opens screenshot folder.",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::SinglePreview;
                s.screenshot_badge = None;
            }),
        },
        ShotSpec {
            id: "screenshot_deleted_badge",
            title: "Screenshot — DELETED Pop & Red Ring",
            category: "Screenshot Feedback",
            trigger: "Delete Latest Screenshot (D)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_PREVIEW (2200)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5137-5264",
            notes: "2px crimson outer ring + red glow + 'DELETED' badge, captured at peak pop animation (t=0.25).",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::SinglePreview;
                s.screenshot_badge = Some(("DELETED".to_string(), true));
                s.anim.screenshot_deleting = true;
                s.anim.screenshot_t = 0.25;
            }),
        },
        ShotSpec {
            id: "screenshot_restored_badge",
            title: "Screenshot — RESTORED Pop & Green Ring",
            category: "Screenshot Feedback",
            trigger: "Restore Latest Screenshot (Z)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_PREVIEW (2200)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5144-5278",
            notes: "2px emerald outer ring + green glow + 'RESTORED' badge.",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::SinglePreview;
                s.screenshot_badge = Some(("RESTORED".to_string(), false));
                s.anim.screenshot_t = 1.0;
            }),
        },
        ShotSpec {
            id: "screenshot_carousel",
            title: "Screenshot — Delete/Restore Carousel",
            category: "Screenshot Feedback",
            trigger: "Toggle Screenshot Carousel (Shift+D / Shift+Z)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_CAROUSEL (10005)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5359-5647",
            notes: "Interactive top-left carousel with '2 / 5' pill, prev/next arrows, and close button.",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::DeleteCarousel;
                s.carousel_index = 1;
                s.carousel_total = 5;
            }),
        },
        ShotSpec {
            id: "screenshot_notice_delete",
            title: "Screenshot Notice — No Screenshots to Delete",
            category: "Screenshot Feedback",
            trigger: "Press Delete (D) or Shift+D when screenshot stack is empty",
            position: "Top-left (24, 86) • h: 32px",
            z_index: "ZIndex::SCREENSHOT_NOTICE (10015)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5964-6074",
            notes: "Cohesive Frosted Cinema compact pill with Camera-Off (slashed camera) SVG icon.",
            crop_logical: [0, 52, 340, 110],
            configure: Box::new(|s| {
                s.screenshot_notice = Some("No screenshots to delete".to_string());
                s.anim.screenshot_notice_t = 1.0;
            }),
        },
        ShotSpec {
            id: "screenshot_notice_restore",
            title: "Screenshot Notice — No Screenshots to Restore",
            category: "Screenshot Feedback",
            trigger: "Press Restore (Z) or Shift+Z when deleted stack is empty",
            position: "Top-left (24, 86) • h: 32px",
            z_index: "ZIndex::SCREENSHOT_NOTICE (10015)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5964-6074",
            notes: "Cohesive Frosted Cinema compact pill with Undo SVG icon for 'No screenshots to restore'.",
            crop_logical: [0, 52, 340, 110],
            configure: Box::new(|s| {
                s.screenshot_notice = Some("No screenshots to restore".to_string());
                s.anim.screenshot_notice_t = 1.0;
            }),
        },
        ShotSpec {
            id: "screenshot_notice_below_preview",
            title: "Screenshot Notice — Anchored Below Active Preview",
            category: "Screenshot Feedback",
            trigger: "Press Restore (Z) while a Single Preview card is still on screen",
            position: "Top-left (24, 250) • 10px below preview card",
            z_index: "ZIndex::SCREENSHOT_NOTICE (10015)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5113, 5651",
            notes: "When a screenshot preview or carousel is open, the notice pill shifts down below the card.",
            crop_logical: [0, 52, 340, 265],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::SinglePreview;
                s.screenshot_notice = Some("No screenshots to restore".to_string());
                s.anim.screenshot_notice_t = 1.0;
            }),
        },
        ShotSpec {
            id: "screenshot_carousel_deleted",
            title: "Screenshot Carousel — DELETED Action State",
            category: "Screenshot Feedback",
            trigger: "Confirm delete inside Screenshot Carousel (Enter / D)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_CAROUSEL (10005)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5438-5463",
            notes: "Carousel badge switches to solid crimson 'DELETED' pill with 2px red outer ring.",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::DeleteCarousel;
                s.carousel_index = 1;
                s.carousel_total = 5;
                s.screenshot_badge = Some(("DELETED".to_string(), true));
                s.anim.screenshot_deleting = true;
                s.anim.screenshot_t = 0.25;
            }),
        },
        ShotSpec {
            id: "screenshot_carousel_restored",
            title: "Screenshot Carousel — RESTORED Action State",
            category: "Screenshot Feedback",
            trigger: "Confirm restore inside Restore Carousel (Enter / Z)",
            position: "Top-left (24, 86) • 260×154px",
            z_index: "ZIndex::SCREENSHOT_CAROUSEL (10005)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5464-5489",
            notes: "Restore carousel badge switches to emerald 'RESTORED' pill with 2px green ring + glow.",
            crop_logical: [0, 50, 340, 230],
            configure: Box::new(|s| {
                s.carousel_mode = CarouselMode::RestoreCarousel;
                s.carousel_index = 0;
                s.carousel_total = 3;
                s.screenshot_badge = Some(("RESTORED".to_string(), false));
                s.anim.screenshot_t = 1.0;
            }),
        },

        // ─── 6. SYSTEM OVERLAYS, TELEMETRY & TOOLTIPS ────────────────────────
        ShotSpec {
            id: "stats_overlay",
            title: "Stats Overlay (Nerd Telemetry)",
            category: "System & Tooltips",
            trigger: "Toggle Stats (I / Ctrl+Shift+I)",
            position: "Top-left (15, 50) • ~260×186px",
            z_index: "ZIndex::STATS_AND_AB_LOOP (50)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4414-4500",
            notes: "7-row mono glass panel showing Resolution, Bitrate, Dropped Frames, FPS, Codec, Speed, Buffer.",
            crop_logical: [0, 32, 340, 235],
            configure: Box::new(|s| {
                s.stats_overlay = StatsOverlayState {
                    visible: true,
                    codec: "hevc (d3d11va)".to_string(),
                    resolution: "3840x2160".to_string(),
                    fps: "23.976".to_string(),
                    bitrate: "18.4 Mbps".to_string(),
                    hwdec: "d3d11va".to_string(),
                    dropped_frames: 0,
                    cache_secs: 14.2,
                };
            }),
        },
        ShotSpec {
            id: "loading_spinner",
            title: "Local Loading Spinner",
            category: "System & Tooltips",
            trigger: "Loading local media file",
            position: "Center (616, 336) • 48×48px",
            z_index: "ZIndex::LOADING_SPINNER (12)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4197-4234",
            notes: "48×48 translucent dark circle with 16-dot accent arc spinning around the perimeter.",
            crop_logical: [520, 260, 240, 200],
            configure: Box::new(|s| {
                s.loading_visible = true;
            }),
        },
        ShotSpec {
            id: "network_loading_spinner",
            title: "Network / Stream Loading Spinner",
            category: "System & Tooltips",
            trigger: "Buffering YouTube / Network URL",
            position: "Center (611, 331) • 58×58px",
            z_index: "ZIndex::NETWORK_LOADING_SPINNER (22)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:4237-4274",
            notes: "58×58 open ring (no dark fill disc) with spinning 90° accent arc.",
            crop_logical: [520, 260, 240, 200],
            configure: Box::new(|s| {
                s.network_loading_visible = true;
            }),
        },
        ShotSpec {
            id: "drop_overlay",
            title: "Drag-and-Drop Media Overlay",
            category: "System & Tooltips",
            trigger: "Drag a media file over the player window",
            position: "Full viewport backdrop + centered 280×132px card",
            z_index: "ZIndex::DROP_OVERLAY (10060)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6172-6221",
            notes: "Full-window glass blur with accent-bordered prompt card 'Drop media file to play'.",
            crop_logical: [420, 230, 440, 260],
            configure: Box::new(|s| {
                s.drop_overlay_active = true;
            }),
        },
        ShotSpec {
            id: "hover_tooltip_pill",
            title: "Control Button Hover Tooltip",
            category: "System & Tooltips",
            trigger: "Hover any control button for 0.45s",
            position: "6px above hovered control • h: 24px",
            z_index: "ZIndex::BG_ACCORDION_POPOVER + 30 (2130)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:12781-12834",
            notes: "Compact 24px dark pill showing button label + shortcut key (e.g., 'Pause (Space)').",
            crop_logical: [0, 580, 320, 140],
            configure: Box::new(|s| {
                s.hovered_target = Some(HitTarget::PlayPause);
                s.hover_tooltip_elapsed_secs = 1.0;
            }),
        },
        ShotSpec {
            id: "titlebar_live_badge",
            title: "LIVE Stream Badge (Titlebar & Controls)",
            category: "System & Tooltips",
            trigger: "Playing a live YouTube / HLS / RTMP stream",
            position: "Titlebar right-of-title + bottom controls bar",
            z_index: "ZIndex::TITLEBAR (1400)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:1388-1413",
            notes: "Red-bordered 'LIVE' tag in titlebar paired with 'LIVE' indicator in transport bar.",
            crop_logical: [300, 0, 680, 110],
            configure: Box::new(|s| {
                s.is_live_stream = true;
                s.window_title = "Lofi Hip Hop Radio — Beats to Study/Relax — Hybrid Player".to_string();
            }),
        },
        ShotSpec {
            id: "audio_only_stage",
            title: "Audio-Only Mode Stage Card",
            category: "System & Tooltips",
            trigger: "Playing an audio file (.mp3/.flac) or YouTube Audio-Only quality",
            position: "Center stage • max-w: 420px, h: 188px",
            z_index: "ZIndex::VIDEO_OVERLAY_BASE (10)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:842-928",
            notes: "Centered glass card with accent headphones ring, track title, and 'AUDIO ONLY' mono badge.",
            crop_logical: [380, 200, 520, 290],
            configure: Box::new(|s| {
                s.is_audio_only = true;
                s.window_title = "Daft Punk — Random Access Memories.flac".to_string();
            }),
        },
        ShotSpec {
            id: "network_confirmation_modal",
            title: "Private Network Stream Warning Prompt",
            category: "System & Tooltips",
            trigger: "Opening a LAN / private-IP stream URL (e.g. 192.168.x.x)",
            position: "Centered security confirmation modal",
            z_index: "ZIndex::MODAL_OVERLAY (2000)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:6411, 9985",
            notes: "Warning dialog asking user to confirm before connecting to a private network stream.",
            crop_logical: [340, 180, 600, 360],
            configure: Box::new(|s| {
                s.active_modal = Some(hybrid_ui::state::ModalId::NetworkConfirmation);
                s.network_stream_url = "http://192.168.1.42:8080/live/stream.m3u8".to_string();
                s.anim.modal_t = 1.0;
            }),
        },
        ShotSpec {
            id: "stats_plus_screenshot_shift",
            title: "Stats Overlay + Shifted Screenshot Preview",
            category: "Screenshot Feedback",
            trigger: "Take Screenshot while Nerd Stats overlay is visible",
            position: "Stats at (15, 50) • Screenshot shifted down to (24, 296)",
            z_index: "ZIndex::STATS_AND_AB_LOOP (50) & SCREENSHOT_PREVIEW (2200)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5096-5100",
            notes: "Shows vertical collision avoidance when both Stats Overlay and Screenshot Preview appear.",
            crop_logical: [0, 35, 340, 445],
            configure: Box::new(|s| {
                s.stats_overlay = StatsOverlayState {
                    visible: true,
                    codec: "hevc (d3d11va)".to_string(),
                    resolution: "3840x2160".to_string(),
                    fps: "23.976".to_string(),
                    bitrate: "18.4 Mbps".to_string(),
                    hwdec: "d3d11va".to_string(),
                    dropped_frames: 0,
                    cache_secs: 14.2,
                };
                s.carousel_mode = CarouselMode::SinglePreview;
            }),
        },
        ShotSpec {
            id: "mini_player_screenshot_notice",
            title: "Mini-Player (PiP) — Compact Screenshot & Notice",
            category: "Screenshot Feedback",
            trigger: "Screenshot preview + 'No screenshots to restore' in Mini-Player mode",
            position: "Top-left (10, 36) • compact 180px card + 26px notice pill",
            z_index: "ZIndex::SCREENSHOT_PREVIEW (2200) & SCREENSHOT_NOTICE (10015)",
            theme: ThemeMode::Dark,
            source_ref: "crates/ui/src/layout.rs:5088-5094, 5652-5653",
            notes: "In Mini-Player mode, Skip Indicator and Stats are suppressed, while Screenshot Preview & Notice shrink.",
            crop_logical: [0, 0, 480, 290],
            configure: Box::new(|s| {
                s.mini_player = true;
                s.carousel_mode = CarouselMode::SinglePreview;
                s.screenshot_notice = Some("No screenshots to restore".to_string());
                s.anim.screenshot_notice_t = 1.0;
            }),
        },

        // ─── 7. LIGHT THEME COMPARISONS ──────────────────────────────────────
        ShotSpec {
            id: "light_skip_forward",
            title: "Skip Forward (+5s) — Light Theme",
            category: "Light Theme Parity",
            trigger: "Right Arrow in Light Theme",
            position: "Center • auto-width × 40px",
            z_index: "ZIndex::SKIP_INDICATOR (55)",
            theme: ThemeMode::Light,
            source_ref: "crates/ui/src/layout.rs:4552-4655",
            notes: "Compact Frosted Cinema skip pill stays dark translucent glass over video in Light theme.",
            crop_logical: [460, 265, 360, 190],
            configure: Box::new(|s| {
                s.skip_indicator = SkipIndicatorState {
                    visible: true,
                    forward: true,
                    accumulated_secs: 5,
                };
            }),
        },
        ShotSpec {
            id: "light_info_toast",
            title: "Info Toast — Light Theme",
            category: "Light Theme Parity",
            trigger: "Speed change in Light Theme",
            position: "Bottom-center (bottom: 80px) • h: 36px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Light,
            source_ref: "crates/ui/src/layout.rs:6076-6700",
            notes: "Info toasts over video remain unified dark Frosted Cinema glass even in Light theme.",
            crop_logical: [430, 565, 420, 130],
            configure: Box::new(|s| {
                add_settled_toast(s, ToastItem::new(1, ToastKind::Info, "Speed: 1.5x"));
            }),
        },
        ShotSpec {
            id: "light_update_toast",
            title: "Update Toast — Light Theme",
            category: "Light Theme Parity",
            trigger: "Update Available in Light Theme",
            position: "Bottom-center (bottom: 80px) • h: 38px",
            z_index: "ZIndex::TOAST_CONTAINER (3000)",
            theme: ThemeMode::Light,
            source_ref: "crates/ui/src/layout.rs:6241-6395",
            notes: "Update toast remains unified dark Frosted Cinema glass over video in Light theme.",
            crop_logical: [310, 565, 660, 130],
            configure: Box::new(|s| {
                let mut toast =
                    ToastItem::new(1, ToastKind::UpdateAvailable, "yt-dlp update available");
                toast.version_tag = Some("2026.12.20".to_string());
                add_settled_toast(s, toast);
            }),
        },
    ]
}

fn main() -> Result<(), String> {
    let out_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("hybrid-notifications-gallery"));
    let img_dir = out_dir.join("images");
    std::fs::create_dir_all(&img_dir).map_err(|e| format!("create_dir_all: {e}"))?;

    let rt = Runtime::new().map_err(|e| format!("tokio runtime: {e}"))?;
    let gpu = rt
        .block_on(GpuContext::new_headless())
        .map_err(|e| format!("GpuContext::new_headless: {e}"))?;

    let lw: u32 = 1280;
    let lh: u32 = 720;
    let dpr: f32 = 1.5;
    let phys_w = ((lw as f32) * dpr).round() as u32;
    let phys_h = ((lh as f32) * dpr).round() as u32;
    let format = wgpu::TextureFormat::Rgba8Unorm;

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("notif-gallery-target"),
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

    let video_rgba = create_cinematic_frame_rgba(phys_w, phys_h);
    let video_tex = upload_rgba_texture(
        &gpu.device,
        &gpu.queue,
        "cinematic-video-frame",
        phys_w,
        phys_h,
        &video_rgba,
    );
    let video_view = video_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let effect_cfg = EffectInstanceConfig {
        width: lw,
        height: lh,
        dpr,
        fps_limit: Some(60.0),
        ..EffectInstanceConfig::default()
    };

    let mut gpu_bridge =
        UiGpuBridge::new(&gpu.device, &gpu.queue, format, phys_w, phys_h, effect_cfg)?;
    let hybrid_ui = HybridUi::new();

    let shots = build_shots();
    let mut manifest: Vec<ShotMeta> = Vec::with_capacity(shots.len());

    for (idx, shot) in shots.iter().enumerate() {
        let mut ui_state = base_playback_state(shot.theme);
        (shot.configure)(&mut ui_state);

        gpu_bridge.sync_welcome_effects(&gpu.device, &gpu.queue, &ui_state, &[], false);
        gpu_bridge.update_instance_dpr(lw, lh, dpr);

        let frame = hybrid_ui.build_frame(&ui_state);

        // Populate any image slots (screenshot previews, carousels, hover thumbs) with realistic frames
        for slot in &frame.image_slots {
            let sw = (slot.rect.width * dpr).round().max(1.0) as u32;
            let sh = (slot.rect.height * dpr).round().max(1.0) as u32;
            let thumb_rgba = create_cinematic_frame_rgba(sw, sh);
            gpu_bridge.set_image_rgba(&gpu.device, &gpu.queue, &slot.key, sw, sh, &thumb_rgba);
        }

        let scene_source = SceneSource::Video {
            texture_view: &video_view,
            transform: VideoFrameTransform {
                video_width: phys_w,
                video_height: phys_h,
                fit_mode: VideoFitMode::Contain,
                opacity: 1.0,
            },
        };

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("notif-shot-encoder"),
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
            1.5,
            0.0,
        );
        gpu.queue.submit(Some(encoder.finish()));

        let pixels = gpu
            .readback_texture(&target, phys_w, phys_h)
            .map_err(|e| format!("readback {}: {e}", shot.id))?;
        let img = image::RgbaImage::from_raw(phys_w, phys_h, pixels)
            .ok_or_else(|| format!("invalid image buffer for {}", shot.id))?;

        let full_rel = format!("images/{}.png", shot.id);
        let crop_rel = format!("images/{}_crop.png", shot.id);

        img.save(out_dir.join(&full_rel))
            .map_err(|e| format!("save full {}: {e}", shot.id))?;

        // Crop physical rect
        let [lx, ly, lcw, lch] = shot.crop_logical;
        let cx = ((lx as f32) * dpr).round().clamp(0.0, (phys_w - 1) as f32) as u32;
        let cy = ((ly as f32) * dpr).round().clamp(0.0, (phys_h - 1) as f32) as u32;
        let cw = ((lcw as f32) * dpr).round().max(1.0) as u32;
        let ch = ((lch as f32) * dpr).round().max(1.0) as u32;
        let cw = cw.min(phys_w.saturating_sub(cx)).max(1);
        let ch = ch.min(phys_h.saturating_sub(cy)).max(1);
        let cropped = image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image();
        cropped
            .save(out_dir.join(&crop_rel))
            .map_err(|e| format!("save crop {}: {e}", shot.id))?;

        let theme_str = match shot.theme {
            ThemeMode::Dark => "Dark",
            ThemeMode::Oled => "OLED",
            ThemeMode::Light => "Light",
        };

        manifest.push(ShotMeta {
            id: shot.id.to_string(),
            title: shot.title.to_string(),
            category: shot.category.to_string(),
            trigger: shot.trigger.to_string(),
            position: shot.position.to_string(),
            z_index: shot.z_index.to_string(),
            theme: theme_str.to_string(),
            source_ref: shot.source_ref.to_string(),
            notes: shot.notes.to_string(),
            full_image: full_rel,
            crop_image: crop_rel,
            crop_rect_logical: shot.crop_logical,
        });

        println!("[{:02}/{:02}] Captured {}", idx + 1, shots.len(), shot.id);
    }

    let json = serde_json::to_string_pretty(&manifest).map_err(|e| format!("json: {e}"))?;
    std::fs::write(out_dir.join("manifest.json"), json)
        .map_err(|e| format!("write manifest: {e}"))?;

    println!(
        "Done! Wrote {} notification screenshots to {}",
        manifest.len(),
        out_dir.display()
    );
    Ok(())
}
