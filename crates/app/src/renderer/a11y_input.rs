use super::*;

pub fn scale_a11y_tree_for_window(tree: &accesskit::TreeUpdate, dpr: f64) -> accesskit::TreeUpdate {
    let mut scaled = tree.clone();
    if dpr.is_finite() && (dpr - 1.0).abs() > 1e-3 && dpr > 0.0 {
        for (_, node) in &mut scaled.nodes {
            if let Some(b) = node.bounds() {
                node.set_bounds(accesskit::Rect {
                    x0: b.x0 * dpr,
                    y0: b.y0 * dpr,
                    x1: b.x1 * dpr,
                    y1: b.y1 * dpr,
                });
            }
        }
    }
    scaled
}

/// Resolves an AccessKit `NodeId` back to its backing UI [`HitTarget`] via matching `bounds`.
pub fn find_hit_target_for_accesskit_node(
    frame: &UiFrameOutput,
    node_id: accesskit::NodeId,
) -> Option<HitTarget> {
    let (_, node) = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(id, _)| *id == node_id)?;
    let b = node.bounds()?;
    let cx = ((b.x0 + b.x1) * 0.5) as f32;
    let cy = ((b.y0 + b.y1) * 0.5) as f32;

    if let Some(exact) = frame.hit_regions.iter().find(|r| {
        r.clipped_rect().is_some_and(|vis| {
            (vis.x as f64 - b.x0).abs() < 0.5
                && (vis.y as f64 - b.y0).abs() < 0.5
                && ((vis.x + vis.width) as f64 - b.x1).abs() < 0.5
                && ((vis.y + vis.height) as f64 - b.y1).abs() < 0.5
        })
    }) {
        return Some(exact.target.clone());
    }

    frame
        .hit_regions
        .iter()
        .filter(|r| r.contains(cx, cy))
        .max_by_key(|r| r.z_index)
        .map(|r| r.target.clone())
}

/// Dispatches an AccessKit `ActionRequest` against `MediaBridge` and `InputController`.
pub fn dispatch_accesskit_request(
    bridge: &mut MediaBridge,
    input: &mut InputController,
    frame: &UiFrameOutput,
    req: &ActionRequest,
) -> bool {
    let Some(target) = find_hit_target_for_accesskit_node(frame, req.target_node) else {
        return false;
    };

    match req.action {
        Action::Focus => {
            match target {
                HitTarget::PlaylistSearch => {
                    bridge.set_focused_input(Some(FocusedTextField::PlaylistSearch));
                }
                HitTarget::NetworkStreamInput => {
                    bridge.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
                }
                HitTarget::ShortcutSearch => {
                    bridge.set_focused_input(Some(FocusedTextField::ShortcutSearch));
                }
                _ => {
                    bridge.set_focused_input(None);
                }
            }
            bridge.ui.focused_target = Some(target);
            bridge.ui.focus_visible = true;
            true
        }
        Action::Click => {
            bridge.handle_hit_target(&target);
            if matches!(
                target,
                HitTarget::ShortcutResetOne(_) | HitTarget::ShortcutResetAll
            ) {
                input
                    .shortcuts
                    .apply_custom_shortcuts(&bridge.ui.custom_shortcuts);
            } else if matches!(
                target,
                HitTarget::SettingsMouseScreenshotSelect | HitTarget::DropdownOption(_)
            ) {
                input
                    .shortcuts
                    .set_screenshot_mouse_button(bridge.ui.screenshot_mouse_button);
            }
            true
        }
        Action::SetValue => match req.data.as_ref() {
            Some(ActionData::NumericValue(v)) => match target {
                HitTarget::ProgressSeek => {
                    bridge.ui.current_secs = v.clamp(0.0, bridge.ui.duration_secs.max(1.0));
                    if let Some(mpv) = &bridge.mpv {
                        let _ = mpv.seek(bridge.ui.current_secs, "absolute");
                    }
                    true
                }
                HitTarget::VolumeSlider => {
                    let max_vol = if bridge.ui.volume_boost_enabled {
                        200.0
                    } else {
                        100.0
                    };
                    bridge.set_volume_pct(v.round().clamp(0.0, max_vol) as u32);
                    true
                }
                HitTarget::EqBandSlider(idx) => {
                    bridge.set_eq_band(idx, *v);
                    true
                }
                HitTarget::SpeedSlider => {
                    bridge.set_speed(*v);
                    true
                }
                HitTarget::SubDelaySlider => {
                    bridge.set_subtitle_delay(*v);
                    true
                }
                HitTarget::SubtitleFontSizeSlider => {
                    bridge.set_subtitle_font_size(v.round().clamp(12.0, 96.0) as u32);
                    true
                }
                HitTarget::SubtitleBgOpacitySlider => {
                    bridge.set_subtitle_bg_opacity((v / 100.0).clamp(0.0, 1.0));
                    true
                }
                HitTarget::BgControlInput(ref id) => bridge.set_bg_control_value(id, *v as f32),
                HitTarget::ColorPickerChannel(ch) => {
                    let rx = if ch == 0 {
                        ((*v as f32) / 360.0).clamp(0.0, 1.0)
                    } else {
                        ((*v as f32) / 255.0).clamp(0.0, 1.0)
                    };
                    bridge.apply_color_picker_channel(ch, rx);
                    true
                }
                _ => false,
            },
            Some(ActionData::Value(text)) => match target {
                HitTarget::PlaylistSearch => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::PlaylistSearch, text);
                    bridge.playlist.search_query = bridge.ui.playlist.search_query.clone();
                    true
                }
                HitTarget::NetworkStreamInput => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::NetworkStreamUrl, text);
                    true
                }
                HitTarget::ShortcutSearch => {
                    bridge
                        .ui
                        .text_field_set(FocusedTextField::ShortcutSearch, text);
                    true
                }
                _ => false,
            },
            _ => false,
        },
        Action::Increment | Action::Decrement => {
            let dir = if req.action == Action::Increment {
                1.0
            } else {
                -1.0
            };
            match target {
                HitTarget::ProgressSeek => {
                    bridge.seek_relative(dir * (bridge.ui.seek_step_secs as f64));
                    true
                }
                HitTarget::VolumeSlider => {
                    bridge.adjust_volume((dir as i32) * 5);
                    true
                }
                HitTarget::EqBandSlider(idx) => {
                    let cur = bridge.equalizer.bands.get(idx).copied().unwrap_or(0.0);
                    bridge.set_eq_band(idx, cur + dir * 0.5);
                    true
                }
                HitTarget::SpeedSlider => {
                    bridge.set_speed(bridge.ui.speed + dir * 0.25);
                    true
                }
                HitTarget::SubDelaySlider => {
                    bridge.adjust_subtitle_delay(dir * 0.1);
                    true
                }
                HitTarget::SubtitleFontSizeSlider => {
                    let next =
                        (bridge.ui.subtitle_font_size as i32 + dir as i32).clamp(12, 96) as u32;
                    bridge.set_subtitle_font_size(next);
                    true
                }
                HitTarget::SubtitleBgOpacitySlider => {
                    let next = (bridge.subtitle_style.bg_opacity + dir * 0.05).clamp(0.0, 1.0);
                    bridge.set_subtitle_bg_opacity(next);
                    true
                }
                HitTarget::BgControlInput(ref id) => {
                    if let Some(desc) = BG_CONTROLS_CATALOG.iter().find(|c| c.id == id) {
                        if let BgControlInputType::Range { step, .. } = desc.input_type {
                            let st = step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                            if let Some(cur) = bridge.current_bg_control_range_value(id) {
                                return bridge.set_bg_control_value(id, cur + (dir as f32) * st);
                            }
                        }
                    }
                    false
                }
                HitTarget::ColorPickerChannel(ch) => {
                    if ch == 0 {
                        let next_h =
                            (bridge.ui.color_picker_hue + (dir as f32) * 5.0).clamp(0.0, 360.0);
                        bridge.apply_color_picker_channel(0, next_h / 360.0);
                    } else {
                        let rgb = bridge.current_color_picker_rgb();
                        let idx = (ch - 1).min(2) as usize;
                        let next_c =
                            ((rgb[idx] * 255.0).round() + (dir as f32) * 5.0).clamp(0.0, 255.0);
                        bridge.apply_color_picker_channel(ch, next_c / 255.0);
                    }
                    true
                }
                _ => false,
            }
        }
        _ => false,
    }
}

fn rects_overlap(a: DipRect, b: DipRect) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

pub(super) fn sync_hit_test_regions(subclass: &WindowSubclass, frame: &UiFrameOutput) {
    let is_fullscreen = subclass.is_fullscreen();
    let is_mini_player = subclass.is_mini_player();
    let mut max_rect_with_z: Option<(i32, DipRect)> = None;
    let mut drag_rect_with_z: Option<(i32, DipRect)> = None;
    let mut prioritized_exclusions: Vec<(i32, DipRect)> = Vec::new();
    let mut has_blocking_overlay = false;

    for region in &frame.hit_regions {
        let Some(vis_rect) = region.clipped_rect() else {
            continue;
        };
        let dr = DipRect::new(
            vis_rect.x.round() as i32,
            vis_rect.y.round() as i32,
            vis_rect.width.round() as i32,
            vis_rect.height.round() as i32,
        );
        match region.target {
            HitTarget::TitlebarMaximize => max_rect_with_z = Some((region.z_index, dr)),
            HitTarget::TitlebarDrag => drag_rect_with_z = Some((region.z_index, dr)),
            HitTarget::TitlebarMinimize | HitTarget::TitlebarClose => {
                prioritized_exclusions.push((region.z_index, dr));
            }
            HitTarget::ModalBackdrop
            | HitTarget::DropdownBackdrop
            | HitTarget::CarouselClose
            | HitTarget::CarouselConfirm => {
                has_blocking_overlay = true;
                if is_mini_player || vis_rect.y < 40.0 {
                    prioritized_exclusions.push((region.z_index, dr));
                }
            }
            _ => {
                if is_mini_player || vis_rect.y < 40.0 {
                    prioritized_exclusions.push((region.z_index, dr));
                }
            }
        }
    }

    if is_mini_player {
        // Keep mini-player interior as HTCLIENT so WM_MOUSEMOVE / winit CursorMoved always
        // fires on hover to wake the PiP controls; dragging is handled via `window.drag_window()`.
        drag_rect_with_z = None;
    }

    // Sort highest Z-index first so RecordingStopClip (Z=2501) and modals are never starved.
    prioritized_exclusions.sort_by_key(|a| std::cmp::Reverse(a.0));

    // Keep maximize button hit-testing enabled whenever no higher-Z control (e.g.
    // RecordingStopClip Z=2501) covers it — `ModalBackdrop` starts below the 36px titlebar
    // across Dark, OLED, and Light so window controls remain consistently usable (`AUD-09`).
    let max_rect = max_rect_with_z.and_then(|(max_z, mr)| {
        let occluded = prioritized_exclusions
            .iter()
            .any(|(ez, er)| *ez > max_z && rects_overlap(mr, *er));
        (!occluded).then_some(mr)
    });

    let drag_rect = if is_fullscreen || has_blocking_overlay {
        None
    } else {
        drag_rect_with_z.map(|(_, dr)| dr)
    };

    let exclusions: Vec<DipRect> = prioritized_exclusions.into_iter().map(|(_, r)| r).collect();
    subclass.set_maximize_button_rect(max_rect);
    subclass.set_titlebar_drag_rect(drag_rect);
    subclass.set_hit_test_exclusions(exclusions);
}

pub(super) fn map_mouse_button(btn: MouseButton) -> Option<i32> {
    match btn {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Back => Some(3),
        MouseButton::Forward => Some(4),
        _ => None,
    }
}

/// Maps `winit::keyboard::KeyCode` to Web `KeyboardEvent.code` strings used by `ShortcutManager`.
pub fn map_key_code(code: KeyCode) -> &'static str {
    match code {
        KeyCode::Space => "Space",
        KeyCode::Enter => "Enter",
        KeyCode::Escape => "Escape",
        KeyCode::Tab => "Tab",
        KeyCode::Backspace => "Backspace",
        KeyCode::Delete => "Delete",
        KeyCode::Insert => "Insert",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PageUp",
        KeyCode::PageDown => "PageDown",
        KeyCode::ArrowLeft => "ArrowLeft",
        KeyCode::ArrowRight => "ArrowRight",
        KeyCode::ArrowUp => "ArrowUp",
        KeyCode::ArrowDown => "ArrowDown",
        KeyCode::KeyA => "KeyA",
        KeyCode::KeyB => "KeyB",
        KeyCode::KeyC => "KeyC",
        KeyCode::KeyD => "KeyD",
        KeyCode::KeyE => "KeyE",
        KeyCode::KeyF => "KeyF",
        KeyCode::KeyG => "KeyG",
        KeyCode::KeyH => "KeyH",
        KeyCode::KeyI => "KeyI",
        KeyCode::KeyJ => "KeyJ",
        KeyCode::KeyK => "KeyK",
        KeyCode::KeyL => "KeyL",
        KeyCode::KeyM => "KeyM",
        KeyCode::KeyN => "KeyN",
        KeyCode::KeyO => "KeyO",
        KeyCode::KeyP => "KeyP",
        KeyCode::KeyQ => "KeyQ",
        KeyCode::KeyR => "KeyR",
        KeyCode::KeyS => "KeyS",
        KeyCode::KeyT => "KeyT",
        KeyCode::KeyU => "KeyU",
        KeyCode::KeyV => "KeyV",
        KeyCode::KeyW => "KeyW",
        KeyCode::KeyX => "KeyX",
        KeyCode::KeyY => "KeyY",
        KeyCode::KeyZ => "KeyZ",
        KeyCode::Digit0 => "Digit0",
        KeyCode::Digit1 => "Digit1",
        KeyCode::Digit2 => "Digit2",
        KeyCode::Digit3 => "Digit3",
        KeyCode::Digit4 => "Digit4",
        KeyCode::Digit5 => "Digit5",
        KeyCode::Digit6 => "Digit6",
        KeyCode::Digit7 => "Digit7",
        KeyCode::Digit8 => "Digit8",
        KeyCode::Digit9 => "Digit9",
        KeyCode::Numpad0 => "Numpad0",
        KeyCode::Numpad1 => "Numpad1",
        KeyCode::Numpad2 => "Numpad2",
        KeyCode::Numpad3 => "Numpad3",
        KeyCode::Numpad4 => "Numpad4",
        KeyCode::Numpad5 => "Numpad5",
        KeyCode::Numpad6 => "Numpad6",
        KeyCode::Numpad7 => "Numpad7",
        KeyCode::Numpad8 => "Numpad8",
        KeyCode::Numpad9 => "Numpad9",
        KeyCode::NumpadEnter => "NumpadEnter",
        KeyCode::NumpadAdd => "NumpadAdd",
        KeyCode::NumpadSubtract => "NumpadSubtract",
        KeyCode::NumpadMultiply => "NumpadMultiply",
        KeyCode::NumpadDivide => "NumpadDivide",
        KeyCode::NumpadDecimal => "NumpadDecimal",
        KeyCode::NumpadEqual => "NumpadEqual",
        KeyCode::CapsLock => "CapsLock",
        KeyCode::NumLock => "NumLock",
        KeyCode::ScrollLock => "ScrollLock",
        KeyCode::PrintScreen => "PrintScreen",
        KeyCode::Pause => "Pause",
        KeyCode::ContextMenu => "ContextMenu",
        KeyCode::F1 => "F1",
        KeyCode::F2 => "F2",
        KeyCode::F3 => "F3",
        KeyCode::F4 => "F4",
        KeyCode::F5 => "F5",
        KeyCode::F6 => "F6",
        KeyCode::F7 => "F7",
        KeyCode::F8 => "F8",
        KeyCode::F9 => "F9",
        KeyCode::F10 => "F10",
        KeyCode::F11 => "F11",
        KeyCode::F12 => "F12",
        KeyCode::Period => "Period",
        KeyCode::Comma => "Comma",
        KeyCode::Slash => "Slash",
        KeyCode::Backslash => "Backslash",
        KeyCode::Semicolon => "Semicolon",
        KeyCode::Quote => "Quote",
        KeyCode::Backquote => "Backquote",
        KeyCode::BracketLeft => "BracketLeft",
        KeyCode::BracketRight => "BracketRight",
        KeyCode::Equal => "Equal",
        KeyCode::Minus => "Minus",
        _ => "",
    }
}

fn is_focusable_target(target: &HitTarget) -> bool {
    !matches!(
        target,
        HitTarget::ModalBackdrop
            | HitTarget::ModalPanelSurface
            | HitTarget::DropdownBackdrop
            | HitTarget::PopoverSurface
            | HitTarget::BgAccordionSurface
            | HitTarget::ControlsBarSurface
            | HitTarget::PlaylistSurface
            | HitTarget::PlaylistResizeHandle
            | HitTarget::WelcomeContentSurface
            | HitTarget::VolumeContainerSurface
            | HitTarget::ShortcutScrollArea
            | HitTarget::TitlebarDrag
            | HitTarget::ToastDismiss(_)
            | HitTarget::ToastUpdateNow
            | HitTarget::SinglePreviewOpenFolder
            | HitTarget::CarouselPrev
            | HitTarget::CarouselNext
            | HitTarget::CarouselConfirm
            | HitTarget::CarouselClose
            | HitTarget::RecordingStopClip
            | HitTarget::RecordingOpenFolder
    )
}

pub(super) fn collect_modal_focusables(frame: &UiFrameOutput) -> Vec<HitTarget> {
    let mut focusables = Vec::new();
    for region in &frame.hit_regions {
        if region.z_index >= ZIndex::MODAL_OVERLAY
            && region.z_index < ZIndex::TOAST_CONTAINER
            && is_focusable_target(&region.target)
            && !focusables.contains(&region.target)
        {
            focusables.push(region.target.clone());
        }
    }
    focusables
}

fn collect_non_modal_focusables(frame: &UiFrameOutput) -> Vec<HitTarget> {
    let mut focusables = Vec::new();
    for region in &frame.hit_regions {
        if region.z_index < ZIndex::MODAL_OVERLAY
            && is_focusable_target(&region.target)
            && !focusables.contains(&region.target)
        {
            focusables.push(region.target.clone());
        }
    }
    focusables
}

fn modal_scroll_state_and_max(ui: &UiState) -> Option<(f32, f32)> {
    match ui.active_modal? {
        ModalId::Settings => Some((
            ui.settings_scroll_y,
            hybrid_ui::layout::settings_scroll_max(ui),
        )),
        ModalId::BgSettings => Some((
            ui.bg_settings_scroll_y,
            hybrid_ui::layout::bg_settings_scroll_max(ui),
        )),
        ModalId::Equalizer | ModalId::Speed | ModalId::Subtitles | ModalId::Audio => {
            Some((ui.modal_scroll_y, hybrid_ui::layout::modal_scroll_max(ui)))
        }
        ModalId::NetworkStream | ModalId::NetworkConfirmation => None,
    }
}

fn set_modal_scroll(ui: &mut UiState, next_y: f32) {
    let Some((_, max_scroll)) = modal_scroll_state_and_max(ui) else {
        return;
    };
    let clamped = next_y.clamp(0.0, max_scroll);
    match ui.active_modal {
        Some(ModalId::Settings) => ui.settings_scroll_y = clamped,
        Some(ModalId::BgSettings) => ui.bg_settings_scroll_y = clamped,
        Some(ModalId::Equalizer | ModalId::Speed | ModalId::Subtitles | ModalId::Audio) => {
            ui.modal_scroll_y = clamped;
        }
        _ => {}
    }
}

fn reveal_focused_modal_target(ui: &mut UiState, frame: &UiFrameOutput, target: &HitTarget) {
    if *target == HitTarget::ModalClose {
        return;
    }
    let Some(modal) = ui.active_modal else {
        return;
    };
    let Some((cur_scroll, max_scroll)) = modal_scroll_state_and_max(ui) else {
        return;
    };
    if max_scroll <= 0.5 {
        return;
    }
    let Some(panel) = frame
        .glass_panels
        .iter()
        .find(|g| g.id == format!("modal-{modal:?}"))
    else {
        return;
    };
    let header_h = if modal == ModalId::BgSettings {
        89.0
    } else {
        70.0
    };
    let body_top = panel.glass.y + header_h + 4.0;
    let body_bot = panel.glass.y + panel.glass.height - 8.0;
    if let Some(hit) = frame.hit_regions.iter().find(|h| &h.target == target) {
        if hit.rect.y + hit.rect.height > body_bot {
            let delta = (hit.rect.y + hit.rect.height - body_bot) + 16.0;
            set_modal_scroll(ui, cur_scroll + delta);
        } else if hit.rect.y < body_top {
            let delta = (body_top - hit.rect.y) + 16.0;
            set_modal_scroll(ui, cur_scroll - delta);
        }
    }
}

/// Advances keyboard `Tab` / `Shift+Tab` focus across active modal controls (auto-scrolling
/// scrollable modals past the fold) or across non-modal landmarks when no modal is open (`AUD-06`).
pub(super) fn advance_focus_tab(
    ui_engine: &HybridUi,
    ui: &mut UiState,
    frame: &UiFrameOutput,
    reverse: bool,
) -> Option<HitTarget> {
    if ui.active_modal.is_none() {
        let focusables = collect_non_modal_focusables(frame);
        if focusables.is_empty() {
            return None;
        }
        let cur_idx = ui
            .focused_target
            .as_ref()
            .and_then(|cur| focusables.iter().position(|t| t == cur));
        let next_idx = if reverse {
            match cur_idx {
                Some(0) | None => focusables.len() - 1,
                Some(i) => i - 1,
            }
        } else {
            match cur_idx {
                Some(i) => (i + 1) % focusables.len(),
                None => 0,
            }
        };
        return Some(focusables[next_idx].clone());
    }

    let focusables = collect_modal_focusables(frame);
    if focusables.is_empty() {
        return None;
    }
    let cur_idx = ui
        .focused_target
        .as_ref()
        .and_then(|cur| focusables.iter().position(|t| t == cur));

    if let Some((cur_scroll, max_scroll)) = modal_scroll_state_and_max(ui) {
        if max_scroll > 0.5 {
            let step = (ui.viewport_h * 0.45).clamp(120.0, 260.0);
            if !reverse && cur_idx == Some(focusables.len() - 1) && cur_scroll + 0.5 < max_scroll {
                let mut probe_scroll = cur_scroll;
                while probe_scroll + 0.5 < max_scroll {
                    probe_scroll = (probe_scroll + step).min(max_scroll);
                    set_modal_scroll(ui, probe_scroll);
                    let rebuilt = ui_engine.build_frame(ui);
                    let next_list = collect_modal_focusables(&rebuilt);
                    if let Some(found) = next_list.iter().find(|t| !focusables.contains(t)) {
                        let target = found.clone();
                        reveal_focused_modal_target(ui, &rebuilt, &target);
                        return Some(target);
                    }
                }
                set_modal_scroll(ui, 0.0);
                let rebuilt = ui_engine.build_frame(ui);
                let top_list = collect_modal_focusables(&rebuilt);
                return top_list.into_iter().next();
            }
            if reverse && cur_idx == Some(1) && cur_scroll > 0.5 {
                let mut probe_scroll = cur_scroll;
                while probe_scroll > 0.5 {
                    probe_scroll = (probe_scroll - step).max(0.0);
                    set_modal_scroll(ui, probe_scroll);
                    let rebuilt = ui_engine.build_frame(ui);
                    let next_list = collect_modal_focusables(&rebuilt);
                    if let Some(found) = next_list.iter().rev().find(|t| !focusables.contains(t)) {
                        let target = found.clone();
                        reveal_focused_modal_target(ui, &rebuilt, &target);
                        return Some(target);
                    }
                }
            }
        }
    }

    let next_idx = if reverse {
        match cur_idx {
            Some(0) | None => {
                if let Some((_, max_scroll)) = modal_scroll_state_and_max(ui) {
                    if max_scroll > 0.5 {
                        set_modal_scroll(ui, max_scroll);
                        let rebuilt = ui_engine.build_frame(ui);
                        let end_list = collect_modal_focusables(&rebuilt);
                        if let Some(last) = end_list.into_iter().last() {
                            return Some(last);
                        }
                    }
                }
                focusables.len() - 1
            }
            Some(i) => i - 1,
        }
    } else {
        match cur_idx {
            Some(i) if i + 1 >= focusables.len() => {
                if let Some((cur_scroll, _)) = modal_scroll_state_and_max(ui) {
                    if cur_scroll > 0.5 {
                        set_modal_scroll(ui, 0.0);
                        let rebuilt = ui_engine.build_frame(ui);
                        let top_list = collect_modal_focusables(&rebuilt);
                        if let Some(first) = top_list.into_iter().next() {
                            return Some(first);
                        }
                    }
                }
                0
            }
            Some(i) => i + 1,
            None => 0,
        }
    };
    let next_target = focusables[next_idx].clone();
    reveal_focused_modal_target(ui, frame, &next_target);
    Some(next_target)
}

pub(super) fn is_interactive_control_for_space(target: &HitTarget) -> bool {
    match target {
        HitTarget::ModalBackdrop
        | HitTarget::ModalPanelSurface
        | HitTarget::DropdownBackdrop
        | HitTarget::PopoverSurface
        | HitTarget::BgAccordionSurface
        | HitTarget::ControlsBarSurface
        | HitTarget::PlaylistSurface
        | HitTarget::PlaylistResizeHandle
        | HitTarget::WelcomeContentSurface
        | HitTarget::VolumeContainerSurface
        | HitTarget::ShortcutScrollArea
        | HitTarget::ProgressSeek
        | HitTarget::VolumeSlider
        | HitTarget::EqBandSlider(_)
        | HitTarget::SpeedSlider
        | HitTarget::SubDelaySlider
        | HitTarget::SubtitleFontSizeSlider
        | HitTarget::SubtitleBgOpacitySlider
        | HitTarget::PlaylistSearch
        | HitTarget::NetworkStreamInput
        | HitTarget::ShortcutSearch
        | HitTarget::ColorPickerSpectrum
        | HitTarget::ColorPickerChannel(_) => false,
        HitTarget::BgControlInput(id) => !BG_CONTROLS_CATALOG
            .iter()
            .any(|c| c.id == id && matches!(c.input_type, BgControlInputType::Range { .. })),
        _ => true,
    }
}
