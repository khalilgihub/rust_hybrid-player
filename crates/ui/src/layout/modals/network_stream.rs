use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_network_stream_modal(
    b: &mut FrameBuilder,
    state: &UiState,
    theme: &ThemeTokens,
    is_light: bool,
    z: i32,
    panel_rect: RectPx,
    compact_net_modal: bool,
    header_h: f32,
) {
    let pad_x = if compact_net_modal { 16.0 } else { 22.0 };
    let cx = panel_rect.x + pad_x;
    let cw = panel_rect.width - pad_x * 2.0;
    let lbl_y = if compact_net_modal {
        panel_rect.y + header_h + 8.0
    } else {
        panel_rect.y + 87.0
    };
    b.push_text(
        "net-url-label",
        z,
        RectPx::new(cx, lbl_y, cw, 18.0),
        "YouTube / Stream URL",
        FontRole::Ui,
        if compact_net_modal { 12.0 } else { 13.0 },
        500,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let inp_h = if compact_net_modal { 34.0 } else { 39.0 };
    let inp_y = if compact_net_modal {
        lbl_y + 20.0
    } else {
        panel_rect.y + 115.0
    };
    let inp = RectPx::new(cx, inp_y, cw, inp_h);
    draw_text_input_box(
        b,
        state,
        theme,
        "network-stream-input",
        z,
        inp,
        if is_light {
            theme.bg_tertiary
        } else {
            rgba8(0x1a, 0x1a, 0x25, 255)
        },
        theme.border_color,
        10.0,
        12.0,
        if compact_net_modal { 12.5 } else { 14.0 },
        "https://www.youtube.com/watch?v=...",
        FocusedTextField::NetworkStreamUrl,
        HitTarget::NetworkStreamInput,
        Some(panel_rect),
    );
    let btn_h = if compact_net_modal { 32.0 } else { 35.0 };
    let play_h = if compact_net_modal { 34.0 } else { 43.0 };
    let play_y = if compact_net_modal {
        (panel_rect.y + panel_rect.height - play_h - 10.0).max(inp_y + inp_h + 8.0)
    } else {
        panel_rect.y + 165.6
    };
    let cancel_y = if compact_net_modal {
        play_y + (play_h - btn_h) * 0.5
    } else {
        panel_rect.y + 169.6
    };
    let cancel_r = RectPx::new(cx + cw - 175.0, cancel_y, 78.0, btn_h);
    let cancel_hovered = b.is_hovered(HitTarget::ModalClose);
    b.push_solid(
        "net-cancel-bg",
        z,
        cancel_r,
        if cancel_hovered {
            if is_light {
                rgba(0, 0, 0, 0.08)
            } else {
                rgba(255, 255, 255, 0.09)
            }
        } else {
            theme.bg_tertiary
        },
        [10.0; 4],
        1.0,
        theme.border_color,
        Some(panel_rect),
    );
    b.push_text(
        "net-cancel-lbl",
        z,
        RectPx::new(
            cancel_r.x,
            cancel_r.y + (cancel_r.height - 20.0) * 0.5,
            cancel_r.width,
            20.0,
        ),
        "Cancel",
        FontRole::Ui,
        13.0,
        600,
        theme.text_primary,
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(HitTarget::ModalClose, z, cancel_r, CursorHint::Pointer);

    let play_r = RectPx::new(cx + cw - 88.0, play_y, 88.0, play_h);
    b.push_solid(
        "net-play-bg",
        z,
        play_r,
        theme.accent,
        [12.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_text(
        "net-play-lbl",
        z,
        RectPx::new(
            play_r.x,
            play_r.y + (play_r.height - 20.0) * 0.5,
            play_r.width,
            20.0,
        ),
        "Play",
        FontRole::Ui,
        13.0,
        700,
        [1.0; 4],
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(HitTarget::NetworkStreamOpen, z, play_r, CursorHint::Pointer);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_network_confirmation_modal(
    b: &mut FrameBuilder,
    theme: &ThemeTokens,
    is_light: bool,
    z: i32,
    panel_rect: RectPx,
    compact_net_modal: bool,
    header_h: f32,
) {
    let pad_x = if compact_net_modal { 16.0 } else { 22.0 };
    let cx = panel_rect.x + pad_x;
    let cw = panel_rect.width - pad_x * 2.0;
    let msg_y = if compact_net_modal {
        panel_rect.y + header_h + 8.0
    } else {
        panel_rect.y + 87.0
    };
    let btn_h = if compact_net_modal { 32.0 } else { 35.0 };
    let play_h = if compact_net_modal { 34.0 } else { 43.0 };
    let play_y = if compact_net_modal {
        panel_rect.y + panel_rect.height - play_h - 10.0
    } else {
        panel_rect.y + 161.6
    };
    let cancel_y = if compact_net_modal {
        play_y + (play_h - btn_h) * 0.5
    } else {
        panel_rect.y + 165.6
    };
    let msg_h = if compact_net_modal {
        (play_y - msg_y - 6.0).max(36.0)
    } else {
        48.0
    };
    b.push_text_wrapped(
        "net-confirm-msg",
        z,
        RectPx::new(cx, msg_y, cw, msg_h),
        "This stream points to a local or private network address. Open it only if you trust the source.",
        FontRole::Ui,
        if compact_net_modal { 11.5 } else { 13.0 },
        500,
        theme.text_secondary,
        TextAlign::Left,
        Some(panel_rect),
    );
    let cancel_r = RectPx::new(cx + cw - 175.0, cancel_y, 78.0, btn_h);
    let cancel_hovered = b.is_hovered(HitTarget::NetworkConfirmCancel);
    b.push_solid(
        "net-confirm-cancel-bg",
        z,
        cancel_r,
        if cancel_hovered {
            if is_light {
                rgba(0, 0, 0, 0.08)
            } else {
                rgba(255, 255, 255, 0.09)
            }
        } else {
            theme.bg_tertiary
        },
        [10.0; 4],
        1.0,
        theme.border_color,
        Some(panel_rect),
    );
    b.push_text(
        "net-confirm-cancel-lbl",
        z,
        RectPx::new(
            cancel_r.x,
            cancel_r.y + (cancel_r.height - 20.0) * 0.5,
            cancel_r.width,
            20.0,
        ),
        "Cancel",
        FontRole::Ui,
        13.0,
        600,
        theme.text_primary,
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::NetworkConfirmCancel,
        z,
        cancel_r,
        CursorHint::Pointer,
    );

    let play_r = RectPx::new(cx + cw - 88.0, play_y, 88.0, play_h);
    b.push_solid(
        "net-confirm-open-bg",
        z,
        play_r,
        theme.accent,
        [12.0; 4],
        0.0,
        [0.0; 4],
        Some(panel_rect),
    );
    b.push_text(
        "net-confirm-open-lbl",
        z,
        RectPx::new(
            play_r.x,
            play_r.y + (play_r.height - 20.0) * 0.5,
            play_r.width,
            20.0,
        ),
        "Open",
        FontRole::Ui,
        13.0,
        700,
        [1.0; 4],
        TextAlign::Center,
        Some(panel_rect),
    );
    b.push_hit(
        HitTarget::NetworkConfirmOpen,
        z,
        play_r,
        CursorHint::Pointer,
    );
}
