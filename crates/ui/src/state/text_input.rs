use super::*;

/// Active text input focused by pointer click, keyboard Tab, or AccessKit `Focus` action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusedTextField {
    PlaylistSearch,
    NetworkStreamUrl,
    ShortcutSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextFieldCursor {
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub scroll_x: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextFieldCursors {
    pub playlist_search: TextFieldCursor,
    pub network_stream: TextFieldCursor,
    pub shortcut_search: TextFieldCursor,
}

impl UiState {
    pub fn text_field_parts(&self, field: FocusedTextField) -> (&str, &TextFieldCursor) {
        match field {
            FocusedTextField::PlaylistSearch => (
                &self.playlist.search_query,
                &self.text_cursors.playlist_search,
            ),
            FocusedTextField::NetworkStreamUrl => {
                (&self.network_stream_url, &self.text_cursors.network_stream)
            }
            FocusedTextField::ShortcutSearch => (
                &self.shortcut_search_query,
                &self.text_cursors.shortcut_search,
            ),
        }
    }

    pub fn text_field_parts_mut(
        &mut self,
        field: FocusedTextField,
    ) -> (&mut String, &mut TextFieldCursor) {
        match field {
            FocusedTextField::PlaylistSearch => (
                &mut self.playlist.search_query,
                &mut self.text_cursors.playlist_search,
            ),
            FocusedTextField::NetworkStreamUrl => (
                &mut self.network_stream_url,
                &mut self.text_cursors.network_stream,
            ),
            FocusedTextField::ShortcutSearch => (
                &mut self.shortcut_search_query,
                &mut self.text_cursors.shortcut_search,
            ),
        }
    }

    fn clamp_char_boundary(s: &str, idx: usize) -> usize {
        let mut i = idx.min(s.len());
        while i > 0 && !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn delete_selection_if_any(s: &mut String, cur: &mut TextFieldCursor) -> bool {
        if let Some(anc) = cur.anchor {
            let a = Self::clamp_char_boundary(s, anc);
            let b = Self::clamp_char_boundary(s, cur.cursor);
            if a != b {
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                s.drain(lo..hi);
                cur.cursor = lo;
                cur.anchor = None;
                return true;
            }
        }
        cur.anchor = None;
        false
    }

    pub fn text_field_focus(&mut self, field: Option<FocusedTextField>) {
        if self.focused_text_field != field {
            self.ime_preedit = None;
        }
        self.focused_text_field = field;
        if let Some(f) = field {
            let (s, cur) = self.text_field_parts_mut(f);
            cur.cursor = Self::clamp_char_boundary(s, cur.cursor);
            if cur.cursor == 0 && !s.is_empty() && cur.anchor.is_none() {
                cur.cursor = s.len();
            }
        }
    }

    pub fn set_ime_preedit(&mut self, text: String, cursor: Option<(usize, usize)>) {
        if text.is_empty() || self.focused_text_field.is_none() {
            self.ime_preedit = None;
        } else {
            self.ime_preedit = Some((text, cursor));
        }
    }

    fn max_chars_for_field(field: FocusedTextField) -> usize {
        match field {
            FocusedTextField::NetworkStreamUrl => 4096,
            FocusedTextField::PlaylistSearch | FocusedTextField::ShortcutSearch => 256,
        }
    }

    pub fn text_field_insert(&mut self, field: FocusedTextField, text: &str) {
        let max_chars = Self::max_chars_for_field(field);
        let (s, cur) = self.text_field_parts_mut(field);
        Self::delete_selection_if_any(s, cur);
        let existing_chars = s.chars().count();
        let remaining = max_chars.saturating_sub(existing_chars);
        if remaining == 0 {
            return;
        }
        let filtered: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(remaining)
            .collect();
        if filtered.is_empty() {
            return;
        }
        let idx = Self::clamp_char_boundary(s, cur.cursor);
        s.insert_str(idx, &filtered);
        cur.cursor = idx + filtered.len();
        cur.anchor = None;
        match field {
            FocusedTextField::ShortcutSearch => self.shortcut_scroll_y = 0.0,
            FocusedTextField::PlaylistSearch => self.playlist.scroll_top_px = 0.0,
            FocusedTextField::NetworkStreamUrl => {}
        }
    }

    pub fn text_field_set(&mut self, field: FocusedTextField, text: &str) {
        let max_chars = Self::max_chars_for_field(field);
        let filtered: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(max_chars)
            .collect();
        let (s, cur) = self.text_field_parts_mut(field);
        *s = filtered;
        cur.cursor = s.len();
        cur.anchor = None;
        match field {
            FocusedTextField::ShortcutSearch => self.shortcut_scroll_y = 0.0,
            FocusedTextField::PlaylistSearch => self.playlist.scroll_top_px = 0.0,
            FocusedTextField::NetworkStreamUrl => {}
        }
    }

    pub fn text_field_backspace(&mut self, field: FocusedTextField) {
        let (s, cur) = self.text_field_parts_mut(field);
        let mut changed = Self::delete_selection_if_any(s, cur);
        if !changed {
            let idx = Self::clamp_char_boundary(s, cur.cursor);
            if idx > 0 {
                if let Some((prev_idx, _)) = s[..idx].char_indices().next_back() {
                    s.drain(prev_idx..idx);
                    cur.cursor = prev_idx;
                    changed = true;
                }
            }
        }
        if changed {
            match field {
                FocusedTextField::ShortcutSearch => self.shortcut_scroll_y = 0.0,
                FocusedTextField::PlaylistSearch => self.playlist.scroll_top_px = 0.0,
                FocusedTextField::NetworkStreamUrl => {}
            }
        }
    }

    pub fn text_field_delete(&mut self, field: FocusedTextField) {
        let (s, cur) = self.text_field_parts_mut(field);
        let mut changed = Self::delete_selection_if_any(s, cur);
        if !changed {
            let idx = Self::clamp_char_boundary(s, cur.cursor);
            if idx < s.len() {
                if let Some(ch) = s[idx..].chars().next() {
                    s.drain(idx..idx + ch.len_utf8());
                    changed = true;
                }
            }
        }
        if changed {
            match field {
                FocusedTextField::ShortcutSearch => self.shortcut_scroll_y = 0.0,
                FocusedTextField::PlaylistSearch => self.playlist.scroll_top_px = 0.0,
                FocusedTextField::NetworkStreamUrl => {}
            }
        }
    }

    pub fn text_field_move_left(&mut self, field: FocusedTextField, select: bool) {
        let (s, cur) = self.text_field_parts_mut(field);
        let idx = Self::clamp_char_boundary(s, cur.cursor);
        if !select {
            if let Some(anc) = cur.anchor.take() {
                let a = Self::clamp_char_boundary(s, anc);
                if a != idx {
                    cur.cursor = a.min(idx);
                    return;
                }
            }
        } else if cur.anchor.is_none() {
            cur.anchor = Some(idx);
        }
        if idx > 0 {
            if let Some((prev_idx, _)) = s[..idx].char_indices().next_back() {
                cur.cursor = prev_idx;
            }
        }
    }

    pub fn text_field_move_right(&mut self, field: FocusedTextField, select: bool) {
        let (s, cur) = self.text_field_parts_mut(field);
        let idx = Self::clamp_char_boundary(s, cur.cursor);
        if !select {
            if let Some(anc) = cur.anchor.take() {
                let a = Self::clamp_char_boundary(s, anc);
                if a != idx {
                    cur.cursor = a.max(idx);
                    return;
                }
            }
        } else if cur.anchor.is_none() {
            cur.anchor = Some(idx);
        }
        if idx < s.len() {
            if let Some(ch) = s[idx..].chars().next() {
                cur.cursor = idx + ch.len_utf8();
            }
        }
    }

    pub fn text_field_home(&mut self, field: FocusedTextField, select: bool) {
        let (s, cur) = self.text_field_parts_mut(field);
        let idx = Self::clamp_char_boundary(s, cur.cursor);
        if select && cur.anchor.is_none() {
            cur.anchor = Some(idx);
        } else if !select {
            cur.anchor = None;
        }
        cur.cursor = 0;
    }

    pub fn text_field_end(&mut self, field: FocusedTextField, select: bool) {
        let (s, cur) = self.text_field_parts_mut(field);
        let idx = Self::clamp_char_boundary(s, cur.cursor);
        if select && cur.anchor.is_none() {
            cur.anchor = Some(idx);
        } else if !select {
            cur.anchor = None;
        }
        cur.cursor = s.len();
    }

    pub fn text_field_select_all(&mut self, field: FocusedTextField) {
        let (s, cur) = self.text_field_parts_mut(field);
        cur.anchor = if s.is_empty() { None } else { Some(0) };
        cur.cursor = s.len();
    }

    pub fn text_field_selected_text(&self, field: FocusedTextField) -> Option<String> {
        let (s, cur) = self.text_field_parts(field);
        let anc = cur.anchor?;
        let a = Self::clamp_char_boundary(s, anc);
        let b = Self::clamp_char_boundary(s, cur.cursor);
        if a == b {
            None
        } else {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            Some(s[lo..hi].to_string())
        }
    }
}
