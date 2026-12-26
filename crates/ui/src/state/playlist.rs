use super::*;

pub const PLAYLIST_ITEM_HEIGHT: f32 = 40.0;
pub const PLAYLIST_DEFAULT_WIDTH: f32 = 320.0;
pub const PLAYLIST_MIN_WIDTH: f32 = 240.0;
pub const PLAYLIST_MAX_WIDTH: f32 = 600.0;
pub const PLAYLIST_VIRTUALIZE_THRESHOLD: usize = 80;
pub const PLAYLIST_OVERSCAN_ROWS: usize = 5;

/// Complete playlist drawer state (`playlist.css:11-286`, `playlist.js:16-590`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistUiState {
    pub open: bool,
    pub items: Vec<PlaylistItemEntry>,
    pub current_index: Option<usize>,
    pub search_query: String,
    pub scroll_top_px: f32,
    pub width_px: f32,
    pub resizing: bool,
    pub drag_orig_idx: Option<usize>,
    pub drag_target_vis_pos: Option<usize>,
    pub drag_pointer_y: f32,
    pub drag_grab_offset_y: f32,
    pub row_offsets_y: Vec<f32>,
}

impl Default for PlaylistUiState {
    fn default() -> Self {
        Self {
            open: false,
            items: Vec::new(),
            current_index: None,
            search_query: String::new(),
            scroll_top_px: 0.0,
            width_px: PLAYLIST_DEFAULT_WIDTH,
            resizing: false,
            drag_orig_idx: None,
            drag_target_vis_pos: None,
            drag_pointer_y: 0.0,
            drag_grab_offset_y: 0.0,
            row_offsets_y: Vec::new(),
        }
    }
}

impl PlaylistUiState {
    pub fn max_width_for_viewport(viewport_w: f32) -> f32 {
        if !viewport_w.is_finite() || viewport_w <= 0.0 {
            return PLAYLIST_MIN_WIDTH;
        }
        (viewport_w - 240.0)
            .clamp(PLAYLIST_MIN_WIDTH, PLAYLIST_MAX_WIDTH)
            .min(viewport_w)
    }

    pub fn effective_width(&self, viewport_w: f32) -> f32 {
        let vw = if viewport_w.is_finite() && viewport_w > 0.0 {
            viewport_w
        } else {
            PLAYLIST_DEFAULT_WIDTH
        };
        let base = if self.width_px.is_finite() && self.width_px > 0.0 {
            self.width_px
        } else {
            PLAYLIST_DEFAULT_WIDTH
        };
        if vw <= 640.0 {
            vw.min(base)
        } else {
            let max_w = Self::max_width_for_viewport(vw);
            let min_w = PLAYLIST_MIN_WIDTH.min(max_w);
            base.clamp(min_w, max_w)
        }
    }

    pub fn clamp_width(&mut self, desired_w: f32, viewport_w: f32) {
        let max_w = Self::max_width_for_viewport(viewport_w);
        let min_w = PLAYLIST_MIN_WIDTH.min(max_w);
        let desired = if desired_w.is_finite() {
            desired_w
        } else {
            PLAYLIST_DEFAULT_WIDTH
        };
        self.width_px = desired.clamp(min_w, max_w);
    }

    /// Computes `(slot_index, orig_index)` pairs in display order when dragging, or normal order otherwise.
    pub fn visual_slots<'a>(
        &'a self,
        filtered: &[(usize, &'a PlaylistItemEntry)],
    ) -> Vec<(usize, Option<usize>)> {
        let Some(drag_orig) = self.drag_orig_idx else {
            return filtered
                .iter()
                .enumerate()
                .map(|(slot, (orig, _))| (slot, Some(*orig)))
                .collect();
        };
        let Some(target_pos) = self.drag_target_vis_pos else {
            return filtered
                .iter()
                .enumerate()
                .map(|(slot, (orig, _))| (slot, Some(*orig)))
                .collect();
        };
        if !filtered.iter().any(|(orig, _)| *orig == drag_orig) {
            return filtered
                .iter()
                .enumerate()
                .map(|(slot, (orig, _))| (slot, Some(*orig)))
                .collect();
        }
        let non_dragged: Vec<usize> = filtered
            .iter()
            .filter_map(|(orig, _)| (*orig != drag_orig).then_some(*orig))
            .collect();
        let total = filtered.len();
        let tp = target_pos.min(total.saturating_sub(1));
        let mut out = Vec::with_capacity(total);
        for slot in 0..total {
            if slot == tp {
                out.push((slot, None));
            } else if slot < tp {
                out.push((slot, non_dragged.get(slot).copied()));
            } else {
                out.push((slot, non_dragged.get(slot - 1).copied()));
            }
        }
        out
    }

    /// Updates drag target visual slot and injects FLIP offset deltas for smooth live swapping.
    pub fn set_drag_target_pos(&mut self, next_pos: usize) {
        let Some(drag_orig) = self.drag_orig_idx else {
            return;
        };
        let filtered_origs: Vec<usize> = {
            let q = self.search_query.trim().to_lowercase();
            self.items
                .iter()
                .enumerate()
                .filter(|(_, item)| q.is_empty() || item.name.to_lowercase().contains(&q))
                .map(|(idx, _)| idx)
                .collect()
        };
        if filtered_origs.is_empty() {
            return;
        }
        let next_tp = next_pos.min(filtered_origs.len().saturating_sub(1));
        let old_tp = self.drag_target_vis_pos.unwrap_or(next_tp);
        if old_tp == next_tp && self.drag_target_vis_pos.is_some() {
            return;
        }
        if self.row_offsets_y.len() != self.items.len() {
            self.row_offsets_y.resize(self.items.len(), 0.0);
        }
        let non_dragged: Vec<usize> = filtered_origs
            .iter()
            .copied()
            .filter(|&orig| orig != drag_orig)
            .collect();
        for (i, &orig) in non_dragged.iter().enumerate() {
            let old_slot = if i < old_tp { i } else { i + 1 };
            let new_slot = if i < next_tp { i } else { i + 1 };
            if old_slot != new_slot {
                self.row_offsets_y[orig] +=
                    ((old_slot as isize - new_slot as isize) as f32) * PLAYLIST_ITEM_HEIGHT;
            }
        }
        self.drag_target_vis_pos = Some(next_tp);
    }

    /// Computes destination `self.items` index for the currently dragged item.
    pub fn resolve_drag_destination(&self) -> Option<(usize, usize)> {
        let drag_orig = self.drag_orig_idx?;
        let target_pos = self.drag_target_vis_pos?;
        let filtered = self.filtered_items();
        // Dropping a filtered item back onto its own visual slot must be a no-op so
        // hidden items between filtered matches are never displaced.
        if filtered.iter().position(|(orig, _)| *orig == drag_orig) == Some(target_pos) {
            return Some((drag_orig, drag_orig));
        }
        let non_dragged: Vec<usize> = filtered
            .iter()
            .filter_map(|(orig, _)| (*orig != drag_orig).then_some(*orig))
            .collect();
        if non_dragged.is_empty() {
            return Some((drag_orig, drag_orig));
        }
        let to_orig = if target_pos < non_dragged.len() {
            let next_orig = non_dragged[target_pos];
            if drag_orig < next_orig {
                next_orig.saturating_sub(1)
            } else {
                next_orig
            }
        } else if let Some(&last_orig) = non_dragged.last() {
            if drag_orig < last_orig {
                last_orig
            } else {
                (last_orig + 1).min(self.items.len().saturating_sub(1))
            }
        } else {
            drag_orig
        };
        Some((drag_orig, to_orig))
    }

    pub fn clear_drag(&mut self) {
        self.drag_orig_idx = None;
        self.drag_target_vis_pos = None;
        self.drag_pointer_y = 0.0;
        self.drag_grab_offset_y = 0.0;
    }

    pub fn has_row_animations(&self) -> bool {
        if let (Some(drag_orig), Some(tp)) = (self.drag_orig_idx, self.drag_target_vis_pos) {
            if self.row_offsets_y.len() != self.items.len() {
                return !self.items.is_empty();
            }
            let q = self.search_query.trim().to_lowercase();
            let mut vis_i = 0usize;
            for (idx, item) in self.items.iter().enumerate() {
                if idx == drag_orig || (!q.is_empty() && !item.name.to_lowercase().contains(&q)) {
                    continue;
                }
                let slot = if vis_i < tp { vis_i } else { vis_i + 1 };
                vis_i += 1;
                let target = if slot + 1 == tp {
                    -3.0
                } else if slot == tp + 1 {
                    3.0
                } else {
                    0.0
                };
                if (self.row_offsets_y[idx] - target).abs() > 0.05 {
                    return true;
                }
            }
            false
        } else {
            self.row_offsets_y.iter().any(|&v| v.abs() > 0.08)
        }
    }

    pub fn step_row_animations(&mut self, dt: f32) -> bool {
        if self.row_offsets_y.len() != self.items.len() {
            self.row_offsets_y.resize(self.items.len(), 0.0);
        }
        let mut active = false;
        if let (Some(drag_orig), Some(tp)) = (self.drag_orig_idx, self.drag_target_vis_pos) {
            let q = self.search_query.trim().to_lowercase();
            let non_dragged: Vec<usize> = self
                .items
                .iter()
                .enumerate()
                .filter(|(idx, item)| {
                    *idx != drag_orig && (q.is_empty() || item.name.to_lowercase().contains(&q))
                })
                .map(|(idx, _)| idx)
                .collect();
            let alpha = 1.0 - (-dt * 20.0).exp();
            for (i, &orig) in non_dragged.iter().enumerate() {
                let slot = if i < tp { i } else { i + 1 };
                let target = if slot + 1 == tp {
                    -3.0
                } else if slot == tp + 1 {
                    3.0
                } else {
                    0.0
                };
                let cur = &mut self.row_offsets_y[orig];
                if (*cur - target).abs() > 0.05 {
                    *cur += (target - *cur) * alpha;
                    if (*cur - target).abs() <= 0.05 {
                        *cur = target;
                    } else {
                        active = true;
                    }
                } else {
                    *cur = target;
                }
            }
        } else {
            let decay = (-dt * 22.0).exp();
            for v in &mut self.row_offsets_y {
                if v.abs() > 0.08 {
                    *v *= decay;
                    if v.abs() <= 0.08 {
                        *v = 0.0;
                    } else {
                        active = true;
                    }
                } else {
                    *v = 0.0;
                }
            }
        }
        active
    }
}

impl PlaylistUiState {
    /// Returns filtered `(original_index, &PlaylistItemEntry)` list matching `search_query`.
    pub fn filtered_items(&self) -> Vec<(usize, &PlaylistItemEntry)> {
        let q = self.search_query.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| q.is_empty() || item.name.to_lowercase().contains(&q))
            .collect()
    }

    /// Computes exact virtualization window matching `hybrid-player/src/renderer/modules/playlist.js:476-537`:
    /// - `<= 80` filtered items -> renders full list unvirtualized
    /// - `> 80` filtered items -> `ITEM_HEIGHT = 40.0` stride with `±5` overscan rows.
    pub fn virtual_window(&self, list_client_height: f32) -> VirtualSlice {
        let filtered_len = self.filtered_items().len();
        let total_height_px = (filtered_len as f32) * PLAYLIST_ITEM_HEIGHT;
        if filtered_len <= PLAYLIST_VIRTUALIZE_THRESHOLD {
            return VirtualSlice {
                is_virtualized: false,
                total_items: filtered_len,
                total_height_px,
                start_index: 0,
                end_index: filtered_len,
                offset_top_px: 0.0,
            };
        }

        let scroll_top = self.scroll_top_px.max(0.0);
        let client_h = if list_client_height > 0.0 {
            list_client_height
        } else {
            400.0
        };
        let raw_start = (scroll_top / PLAYLIST_ITEM_HEIGHT).floor() as isize
            - (PLAYLIST_OVERSCAN_ROWS as isize);
        let start_index = raw_start.max(0) as usize;
        let raw_end = ((scroll_top + client_h) / PLAYLIST_ITEM_HEIGHT).ceil() as usize
            + PLAYLIST_OVERSCAN_ROWS;
        let end_index = raw_end.min(filtered_len);

        VirtualSlice {
            is_virtualized: true,
            total_items: filtered_len,
            total_height_px,
            start_index,
            end_index,
            offset_top_px: (start_index as f32) * PLAYLIST_ITEM_HEIGHT,
        }
    }
}
