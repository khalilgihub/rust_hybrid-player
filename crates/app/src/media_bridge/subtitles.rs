use super::*;

impl MediaBridge {
    pub(super) fn apply_subtitle_style_to_mpv(&self, client: &MpvClient) {
        let style = &self.subtitle_style;
        let ass_override = if style.has_custom_style() {
            "force"
        } else {
            "scale"
        };
        let _ = client.set_property_string("sub-ass-override", ass_override);
        let _ = client.set_property_f64("sub-font-size", style.font_size as f64);
        let _ = client.set_property_string("sub-font", &style.font_family);
        let _ = client.set_property_string("sub-color", &style.font_color);
        let _ = client.set_property_string("sub-back-color", &style.bg_color_with_alpha());
    }


    pub fn add_companion_subtitles(&mut self, subs: &[PathBuf]) {
        let Some(mpv) = &self.mpv else {
            return;
        };
        for p in subs {
            let _ = mpv.add_sub_file(&p.to_string_lossy());
        }
        if !subs.is_empty() {
            self.push_toast(
                ToastKind::Info,
                format!("Loaded {} external subtitle file(s)", subs.len()),
            );
        }
    }


    pub fn set_subtitle_delay(&mut self, secs: f64) {
        let next = secs.clamp(SUBTITLE_SYNC_MIN_SEC, SUBTITLE_SYNC_MAX_SEC);
        self.ui.subtitle_delay_secs = next;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_delay(next);
        }
        if self.current_file.is_some() {
            self.schedule_subtitle_delay_persist();
        }
    }


    fn schedule_subtitle_delay_persist(&mut self) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        let value = subtitle_sec_to_ms(self.ui.subtitle_delay_secs) as f64;
        self.sub_delay_persist = Some((Instant::now() + Duration::from_millis(120), path, value));
    }


    pub fn flush_subtitle_delay_persist(&mut self) {
        if let Some((_, path, value)) = self.sub_delay_persist.take() {
            self.db.save_subtitle_delay(&path, value);
            self.save_db();
        }
    }


    pub fn set_subtitle_font_size(&mut self, px: u32) {
        let px = px.clamp(SUBTITLE_FONT_SIZE_MIN, SUBTITLE_FONT_SIZE_MAX);
        self.ui.subtitle_font_size = px;
        self.subtitle_style.font_size = px as u16;
        if let Some(mpv) = &self.mpv {
            self.apply_subtitle_style_to_mpv(mpv);
        }
        self.db.preferences.set("subFontSize", &json!(px));
        self.schedule_debounced_db_save();
    }


    pub fn set_subtitle_bg_opacity(&mut self, opacity: f64) {
        let clamped = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            hybrid_core::tracks::DEFAULT_SUBTITLE_BG_OPACITY
        };
        let pct = (clamped * 100.0).round() as u32;
        self.ui.subtitle_bg_opacity_pct = pct;
        self.subtitle_style.bg_opacity = (pct as f64) / 100.0;
        if let Some(mpv) = &self.mpv {
            self.apply_subtitle_style_to_mpv(mpv);
        }
        self.db
            .preferences
            .set("subBgOpacity", &json!(self.subtitle_style.bg_opacity));
        self.schedule_debounced_db_save();
    }


    pub fn toggle_subtitles_visibility(&mut self) {
        if self.subtitle_tracks.is_empty() {
            self.push_toast(ToastKind::Info, "No subtitles available");
            return;
        }
        let visible = !self.sub_visible;
        self.sub_visible = visible;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_visibility(visible);
        }
        for t in &mut self.ui.subtitle_tracks {
            t.selected = visible && Some(t.id) == self.current_sid;
        }
    }


    pub fn cycle_subtitle_track(&mut self) {
        match next_subtitle_track(&self.subtitle_tracks, self.current_sid).cloned() {
            Some(next) => {
                self.current_sid = Some(next.id);
                self.sub_visible = true;
                for t in &mut self.ui.subtitle_tracks {
                    t.selected = t.id == next.id;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_sub(&next.id.to_string());
                    let _ = mpv.set_sub_visibility(true);
                }
            }
            None => {
                self.current_sid = None;
                self.sub_visible = false;
                for t in &mut self.ui.subtitle_tracks {
                    t.selected = false;
                }
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.set_sub_visibility(false);
                }
            }
        }
    }


    pub fn apply_subs_dubs_preset(&mut self, mode: SubsDubsMode) {
        let Some(sel) = select_subs_dubs_mode(&self.audio_tracks, &self.subtitle_tracks, mode)
        else {
            return;
        };
        if let Some(aid) = sel.audio_track_id {
            self.current_aid = Some(aid);
            for t in &mut self.ui.audio_tracks {
                t.selected = t.id == aid;
            }
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_audio(&aid.to_string());
            }
        }
        self.current_sid = sel.subtitle_track_id;
        self.sub_visible = sel.subtitle_visible;
        for t in &mut self.ui.subtitle_tracks {
            t.selected = sel.subtitle_visible && Some(t.id) == sel.subtitle_track_id;
        }
        if let Some(mpv) = &self.mpv {
            if let Some(sid) = sel.subtitle_track_id {
                let _ = mpv.set_sub(&sid.to_string());
            }
            let _ = mpv.set_sub_visibility(sel.subtitle_visible);
        }
    }


    pub fn adjust_subtitle_delay(&mut self, delta_sec: f64) {
        let next = (self.ui.subtitle_delay_secs + delta_sec)
            .clamp(SUBTITLE_SYNC_MIN_SEC, SUBTITLE_SYNC_MAX_SEC);
        let rounded = (next * 100.0).round() / 100.0;
        self.push_toast(ToastKind::Info, format!("Subtitle delay: {rounded:+.1}s"));
        self.ui.subtitle_delay_secs = next;
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_sub_delay(next);
        }
        if self.current_file.is_some() {
            self.schedule_subtitle_delay_persist();
        }
    }

}
