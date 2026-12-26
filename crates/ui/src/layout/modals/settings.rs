use super::super::*;
use super::settings_streaming_card_height;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_settings_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    is_light: bool,
    pill_idle_bg: [f32; 4],
    pill_idle_border: [f32; 4],
    z: i32,
    panel_rect: RectPx,
) {
    let settings_hits_start = b.hit_regions.len();
    // Settings modal layout: continuous scrollable layout clipped to `body_clip`.
    // At scroll_y=0: APPEARANCE, BEHAVIOR, SCREENSHOTS at top; shortcuts & footer below clip.
    let content_x = panel_rect.x + 20.0;
    let content_w = panel_rect.width - 40.0;
    let filtered = state.filtered_shortcuts();
    let mut sc_list_h = 0.0_f32;
    let mut first_cat = true;
    for cat in SHORTCUT_CATEGORIES {
        let count = filtered.iter().filter(|(_, c, _, _)| *c == cat).count();
        if count == 0 {
            continue;
        }
        if !first_cat {
            sc_list_h += 12.0;
        }
        first_cat = false;
        sc_list_h += 20.0 + (count as f32) * 38.0 - 4.0;
    }
    let sc_viewport_h = if filtered.is_empty() {
        54.0
    } else {
        sc_list_h.clamp(80.0, 290.0)
    };
    let sc_card_h = 104.0 + sc_viewport_h;
    let body_clip = RectPx::new(
        panel_rect.x,
        panel_rect.y + 70.0,
        panel_rect.width,
        (panel_rect.height - 71.0).max(40.0),
    );
    let st_card_h = settings_streaming_card_height(state);
    let total_settings_h = 14.0
        + 173.0
        + 11.0
        + 251.0
        + 11.0
        + 264.0
        + 14.0
        + sc_card_h
        + 14.0
        + st_card_h
        + 14.0
        + 250.0
        + 20.0;
    let max_settings_scroll = (total_settings_h - body_clip.height).max(0.0);
    let scroll_y = state.settings_scroll_y.clamp(0.0, max_settings_scroll);
    let is_visible = |y: f32, h_box: f32| -> bool {
        y + h_box > body_clip.y && y < body_clip.y + body_clip.height
    };

    let draw_switch = |b: &mut FrameBuilder, id: &str, rx: f32, ry: f32, on: bool| {
        let sw_r = RectPx::new(rx, ry, 44.0, 24.0);
        b.push_solid(
            format!("{id}-track"),
            z,
            sw_r,
            if on {
                theme.accent
            } else if is_light {
                rgba(0, 0, 0, 0.14)
            } else {
                rgba(255, 255, 255, 0.14)
            },
            [12.0; 4],
            if on { 0.0 } else { 1.0 },
            theme.border_color,
            Some(body_clip),
        );
        let knob_x = if on { sw_r.x + 23.0 } else { sw_r.x + 3.0 };
        b.push_solid(
            format!("{id}-knob"),
            z,
            RectPx::new(knob_x, sw_r.y + 3.0, 18.0, 18.0),
            [1.0; 4],
            [9.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    };

    let draw_select =
        |b: &mut FrameBuilder, id: &str, rx: f32, ry: f32, rw: f32, val: &str| {
            let sr = RectPx::new(rx, ry, rw, 33.0);
            b.push_solid(
                format!("{id}-box"),
                z,
                sr,
                if is_light {
                    rgba(0, 0, 0, 0.04)
                } else {
                    rgba(255, 255, 255, 0.04)
                },
                [7.0; 4],
                1.0,
                theme.border_color,
                Some(body_clip),
            );
            b.push_text(
                format!("{id}-val"),
                z,
                RectPx::new(sr.x + 10.0, sr.y + 7.5, sr.width - 28.0, 18.0),
                val.to_string(),
                FontRole::Ui,
                12.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            b.push_svg(
                format!("{id}-chev"),
                z,
                SvgId::BgPickerChevron,
                SvgVariant::Default,
                RectPx::new(sr.x + sr.width - 20.0, sr.y + 10.5, 12.0, 12.0),
                rgba_f32_to_u8(theme.text_secondary),
                Some(body_clip),
            );
        };

    let draw_action_btn_opt = |b: &mut FrameBuilder,
                               id: &str,
                               rect: RectPx,
                               label: &str,
                               target: HitTarget,
                               danger: bool,
                               disabled: bool| {
        let hovered = !disabled && b.is_hovered(target.clone());
        let (bg, br, fg) = if disabled {
            (pill_idle_bg, pill_idle_border, theme.text_tertiary)
        } else if danger {
            (
                if hovered {
                    if is_light {
                        rgba(185, 28, 28, 0.16)
                    } else {
                        rgba(229, 9, 20, 0.22)
                    }
                } else if is_light {
                    rgba(185, 28, 28, 0.08)
                } else {
                    rgba(229, 9, 20, 0.12)
                },
                if is_light {
                    rgba(185, 28, 28, 0.38)
                } else {
                    rgba(229, 9, 20, 0.40)
                },
                if is_light {
                    theme.ytdlp_error
                } else {
                    rgba(248, 113, 113, 1.0)
                },
            )
        } else {
            (
                if hovered {
                    if is_light {
                        rgba(0, 0, 0, 0.08)
                    } else {
                        rgba(255, 255, 255, 0.09)
                    }
                } else {
                    pill_idle_bg
                },
                pill_idle_border,
                theme.text_primary,
            )
        };
        b.push_solid(
            format!("{id}-bg"),
            z,
            rect,
            bg,
            [7.0; 4],
            1.0,
            br,
            Some(body_clip),
        );
        b.push_text(
            format!("{id}-lbl"),
            z,
            RectPx::new(
                rect.x + 6.0,
                rect.y + (rect.height - 18.0) * 0.5,
                rect.width - 12.0,
                18.0,
            ),
            label.to_string(),
            FontRole::Ui,
            12.0,
            600,
            fg,
            TextAlign::Center,
            Some(body_clip),
        );
        if !disabled {
            b.push_hit(target, z, rect, CursorHint::Pointer);
        }
    };
    let draw_action_btn = |b: &mut FrameBuilder,
                           id: &str,
                           rect: RectPx,
                           label: &str,
                           target: HitTarget,
                           danger: bool| {
        draw_action_btn_opt(b, id, rect, label, target, danger, false);
    };

    let mut cursor_y = panel_rect.y + 84.0 - scroll_y;
    let s_card_bg = if is_light {
        theme.bg_secondary
    } else {
        rgba(255, 255, 255, 0.025)
    };
    let s_card_br = if is_light {
        theme.border_color
    } else {
        rgba(255, 255, 255, 0.08)
    };

    {
        // 1. APPEARANCE (section header inside card, no inner row dividers, 44x24 switch, framed 26x24 swatch)
        let app_card_y = cursor_y;
        let app_card_h = 173.0;
        if is_visible(app_card_y, app_card_h) {
            b.push_solid(
                "settings-appearance-card",
                z,
                RectPx::new(content_x, app_card_y, content_w, app_card_h),
                s_card_bg,
                [14.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            b.push_text(
                "settings-hdr-appearance",
                z,
                RectPx::new(content_x + 16.0, app_card_y + 14.0, 160.0, 16.0),
                "APPEARANCE",
                FontRole::Ui,
                11.0,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            let r1_y = app_card_y + 41.0;
            b.push_text(
                "settings-theme-label",
                z,
                RectPx::new(content_x + 16.0, r1_y + 10.5, 120.0, 20.0),
                "Theme",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let theme_name = match state.theme {
                hybrid_shaders::ThemeMode::Dark => "Dark",
                hybrid_shaders::ThemeMode::Oled => "OLED Black",
                hybrid_shaders::ThemeMode::Light => "Light",
            };
            draw_select(
                b,
                "settings-theme-sel",
                content_x + content_w - 150.0,
                r1_y + 4.0,
                134.0,
                theme_name,
            );
            b.push_hit(
                HitTarget::SettingsThemeSelect,
                z,
                RectPx::new(content_x + content_w - 150.0, r1_y + 4.0, 134.0, 33.0),
                CursorHint::Pointer,
            );
            let r2_y = app_card_y + 85.0;
            b.push_text(
                "settings-accent-label",
                z,
                RectPx::new(content_x + 16.0, r2_y + 8.0, 120.0, 20.0),
                "Accent Color",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let swatch_frame =
                RectPx::new(content_x + content_w - 42.0, r2_y + 6.0, 26.0, 24.0);
            b.push_solid(
                "settings-accent-frame",
                z,
                swatch_frame,
                if is_light {
                    rgba(0, 0, 0, 0.04)
                } else {
                    rgba(0, 0, 0, 0.4)
                },
                [6.0; 4],
                1.0,
                theme.border_color,
                Some(body_clip),
            );
            b.push_solid(
                "settings-accent-swatch",
                z,
                RectPx::new(
                    swatch_frame.x + 4.0,
                    swatch_frame.y + 4.0,
                    swatch_frame.width - 8.0,
                    swatch_frame.height - 8.0,
                ),
                theme.accent,
                [3.0; 4],
                0.0,
                [0.0; 4],
                Some(body_clip),
            );
            b.push_hit(
                HitTarget::SettingsAccentPicker,
                z,
                swatch_frame,
                CursorHint::Pointer,
            );
            let r3_y = app_card_y + 125.0;
            b.push_text(
                "settings-fonts-label",
                z,
                RectPx::new(content_x + 16.0, r3_y + 8.0, 120.0, 20.0),
                "Brand Fonts",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            draw_switch(
                b,
                "settings-fonts-sw",
                content_x + content_w - 60.0,
                r3_y + 6.0,
                state.font_config.brand_font_enabled,
            );
            b.push_hit(
                HitTarget::SettingsBrandFontsToggle,
                z,
                RectPx::new(content_x + content_w - 60.0, r3_y + 6.0, 44.0, 24.0),
                CursorHint::Pointer,
            );
        }
        cursor_y = app_card_y + app_card_h + 11.0;

        // 2. BEHAVIOR (header inside card, no inner row dividers)
        let beh_card_y = cursor_y;
        let beh_card_h = 251.0;
        if is_visible(beh_card_y, beh_card_h) {
            b.push_solid(
                "settings-behavior-card",
                z,
                RectPx::new(content_x, beh_card_y, content_w, beh_card_h),
                s_card_bg,
                [14.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            b.push_text(
                "settings-hdr-behavior",
                z,
                RectPx::new(content_x + 16.0, beh_card_y + 14.0, 160.0, 16.0),
                "BEHAVIOR",
                FontRole::Ui,
                11.0,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            let motion_lbl = match state.motion_profile {
                crate::motion::MotionProfile::Balanced => "Balanced",
                crate::motion::MotionProfile::Reduced => "Reduced",
                crate::motion::MotionProfile::Showcase => "Showcase",
            };
            let seek_lbl = if state.seek_step_secs == 5 {
                "5 seconds (Default)".to_string()
            } else {
                format!("{} seconds", state.seek_step_secs)
            };
            enum BehCtrl {
                Switch(bool),
                Select(String, f32),
            }
            let rows = [
                (
                    "Auto Resume Playback",
                    "auto-resume",
                    HitTarget::SettingsAutoResumeToggle,
                    BehCtrl::Switch(state.auto_resume),
                ),
                (
                    "Motion Profile",
                    "motion-profile",
                    HitTarget::SettingsMotionSelect,
                    BehCtrl::Select(motion_lbl.to_string(), 120.0),
                ),
                (
                    "Seek Step",
                    "seek-step",
                    HitTarget::SettingsSeekStepSelect,
                    BehCtrl::Select(seek_lbl, 156.0),
                ),
                (
                    "Double-Click to Fullscreen",
                    "dbl-click",
                    HitTarget::SettingsDoubleClickToggle,
                    BehCtrl::Switch(state.double_click_fullscreen),
                ),
                (
                    "Show Unlock Button When Locked",
                    "unlock-vis",
                    HitTarget::SettingsUnlockVisToggle,
                    BehCtrl::Switch(state.show_unlock_button),
                ),
            ];
            let mut beh_y = beh_card_y + 44.8;
            for (label, id, target, ctrl) in rows {
                let (lbl_dy, step_h, hit_r) = match ctrl {
                    BehCtrl::Switch(on) => {
                        let sx = content_x + content_w - 60.0;
                        draw_switch(b, id, sx, beh_y, on);
                        (2.0, 36.0, RectPx::new(sx, beh_y, 44.0, 24.0))
                    }
                    BehCtrl::Select(val, sw) => {
                        let sx = content_x + content_w - 16.0 - sw;
                        draw_select(b, id, sx, beh_y, sw, &val);
                        (6.5, 46.0, RectPx::new(sx, beh_y, sw, 33.0))
                    }
                };
                b.push_text(
                    format!("settings-beh-label-{id}"),
                    z,
                    RectPx::new(content_x + 16.0, beh_y + lbl_dy, content_w - 190.0, 20.0),
                    label,
                    FontRole::Ui,
                    13.0,
                    500,
                    theme.text_primary,
                    TextAlign::Left,
                    Some(body_clip),
                );
                b.push_hit(target, z, hit_r, CursorHint::Pointer);
                beh_y += step_h;
            }
        }
        cursor_y = beh_card_y + beh_card_h + 11.0;

        // 3. SCREENSHOTS (header inside card, Save Directory + Browse/Open/Reset, Image Format, Auto-Organize, Mouse Screenshot)
        let ss_card_y = cursor_y;
        let ss_card_h = 264.0;
        if is_visible(ss_card_y, ss_card_h) {
            b.push_solid(
                "settings-screenshots-card",
                z,
                RectPx::new(content_x, ss_card_y, content_w, ss_card_h),
                s_card_bg,
                [14.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            b.push_text(
                "settings-hdr-screenshots",
                z,
                RectPx::new(content_x + 16.0, ss_card_y + 14.0, 160.0, 16.0),
                "SCREENSHOTS",
                FontRole::Ui,
                11.0,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            b.push_text(
                "settings-ss-dir-label",
                z,
                RectPx::new(content_x + 16.0, ss_card_y + 42.0, 140.0, 20.0),
                "Save Directory",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let dir_input =
                RectPx::new(content_x + 16.0, ss_card_y + 68.0, content_w - 32.0, 32.0);
            b.push_solid(
                "settings-ss-dir-input",
                z,
                dir_input,
                if is_light {
                    theme.bg_tertiary
                } else {
                    rgba8(0x0d, 0x0f, 0x17, 255)
                },
                [7.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            let default_dir_label;
            let dir_txt = if state.screenshot_dir.is_empty() {
                if state.default_screenshot_dir.is_empty() {
                    "Default (App Data/Screenshots)"
                } else {
                    default_dir_label =
                        format!("{} (Default)", state.default_screenshot_dir);
                    default_dir_label.as_str()
                }
            } else {
                state.screenshot_dir.as_str()
            };
            b.push_text(
                "settings-ss-dir-val",
                z,
                RectPx::new(
                    dir_input.x + 10.0,
                    dir_input.y + 7.0,
                    dir_input.width - 20.0,
                    18.0,
                ),
                dir_txt,
                FontRole::Ui,
                12.0,
                400,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            b.push_hit(
                HitTarget::SettingsScreenshotDirPick,
                z,
                dir_input,
                CursorHint::Pointer,
            );

            let btn_w = (content_w - 48.0) / 3.0;
            let btn_y = ss_card_y + 108.0;
            draw_action_btn(
                b,
                "settings-ss-browse",
                RectPx::new(content_x + 16.0, btn_y, btn_w, 26.0),
                "Browse...",
                HitTarget::SettingsScreenshotDirPick,
                false,
            );
            draw_action_btn(
                b,
                "settings-ss-open",
                RectPx::new(content_x + 24.0 + btn_w, btn_y, btn_w, 26.0),
                "Open Folder",
                HitTarget::SettingsScreenshotDirOpen,
                false,
            );
            draw_action_btn(
                b,
                "settings-ss-reset",
                RectPx::new(content_x + 32.0 + btn_w * 2.0, btn_y, btn_w, 26.0),
                "Reset",
                HitTarget::SettingsScreenshotDirReset,
                false,
            );

            // Row: Image Format
            let fmt_y = ss_card_y + 144.0;
            b.push_text(
                "settings-ss-fmt-label",
                z,
                RectPx::new(content_x + 16.0, fmt_y + 6.5, 150.0, 20.0),
                "Image Format",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let fmt_val = match state.screenshot_format.to_ascii_lowercase().as_str() {
                "png" => "PNG (.png)",
                "webp" => "WebP (.webp)",
                _ => "JPEG (.jpg)",
            };
            draw_select(
                b,
                "settings-ss-fmt",
                content_x + content_w - 156.0,
                fmt_y,
                140.0,
                fmt_val,
            );
            b.push_hit(
                HitTarget::SettingsScreenshotFormatSelect,
                z,
                RectPx::new(content_x + content_w - 156.0, fmt_y, 140.0, 33.0),
                CursorHint::Pointer,
            );

            // Row: Auto-Organize Folders
            let org_y = ss_card_y + 186.0;
            b.push_text(
                "settings-ss-org-label",
                z,
                RectPx::new(content_x + 16.0, org_y + 2.0, 200.0, 20.0),
                "Auto-Organize Folders",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            draw_switch(
                b,
                "settings-ss-org-sw",
                content_x + content_w - 60.0,
                org_y,
                state.auto_organize_screenshots,
            );
            b.push_hit(
                HitTarget::SettingsAutoOrganizeToggle,
                z,
                RectPx::new(content_x + content_w - 60.0, org_y, 44.0, 24.0),
                CursorHint::Pointer,
            );

            // Row: Mouse Screenshot Button
            let ms_y = ss_card_y + 222.0;
            b.push_text(
                "settings-ss-mouse-label",
                z,
                RectPx::new(content_x + 16.0, ms_y + 6.5, 200.0, 20.0),
                "Mouse Screenshot Button",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let ms_val = match state.screenshot_mouse_button {
                1 => "Middle Click",
                3 => "Mouse 4 (Back Button)",
                4 => "Mouse 5 (Forward Button)",
                _ => "Off",
            };
            draw_select(
                b,
                "settings-ss-mouse",
                content_x + content_w - 200.0,
                ms_y,
                184.0,
                ms_val,
            );
            b.push_hit(
                HitTarget::SettingsMouseScreenshotSelect,
                z,
                RectPx::new(content_x + content_w - 200.0, ms_y, 184.0, 33.0),
                CursorHint::Pointer,
            );
        }
        cursor_y = ss_card_y + ss_card_h + 14.0;
    }

    // 4. KEYBOARD SHORTCUTS (`#settGroupShortcuts`, 290px scrollable container)
    let sc_card_y = cursor_y;
    let search_r = RectPx::new(content_x + 16.0, sc_card_y + 44.0, content_w - 32.0, 34.0);
    let sc_box = RectPx::new(
        content_x + 16.0,
        sc_card_y + 88.0,
        content_w - 32.0,
        sc_viewport_h,
    );

    if is_visible(sc_card_y, sc_card_h) {
        b.push_solid(
            "settings-shortcuts-card",
            z,
            RectPx::new(content_x, sc_card_y, content_w, sc_card_h),
            s_card_bg,
            [14.0; 4],
            1.0,
            s_card_br,
            Some(body_clip),
        );
        b.push_text(
            "settings-hdr-shortcuts",
            z,
            RectPx::new(content_x + 16.0, sc_card_y + 15.0, 180.0, 16.0),
            "KEYBOARD SHORTCUTS",
            FontRole::Ui,
            11.0,
            700,
            theme.text_secondary,
            TextAlign::Left,
            Some(body_clip),
        );
        draw_action_btn(
            b,
            "shortcut-reset-all",
            RectPx::new(content_x + content_w - 102.0, sc_card_y + 11.0, 86.0, 24.0),
            "Reset All",
            HitTarget::ShortcutResetAll,
            false,
        );
        draw_text_input_box(
            b,
            state,
            theme,
            "shortcut-search",
            z,
            search_r,
            if is_light {
                theme.bg_tertiary
            } else {
                rgba8(0x0d, 0x0f, 0x17, 255)
            },
            s_card_br,
            8.0,
            12.0,
            12.5,
            "Search shortcuts or keys (e.g. Screenshot, S, Play)...",
            FocusedTextField::ShortcutSearch,
            HitTarget::ShortcutSearch,
            Some(body_clip),
        );
    }

    if is_visible(sc_box.y, sc_box.height) {
        let cx0 = body_clip.x.max(sc_box.x);
        let cy0 = body_clip.y.max(sc_box.y);
        let cx1 = (body_clip.x + body_clip.width).min(sc_box.x + sc_box.width);
        let cy1 = (body_clip.y + body_clip.height).min(sc_box.y + sc_box.height);
        if cx1 > cx0 && cy1 > cy0 {
            let sc_clip = RectPx::new(cx0, cy0, cx1 - cx0, cy1 - cy0);
            b.push_hit(
                HitTarget::ShortcutScrollArea,
                z,
                sc_clip,
                CursorHint::Default,
            );

            if filtered.is_empty() {
                b.push_text(
                    "shortcut-empty-state",
                    z,
                    RectPx::new(sc_box.x + 8.0, sc_box.y + 16.0, sc_box.width - 16.0, 20.0),
                    "No shortcuts match your search.",
                    FontRole::Ui,
                    12.0,
                    400,
                    theme.text_tertiary,
                    TextAlign::Center,
                    Some(sc_clip),
                );
            } else {
                let max_sc_scroll = (sc_list_h - sc_viewport_h).max(0.0);
                let sc_scroll = state.shortcut_scroll_y.clamp(0.0, max_sc_scroll);
                let inner_w = sc_box.width - if max_sc_scroll > 0.5 { 10.0 } else { 0.0 };
                let mut sy = sc_box.y - sc_scroll;
                let mut first_c = true;

                for cat in SHORTCUT_CATEGORIES {
                    let items: Vec<_> =
                        filtered.iter().filter(|(_, c, _, _)| *c == cat).collect();
                    if items.is_empty() {
                        continue;
                    }
                    if !first_c {
                        sy += 12.0;
                    }
                    first_c = false;

                    if sy + 20.0 > sc_clip.y && sy < sc_clip.y + sc_clip.height {
                        b.push_text_spaced(
                            format!("shortcut-cat-{cat}"),
                            z,
                            RectPx::new(sc_box.x + 2.0, sy + 2.0, inner_w - 4.0, 16.0),
                            cat.to_ascii_uppercase(),
                            FontRole::Ui,
                            10.5,
                            700,
                            0.9,
                            if is_light {
                                rgba(0, 0, 0, 0.48)
                            } else {
                                rgba(255, 255, 255, 0.42)
                            },
                            TextAlign::Left,
                            Some(sc_clip),
                        );
                    }
                    sy += 20.0;

                    for (idx_in_cat, (id, _cat, label, combo)) in items.iter().enumerate() {
                        let item_h = 34.0;
                        if sy + item_h > sc_clip.y && sy < sc_clip.y + sc_clip.height {
                            let is_recording =
                                state.recording_shortcut_id.as_deref() == Some(*id);
                            let is_customized = state.custom_shortcuts.contains_key(*id);
                            let is_unbound = combo.trim().is_empty();
                            let rrect = RectPx::new(sc_box.x, sy, inner_w, item_h);
                            let row_hov =
                                b.is_hovered(HitTarget::ShortcutRebind((*id).to_string()));
                            let row_bg = if row_hov {
                                if is_light {
                                    rgba(0, 0, 0, 0.045)
                                } else {
                                    rgba(255, 255, 255, 0.045)
                                }
                            } else if is_light {
                                rgba(0, 0, 0, 0.02)
                            } else {
                                rgba(255, 255, 255, 0.02)
                            };
                            let row_br = if is_customized {
                                theme.accent_dim
                            } else if row_hov {
                                if is_light {
                                    rgba(0, 0, 0, 0.12)
                                } else {
                                    rgba(255, 255, 255, 0.09)
                                }
                            } else if is_light {
                                rgba(0, 0, 0, 0.06)
                            } else {
                                rgba(255, 255, 255, 0.04)
                            };
                            b.push_solid(
                                format!("shortcut-item-bg-{id}"),
                                z,
                                rrect,
                                row_bg,
                                [9.0; 4],
                                1.0,
                                row_br,
                                Some(sc_clip),
                            );

                            let disp_combo = if is_recording {
                                state
                                    .recording_shortcut_preview
                                    .clone()
                                    .unwrap_or_else(|| "Press key...".to_string())
                            } else {
                                format_combo_for_display(combo)
                            };
                            let combo_w = measure_text_width(
                                &disp_combo,
                                FontRole::Mono,
                                11.5,
                                600,
                                0.0,
                                state.font_config,
                            );
                            let key_w = (combo_w + 20.0).clamp(78.0, 148.0);
                            let reset_one = RectPx::new(
                                rrect.x + rrect.width - 32.0,
                                sy + 5.0,
                                24.0,
                                24.0,
                            );
                            let key_r = RectPx::new(
                                reset_one.x - 6.0 - key_w,
                                sy + 4.0,
                                key_w,
                                26.0,
                            );

                            let mut lbl_x = rrect.x + 8.0;
                            if is_customized {
                                b.push_solid(
                                    format!("shortcut-mod-dot-{id}"),
                                    z,
                                    RectPx::new(lbl_x, sy + 14.0, 6.0, 6.0),
                                    theme.accent,
                                    [3.0; 4],
                                    0.0,
                                    [0.0; 4],
                                    Some(sc_clip),
                                );
                                lbl_x += 13.0;
                            }
                            let lbl_max_w = (key_r.x - 10.0 - lbl_x).max(40.0);
                            b.push_text(
                                format!("shortcut-label-{id}"),
                                z,
                                RectPx::new(lbl_x, sy + 7.5, lbl_max_w, 19.0),
                                (*label).to_string(),
                                FontRole::Ui,
                                12.5,
                                500,
                                theme.text_primary,
                                TextAlign::Left,
                                Some(sc_clip),
                            );

                            let key_bg = if is_recording {
                                theme.accent_dim
                            } else if is_light {
                                [1.0; 4]
                            } else {
                                rgba(255, 255, 255, 0.06)
                            };
                            let key_br = if is_recording {
                                theme.accent
                            } else if is_light {
                                rgba(0, 0, 0, 0.16)
                            } else {
                                rgba(255, 255, 255, 0.14)
                            };
                            let shortcut_key_cp = b.checkpoint();
                            b.push_solid(
                                format!("shortcut-key-bg-{id}"),
                                z,
                                key_r,
                                key_bg,
                                [7.0; 4],
                                if is_unbound && !is_recording {
                                    0.0
                                } else {
                                    1.0
                                },
                                key_br,
                                Some(sc_clip),
                            );
                            if is_unbound && !is_recording {
                                let dcol = if is_light {
                                    rgba(0, 0, 0, 0.20)
                                } else {
                                    rgba(255, 255, 255, 0.18)
                                };
                                let mut dx = key_r.x + 4.0;
                                let mut di = 0u32;
                                while dx + 3.0 < key_r.x + key_r.width - 4.0 {
                                    let seg = 4.0_f32.min(key_r.x + key_r.width - 4.0 - dx);
                                    b.push_solid(
                                        format!("sc-ub-t-{id}-{di}"),
                                        z,
                                        RectPx::new(dx, key_r.y, seg, 1.0),
                                        dcol,
                                        [0.0; 4],
                                        0.0,
                                        [0.0; 4],
                                        Some(sc_clip),
                                    );
                                    b.push_solid(
                                        format!("sc-ub-b-{id}-{di}"),
                                        z,
                                        RectPx::new(
                                            dx,
                                            key_r.y + key_r.height - 2.0,
                                            seg,
                                            2.0,
                                        ),
                                        dcol,
                                        [0.0; 4],
                                        0.0,
                                        [0.0; 4],
                                        Some(sc_clip),
                                    );
                                    dx += 7.0;
                                    di += 1;
                                }
                            } else {
                                // 2px keycap bottom lip (`border-bottom-width: 2px`)
                                b.push_solid(
                                    format!("shortcut-key-lip-{id}"),
                                    z,
                                    RectPx::new(
                                        key_r.x + 4.0,
                                        key_r.y + key_r.height - 2.0,
                                        (key_r.width - 8.0).max(4.0),
                                        1.5,
                                    ),
                                    key_br,
                                    [0.0; 4],
                                    0.0,
                                    [0.0; 4],
                                    Some(sc_clip),
                                );
                            }
                            b.push_text(
                                format!("shortcut-key-lbl-{id}"),
                                z,
                                RectPx::new(
                                    key_r.x + 6.0,
                                    key_r.y + 4.5,
                                    key_r.width - 12.0,
                                    18.0,
                                ),
                                disp_combo,
                                FontRole::Mono,
                                11.5,
                                if is_unbound && !is_recording {
                                    500
                                } else {
                                    600
                                },
                                if is_recording {
                                    [1.0; 4]
                                } else if is_unbound {
                                    if is_light {
                                        rgba(0, 0, 0, 0.4)
                                    } else {
                                        rgba(255, 255, 255, 0.4)
                                    }
                                } else {
                                    theme.text_primary
                                },
                                TextAlign::Center,
                                Some(sc_clip),
                            );
                            b.push_hit_clipped(
                                HitTarget::ShortcutRebind((*id).to_string()),
                                z,
                                RectPx::new(
                                    rrect.x,
                                    rrect.y,
                                    reset_one.x - rrect.x - 2.0,
                                    rrect.height,
                                ),
                                sc_clip,
                                CursorHint::Pointer,
                            );
                            if is_recording {
                                // Electron `.shortcut-key-btn.is-recording` -> shortcutPulse (1.1s).
                                let kf = evaluate_keyframe(
                                    KeyframeId::ShortcutPulse,
                                    (state.anim.elapsed_secs / 1.1).fract(),
                                    state.motion_profile,
                                );
                                b.apply_subtree_anim(
                                    shortcut_key_cp,
                                    key_r.x + key_r.width * 0.5,
                                    key_r.y + key_r.height * 0.5,
                                    kf,
                                    false,
                                );
                            }

                            let reset_alpha = if is_customized { 1.0 } else { 0.22 };
                            b.push_solid(
                                format!("shortcut-reset-bg-{id}"),
                                z,
                                reset_one,
                                if is_light {
                                    rgba(0, 0, 0, 0.04 * reset_alpha)
                                } else {
                                    rgba(255, 255, 255, 0.04 * reset_alpha)
                                },
                                [6.0; 4],
                                1.0,
                                if is_light {
                                    rgba(0, 0, 0, 0.10 * reset_alpha)
                                } else {
                                    rgba(255, 255, 255, 0.08 * reset_alpha)
                                },
                                Some(sc_clip),
                            );
                            let mut icon_col = rgba_f32_to_u8(theme.text_secondary);
                            icon_col[3] =
                                ((icon_col[3] as f32) * reset_alpha).round() as u8;
                            b.push_svg(
                                format!("shortcut-reset-{id}"),
                                z,
                                SvgId::ShortcutRowReset,
                                SvgVariant::Default,
                                RectPx::new(
                                    reset_one.x + 5.0,
                                    reset_one.y + 5.0,
                                    14.0,
                                    14.0,
                                ),
                                icon_col,
                                Some(sc_clip),
                            );
                            if is_customized {
                                b.push_hit_clipped(
                                    HitTarget::ShortcutResetOne((*id).to_string()),
                                    z,
                                    reset_one,
                                    sc_clip,
                                    CursorHint::Pointer,
                                );
                            }
                        }
                        let _ = idx_in_cat;
                        sy += 38.0;
                    }
                    sy -= 4.0;
                }

                if max_sc_scroll > 0.5 {
                    let track_r = RectPx::new(
                        sc_box.x + sc_box.width - 5.0,
                        sc_box.y + 2.0,
                        5.0,
                        (sc_box.height - 4.0).max(20.0),
                    );
                    let thumb_h = ((sc_viewport_h / sc_list_h) * track_r.height)
                        .clamp(24.0, track_r.height);
                    let thumb_y = track_r.y
                        + (sc_scroll / max_sc_scroll) * (track_r.height - thumb_h);
                    b.push_solid(
                        "shortcut-scroll-thumb",
                        z,
                        RectPx::new(track_r.x, thumb_y, 5.0, thumb_h),
                        if is_light {
                            rgba(0, 0, 0, 0.18)
                        } else {
                            rgba(255, 255, 255, 0.16)
                        },
                        [2.5; 4],
                        0.0,
                        [0.0; 4],
                        Some(sc_clip),
                    );
                }
            }
        }
    }
    cursor_y = sc_card_y + sc_card_h + 14.0;

    {
        // 5. STREAMING ENGINE (yt-dlp) & YOUTUBE ACCOUNT
        let st_card_y = cursor_y;
        let yt_card_h = if state.youtube_extras_enabled {
            188.0
        } else {
            153.0
        };
        let st_card_h = settings_streaming_card_height(state);
        let _ = yt_card_h;
        if is_visible(st_card_y, st_card_h) {
            b.push_solid(
                "settings-streaming-card",
                z,
                RectPx::new(content_x, st_card_y, content_w, st_card_h),
                s_card_bg,
                [14.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            b.push_text(
                "settings-hdr-streaming",
                z,
                RectPx::new(content_x + 16.0, st_card_y + 14.0, 220.0, 16.0),
                "STREAMING ENGINE (YT-DLP)",
                FontRole::Ui,
                11.0,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            if state.youtube_extras_enabled {
                let pot_txt = if state.youtube_pot_active {
                    "POT: Active"
                } else {
                    "POT: Inactive"
                };
                let pot_w = (measure_text_width(
                    pot_txt,
                    FontRole::Ui,
                    10.5,
                    600,
                    0.0,
                    state.font_config,
                ) + 18.0)
                    .clamp(82.0, 130.0);
                let pot_r = RectPx::new(
                    content_x + content_w - 16.0 - pot_w,
                    st_card_y + 11.0,
                    pot_w,
                    20.0,
                );
                b.push_solid(
                    "ytdlp-pot-badge",
                    z,
                    pot_r,
                    if state.youtube_pot_active {
                        if is_light {
                            rgba(21, 128, 61, 0.12)
                        } else {
                            rgba(34, 197, 94, 0.12)
                        }
                    } else {
                        pill_idle_bg
                    },
                    [10.0; 4],
                    1.0,
                    if state.youtube_pot_active {
                        if is_light {
                            rgba(21, 128, 61, 0.38)
                        } else {
                            rgba(34, 197, 94, 0.30)
                        }
                    } else {
                        pill_idle_border
                    },
                    Some(body_clip),
                );
                b.push_text(
                    "ytdlp-pot-lbl",
                    z,
                    RectPx::new(pot_r.x + 6.0, pot_r.y + 3.0, pot_r.width - 12.0, 14.0),
                    pot_txt,
                    FontRole::Ui,
                    10.5,
                    600,
                    if state.youtube_pot_active {
                        theme.ytdlp_ok
                    } else {
                        theme.text_tertiary
                    },
                    TextAlign::Center,
                    Some(body_clip),
                );
            }
            // Row 1: Engine Version
            let r_ver_y = st_card_y + 42.0;
            b.push_text(
                "ytdlp-ver-lbl",
                z,
                RectPx::new(content_x + 16.0, r_ver_y + 3.0, 140.0, 18.0),
                "Engine Version",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let ver_txt = if state.ytdlp_version.trim().is_empty() {
                "Bundled"
            } else {
                state.ytdlp_version.as_str()
            };
            let ver_w = (measure_text_width(
                ver_txt,
                FontRole::Mono,
                11.0,
                600,
                0.0,
                state.font_config,
            ) + 20.0)
                .clamp(84.0, 170.0);
            let ver_badge_r =
                RectPx::new(content_x + content_w - 16.0 - ver_w, r_ver_y, ver_w, 24.0);
            b.push_solid(
                "ytdlp-ver-badge",
                z,
                ver_badge_r,
                pill_idle_bg,
                [7.0; 4],
                1.0,
                pill_idle_border,
                Some(body_clip),
            );
            b.push_text(
                "ytdlp-ver-val",
                z,
                RectPx::new(
                    ver_badge_r.x + 6.0,
                    ver_badge_r.y + 4.0,
                    ver_badge_r.width - 12.0,
                    16.0,
                ),
                ver_txt,
                FontRole::Mono,
                11.0,
                600,
                theme.text_secondary,
                TextAlign::Center,
                Some(body_clip),
            );

            // Row 2: Status
            let r_st_y = st_card_y + 74.0;
            let st_lower = state.ytdlp_status_text.to_ascii_lowercase();
            let ytdlp_status_color = if state.ytdlp_update_available {
                theme.ytdlp_info
            } else if st_lower.contains("fail")
                || st_lower.contains("error")
                || st_lower.contains("not found")
                || st_lower.contains("missing")
            {
                theme.ytdlp_error
            } else if st_lower.contains("checking")
                || st_lower.contains("updating")
                || st_lower.contains("downloading")
            {
                theme.ytdlp_pending
            } else {
                theme.ytdlp_ok
            };
            b.push_text(
                "ytdlp-st-lbl",
                z,
                RectPx::new(content_x + 16.0, r_st_y + 2.0, 90.0, 18.0),
                "Status",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            b.push_text(
                "ytdlp-status",
                z,
                RectPx::new(content_x + 116.0, r_st_y + 2.0, content_w - 132.0, 18.0),
                state.ytdlp_status_text.clone(),
                FontRole::Ui,
                12.0,
                500,
                ytdlp_status_color,
                TextAlign::Right,
                Some(body_clip),
            );

            // Row 3: Actions
            let r_act_y = st_card_y + 106.0;
            b.push_text(
                "ytdlp-act-lbl",
                z,
                RectPx::new(content_x + 16.0, r_act_y + 4.0, 90.0, 18.0),
                "Actions",
                FontRole::Ui,
                13.0,
                500,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            let check_lbl = if state.ytdlp_checking {
                "Checking..."
            } else {
                "Check for Updates"
            };
            let check_disabled = state.ytdlp_checking || state.ytdlp_updating;
            if state.ytdlp_update_available || state.ytdlp_updating {
                let upd_label = if state.ytdlp_updating {
                    "Updating...".to_string()
                } else if let Some(latest) = &state.ytdlp_latest_version {
                    let clean = latest.strip_prefix('v').unwrap_or(latest.as_str());
                    format!("Update to v{clean}")
                } else {
                    "Update Engine".to_string()
                };
                let upd_w = (measure_text_width(
                    &upd_label,
                    FontRole::Ui,
                    12.0,
                    600,
                    0.0,
                    state.font_config,
                ) + 22.0)
                    .clamp(106.0, 168.0);
                let upd_x = content_x + content_w - 16.0 - upd_w;
                draw_action_btn_opt(
                    b,
                    "ytdlp-check-btn",
                    RectPx::new(upd_x - 134.0, r_act_y, 128.0, 27.0),
                    check_lbl,
                    HitTarget::YtdlpCheckUpdate,
                    false,
                    check_disabled,
                );
                draw_action_btn_opt(
                    b,
                    "ytdlp-update-btn",
                    RectPx::new(upd_x, r_act_y, upd_w, 27.0),
                    &upd_label,
                    HitTarget::YtdlpPerformUpdate,
                    false,
                    state.ytdlp_updating,
                );
            } else {
                draw_action_btn_opt(
                    b,
                    "ytdlp-check-btn",
                    RectPx::new(content_x + content_w - 144.0, r_act_y, 128.0, 27.0),
                    check_lbl,
                    HitTarget::YtdlpCheckUpdate,
                    false,
                    check_disabled,
                );
            }

            // Dedicated YouTube Obsidian Card (`.yt-cookies-card`)
            let yt_card = RectPx::new(
                content_x + 14.0,
                st_card_y + 144.0,
                content_w - 28.0,
                yt_card_h,
            );
            let yt_bg = match state.theme {
                ThemeMode::Oled => [0.0, 0.0, 0.0, 1.0],
                ThemeMode::Light => rgba(0, 0, 0, 0.02),
                ThemeMode::Dark => rgba(255, 255, 255, 0.025),
            };
            let yt_br = match state.theme {
                ThemeMode::Oled => rgba(255, 255, 255, 0.10),
                ThemeMode::Light => rgba(0, 0, 0, 0.08),
                ThemeMode::Dark => rgba(255, 255, 255, 0.07),
            };
            b.push_solid(
                "yt-obsidian-card",
                z,
                yt_card,
                yt_bg,
                [12.0; 4],
                1.0,
                yt_br,
                Some(body_clip),
            );

            let badge_r = RectPx::new(yt_card.x + 15.0, yt_card.y + 13.0, 32.0, 32.0);
            b.push_solid(
                "yt-icon-badge",
                z,
                badge_r,
                match state.theme {
                    ThemeMode::Oled => rgba8(0x08, 0x08, 0x08, 255),
                    ThemeMode::Light => rgba(0, 0, 0, 0.035),
                    ThemeMode::Dark => rgba(255, 255, 255, 0.04),
                },
                [9.0; 4],
                1.0,
                if is_light {
                    rgba(0, 0, 0, 0.08)
                } else {
                    rgba(255, 255, 255, 0.08)
                },
                Some(body_clip),
            );
            b.push_svg(
                "yt-cookies-logo",
                z,
                SvgId::SettingsYoutubeLogo,
                SvgVariant::Default,
                RectPx::new(badge_r.x + 5.0, badge_r.y + 8.0, 22.0, 16.0),
                rgba_f32_to_u8(theme.accent),
                Some(body_clip),
            );
            b.push_text(
                "yt-account-title",
                z,
                RectPx::new(badge_r.x + 43.0, yt_card.y + 12.0, 160.0, 18.0),
                "YouTube Account",
                FontRole::Display,
                13.0,
                600,
                theme.text_primary,
                TextAlign::Left,
                Some(body_clip),
            );
            b.push_text(
                "yt-account-subtitle",
                z,
                RectPx::new(badge_r.x + 43.0, yt_card.y + 30.0, 170.0, 15.0),
                "Authentication & Cookies",
                FontRole::Ui,
                11.0,
                400,
                theme.text_tertiary,
                TextAlign::Left,
                Some(body_clip),
            );
            let status_r = RectPx::new(
                yt_card.x + yt_card.width - 118.0,
                yt_card.y + 16.0,
                104.0,
                22.0,
            );
            b.push_solid(
                "yt-status-pill",
                z,
                status_r,
                if state.youtube_signed_in {
                    if is_light {
                        rgba(21, 128, 61, 0.12)
                    } else {
                        rgba(34, 197, 94, 0.12)
                    }
                } else if is_light {
                    rgba(0, 0, 0, 0.04)
                } else {
                    rgba(255, 255, 255, 0.035)
                },
                [11.0; 4],
                1.0,
                if state.youtube_signed_in {
                    if is_light {
                        rgba(21, 128, 61, 0.38)
                    } else {
                        rgba(34, 197, 94, 0.30)
                    }
                } else if is_light {
                    rgba(0, 0, 0, 0.10)
                } else {
                    rgba(255, 255, 255, 0.08)
                },
                Some(body_clip),
            );
            let yt_dot_cp = b.checkpoint();
            b.push_solid(
                "yt-status-dot",
                z,
                RectPx::new(status_r.x + 10.0, status_r.y + 8.0, 6.0, 6.0),
                if state.youtube_signed_in {
                    theme.ytdlp_ok
                } else {
                    theme.text_tertiary
                },
                [3.0; 4],
                0.0,
                [0.0; 4],
                Some(body_clip),
            );
            if state.youtube_signed_in {
                // Electron `.yt-badge-connected .yt-status-dot` -> yt-pulse (2s).
                let kf = evaluate_keyframe(
                    KeyframeId::YtPulse,
                    (state.anim.elapsed_secs / 2.0).fract(),
                    state.motion_profile,
                );
                b.apply_subtree_anim(
                    yt_dot_cp,
                    status_r.x + 13.0,
                    status_r.y + 11.0,
                    kf,
                    false,
                );
            }
            b.push_text(
                "yt-status-lbl",
                z,
                RectPx::new(
                    status_r.x + 18.0,
                    status_r.y + 3.0,
                    status_r.width - 22.0,
                    16.0,
                ),
                if state.youtube_signed_in {
                    "Signed in"
                } else {
                    "Not signed in"
                },
                FontRole::Ui,
                11.0,
                500,
                if state.youtube_signed_in {
                    theme.ytdlp_ok
                } else {
                    theme.text_secondary
                },
                TextAlign::Center,
                Some(body_clip),
            );
            b.push_text_wrapped(
                "yt-account-hint",
                z,
                RectPx::new(yt_card.x + 15.0, yt_card.y + 54.0, yt_card.width - 30.0, 44.0),
                if state.youtube_signed_in {
                    "Signed in to YouTube. Authenticated session enables 4K streams, age-restricted videos, and prevents bot-detection throttling."
                } else {
                    "Click \"Sign in to YouTube\" to authenticate via a clean browser window. Session cookies sync automatically for 4K and restricted streams."
                },
                FontRole::Ui, 11.5, 400, theme.text_secondary, TextAlign::Left, Some(body_clip),
            );
            if state.youtube_signed_in {
                let hw = (yt_card.width - 38.0) * 0.5;
                draw_action_btn_opt(
                    b,
                    "yt-switch-btn",
                    RectPx::new(yt_card.x + 15.0, yt_card.y + 108.0, hw, 30.0),
                    if state.youtube_auth_in_flight {
                        "Signing in..."
                    } else {
                        "Switch Account"
                    },
                    HitTarget::YoutubeSwitchAccount,
                    false,
                    state.youtube_auth_in_flight,
                );
                draw_action_btn(
                    b,
                    "yt-signout-btn",
                    RectPx::new(yt_card.x + 23.0 + hw, yt_card.y + 108.0, hw, 30.0),
                    "Sign Out",
                    HitTarget::YoutubeSignOut,
                    true,
                );
            } else {
                let signin_r = RectPx::new(
                    yt_card.x + 15.0,
                    yt_card.y + 108.0,
                    yt_card.width - 30.0,
                    30.0,
                );
                let signin_bg = if state.youtube_auth_in_flight {
                    with_alpha(theme.accent, 0.45)
                } else {
                    theme.accent
                };
                b.push_solid(
                    "yt-signin-bg",
                    z,
                    signin_r,
                    signin_bg,
                    [8.0; 4],
                    0.0,
                    [0.0; 4],
                    Some(body_clip),
                );
                b.push_text(
                    "yt-signin-lbl",
                    z,
                    RectPx::new(signin_r.x, signin_r.y + 6.0, signin_r.width, 18.0),
                    if state.youtube_auth_in_flight {
                        "Signing in..."
                    } else {
                        "Sign in to YouTube"
                    },
                    FontRole::Ui,
                    12.0,
                    700,
                    if state.youtube_auth_in_flight {
                        [1.0, 1.0, 1.0, 0.72]
                    } else {
                        [1.0; 4]
                    },
                    TextAlign::Center,
                    Some(body_clip),
                );
                if !state.youtube_auth_in_flight {
                    b.push_hit(HitTarget::YoutubeSignIn, z, signin_r, CursorHint::Pointer);
                }
            }
            if state.youtube_extras_enabled {
                let optb_w = (yt_card.width - 38.0) * 0.5;
                let import_r =
                    RectPx::new(yt_card.x + 15.0, yt_card.y + 146.0, optb_w, 27.0);
                draw_action_btn_opt(
                    b,
                    "yt-import-browser-btn",
                    import_r,
                    if state.youtube_import_in_flight {
                        "Importing..."
                    } else {
                        "Import Browser Cookies"
                    },
                    HitTarget::YoutubeImportBrowserCookies,
                    false,
                    state.youtube_import_in_flight,
                );
                draw_action_btn(
                    b,
                    "yt-import-file-btn",
                    RectPx::new(yt_card.x + 23.0 + optb_w, yt_card.y + 146.0, optb_w, 27.0),
                    "Import cookies.txt",
                    HitTarget::YoutubeImportCookiesFile,
                    false,
                );
            }
        }
        cursor_y = st_card_y + st_card_h + 14.0;

        // 6. PLAYER ACTIONS (5 full-width stacked `.settings-action-btn` items)
        let pa_card_y = cursor_y;
        let pa_card_h = 250.0;
        if is_visible(pa_card_y, pa_card_h) {
            b.push_solid(
                "settings-actions-card",
                z,
                RectPx::new(content_x, pa_card_y, content_w, pa_card_h),
                s_card_bg,
                [14.0; 4],
                1.0,
                s_card_br,
                Some(body_clip),
            );
            b.push_text(
                "settings-hdr-actions",
                z,
                RectPx::new(content_x + 16.0, pa_card_y + 14.0, 180.0, 16.0),
                "PLAYER ACTIONS",
                FontRole::Ui,
                11.0,
                700,
                theme.text_secondary,
                TextAlign::Left,
                Some(body_clip),
            );
            let list_x = content_x + 16.0;
            let list_w = content_w - 32.0;
            let actions = [
                ("pa-open-file", "Open File", HitTarget::OpenFile, false),
                (
                    "pa-open-multi",
                    "Open Multiple Files",
                    HitTarget::SettingsOpenMultiple,
                    false,
                ),
                (
                    "pa-open-folder",
                    "Open Folder",
                    HitTarget::SettingsOpenFolder,
                    false,
                ),
                (
                    "pa-open-stream",
                    "Open Network Stream",
                    HitTarget::OpenLink,
                    false,
                ),
                ("pa-quit", "Quit Player", HitTarget::SettingsQuit, true),
            ];
            for (idx, (aid, alabel, atarget, danger)) in actions.into_iter().enumerate() {
                let by = pa_card_y + 42.0 + (idx as f32) * 39.0;
                let rect = RectPx::new(list_x, by, list_w, 32.0);
                let hovered = b.is_hovered(atarget.clone());
                let (bg, br, fg) = if danger {
                    (
                        if hovered {
                            if is_light {
                                rgba(185, 28, 28, 0.14)
                            } else {
                                rgba(255, 74, 74, 0.14)
                            }
                        } else if is_light {
                            rgba(185, 28, 28, 0.06)
                        } else {
                            rgba(255, 74, 74, 0.05)
                        },
                        if is_light {
                            rgba(185, 28, 28, 0.32)
                        } else {
                            rgba(255, 74, 74, 0.25)
                        },
                        if is_light {
                            theme.ytdlp_error
                        } else {
                            rgba8(0xff, 0x4a, 0x4a, 255)
                        },
                    )
                } else {
                    (
                        if hovered {
                            if is_light {
                                rgba(0, 0, 0, 0.08)
                            } else {
                                rgba(255, 255, 255, 0.08)
                            }
                        } else if is_light {
                            rgba(0, 0, 0, 0.035)
                        } else {
                            rgba(255, 255, 255, 0.035)
                        },
                        if hovered {
                            if is_light {
                                rgba(0, 0, 0, 0.16)
                            } else {
                                rgba(255, 255, 255, 0.18)
                            }
                        } else if is_light {
                            rgba(0, 0, 0, 0.07)
                        } else {
                            rgba(255, 255, 255, 0.07)
                        },
                        if hovered {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        },
                    )
                };
                b.push_solid(
                    format!("{aid}-bg"),
                    z,
                    rect,
                    bg,
                    [10.0; 4],
                    1.0,
                    br,
                    Some(body_clip),
                );
                b.push_text(
                    format!("{aid}-lbl"),
                    z,
                    RectPx::new(rect.x + 12.0, rect.y + 7.0, rect.width - 24.0, 18.0),
                    alabel,
                    FontRole::Ui,
                    12.5,
                    500,
                    fg,
                    TextAlign::Left,
                    Some(body_clip),
                );
                b.push_hit(atarget, z, rect, CursorHint::Pointer);
            }
        }
    }
    b.clip_hits_since(settings_hits_start, body_clip);
    if max_settings_scroll > 0.5 {
        let track_h_sb = (body_clip.height - 8.0).max(20.0);
        let thumb_h =
            ((body_clip.height / total_settings_h) * track_h_sb).clamp(24.0, track_h_sb);
        let thumb_y =
            body_clip.y + 4.0 + (scroll_y / max_settings_scroll) * (track_h_sb - thumb_h);
        b.push_solid(
            "settings-scroll-thumb",
            z + 1,
            RectPx::new(panel_rect.x + panel_rect.width - 7.0, thumb_y, 4.0, thumb_h),
            if is_light {
                rgba(0, 0, 0, 0.22)
            } else {
                rgba(255, 255, 255, 0.20)
            },
            [2.0; 4],
            0.0,
            [0.0; 4],
            Some(body_clip),
        );
    }
}
