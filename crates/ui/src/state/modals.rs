use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModalId {
    Equalizer,
    Speed,
    Subtitles,
    Audio,
    Settings,
    NetworkStream,
    NetworkConfirmation,
    BgSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropdownKind {
    SettingsTheme,
    SettingsMotion,
    SettingsSeekStep,
    SettingsScreenshotFormat,
    SettingsMouseScreenshot,
    EqPreset,
    YoutubeQuality,
    MiniPlayerSubtitles,
    BgGridmotionAspectRatio,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ColorPickerTarget {
    Accent,
    SubtitleFontColor,
    SubtitleBgColor,
    BgControl(String),
}

pub const COLOR_PICKER_SWATCHES: [&str; 8] = [
    "#3b82f6", "#a7ef9e", "#ffffff", "#ffff00", "#00ffff", "#ef4444", "#f59e0b", "#000000",
];

impl UiState {
    pub fn open_modal(&mut self, modal: ModalId) {
        if self.active_modal.is_none() {
            self.saved_focus_before_modal = self.focused_target.clone();
        }
        self.closing_modal = None;
        self.anim.modal_closing = false;
        self.anim.modal_t = 1.0;
        self.active_modal = Some(modal);
        self.modal_scroll_y = 0.0;
        self.bg_accordion_open = false;
        self.anim.bg_accordion_closing = false;
        self.active_dropdown = None;
        self.active_color_picker = None;
        self.hover_tooltip_elapsed_secs = 0.0;
        self.recording_shortcut_id = None;
        self.recording_shortcut_preview = None;
        self.ime_preedit = None;
        if modal == ModalId::NetworkStream {
            self.focused_text_field = Some(FocusedTextField::NetworkStreamUrl);
            self.focused_target = Some(HitTarget::NetworkStreamInput);
            self.focus_visible = true;
        } else {
            self.focused_text_field = None;
            self.focused_target = None;
        }
    }

    pub fn open_modal_animated(&mut self, modal: ModalId) {
        if self.active_modal.is_none() {
            self.saved_focus_before_modal = self.focused_target.clone();
        }
        self.closing_modal = None;
        self.active_modal = Some(modal);
        self.modal_scroll_y = 0.0;
        self.bg_accordion_open = false;
        self.anim.bg_accordion_closing = false;
        self.active_dropdown = None;
        self.active_color_picker = None;
        self.hover_tooltip_elapsed_secs = 0.0;
        self.recording_shortcut_id = None;
        self.recording_shortcut_preview = None;
        self.ime_preedit = None;
        if modal == ModalId::NetworkStream {
            self.focused_text_field = Some(FocusedTextField::NetworkStreamUrl);
            self.focused_target = Some(HitTarget::NetworkStreamInput);
            self.focus_visible = true;
        } else {
            self.focused_text_field = None;
            self.focused_target = None;
        }
        self.anim.trigger_modal_in();
    }

    pub fn close_modals(&mut self) {
        self.active_modal = None;
        self.modal_scroll_y = 0.0;
        self.closing_modal = None;
        self.anim.modal_closing = false;
        self.anim.modal_t = 1.0;
        self.bg_accordion_open = false;
        self.anim.bg_accordion_closing = false;
        self.active_dropdown = None;
        self.active_color_picker = None;
        self.hover_tooltip_elapsed_secs = 0.0;
        self.recording_shortcut_id = None;
        self.recording_shortcut_preview = None;
        if matches!(
            self.focused_text_field,
            Some(FocusedTextField::NetworkStreamUrl | FocusedTextField::ShortcutSearch)
        ) {
            self.focused_text_field = None;
            self.ime_preedit = None;
        }
        if let Some(prev) = self.saved_focus_before_modal.take() {
            self.focused_target = Some(prev);
        } else {
            self.focused_target = None;
        }
    }

    pub fn close_modals_animated(&mut self) {
        if let Some(m) = self.active_modal.take() {
            self.closing_modal = Some(m);
            self.anim.trigger_modal_out();
        }
        if self.bg_accordion_open {
            self.bg_accordion_open = false;
            self.anim.trigger_bg_accordion_out();
        }
        self.active_dropdown = None;
        self.active_color_picker = None;
        self.hover_tooltip_elapsed_secs = 0.0;
        self.recording_shortcut_id = None;
        self.recording_shortcut_preview = None;
        if matches!(
            self.focused_text_field,
            Some(FocusedTextField::NetworkStreamUrl | FocusedTextField::ShortcutSearch)
        ) {
            self.focused_text_field = None;
            self.ime_preedit = None;
        }
        if let Some(prev) = self.saved_focus_before_modal.take() {
            self.focused_target = Some(prev);
        } else {
            self.focused_target = None;
        }
    }
}
