use super::*;

impl MediaBridge {
    pub fn refresh_recent_files_from_history(&mut self) {
        self.ui.recent_files = self
            .db
            .history
            .iter()
            .filter(|entry| {
                if normalize_network_media_url(&entry.path).is_some() {
                    true
                } else {
                    std::path::Path::new(&entry.path).exists()
                }
            })
            .take(5)
            .cloned()
            .collect();
    }


    pub fn play_playlist_index(&mut self, index: usize) {
        if self.playlist.current_index == index as isize
            && self
                .playlist
                .items
                .get(index)
                .is_some_and(|item| self.current_file.as_deref() == Some(item.path.as_str()))
        {
            if !self.ui.playing
                || (self.ui.duration_secs > 0.0
                    && self.ui.current_secs >= self.ui.duration_secs - 0.5)
            {
                if let Some(mpv) = &self.mpv {
                    let _ = mpv.seek(0.0, "absolute+exact");
                    let _ = mpv.play();
                }
                self.ui.current_secs = 0.0;
            }
            return;
        }
        let Some(item) = self.playlist.set_current_index(index).cloned() else {
            return;
        };
        self.sync_playlist_to_ui();
        self.load_media_item(&item);
    }


    pub fn reorder_playlist_item(&mut self, from_idx: usize, to_idx: usize) -> bool {
        if !self.playlist.reorder(from_idx, to_idx) {
            return false;
        }
        self.sync_playlist_to_ui();
        true
    }


    pub fn sync_playlist_to_ui(&mut self) {
        let previous_active = self.last_visible_playlist_index;
        let active = self.playlist.current_index;
        self.last_visible_playlist_index = active;
        self.ui.playlist.items = self
            .playlist
            .items
            .iter()
            .map(|item| PlaylistItemEntry {
                path: item.path.clone(),
                name: item.title.clone(),
            })
            .collect();
        self.ui.playlist.current_index = if self.playlist.current_index >= 0 {
            Some(self.playlist.current_index as usize)
        } else {
            None
        };
        self.ui.playlist.search_query = self.playlist.search_query.clone();
        self.ui.shuffle = self.playlist.shuffle;
        self.ui.repeat = match self.playlist.repeat {
            CoreRepeatMode::None => UiRepeatMode::None,
            CoreRepeatMode::All => UiRepeatMode::All,
            CoreRepeatMode::One => UiRepeatMode::One,
        };
        if previous_active != active && active >= 0 {
            let filtered = self.ui.playlist.filtered_items();
            if let Some(position) = filtered
                .iter()
                .position(|(index, _)| *index == active as usize)
            {
                let row_h = hybrid_ui::state::PLAYLIST_ITEM_HEIGHT;
                let client_h = (self.ui.viewport_h - 174.0).max(120.0);
                let top = position as f32 * row_h;
                let scroll = self.ui.playlist.scroll_top_px;
                if top < scroll {
                    self.ui.playlist.scroll_top_px = top;
                } else if top + row_h > scroll + client_h {
                    self.ui.playlist.scroll_top_px = top + row_h - client_h;
                }
            }
        }
        if let Some(smtc) = &self.smtc {
            let len = self.playlist.items.len();
            let idx = self.playlist.current_index;
            let wrap = self.playlist.repeat != CoreRepeatMode::None || self.playlist.shuffle;
            let can_next = len > 1 && (wrap || (idx >= 0 && ((idx as usize) + 1) < len));
            let can_prev = len > 1 && (wrap || idx > 0);
            let _ = smtc.set_navigation_enabled(can_next, can_prev);
        }
    }


    pub(super) fn sync_playlist_search_from_ui(&mut self, field: FocusedTextField) {
        if field == FocusedTextField::PlaylistSearch {
            self.playlist.search_query = self.ui.playlist.search_query.clone();
        }
    }


    pub fn persist_playlist_width(&mut self) {
        let w = self.ui.playlist.width_px as f64;
        if w.is_finite() && self.db.preferences.set("playlistWidthPx", &json!(w)) {
            self.db_save_deadline = Some(Instant::now() + Duration::from_millis(120));
        }
    }


    pub fn toggle_playlist(&mut self) {
        self.ui.active_dropdown = None;
        self.ui.active_color_picker = None;
        self.ui.playlist.open = !self.ui.playlist.open;
        if self.ui.playlist.open {
            // The playlist drawer and the Welcome Effects drawer are independent
            // surfaces: opening the queue must not dismiss or reset background
            // settings. Both are composed side-by-side by the layout.
            self.ui.anim.trigger_playlist_in();
        } else {
            self.ui.anim.trigger_playlist_out();
        }
    }

}
