use super::*;

impl MediaBridge {
    /// Applies persisted `Database::preferences` into `UiState`, `EqualizerState`, and `SubtitleStyle`.
    pub fn sync_preferences_to_ui(&mut self) {
        let prefs = self.db.preferences.clone();
        self.ui.theme = match prefs.theme.as_str() {
            "oled" => ThemeMode::Oled,
            "light" => ThemeMode::Light,
            _ => ThemeMode::Dark,
        };
        self.ui.accent_hex = prefs.accent_color.clone();
        self.ui.font_config.brand_font_enabled = prefs.brand_font_enabled;
        self.ui.motion_profile = match prefs.motion_profile.as_str() {
            "reduced" => MotionProfile::Reduced,
            "showcase" => MotionProfile::Showcase,
            "balanced" => MotionProfile::Balanced,
            _ => {
                if hybrid_win32_shell::query_os_reduced_motion() {
                    MotionProfile::Reduced
                } else {
                    MotionProfile::Balanced
                }
            }
        };
        self.ui.welcome_background = match prefs.welcome_background.as_str() {
            "particles" => WelcomeBackgroundKind::Particles,
            "faulty" => WelcomeBackgroundKind::Faulty,
            "gridmotion" => WelcomeBackgroundKind::Gridmotion,
            "none" => WelcomeBackgroundKind::None,
            _ => WelcomeBackgroundKind::Dither,
        };
        self.ui.welcome_quality = match prefs.welcome_quality.as_str() {
            "low" => QualityTier::Low,
            "high" => QualityTier::High,
            "custom" => QualityTier::Custom,
            _ => QualityTier::Medium,
        };

        self.apply_saved_bg_configs_to_ui();

        let preset = EqualizerPreset::from_str_name(&prefs.equalizer_preset)
            .unwrap_or(EqualizerPreset::Flat);
        let bands = EqualizerState::normalize_bands(&prefs.equalizer_bands);
        self.equalizer = EqualizerState { preset, bands };
        self.ui.equalizer = self.equalizer.clone();

        self.ui.auto_resume = prefs.auto_resume;
        self.ui.double_click_fullscreen = prefs.double_click_fullscreen;
        self.ui.seek_step_secs = prefs.seek_step.clamp(1, 60);
        self.ui.volume_boost_enabled = prefs.volume_boost;
        let max_vol = if prefs.volume_boost { 200.0 } else { 100.0 };
        self.ui.volume_pct = (prefs.volume * 100.0).clamp(0.0, max_vol).round() as u32;
        self.ui.show_unlock_button = prefs.show_unlock_button;
        self.ui.screenshot_dir = prefs.screenshot_dir.clone();
        self.ui.screenshot_format = prefs.screenshot_format.clone();
        self.ui.auto_organize_screenshots = prefs.auto_organize_screenshots;
        self.ui.screenshot_mouse_button = prefs.screenshot_mouse_button;
        self.ui.custom_shortcuts = prefs.custom_shortcuts.clone();
        if let Some(pw) = prefs.playlist_width_px {
            if pw.is_finite() {
                self.ui.playlist.width_px = (pw as f32).clamp(200.0, 640.0);
            }
        }

        self.subtitle_style = SubtitleStyle {
            font_size: prefs.sub_font_size.round().clamp(12.0, 96.0) as u16,
            font_family: DEFAULT_SUBTITLE_FONT_FAMILY.to_string(),
            font_color: prefs.sub_font_color.clone(),
            bg_color: prefs.sub_bg_color.clone(),
            bg_opacity: prefs.sub_bg_opacity,
        }
        .sanitized();
        self.ui.subtitle_font_size = self.subtitle_style.font_size as u32;
        self.ui.subtitle_bg_opacity_pct = (self.subtitle_style.bg_opacity * 100.0).round() as u32;
        self.ui.subtitle_font_color = self.subtitle_style.font_color.clone();
        self.ui.subtitle_bg_color = self.subtitle_style.bg_color.clone();

        self.refresh_recent_files_from_history();
    }


    fn apply_saved_bg_configs_to_ui(&mut self) {
        let q = self.ui.welcome_quality;
        self.ui.dither_cfg = DitherWavesConfig::for_quality(q);
        self.ui.particles_cfg = ParticlesConfig::for_quality(q);
        self.ui.faulty_cfg = FaultyTerminalConfig::for_quality(q);
        self.ui.gridmotion_cfg = GridMotionConfig::for_quality(q);
        self.ui.gridmotion_cfg.brand_font_enabled = self.ui.font_config.brand_font_enabled;

        // Always load customPictures for GridMotion (settings.js:2692 preserves pictures across presets).
        if let Some(raw) = &self.db.preferences.bg_opts_gridmotion {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(arr) = v.get("customPictures").and_then(|x| x.as_array()) {
                    let pics: Vec<String> = arr
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    if pics != self.gridmotion_custom_pictures {
                        self.gridmotion_custom_pictures = pics.clone();
                        self.ui.gridmotion_custom_pictures = pics;
                        self.gridmotion_pictures_gen = self.gridmotion_pictures_gen.wrapping_add(1);
                    }
                }
            }
        }

        if q != QualityTier::Custom {
            return;
        }

        let finite_clamp = |v: f64, lo: f32, hi: f32| -> Option<f32> {
            v.is_finite().then(|| (v as f32).clamp(lo, hi))
        };

        if let Some(raw) = &self.db.preferences.bg_opts_dither {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.dither_cfg.wave_speed = s;
                }
                if let Some(s) = v
                    .get("frequency")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.1, 20.0))
                {
                    self.ui.dither_cfg.wave_frequency = s;
                }
                if let Some(s) = v
                    .get("amplitude")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.dither_cfg.wave_amplitude = s;
                }
                if let Some(rgb) = v
                    .get("color")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.dither_cfg.wave_color = rgb;
                }
                if let Some(rgb) = v
                    .get("bgColor")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.dither_cfg.bg_color = rgb;
                }
                if let Some(p) = v
                    .get("pixelSize")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 1.0, 32.0))
                {
                    self.ui.dither_cfg.pixel_size = p;
                }
                if let Some(c) = v
                    .get("colorNum")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 2.0, 32.0))
                {
                    self.ui.dither_cfg.color_num = c;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_particles {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(c) = v.get("count").and_then(|x| x.as_u64()) {
                    self.ui.particles_cfg.particle_count = c.min(10_000) as u32;
                }
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 20.0))
                {
                    self.ui.particles_cfg.speed = s;
                }
                if let Some(s) = v
                    .get("spread")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.5, 100.0))
                {
                    self.ui.particles_cfg.particle_spread = s;
                }
                if let Some(rgb) = v
                    .get("color")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.particles_cfg.particle_colors = vec![rgb];
                }
                if let Some(s) = v
                    .get("size")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 1.0, 1000.0))
                {
                    self.ui.particles_cfg.particle_base_size = s;
                }
                if let Some(a) = v.get("alpha").and_then(|x| x.as_bool()) {
                    self.ui.particles_cfg.alpha_particles = a;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_faulty {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(s) = v
                    .get("scale")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.1, 10.0))
                {
                    self.ui.faulty_cfg.scale = s;
                }
                if let Some(g) = v
                    .get("glitch")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 5.0))
                {
                    self.ui.faulty_cfg.glitch_amount = g;
                }
                if let Some(s) = v
                    .get("scanlines")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.faulty_cfg.scanline_intensity = s;
                }
                if let Some(f) = v
                    .get("flicker")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2.0))
                {
                    self.ui.faulty_cfg.flicker_amount = f;
                }
                if let Some(a) = v
                    .get("aberration")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 20.0))
                {
                    self.ui.faulty_cfg.chromatic_aberration = a;
                }
                if let Some(c) = v
                    .get("curvature")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 1.0))
                {
                    self.ui.faulty_cfg.curvature = c;
                }
                if let Some(rgb) = v
                    .get("tint")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.faulty_cfg.tint = rgb;
                }
                if let Some(b) = v
                    .get("brightness")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 5.0))
                {
                    self.ui.faulty_cfg.brightness = b;
                }
            }
        }
        if let Some(raw) = &self.db.preferences.bg_opts_gridmotion {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                if let Some(a) = v.get("autoMove").and_then(|x| x.as_bool()) {
                    self.ui.gridmotion_cfg.auto_move = a;
                }
                if let Some(s) = v
                    .get("scale")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.25, 4.0))
                {
                    self.ui.gridmotion_cfg.scale = s;
                }
                if let Some(ar) = v.get("aspectRatio").and_then(|x| x.as_str()) {
                    self.ui.gridmotion_cfg.aspect_ratio = GridAspectRatio::parse_str(ar);
                }
                if let Some(s) = v
                    .get("speed")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 10.0))
                {
                    self.ui.gridmotion_cfg.speed = s;
                }
                if let Some(m) = v
                    .get("maxMove")
                    .and_then(|x| x.as_f64())
                    .and_then(|n| finite_clamp(n, 0.0, 2000.0))
                {
                    self.ui.gridmotion_cfg.max_move = m;
                }
                if let Some(rgb) = v
                    .get("gradientColor")
                    .and_then(|x| x.as_str())
                    .and_then(parse_hex_rgb)
                {
                    self.ui.gridmotion_cfg.gradient_color = rgb;
                }
            }
        }
    }


    pub(super) fn apply_initial_mpv_preferences(&self, client: &MpvClient) {
        let _ = client.set_volume(self.ui.volume_pct as f64);
        let af = self.equalizer.mpv_af_value();
        let _ = client.set_property_string("af", &af);
        self.apply_subtitle_style_to_mpv(client);
    }


    pub fn save_db(&self) {
        if self.db_read_only {
            return;
        }
        let _gen = self.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let _guard = self.db_write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let started = Instant::now();
        let _ = save_database_atomic(&self.db, &self.db_path);
        perf_probe::save_db_sample(perf_probe::micros_since(started));
    }


    pub fn save_db_async(&self) {
        if self.db_read_only {
            return;
        }
        let save_gen = self.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let db = self.db.clone();
        let db_path = self.db_path.clone();
        let lock = Arc::clone(&self.db_write_lock);
        let gen_ref = Arc::clone(&self.db_save_gen);
        let completed_ref = Arc::clone(&self.db_async_completed);
        self.rt.spawn_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if gen_ref.load(Ordering::Acquire) == save_gen {
                let started = Instant::now();
                let _ = save_database_atomic(&db, &db_path);
                perf_probe::save_db_sample(perf_probe::micros_since(started));
            }
            completed_ref.fetch_add(1, Ordering::AcqRel);
        });
    }


    /// Schedules an asynchronous debounced DB write (120 ms) for continuous slider/picker drags (`AUD-17`).
    pub fn schedule_debounced_db_save(&mut self) {
        self.db_save_deadline = Some(Instant::now() + Duration::from_millis(120));
    }


    pub(super) fn persist_gridmotion_custom_pictures(&mut self) {
        let aspect_str = match self.ui.gridmotion_cfg.aspect_ratio {
            GridAspectRatio::Ratio16x9 => "16:9",
            GridAspectRatio::Ratio1x1 => "1:1",
            GridAspectRatio::Ratio3x4 => "3:4",
            GridAspectRatio::Ratio4x3 => "4:3",
            GridAspectRatio::Auto => "auto",
        };
        let c = self.ui.gridmotion_cfg.gradient_color;
        let hex = format!(
            "#{:02x}{:02x}{:02x}",
            (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        );
        let raw = json!({
            "autoMove": self.ui.gridmotion_cfg.auto_move,
            "scale": self.ui.gridmotion_cfg.scale,
            "aspectRatio": aspect_str,
            "speed": self.ui.gridmotion_cfg.speed,
            "maxMove": self.ui.gridmotion_cfg.max_move,
            "gradientColor": hex,
            "customPictures": self.gridmotion_custom_pictures,
        })
        .to_string();
        self.db.preferences.bg_opts_gridmotion = Some(raw);
        self.save_db();
    }


    pub fn commit_shortcut_rebind(&mut self, action_id: &str, raw_combo: &str) {
        let mut mgr = ShortcutManager::default();
        mgr.apply_custom_shortcuts(&self.ui.custom_shortcuts);
        if let Ok(outcome) = mgr.set_shortcut(action_id, raw_combo) {
            let overrides = mgr.get_custom_overrides();
            self.ui.custom_shortcuts = overrides.clone();
            self.db
                .preferences
                .set("customShortcuts", &json!(overrides));
            self.save_db();
            let msg = if let Some(displaced) = &outcome.displaced_action_label {
                format!(
                    "Shortcut '{}' set to {} (unbound from \"{}\")",
                    outcome.label, outcome.display_combo, displaced
                )
            } else {
                format!(
                    "Shortcut '{}' set to {}",
                    outcome.label, outcome.display_combo
                )
            };
            self.push_toast(ToastKind::Info, msg);
        }
        self.ui.recording_shortcut_id = None;
        self.ui.recording_shortcut_preview = None;
    }


    pub fn reset_single_shortcut(&mut self, action_id: &str) {
        let mut mgr = ShortcutManager::default();
        mgr.apply_custom_shortcuts(&self.ui.custom_shortcuts);
        let default_combo = ShortcutManager::get_default_binding(action_id);
        if mgr.set_shortcut(action_id, default_combo).is_ok() {
            let overrides = mgr.get_custom_overrides();
            self.ui.custom_shortcuts = overrides.clone();
            self.db
                .preferences
                .set("customShortcuts", &json!(overrides));
            self.save_db();
        }
        if self.ui.recording_shortcut_id.as_deref() == Some(action_id) {
            self.ui.recording_shortcut_id = None;
        }
    }


    pub fn reset_all_shortcuts(&mut self) {
        self.ui.custom_shortcuts.clear();
        self.ui.recording_shortcut_id = None;
        self.db.preferences.set(
            "customShortcuts",
            &json!(std::collections::BTreeMap::<String, String>::new()),
        );
        self.save_db();
        self.push_toast(ToastKind::Info, "All shortcuts reset to defaults");
    }


    pub fn reset_current_bg_effect(&mut self) {
        let q = self.ui.welcome_quality;
        match self.ui.welcome_background {
            WelcomeBackgroundKind::Dither => {
                self.ui.dither_cfg = DitherWavesConfig::for_quality(q);
                self.db.preferences.bg_opts_dither = None;
            }
            WelcomeBackgroundKind::Particles => {
                self.ui.particles_cfg = ParticlesConfig::for_quality(q);
                self.db.preferences.bg_opts_particles = None;
            }
            WelcomeBackgroundKind::Faulty => {
                self.ui.faulty_cfg = FaultyTerminalConfig::for_quality(q);
                self.db.preferences.bg_opts_faulty = None;
            }
            WelcomeBackgroundKind::Gridmotion => {
                self.ui.gridmotion_cfg = GridMotionConfig::for_quality(q);
                if self.gridmotion_custom_pictures.is_empty() {
                    self.db.preferences.bg_opts_gridmotion = None;
                } else {
                    self.persist_gridmotion_custom_pictures();
                    self.push_toast(ToastKind::Info, "Welcome effect settings reset");
                    return;
                }
            }
            WelcomeBackgroundKind::None => {}
        }
        self.save_db();
        self.push_toast(ToastKind::Info, "Welcome effect settings reset");
    }


    pub fn current_bg_control_range_value(&self, ctrl_id: &str) -> Option<f32> {
        match ctrl_id {
            "bgDitherSpeed" => Some(self.ui.dither_cfg.wave_speed),
            "bgDitherFrequency" => Some(self.ui.dither_cfg.wave_frequency),
            "bgDitherAmplitude" => Some(self.ui.dither_cfg.wave_amplitude),
            "bgDitherPixelSize" => Some(self.ui.dither_cfg.pixel_size),
            "bgDitherColorNum" => Some(self.ui.dither_cfg.color_num),
            "bgParticlesCount" => Some(self.ui.particles_cfg.particle_count as f32),
            "bgParticlesSpeed" => Some(self.ui.particles_cfg.speed),
            "bgParticlesSpread" => Some(self.ui.particles_cfg.particle_spread),
            "bgParticlesSize" => Some(self.ui.particles_cfg.particle_base_size),
            "bgFaultyScale" => Some(self.ui.faulty_cfg.scale),
            "bgFaultyGlitch" => Some(self.ui.faulty_cfg.glitch_amount),
            "bgFaultyScanlines" => Some(self.ui.faulty_cfg.scanline_intensity),
            "bgFaultyFlicker" => Some(self.ui.faulty_cfg.flicker_amount),
            "bgFaultyAberration" => Some(self.ui.faulty_cfg.chromatic_aberration),
            "bgFaultyCurvature" => Some(self.ui.faulty_cfg.curvature),
            "bgFaultyBrightness" => Some(self.ui.faulty_cfg.brightness),
            "bgGridmotionScale" => Some(self.ui.gridmotion_cfg.scale),
            "bgGridmotionSpeed" => Some(self.ui.gridmotion_cfg.speed),
            "bgGridmotionMaxMove" => Some(self.ui.gridmotion_cfg.max_move),
            _ => None,
        }
    }


    pub fn set_bg_control_value(&mut self, ctrl_id: &str, value: f32) -> bool {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return false;
        };
        let BgControlInputType::Range { min, max, .. } = desc.input_type else {
            return false;
        };
        let lo = min.parse::<f32>().unwrap_or(0.0);
        let hi = max.parse::<f32>().unwrap_or(1.0);
        let span = (hi - lo).max(1e-6);
        let rx = ((value - lo) / span).clamp(0.0, 1.0);
        self.set_bg_control_ratio(ctrl_id, rx);
        true
    }


    pub fn set_bg_control_ratio(&mut self, ctrl_id: &str, rx: f32) {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return;
        };
        let BgControlInputType::Range { min, max, step } = desc.input_type else {
            self.step_bg_control(ctrl_id);
            return;
        };
        let lo = min.parse::<f32>().unwrap_or(0.0);
        let hi = max.parse::<f32>().unwrap_or(1.0);
        let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
        let steps = ((rx.clamp(0.0, 1.0) * (hi - lo)) / st).round();
        let val = (((lo + steps * st) * 1000.0).round() / 1000.0).clamp(lo, hi);

        match ctrl_id {
            "bgDitherSpeed" => self.ui.dither_cfg.wave_speed = val,
            "bgDitherFrequency" => self.ui.dither_cfg.wave_frequency = val,
            "bgDitherAmplitude" => self.ui.dither_cfg.wave_amplitude = val,
            "bgDitherPixelSize" => self.ui.dither_cfg.pixel_size = val,
            "bgDitherColorNum" => self.ui.dither_cfg.color_num = val,
            "bgParticlesCount" => self.ui.particles_cfg.particle_count = val.round() as u32,
            "bgParticlesSpeed" => self.ui.particles_cfg.speed = val,
            "bgParticlesSpread" => self.ui.particles_cfg.particle_spread = val,
            "bgParticlesSize" => self.ui.particles_cfg.particle_base_size = val,
            "bgFaultyScale" => self.ui.faulty_cfg.scale = val,
            "bgFaultyGlitch" => self.ui.faulty_cfg.glitch_amount = val,
            "bgFaultyScanlines" => self.ui.faulty_cfg.scanline_intensity = val,
            "bgFaultyFlicker" => self.ui.faulty_cfg.flicker_amount = val,
            "bgFaultyAberration" => self.ui.faulty_cfg.chromatic_aberration = val,
            "bgFaultyCurvature" => self.ui.faulty_cfg.curvature = val,
            "bgFaultyBrightness" => self.ui.faulty_cfg.brightness = val,
            "bgGridmotionScale" => self.ui.gridmotion_cfg.scale = val,
            "bgGridmotionSpeed" => self.ui.gridmotion_cfg.speed = val,
            "bgGridmotionMaxMove" => self.ui.gridmotion_cfg.max_move = val,
            _ => return,
        }
        self.persist_bg_control_pref(desc.bg);
    }


    pub fn step_bg_control(&mut self, ctrl_id: &str) {
        let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == ctrl_id) else {
            return;
        };
        let step_range = |cur: f32| -> f32 {
            if let BgControlInputType::Range { min, max, step } = desc.input_type {
                let lo = min.parse::<f32>().unwrap_or(0.0);
                let hi = max.parse::<f32>().unwrap_or(1.0);
                let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                let next = cur + st;
                if next > hi + st * 0.25 {
                    lo
                } else {
                    (((next * 1000.0).round()) / 1000.0).clamp(lo, hi)
                }
            } else {
                cur
            }
        };
        let cycle_color = |cur: [f32; 3]| -> [f32; 3] {
            const PALETTE: [[f32; 3]; 5] = [
                [0.502, 0.502, 0.502],
                [1.0, 1.0, 1.0],
                [0.655, 0.937, 0.620],
                [0.231, 0.510, 0.965],
                [0.0, 0.0, 0.0],
            ];
            let idx = PALETTE
                .iter()
                .position(|c| {
                    (c[0] - cur[0]).abs() < 0.05
                        && (c[1] - cur[1]).abs() < 0.05
                        && (c[2] - cur[2]).abs() < 0.05
                })
                .map(|i| (i + 1) % PALETTE.len())
                .unwrap_or(0);
            PALETTE[idx]
        };

        match ctrl_id {
            "bgDitherSpeed" => {
                self.ui.dither_cfg.wave_speed = step_range(self.ui.dither_cfg.wave_speed)
            }
            "bgDitherFrequency" => {
                self.ui.dither_cfg.wave_frequency = step_range(self.ui.dither_cfg.wave_frequency);
            }
            "bgDitherAmplitude" => {
                self.ui.dither_cfg.wave_amplitude = step_range(self.ui.dither_cfg.wave_amplitude);
            }
            "bgDitherColor" => {
                self.ui.dither_cfg.wave_color = cycle_color(self.ui.dither_cfg.wave_color)
            }
            "bgDitherBgColor" => {
                self.ui.dither_cfg.bg_color = cycle_color(self.ui.dither_cfg.bg_color)
            }
            "bgDitherPixelSize" => {
                self.ui.dither_cfg.pixel_size = step_range(self.ui.dither_cfg.pixel_size)
            }
            "bgDitherColorNum" => {
                self.ui.dither_cfg.color_num = step_range(self.ui.dither_cfg.color_num)
            }
            "bgParticlesCount" => {
                self.ui.particles_cfg.particle_count =
                    step_range(self.ui.particles_cfg.particle_count as f32).round() as u32;
            }
            "bgParticlesSpeed" => {
                self.ui.particles_cfg.speed = step_range(self.ui.particles_cfg.speed)
            }
            "bgParticlesSpread" => {
                self.ui.particles_cfg.particle_spread =
                    step_range(self.ui.particles_cfg.particle_spread);
            }
            "bgParticlesColor" => {
                let first = self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]);
                self.ui.particles_cfg.particle_colors = vec![cycle_color(first)];
            }
            "bgParticlesSize" => {
                self.ui.particles_cfg.particle_base_size =
                    step_range(self.ui.particles_cfg.particle_base_size);
            }
            "bgParticlesAlpha" => {
                self.ui.particles_cfg.alpha_particles = !self.ui.particles_cfg.alpha_particles;
            }
            "bgFaultyScale" => self.ui.faulty_cfg.scale = step_range(self.ui.faulty_cfg.scale),
            "bgFaultyGlitch" => {
                self.ui.faulty_cfg.glitch_amount = step_range(self.ui.faulty_cfg.glitch_amount)
            }
            "bgFaultyScanlines" => {
                self.ui.faulty_cfg.scanline_intensity =
                    step_range(self.ui.faulty_cfg.scanline_intensity);
            }
            "bgFaultyFlicker" => {
                self.ui.faulty_cfg.flicker_amount = step_range(self.ui.faulty_cfg.flicker_amount)
            }
            "bgFaultyAberration" => {
                self.ui.faulty_cfg.chromatic_aberration =
                    step_range(self.ui.faulty_cfg.chromatic_aberration);
            }
            "bgFaultyCurvature" => {
                self.ui.faulty_cfg.curvature = step_range(self.ui.faulty_cfg.curvature)
            }
            "bgFaultyTint" => self.ui.faulty_cfg.tint = cycle_color(self.ui.faulty_cfg.tint),
            "bgFaultyBrightness" => {
                self.ui.faulty_cfg.brightness = step_range(self.ui.faulty_cfg.brightness)
            }
            "bgGridmotionAutoMove" => {
                self.ui.gridmotion_cfg.auto_move = !self.ui.gridmotion_cfg.auto_move;
            }
            "bgGridmotionScale" => {
                self.ui.gridmotion_cfg.scale = step_range(self.ui.gridmotion_cfg.scale)
            }
            "bgGridmotionAspectRatio" => {
                self.ui.gridmotion_cfg.aspect_ratio = match self.ui.gridmotion_cfg.aspect_ratio {
                    GridAspectRatio::Ratio16x9 => GridAspectRatio::Ratio1x1,
                    GridAspectRatio::Ratio1x1 => GridAspectRatio::Ratio3x4,
                    GridAspectRatio::Ratio3x4 => GridAspectRatio::Ratio4x3,
                    GridAspectRatio::Ratio4x3 => GridAspectRatio::Auto,
                    GridAspectRatio::Auto => GridAspectRatio::Ratio16x9,
                };
            }
            "bgGridmotionSpeed" => {
                self.ui.gridmotion_cfg.speed = step_range(self.ui.gridmotion_cfg.speed)
            }
            "bgGridmotionMaxMove" => {
                self.ui.gridmotion_cfg.max_move = step_range(self.ui.gridmotion_cfg.max_move)
            }
            "bgGridmotionGradientColor" => {
                self.ui.gridmotion_cfg.gradient_color =
                    cycle_color(self.ui.gridmotion_cfg.gradient_color);
            }
            _ => return,
        }
        self.persist_bg_control_pref(desc.bg);
    }


    pub(super) fn persist_bg_control_pref(&mut self, bg: WelcomeBackgroundKind) {
        let rgb_to_hex = |rgb: [f32; 3]| -> String {
            format!(
                "#{:02x}{:02x}{:02x}",
                (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            )
        };

        if self.ui.welcome_quality != QualityTier::Custom {
            self.ui.welcome_quality = QualityTier::Custom;
            self.db.preferences.set("welcomeQuality", &json!("custom"));
        }

        match bg {
            WelcomeBackgroundKind::Dither => {
                let raw = json!({
                    "speed": self.ui.dither_cfg.wave_speed,
                    "frequency": self.ui.dither_cfg.wave_frequency,
                    "amplitude": self.ui.dither_cfg.wave_amplitude,
                    "color": rgb_to_hex(self.ui.dither_cfg.wave_color),
                    "bgColor": rgb_to_hex(self.ui.dither_cfg.bg_color),
                    "pixelSize": self.ui.dither_cfg.pixel_size.round() as u32,
                    "colorNum": self.ui.dither_cfg.color_num.round() as u32,
                })
                .to_string();
                self.db.preferences.bg_opts_dither = Some(raw);
            }
            WelcomeBackgroundKind::Particles => {
                let first_col = self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]);
                let raw = json!({
                    "count": self.ui.particles_cfg.particle_count,
                    "speed": self.ui.particles_cfg.speed,
                    "spread": self.ui.particles_cfg.particle_spread,
                    "color": rgb_to_hex(first_col),
                    "size": self.ui.particles_cfg.particle_base_size,
                    "alpha": self.ui.particles_cfg.alpha_particles,
                })
                .to_string();
                self.db.preferences.bg_opts_particles = Some(raw);
            }
            WelcomeBackgroundKind::Faulty => {
                let raw = json!({
                    "scale": self.ui.faulty_cfg.scale,
                    "glitch": self.ui.faulty_cfg.glitch_amount,
                    "scanlines": self.ui.faulty_cfg.scanline_intensity,
                    "flicker": self.ui.faulty_cfg.flicker_amount,
                    "aberration": self.ui.faulty_cfg.chromatic_aberration,
                    "curvature": self.ui.faulty_cfg.curvature,
                    "tint": rgb_to_hex(self.ui.faulty_cfg.tint),
                    "brightness": self.ui.faulty_cfg.brightness,
                })
                .to_string();
                self.db.preferences.bg_opts_faulty = Some(raw);
            }
            WelcomeBackgroundKind::Gridmotion => {
                let aspect_str = match self.ui.gridmotion_cfg.aspect_ratio {
                    GridAspectRatio::Ratio16x9 => "16:9",
                    GridAspectRatio::Ratio1x1 => "1:1",
                    GridAspectRatio::Ratio3x4 => "3:4",
                    GridAspectRatio::Ratio4x3 => "4:3",
                    GridAspectRatio::Auto => "auto",
                };
                let raw = json!({
                    "autoMove": self.ui.gridmotion_cfg.auto_move,
                    "scale": self.ui.gridmotion_cfg.scale,
                    "aspectRatio": aspect_str,
                    "speed": self.ui.gridmotion_cfg.speed,
                    "maxMove": self.ui.gridmotion_cfg.max_move,
                    "gradientColor": rgb_to_hex(self.ui.gridmotion_cfg.gradient_color),
                    "customPictures": self.gridmotion_custom_pictures,
                })
                .to_string();
                self.db.preferences.bg_opts_gridmotion = Some(raw);
            }
            WelcomeBackgroundKind::None => {}
        }
        self.schedule_debounced_db_save();
    }


    pub fn toggle_dropdown(&mut self, kind: DropdownKind) {
        self.ui.active_color_picker = None;
        self.ui.dropdown_scroll_y = 0.0;
        let opening = self.ui.active_dropdown != Some(kind);
        if kind == DropdownKind::YoutubeQuality {
            if opening
                && self.is_youtube
                && self.youtube_heights.is_empty()
                && !self.ui.youtube_qualities_loading
            {
                self.youtube_probe_deadline = None;
                if let Some(url) = self.current_file.clone() {
                    if let Some(vid) = extract_youtube_id(&url) {
                        self.fetch_youtube_info_async(vid, url);
                    }
                }
            }
            self.ui.youtube_quality_options = self.youtube_quality_options();
        }
        if !opening {
            self.ui.active_dropdown = None;
        } else {
            self.ui.active_dropdown = Some(kind);
        }
    }


    pub fn apply_dropdown_option(&mut self, idx: usize) {
        let Some(kind) = self.ui.active_dropdown.take() else {
            return;
        };
        match kind {
            DropdownKind::SettingsTheme => {
                const THEMES: [(ThemeMode, &str); 3] = [
                    (ThemeMode::Dark, "dark"),
                    (ThemeMode::Oled, "oled"),
                    (ThemeMode::Light, "light"),
                ];
                if let Some(&(mode, key)) = THEMES.get(idx) {
                    self.ui.theme = mode;
                    self.db.preferences.set("theme", &json!(key));
                    self.save_db();
                }
            }
            DropdownKind::SettingsMotion => {
                const PROFILES: [(MotionProfile, &str); 3] = [
                    (MotionProfile::Reduced, "reduced"),
                    (MotionProfile::Balanced, "balanced"),
                    (MotionProfile::Showcase, "showcase"),
                ];
                if let Some(&(prof, key)) = PROFILES.get(idx) {
                    self.ui.motion_profile = prof;
                    self.db.preferences.set("motionProfile", &json!(key));
                    self.save_db();
                }
            }
            DropdownKind::SettingsSeekStep => {
                const STEPS: [u32; 3] = [3, 5, 10];
                if let Some(&step) = STEPS.get(idx) {
                    self.ui.seek_step_secs = step;
                    self.db.preferences.set("seekStep", &json!(step));
                    self.save_db();
                }
            }
            DropdownKind::SettingsScreenshotFormat => {
                const FORMATS: [&str; 3] = ["jpg", "png", "webp"];
                if let Some(&fmt_str) = FORMATS.get(idx) {
                    self.ui.screenshot_format = fmt_str.to_string();
                    self.db.preferences.set("screenshotFormat", &json!(fmt_str));
                    if let Some(mpv) = &self.mpv {
                        let fmt = ScreenshotFormat::from_str_lossy(fmt_str)
                            .unwrap_or(ScreenshotFormat::Jpg);
                        let _ = mpv.set_screenshot_format(fmt);
                    }
                    self.save_db();
                }
            }
            DropdownKind::SettingsMouseScreenshot => {
                const BTNS: [i32; 4] = [3, 4, 1, -1];
                if let Some(&btn) = BTNS.get(idx) {
                    self.ui.set_screenshot_mouse_button(btn);
                    self.db
                        .preferences
                        .set("screenshotMouseButton", &json!(btn));
                    self.save_db();
                }
            }
            DropdownKind::EqPreset => {
                if let Some(&preset) = EqualizerPreset::BUILTIN_PRESETS.get(idx) {
                    self.set_eq_preset(preset);
                } else if idx == EqualizerPreset::BUILTIN_PRESETS.len() {
                    self.equalizer.preset = EqualizerPreset::Custom;
                    self.ui.equalizer = self.equalizer.clone();
                    self.apply_and_persist_equalizer();
                }
            }
            DropdownKind::YoutubeQuality => {
                let options = if !self.ui.youtube_quality_options.is_empty() {
                    self.ui.youtube_quality_options.clone()
                } else {
                    self.youtube_quality_options()
                };
                if let Some(q) = options.get(idx).cloned() {
                    self.apply_youtube_quality(&q);
                }
            }
            DropdownKind::MiniPlayerSubtitles => {
                if idx == 0 {
                    self.handle_hit_target(&HitTarget::SubtitleTrackSelect(-1));
                } else if let Some(id) = self.ui.subtitle_tracks.get(idx - 1).map(|t| t.id) {
                    self.handle_hit_target(&HitTarget::SubtitleTrackSelect(id));
                }
            }
            DropdownKind::BgGridmotionAspectRatio => {
                const RATIOS: [GridAspectRatio; 5] = [
                    GridAspectRatio::Ratio16x9,
                    GridAspectRatio::Ratio1x1,
                    GridAspectRatio::Ratio3x4,
                    GridAspectRatio::Ratio4x3,
                    GridAspectRatio::Auto,
                ];
                if let Some(&ar) = RATIOS.get(idx) {
                    self.ui.gridmotion_cfg.aspect_ratio = ar;
                    self.persist_bg_control_pref(WelcomeBackgroundKind::Gridmotion);
                }
            }
        }
    }


    pub(crate) fn current_color_picker_rgb(&self) -> [f32; 3] {
        match self.ui.active_color_picker.as_ref() {
            Some(ColorPickerTarget::Accent) => {
                parse_hex_rgb(&self.ui.accent_hex).unwrap_or([0.231, 0.510, 0.965])
            }
            Some(ColorPickerTarget::SubtitleFontColor) => {
                parse_hex_rgb(&self.ui.subtitle_font_color).unwrap_or([1.0, 1.0, 1.0])
            }
            Some(ColorPickerTarget::SubtitleBgColor) => {
                parse_hex_rgb(&self.ui.subtitle_bg_color).unwrap_or([0.0, 0.0, 0.0])
            }
            Some(ColorPickerTarget::BgControl(id)) => match id.as_str() {
                "bgDitherColor" => self.ui.dither_cfg.wave_color,
                "bgDitherBgColor" => self.ui.dither_cfg.bg_color,
                "bgParticlesColor" => self
                    .ui
                    .particles_cfg
                    .particle_colors
                    .first()
                    .copied()
                    .unwrap_or([1.0, 1.0, 1.0]),
                "bgFaultyTint" => self.ui.faulty_cfg.tint,
                "bgGridmotionGradientColor" => self.ui.gridmotion_cfg.gradient_color,
                _ => [1.0, 1.0, 1.0],
            },
            None => [1.0, 1.0, 1.0],
        }
    }


    pub fn toggle_color_picker(&mut self, target: ColorPickerTarget) {
        self.ui.active_dropdown = None;
        if self.ui.active_color_picker.as_ref() == Some(&target) {
            self.ui.active_color_picker = None;
        } else {
            self.ui.active_color_picker = Some(target);
            let rgb = self.current_color_picker_rgb();
            let (h, s, _v) = rgb_to_hsv(rgb);
            if s > 1e-3 {
                self.ui.color_picker_hue = h;
            }
        }
    }


    fn apply_color_picker_rgb(&mut self, rgb: [f32; 3]) {
        let Some(target) = self.ui.active_color_picker.clone() else {
            return;
        };
        let clamped = [
            rgb[0].clamp(0.0, 1.0),
            rgb[1].clamp(0.0, 1.0),
            rgb[2].clamp(0.0, 1.0),
        ];
        let hex = format!(
            "#{:02x}{:02x}{:02x}",
            (clamped[0] * 255.0).round() as u8,
            (clamped[1] * 255.0).round() as u8,
            (clamped[2] * 255.0).round() as u8,
        );
        match target {
            ColorPickerTarget::Accent => {
                self.ui.accent_hex = hex.clone();
                self.db.preferences.set("accentColor", &json!(hex));
                self.schedule_debounced_db_save();
            }
            ColorPickerTarget::SubtitleFontColor => {
                self.ui.subtitle_font_color = hex.clone();
                self.subtitle_style.font_color = hex.clone();
                if let Some(mpv) = &self.mpv {
                    self.apply_subtitle_style_to_mpv(mpv);
                }
                self.db.preferences.set("subFontColor", &json!(hex));
                self.schedule_debounced_db_save();
            }
            ColorPickerTarget::SubtitleBgColor => {
                self.ui.subtitle_bg_color = hex.clone();
                self.subtitle_style.bg_color = hex.clone();
                if let Some(mpv) = &self.mpv {
                    self.apply_subtitle_style_to_mpv(mpv);
                }
                self.db.preferences.set("subBgColor", &json!(hex));
                self.schedule_debounced_db_save();
            }
            ColorPickerTarget::BgControl(id) => {
                let bg = match id.as_str() {
                    "bgDitherColor" => {
                        self.ui.dither_cfg.wave_color = clamped;
                        WelcomeBackgroundKind::Dither
                    }
                    "bgDitherBgColor" => {
                        self.ui.dither_cfg.bg_color = clamped;
                        WelcomeBackgroundKind::Dither
                    }
                    "bgParticlesColor" => {
                        self.ui.particles_cfg.particle_colors = vec![clamped];
                        WelcomeBackgroundKind::Particles
                    }
                    "bgFaultyTint" => {
                        self.ui.faulty_cfg.tint = clamped;
                        WelcomeBackgroundKind::Faulty
                    }
                    "bgGridmotionGradientColor" => {
                        self.ui.gridmotion_cfg.gradient_color = clamped;
                        WelcomeBackgroundKind::Gridmotion
                    }
                    _ => return,
                };
                self.persist_bg_control_pref(bg);
            }
        }
    }


    pub fn apply_color_picker_swatch(&mut self, idx: usize) {
        if let Some(&hex) = hybrid_ui::state::COLOR_PICKER_SWATCHES.get(idx) {
            if let Some(rgb) = parse_hex_rgb(hex) {
                let (h, s, _) = rgb_to_hsv(rgb);
                if s > 1e-3 {
                    self.ui.color_picker_hue = h;
                }
                self.apply_color_picker_rgb(rgb);
            }
        }
    }


    pub fn apply_color_picker_spectrum(&mut self, rx: f32, ry: f32) {
        let s = rx.clamp(0.0, 1.0);
        let v = (1.0 - ry).clamp(0.0, 1.0);
        let rgb = hsv_to_rgb(self.ui.color_picker_hue, s, v);
        self.apply_color_picker_rgb(rgb);
    }


    pub fn apply_color_picker_channel(&mut self, ch: u8, rx: f32) {
        let rx = rx.clamp(0.0, 1.0);
        let mut rgb = self.current_color_picker_rgb();
        if ch == 0 {
            let hue = rx * 360.0;
            self.ui.color_picker_hue = hue;
            let (_, s, v) = rgb_to_hsv(rgb);
            rgb = hsv_to_rgb(hue, s.max(0.01), v.max(0.01));
        } else {
            let idx = (ch - 1).min(2) as usize;
            rgb[idx] = rx;
            let (h, s, _) = rgb_to_hsv(rgb);
            if s > 1e-3 {
                self.ui.color_picker_hue = h;
            }
        }
        self.apply_color_picker_rgb(rgb);
    }


    pub fn toggle_modal(&mut self, modal: ModalId) {
        if modal == ModalId::BgSettings && !self.ui.welcome_active {
            if self.ui.active_modal == Some(ModalId::BgSettings) {
                self.ui.close_modals_animated();
            }
            self.ui.bg_accordion_open = false;
            return;
        }
        if self.ui.active_modal == Some(modal) {
            self.ui.close_modals_animated();
        } else {
            if modal == ModalId::Settings {
                self.ui.settings_scroll_y = 0.0;
                self.ui.shortcut_scroll_y = 0.0;
            } else if modal == ModalId::BgSettings {
                self.ui.bg_settings_scroll_y = 0.0;
            }
            self.ui.open_modal_animated(modal);
        }
    }


    pub fn scroll_settings_modal(&mut self, delta_px: f32) {
        if self.ui.active_modal == Some(ModalId::Settings) && delta_px.is_finite() {
            let max_scroll = hybrid_ui::layout::settings_scroll_max(&self.ui);
            self.ui.settings_scroll_y =
                (self.ui.settings_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }


    pub fn scroll_bg_settings_modal(&mut self, delta_px: f32) {
        if self.ui.active_modal == Some(ModalId::BgSettings) && delta_px.is_finite() {
            let max_scroll = hybrid_ui::layout::bg_settings_scroll_max(&self.ui);
            self.ui.bg_settings_scroll_y =
                (self.ui.bg_settings_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }


    pub fn scroll_compact_modal(&mut self, delta_px: f32) {
        if matches!(
            self.ui.active_modal,
            Some(ModalId::Equalizer | ModalId::Subtitles | ModalId::Audio | ModalId::Speed)
        ) && delta_px.is_finite()
        {
            let max_scroll = hybrid_ui::layout::modal_scroll_max(&self.ui);
            self.ui.modal_scroll_y = (self.ui.modal_scroll_y + delta_px).clamp(0.0, max_scroll);
        }
    }


    pub fn update_gridmotion_scale_from_wheel(&mut self, new_scale: f32) {
        let rounded = (new_scale.clamp(0.4, 1.4) * 100.0).round() / 100.0;
        if (rounded - self.ui.gridmotion_cfg.scale).abs() > 1e-4 {
            self.ui.gridmotion_cfg.scale = rounded;
            if self.ui.welcome_quality != QualityTier::Custom {
                self.ui.welcome_quality = QualityTier::Custom;
                self.db.preferences.set("welcomeQuality", &json!("custom"));
            }
            self.gridmotion_zoom_save_deadline = Some(Instant::now() + Duration::from_millis(300));
        }
    }


    pub fn set_welcome_background(&mut self, kind: WelcomeBackgroundKind) {
        if kind == WelcomeBackgroundKind::Faulty && self.ui.welcome_background != kind {
            self.ui.faulty_cfg.page_load_progress = 0.0;
        }
        self.ui.welcome_background = kind;
        let key = match kind {
            WelcomeBackgroundKind::Dither => "dither",
            WelcomeBackgroundKind::Particles => "particles",
            WelcomeBackgroundKind::Faulty => "faulty",
            WelcomeBackgroundKind::Gridmotion => "gridmotion",
            WelcomeBackgroundKind::None => "none",
        };
        self.db.preferences.set("welcomeBackground", &json!(key));
        self.save_db();
    }


    pub fn set_welcome_quality(&mut self, tier: QualityTier) {
        self.ui.welcome_quality = tier;
        let key = match tier {
            QualityTier::Low => "low",
            QualityTier::Medium => "medium",
            QualityTier::High => "high",
            QualityTier::Custom => "custom",
        };
        self.db.preferences.set("welcomeQuality", &json!(key));
        self.apply_saved_bg_configs_to_ui();
        self.save_db();
    }

}

pub(super) fn rgb_to_hsv(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

pub(super) fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}
