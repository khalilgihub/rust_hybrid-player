use super::*;

/// Kind of welcome background control (`settings.js:52-83`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgControlInputType {
    Range {
        min: &'static str,
        max: &'static str,
        step: &'static str,
    },
    Color,
    Checkbox,
    Select,
}

/// Metadata descriptor for each of the 27 welcome effect controls (`BG_CONTROLS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BgControlDescriptor {
    pub bg: WelcomeBackgroundKind,
    pub id: &'static str,
    pub label: &'static str,
    pub input_type: BgControlInputType,
    pub default_display: &'static str,
}

/// Complete 27-entry `BG_CONTROLS` catalog matching `settings.js:52-84` & `index.html:1206-1348`.
pub const BG_CONTROLS_CATALOG: [BgControlDescriptor; 27] = [
    // Dither Waves (7, incl. dynamically injected bgDitherBgColor at settings.js:340)
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherSpeed",
        label: "Speed",
        input_type: BgControlInputType::Range {
            min: "0.01",
            max: "0.2",
            step: "0.01",
        },
        default_display: "0.05",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherFrequency",
        label: "Frequency",
        input_type: BgControlInputType::Range {
            min: "1",
            max: "8",
            step: "0.5",
        },
        default_display: "3",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherAmplitude",
        label: "Amplitude",
        input_type: BgControlInputType::Range {
            min: "0.1",
            max: "0.8",
            step: "0.05",
        },
        default_display: "0.3",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherColor",
        label: "Color",
        input_type: BgControlInputType::Color,
        default_display: "#808080",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherBgColor",
        label: "Background Color",
        input_type: BgControlInputType::Color,
        default_display: "#000000",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherPixelSize",
        label: "Pixel Size",
        input_type: BgControlInputType::Range {
            min: "1",
            max: "8",
            step: "1",
        },
        default_display: "1",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Dither,
        id: "bgDitherColorNum",
        label: "Color Depth",
        input_type: BgControlInputType::Range {
            min: "2",
            max: "8",
            step: "1",
        },
        default_display: "4",
    },
    // Particles (6)
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesCount",
        label: "Count",
        input_type: BgControlInputType::Range {
            min: "50",
            max: "800",
            step: "50",
        },
        default_display: "300",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesSpeed",
        label: "Speed",
        input_type: BgControlInputType::Range {
            min: "0.02",
            max: "0.5",
            step: "0.02",
        },
        default_display: "0.1",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesSpread",
        label: "Spread",
        input_type: BgControlInputType::Range {
            min: "2",
            max: "20",
            step: "1",
        },
        default_display: "10",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesColor",
        label: "Color",
        input_type: BgControlInputType::Color,
        default_display: "#ffffff",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesSize",
        label: "Size",
        input_type: BgControlInputType::Range {
            min: "20",
            max: "300",
            step: "10",
        },
        default_display: "100",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Particles,
        id: "bgParticlesAlpha",
        label: "Alpha",
        input_type: BgControlInputType::Checkbox,
        default_display: "false",
    },
    // Faulty Terminal (8)
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyScale",
        label: "Scale",
        input_type: BgControlInputType::Range {
            min: "0.5",
            max: "8",
            step: "0.1",
        },
        default_display: "1.2",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyGlitch",
        label: "Glitch",
        input_type: BgControlInputType::Range {
            min: "0",
            max: "3",
            step: "0.1",
        },
        default_display: "1",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyScanlines",
        label: "Scanlines",
        input_type: BgControlInputType::Range {
            min: "0",
            max: "1.5",
            step: "0.05",
        },
        default_display: "0.7",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyFlicker",
        label: "Flicker",
        input_type: BgControlInputType::Range {
            min: "0",
            max: "2",
            step: "0.1",
        },
        default_display: "1",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyAberration",
        label: "Aberration",
        input_type: BgControlInputType::Range {
            min: "0",
            max: "5",
            step: "0.5",
        },
        default_display: "0",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyCurvature",
        label: "Curvature",
        input_type: BgControlInputType::Range {
            min: "0",
            max: "0.3",
            step: "0.02",
        },
        default_display: "0.2",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyTint",
        label: "Tint",
        input_type: BgControlInputType::Color,
        default_display: "#A7EF9E",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Faulty,
        id: "bgFaultyBrightness",
        label: "Brightness",
        input_type: BgControlInputType::Range {
            min: "0.2",
            max: "1.5",
            step: "0.05",
        },
        default_display: "0.8",
    },
    // Grid Motion (6, injected by settings.js:173)
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionAutoMove",
        label: "Auto Move",
        input_type: BgControlInputType::Checkbox,
        default_display: "false",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionScale",
        label: "Zoom",
        input_type: BgControlInputType::Range {
            min: "0.4",
            max: "1.4",
            step: "0.05",
        },
        default_display: "1.0",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionAspectRatio",
        label: "Card Ratio",
        input_type: BgControlInputType::Select,
        default_display: "16:9",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionSpeed",
        label: "Speed",
        input_type: BgControlInputType::Range {
            min: "0.1",
            max: "3.0",
            step: "0.1",
        },
        default_display: "1.0",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionMaxMove",
        label: "Max Distance",
        input_type: BgControlInputType::Range {
            min: "50",
            max: "600",
            step: "10",
        },
        default_display: "300",
    },
    BgControlDescriptor {
        bg: WelcomeBackgroundKind::Gridmotion,
        id: "bgGridmotionGradientColor",
        label: "Background Color",
        input_type: BgControlInputType::Color,
        default_display: "#000000",
    },
];

impl UiState {
    /// Applies a `QualityTier` preset (`settings.js:30-49`) to shader configs.
    pub fn apply_quality_preset(&mut self, tier: QualityTier) {
        self.welcome_quality = tier;
        match tier {
            QualityTier::Low => {
                self.dither_cfg.wave_speed = 0.05;
                self.dither_cfg.wave_frequency = 2.55;
                self.dither_cfg.wave_amplitude = 0.26;
                self.dither_cfg.pixel_size = 4.0;
                self.dither_cfg.color_num = 4.0;
                self.particles_cfg.particle_count = 135;
                self.particles_cfg.speed = 0.09;
                self.particles_cfg.particle_spread = 9.0;
                self.particles_cfg.particle_base_size = 85.0;
                self.faulty_cfg.scale = 0.8;
                self.faulty_cfg.glitch_amount = 0.65;
                self.faulty_cfg.scanline_intensity = 0.46;
                self.faulty_cfg.flicker_amount = 0.65;
                self.faulty_cfg.curvature = 0.16;
                self.gridmotion_cfg.speed = 0.5;
                self.gridmotion_cfg.max_move = 150.0;
            }
            QualityTier::Medium => {
                self.dither_cfg = default_dither_medium();
                self.particles_cfg = default_particles_medium();
                self.faulty_cfg = default_faulty_medium();
                self.gridmotion_cfg = default_gridmotion_medium();
            }
            QualityTier::High => {
                self.dither_cfg.wave_speed = 0.05;
                self.dither_cfg.wave_frequency = 3.0;
                self.dither_cfg.wave_amplitude = 0.3;
                self.dither_cfg.pixel_size = 1.0;
                self.dither_cfg.color_num = 4.0;
                self.particles_cfg.particle_count = 300;
                self.particles_cfg.speed = 0.1;
                self.particles_cfg.particle_spread = 10.0;
                self.particles_cfg.particle_base_size = 100.0;
                self.faulty_cfg.scale = 1.4;
                self.faulty_cfg.glitch_amount = 1.0;
                self.faulty_cfg.scanline_intensity = 0.7;
                self.faulty_cfg.flicker_amount = 1.0;
                self.faulty_cfg.curvature = 0.2;
                self.gridmotion_cfg.speed = 1.5;
                self.gridmotion_cfg.max_move = 450.0;
            }
            QualityTier::Custom => {}
        }
    }

    /// Filters the 53 `SHORTCUT_CATALOG` actions for Settings UI search.
    pub fn filtered_shortcuts(&self) -> Vec<(&'static str, &'static str, &'static str, String)> {
        let q = self.shortcut_search_query.trim().to_ascii_lowercase();
        SHORTCUT_CATALOG
            .iter()
            .filter_map(|entry| {
                let combo = self
                    .custom_shortcuts
                    .get(entry.id)
                    .cloned()
                    .unwrap_or_else(|| entry.default_combo.to_string());
                let display = format_combo_for_display(&combo).to_ascii_lowercase();
                if q.is_empty()
                    || entry.id.to_ascii_lowercase().contains(&q)
                    || entry.label.to_ascii_lowercase().contains(&q)
                    || entry.category.to_ascii_lowercase().contains(&q)
                    || combo.to_ascii_lowercase().contains(&q)
                    || display.contains(&q)
                {
                    Some((entry.id, entry.category, entry.label, combo))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn shortcut_scroll_max(&self) -> f32 {
        let filtered = self.filtered_shortcuts();
        if filtered.is_empty() {
            return 0.0;
        }
        let mut total_h = 0.0_f32;
        let mut first_cat = true;
        for cat in SHORTCUT_CATEGORIES {
            let count = filtered.iter().filter(|(_, c, _, _)| *c == cat).count();
            if count == 0 {
                continue;
            }
            if !first_cat {
                total_h += 12.0;
            }
            first_cat = false;
            total_h += 20.0 + (count as f32) * 38.0 - 4.0;
        }
        (total_h - 290.0).max(0.0)
    }
}
