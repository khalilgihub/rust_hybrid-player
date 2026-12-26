use super::*;

impl MediaBridge {
    pub(super) fn parse_track_list(&mut self, value: &Value) {
        let Some(arr) = value.as_array() else {
            return;
        };
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.ui.audio_tracks.clear();
        self.ui.subtitle_tracks.clear();

        let mut has_audio = false;
        let mut has_real_video = false;
        let mut has_albumart_video = false;

        let mut audio_idx = 0usize;
        for item in arr {
            let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "audio" {
                has_audio = true;
            } else if kind == "video" {
                let is_albumart = item
                    .get("albumart")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || item.get("image").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_albumart {
                    has_albumart_video = true;
                } else {
                    has_real_video = true;
                }
            }
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lang = item
                .get("lang")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let codec = item.get("codec").and_then(|v| v.as_str()).unwrap_or("");
            let selected = item
                .get("selected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let external = item
                .get("external")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let mt = MediaTrack {
                id,
                lang: lang.clone(),
                title: title.clone(),
                selected,
                external,
            };

            if kind == "audio" {
                audio_idx += 1;
                let lang_name = if !lang.trim().is_empty() {
                    Some(format_language_name(&lang))
                } else {
                    None
                };
                let mut label = if !title.trim().is_empty() {
                    if let Some(ln) = &lang_name {
                        if !title
                            .to_ascii_lowercase()
                            .contains(&ln.to_ascii_lowercase())
                        {
                            format!("{ln} • {title}")
                        } else {
                            title.clone()
                        }
                    } else {
                        title.clone()
                    }
                } else if let Some(ln) = lang_name {
                    ln
                } else {
                    format!("Track {audio_idx}")
                };
                if !codec.is_empty()
                    && !label
                        .to_ascii_lowercase()
                        .contains(&codec.to_ascii_lowercase())
                {
                    label.push_str(&format!(" ({})", codec.to_ascii_uppercase()));
                }
                if selected {
                    self.current_aid = Some(id);
                }
                self.audio_tracks.push(mt);
                self.ui.audio_tracks.push(TrackOption {
                    id,
                    label,
                    lang,
                    selected,
                    external,
                });
            } else if kind == "sub" {
                let base_label = if !title.trim().is_empty() {
                    title.clone()
                } else if !lang.trim().is_empty() {
                    lang.clone()
                } else {
                    format!("Sub {id}")
                };
                let label = if external {
                    format!("{base_label} (ext)")
                } else {
                    base_label
                };
                if selected {
                    self.current_sid = Some(id);
                }
                self.subtitle_tracks.push(mt);
                self.ui.subtitle_tracks.push(TrackOption {
                    id,
                    label,
                    lang,
                    selected: selected && self.sub_visible,
                    external,
                });
            }
        }

        let is_audio_only =
            has_audio && (!has_real_video || (has_albumart_video && !has_real_video));
        self.ui.is_audio_only = is_audio_only;
        if is_audio_only {
            self.loading_pending = false;
            self.loading_started_at = None;
            self.loading_failsafe_at = None;
            self.loading_complete_at = None;
            self.ui.loading_visible = false;
            self.ui.network_loading_visible = false;
            self.ui.video_curtain_visible = false;
            self.video_dimensions = None;
        }
        self.apply_pending_quality_track_restore();
    }


    pub(super) fn recompute_chapter_positions(&mut self) {
        let dur = self.ui.duration_secs;
        if dur <= 0.0 {
            self.ui.chapter_positions_norm.clear();
            return;
        }
        self.ui.chapter_positions_norm = self
            .ui
            .chapter_times_secs
            .iter()
            .map(|&t| (t / dur).clamp(0.0, 1.0) as f32)
            .collect();
    }


    pub(super) fn parse_chapter_list(&mut self, value: &Value) {
        let Some(arr) = value.as_array() else {
            return;
        };
        self.ui.chapter_times_secs.clear();
        self.ui.chapter_titles.clear();
        for (idx, c) in arr.iter().enumerate() {
            let Some(t) = c.get("time").and_then(|v| v.as_f64()) else {
                continue;
            };
            if !t.is_finite() || t < 0.0 {
                continue;
            }
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Chapter {}", idx + 1));
            self.ui.chapter_times_secs.push(t);
            self.ui.chapter_titles.push(title);
        }
        self.recompute_chapter_positions();
    }


    pub fn cycle_eq_preset(&mut self) {
        let presets = EqualizerPreset::BUILTIN_PRESETS;
        let idx = presets
            .iter()
            .position(|p| *p == self.equalizer.preset)
            .map(|i| (i + 1) % presets.len())
            .unwrap_or(0);
        self.set_eq_preset(presets[idx]);
    }


    pub fn set_eq_band(&mut self, idx: usize, gain_db: f64) {
        self.eq_debounce_deadline = None;
        self.equalizer.set_band(idx, gain_db);
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }


    pub fn set_eq_band_debounced(&mut self, idx: usize, gain_db: f64) {
        self.equalizer.set_band(idx, gain_db);
        self.ui.equalizer = self.equalizer.clone();
        self.eq_debounce_deadline = Some(Instant::now() + Duration::from_millis(100));
    }


    pub fn flush_eq_debounce(&mut self) {
        if self.eq_debounce_deadline.take().is_some() {
            self.apply_and_persist_equalizer();
        }
    }


    pub fn set_eq_preset(&mut self, preset: EqualizerPreset) {
        self.eq_debounce_deadline = None;
        self.equalizer.apply_preset(preset);
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }


    pub fn reset_equalizer(&mut self) {
        self.eq_debounce_deadline = None;
        self.equalizer = EqualizerState::default();
        self.ui.equalizer = self.equalizer.clone();
        self.apply_and_persist_equalizer();
    }


    pub(super) fn apply_and_persist_equalizer(&mut self) {
        let af = self.equalizer.mpv_af_value();
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property_string("af", &af);
        }
        self.db
            .preferences
            .set("equalizerPreset", &json!(self.equalizer.preset.as_str()));
        self.db
            .preferences
            .set("equalizerBands", &json!(self.equalizer.bands.to_vec()));
        self.save_db();
    }


    pub fn cycle_audio_track(&mut self) {
        if self.audio_tracks.is_empty() {
            self.push_toast(ToastKind::Info, "No audio tracks found");
            return;
        }
        if self.audio_tracks.len() == 1 && !self.subtitle_tracks.is_empty() {
            let visible = !self.sub_visible;
            self.sub_visible = visible;
            if visible && self.current_sid.is_none() {
                self.current_sid = self.subtitle_tracks.first().map(|t| t.id);
            }
            for t in &mut self.ui.subtitle_tracks {
                t.selected = visible && Some(t.id) == self.current_sid;
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_sub_visibility(visible);
            }
            self.push_toast(
                ToastKind::Info,
                if visible {
                    "Subtitles On (Subs)"
                } else {
                    "Subtitles Off"
                },
            );
            return;
        }
        if self.audio_tracks.len() == 1 && self.subtitle_tracks.is_empty() {
            self.push_toast(
                ToastKind::Info,
                "No alternate audio or subtitle tracks found",
            );
            return;
        }
        if let Some(next) = next_audio_track(&self.audio_tracks, self.current_aid).cloned() {
            self.current_aid = Some(next.id);
            for t in &mut self.ui.audio_tracks {
                t.selected = t.id == next.id;
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_audio(&next.id.to_string());
            }
        }
    }


    pub fn reset_audio_delay(&mut self) {
        self.ui.audio_delay_secs = 0.0;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_audio_delay(0.0);
        }
    }


    pub fn adjust_audio_delay(&mut self, delta_ms: i64) {
        let cur_ms = (self.ui.audio_delay_secs * 1000.0).round() as i64;
        let next_ms = clamp_audio_sync_ms(cur_ms + delta_ms);
        let next_sec = (next_ms as f64) / 1000.0;
        self.ui.audio_delay_secs = next_sec;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_audio_delay(next_sec);
        }
    }

}
