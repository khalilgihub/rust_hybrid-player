use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SurfaceHdrNegotiation {
    pub(super) format: wgpu::TextureFormat,
    pub(super) color_space: wgpu::SurfaceColorSpace,
    pub(super) output_mode: OutputColorMode,
    pub(super) sdr_white_nits: f32,
    pub(super) peak_nits: Option<f32>,
}

pub(super) fn negotiate_surface_color_config(
    caps: &wgpu::SurfaceCapabilities,
    adapter_info: &wgpu::AdapterInfo,
    hdr_info: &wgpu::DisplayHdrInfo,
) -> SurfaceHdrNegotiation {
    let display_hdr_active = hdr_info.coarse.and_then(|c| c.high_dynamic_range) == Some(true);
    let sdr_white_nits = hdr_info
        .luminance
        .and_then(|l| l.sdr_white_nits)
        .filter(|v| v.is_finite() && *v >= 80.0)
        .unwrap_or(203.0);
    let peak_nits = hdr_info
        .luminance
        .and_then(|l| l.max_nits)
        .filter(|v| v.is_finite() && *v >= 100.0);

    let is_dx12_hw = adapter_info.backend == wgpu::Backend::Dx12
        && adapter_info.device_type != wgpu::DeviceType::Cpu;

    if is_dx12_hw && display_hdr_active {
        if caps
            .color_spaces(wgpu::TextureFormat::Rgb10a2Unorm)
            .contains(wgpu::SurfaceColorSpaces::BT2100_PQ)
        {
            return SurfaceHdrNegotiation {
                format: wgpu::TextureFormat::Rgb10a2Unorm,
                color_space: wgpu::SurfaceColorSpace::Bt2100Pq,
                output_mode: OutputColorMode::Hdr10Pq,
                sdr_white_nits,
                peak_nits,
            };
        }
        if caps
            .color_spaces(wgpu::TextureFormat::Rgba16Float)
            .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        {
            return SurfaceHdrNegotiation {
                format: wgpu::TextureFormat::Rgba16Float,
                color_space: wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
                output_mode: OutputColorMode::ScRgbLinear,
                sdr_white_nits,
                peak_nits,
            };
        }
    }

    let prefer_10bit_sdr = is_dx12_hw && caps.formats.contains(&wgpu::TextureFormat::Rgb10a2Unorm);
    let format = if prefer_10bit_sdr {
        wgpu::TextureFormat::Rgb10a2Unorm
    } else {
        caps.formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
    };
    SurfaceHdrNegotiation {
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        output_mode: OutputColorMode::Sdr,
        sdr_white_nits,
        peak_nits,
    }
}

pub(super) fn mpv_hdr_property_pairs(neg: SurfaceHdrNegotiation) -> [(&'static str, String); 3] {
    // Keep tone-mapping/dithering at mpv defaults; both `Hdr10Pq` and `ScRgbLinear` drive mpv
    // in BT.2020 PQ so UNORM DxBridge textures preserve >80-nit highlights (`AUD-04`), and
    // `fullscreen.wgsl` (`SceneColorTransfer::PqToScRgb`) decodes PQ directly into linear scRGB.
    // Leaving `Hdr10Pq` for `Sdr` resets `target-peak` back to `"auto"` (`AUD-14`).
    match neg.output_mode {
        OutputColorMode::Hdr10Pq | OutputColorMode::ScRgbLinear => {
            let peak = neg
                .peak_nits
                .map(|p| format!("{}", p.round() as u32))
                .unwrap_or_else(|| "auto".to_string());
            [
                ("target-prim", "bt.2020".to_string()),
                ("target-trc", "pq".to_string()),
                ("target-peak", peak),
            ]
        }
        OutputColorMode::Sdr => [
            ("target-prim", "auto".to_string()),
            ("target-trc", "auto".to_string()),
            ("target-peak", "auto".to_string()),
        ],
    }
}

pub(super) fn sync_mpv_hdr_options(
    mpv: &hybrid_mpv_engine::MpvClient,
    neg: SurfaceHdrNegotiation,
    _effective_10bit: bool,
) {
    for (prop, value) in mpv_hdr_property_pairs(neg) {
        let _ = mpv.set_property_string(prop, &value);
    }
}

pub(super) fn refresh_surface_hdr_if_needed(
    st: &mut DesktopSurfaceState,
    bridge: &mut MediaBridge,
) -> (bool, bool) {
    let caps = st.surface.get_capabilities(&st.adapter);
    let adapter_info = st.adapter.get_info();
    let hdr_info = st.surface.display_hdr_info(&st.adapter);
    let next_neg = negotiate_surface_color_config(&caps, &adapter_info, &hdr_info);
    let format_changed = next_neg.format != st.surface_config.format;
    if format_changed {
        let dpr = st.window.scale_factor().max(0.5) as f32;
        let logical_w = ((st.surface_config.width as f32) / dpr).round().max(320.0) as u32;
        let logical_h = ((st.surface_config.height as f32) / dpr).round().max(240.0) as u32;
        let Ok(mut rebuilt) = UiGpuBridge::new(
            &st.device,
            &st.queue,
            next_neg.format,
            st.surface_config.width.max(1),
            st.surface_config.height.max(1),
            EffectInstanceConfig {
                width: logical_w,
                height: logical_h,
                dpr,
                ..EffectInstanceConfig::default()
            },
        ) else {
            return (false, false);
        };
        rebuilt
            .compositor
            .set_output_color_space(next_neg.output_mode, next_neg.sdr_white_nits);
        st.gpu_bridge = rebuilt;
        st.uploaded_image_sources.clear();
        if !bridge.ui.gridmotion_custom_pictures.is_empty() {
            bridge.gridmotion_pictures_gen = bridge.gridmotion_pictures_gen.wrapping_add(1);
        }
        st.surface_config.format = next_neg.format;
        st.surface_config.color_space = next_neg.color_space;
        st.hdr_negotiation = next_neg;
        bridge.hdr_output = next_neg.output_mode != OutputColorMode::Sdr;
        if let Some(mpv) = &bridge.mpv {
            sync_mpv_hdr_options(mpv, next_neg, st.last_dx_10bit);
        }
        return (true, true);
    }
    let changed = next_neg.color_space != st.surface_config.color_space
        || next_neg.output_mode != st.hdr_negotiation.output_mode
        || (next_neg.sdr_white_nits - st.hdr_negotiation.sdr_white_nits).abs() > 0.5
        || next_neg.peak_nits != st.hdr_negotiation.peak_nits;
    if !changed {
        return (false, false);
    }
    let needs_reconfigure = next_neg.color_space != st.surface_config.color_space;
    st.surface_config.color_space = next_neg.color_space;
    st.hdr_negotiation = next_neg;
    st.gpu_bridge
        .compositor
        .set_output_color_space(next_neg.output_mode, next_neg.sdr_white_nits);
    bridge.hdr_output = next_neg.output_mode != OutputColorMode::Sdr;
    if let Some(mpv) = &bridge.mpv {
        sync_mpv_hdr_options(mpv, next_neg, st.last_dx_10bit);
    }
    (true, needs_reconfigure)
}

pub(super) fn resize_idle_dx_bridge(st: &DesktopSurfaceState, width: u32, height: u32) {
    if let Some(dx) = &st.dx_bridge {
        let max_dim = st.device.limits().max_texture_dimension_2d.clamp(1, 16384);
        if let Some((tw, th)) = hybrid_mpv_engine::clamp_dx_dimensions(width, height, max_dim) {
            dx.resize(tw, th);
        }
    }
}
