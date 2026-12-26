use super::*;

/// All 10 playback speed preset buttons in `#speedModal` (`index.html:708-724`).
pub const SPEED_PRESETS: [f64; 10] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepeatMode {
    None,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbLoopState {
    Off,
    PointASet(u64),
    Active(u64, u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowMaximizeState {
    Restored,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackOption {
    pub id: i64,
    pub label: String,
    pub lang: String,
    pub selected: bool,
    pub external: bool,
}

impl UiState {
    pub fn set_eq_preset(&mut self, preset: EqualizerPreset) {
        if let Some(bands) = preset.bands() {
            self.equalizer.bands = bands;
        }
        self.equalizer.preset = preset;
    }

    pub fn set_eq_band(&mut self, band_idx: usize, gain_db: f64) {
        if band_idx < EQ_BAND_COUNT {
            self.equalizer.bands[band_idx] = gain_db.clamp(-12.0, 12.0);
            self.equalizer.preset = EqualizerPreset::Custom;
        }
    }

    pub fn set_screenshot_mouse_button(&mut self, button: i32) {
        self.screenshot_mouse_button = if VALID_SCREENSHOT_MOUSE_BUTTONS.contains(&button) {
            button
        } else {
            3
        };
    }

    /// Formats playback time (`MM:SS` or `H:MM:SS`) matching `controls.js`.
    pub fn format_time(secs: f64) -> String {
        if !secs.is_finite() || secs <= 0.0 {
            return "0:00".to_string();
        }
        let total = secs.floor() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        }
    }
}
