struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VertexOut {
    // Fullscreen triangle covering [-1, 1] NDC with top-left UV (0, 0) -> bottom-right (1, 1)
    let x = f32((vid << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vid & 2u) * 2.0 - 1.0;
    var out: VertexOut;
    out.pos = vec4<f32>(x, -y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, y * 0.5 + 0.5);
    return out;
}

struct SceneBlitUniforms {
    // xy = scale in NDC/UV (inverse aspect-fit scale), zw = offset
    uv_rect: vec4<f32>,
    // x = opacity, y = has_texture (1.0 or 0.0), zw = unused
    params: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u_blit: SceneBlitUniforms;
@group(0) @binding(1)
var t_scene: texture_2d<f32>;
@group(0) @binding(2)
var s_scene: sampler;

@fragment
fn fs_scene_blit(in: VertexOut) -> @location(0) vec4<f32> {
    if (u_blit.params.y < 0.5) {
        discard;
    }
    // Map viewport UV [0,1] into fitted video rect [0,1]
    let mapped_uv = (in.uv - u_blit.uv_rect.zw) / u_blit.uv_rect.xy;
    if (mapped_uv.x < 0.0 || mapped_uv.x > 1.0 || mapped_uv.y < 0.0 || mapped_uv.y > 1.0) {
        discard;
    }
    let col = textureSampleLevel(t_scene, s_scene, mapped_uv, 0.0);
    var rgb = col.rgb;
    if (u_blit.params.y > 3.5) {
        rgb = bt2020_pq_to_scrgb(rgb);
    }
    let out_rgb = select(rgb * u_blit.params.x, rgb, u_blit.params.x >= 0.999);
    return vec4<f32>(out_rgb, 1.0);
}

fn srgb_to_linear_ch(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn pq_to_linear_ch(n_in: f32) -> f32 {
    let n = clamp(n_in, 0.0, 1.0);
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let np = pow(n, 1.0 / m2);
    let num = max(np - c1, 0.0);
    let den = max(c2 - c3 * np, 1e-6);
    return pow(num / den, 1.0 / m1);
}

fn linear_to_pq_ch(l_in: f32) -> f32 {
    let l = clamp(l_in, 0.0, 1.0);
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let lp = pow(l, m1);
    return pow((c1 + c2 * lp) / (1.0 + c3 * lp), m2);
}

fn bt2020_pq_to_scrgb(pq: vec3<f32>) -> vec3<f32> {
    let lin2020 = vec3<f32>(
        pq_to_linear_ch(pq.r),
        pq_to_linear_ch(pq.g),
        pq_to_linear_ch(pq.b)
    );
    // ITU-R BT.2020 -> BT.709 (scRGB) linear primaries conversion.
    // PQ normalized [0..1] maps to [0..10000 nits]; Windows scRGB 1.0 = 80 nits (10000/80 = 125).
    let r709 = 1.6604910 * lin2020.r - 0.5876411 * lin2020.g - 0.0728499 * lin2020.b;
    let g709 = -0.1245505 * lin2020.r + 1.1328999 * lin2020.g - 0.0083494 * lin2020.b;
    let b709 = -0.0181508 * lin2020.r - 0.1005789 * lin2020.g + 1.1187297 * lin2020.b;
    return vec3<f32>(r709, g709, b709) * 125.0;
}

fn input_to_linear(rgb: vec3<f32>, mode: f32) -> vec3<f32> {
    if (mode > 3.5) {
        return bt2020_pq_to_scrgb(rgb);
    }
    if (mode > 2.5) {
        return vec3<f32>(pq_to_linear_ch(rgb.r), pq_to_linear_ch(rgb.g), pq_to_linear_ch(rgb.b));
    }
    if (mode > 1.5) {
        return rgb;
    }
    return vec3<f32>(
        srgb_to_linear_ch(max(rgb.r, 0.0)),
        srgb_to_linear_ch(max(rgb.g, 0.0)),
        srgb_to_linear_ch(max(rgb.b, 0.0))
    );
}

fn linear_to_output(rgb: vec3<f32>, mode: f32) -> vec3<f32> {
    if (mode > 3.5) {
        // scRGB Rgba16Float preserves >1.0 HDR highlights and signed wide-gamut BT.2020 values.
        return rgb;
    }
    if (mode > 2.5) {
        return vec3<f32>(linear_to_pq_ch(rgb.r), linear_to_pq_ch(rgb.g), linear_to_pq_ch(rgb.b));
    }
    if (mode > 1.5) {
        return max(rgb, vec3<f32>(0.0));
    }
    return vec3<f32>(
        linear_to_srgb_ch(rgb.r),
        linear_to_srgb_ch(rgb.g),
        linear_to_srgb_ch(rgb.b)
    );
}

// Mitchell-Netravali (B=1/3, C=1/3) cubic filter matching mpv `dscale=mitchell`.
fn mitchell_weight(x_in: f32) -> f32 {
    let x = abs(x_in);
    if (x < 1.0) {
        return (7.0 * x * x * x - 12.0 * x * x + (16.0 / 3.0)) / 6.0;
    }
    if (x < 2.0) {
        return ((-7.0 / 3.0) * x * x * x + 12.0 * x * x - 20.0 * x + (32.0 / 3.0)) / 6.0;
    }
    return 0.0;
}

@fragment
fn fs_mitchell_h(in: VertexOut) -> @location(0) vec4<f32> {
    let src_dims = textureDimensions(t_scene);
    let src_w = f32(max(src_dims.x, 1u));
    let dst_w = max(u_blit.params.z, 1.0);
    let iy = clamp(i32(floor(in.uv.y * f32(max(src_dims.y, 1u)))), 0, i32(src_dims.y) - 1);
    let scale = max(1.0, src_w / dst_w);
    let center = in.uv.x * src_w - 0.5;
    let radius = 2.0 * scale;
    let mode = u_blit.params.y;

    var acc = vec3<f32>(0.0);
    var w_sum = 0.0;
    if (scale <= 8.0) {
        let i_min = max(i32(ceil(center - radius)), 0);
        let i_max = min(i32(floor(center + radius)), i32(src_dims.x) - 1);
        for (var ix = i_min; ix <= i_max; ix = ix + 1) {
            let w = mitchell_weight((f32(ix) - center) / scale);
            let c = textureLoad(t_scene, vec2<i32>(ix, iy), 0);
            acc = acc + input_to_linear(c.rgb, mode) * w;
            w_sum = w_sum + w;
        }
    } else {
        let step = radius / 32.0;
        for (var k = -32; k <= 32; k = k + 1) {
            let sample_pos = center + f32(k) * step;
            if (sample_pos < -0.5 || sample_pos > src_w - 0.5) {
                continue;
            }
            let sx = clamp(i32(round(sample_pos)), 0, i32(src_dims.x) - 1);
            let w = mitchell_weight((f32(sx) - center) / scale);
            let c = textureLoad(t_scene, vec2<i32>(sx, iy), 0);
            acc = acc + input_to_linear(c.rgb, mode) * w;
            w_sum = w_sum + w;
        }
    }

    // Store linear-light values un-clamped into Rgba16Float SceneMitchellInter
    // so negative Mitchell sharpening lobes survive into fs_mitchell_v.
    var rgb: vec3<f32>;
    if (abs(w_sum) > 1e-5) {
        rgb = acc / w_sum;
    } else {
        let fallback_ix = clamp(i32(floor(in.uv.x * src_w)), 0, i32(src_dims.x) - 1);
        rgb = input_to_linear(textureLoad(t_scene, vec2<i32>(fallback_ix, iy), 0).rgb, mode);
    }
    return vec4<f32>(rgb, 1.0);
}

@fragment
fn fs_mitchell_v(in: VertexOut) -> @location(0) vec4<f32> {
    if (u_blit.params.y < 0.5) {
        discard;
    }
    let mapped_uv = (in.uv - u_blit.uv_rect.zw) / u_blit.uv_rect.xy;
    if (mapped_uv.x < 0.0 || mapped_uv.x > 1.0 || mapped_uv.y < 0.0 || mapped_uv.y > 1.0) {
        discard;
    }
    let src_dims = textureDimensions(t_scene);
    let src_h = f32(max(src_dims.y, 1u));
    let dst_h = max(u_blit.params.w, 1.0);
    let ix = clamp(i32(floor(mapped_uv.x * f32(max(src_dims.x, 1u)))), 0, i32(src_dims.x) - 1);
    let scale = max(1.0, src_h / dst_h);
    let center = mapped_uv.y * src_h - 0.5;
    let radius = 2.0 * scale;
    let mode = u_blit.params.y;

    var acc = vec3<f32>(0.0);
    var w_sum = 0.0;
    if (scale <= 8.0) {
        let i_min = max(i32(ceil(center - radius)), 0);
        let i_max = min(i32(floor(center + radius)), i32(src_dims.y) - 1);
        for (var iy = i_min; iy <= i_max; iy = iy + 1) {
            let w = mitchell_weight((f32(iy) - center) / scale);
            let c = textureLoad(t_scene, vec2<i32>(ix, iy), 0);
            acc = acc + c.rgb * w;
            w_sum = w_sum + w;
        }
    } else {
        let step = radius / 32.0;
        for (var k = -32; k <= 32; k = k + 1) {
            let sample_pos = center + f32(k) * step;
            if (sample_pos < -0.5 || sample_pos > src_h - 0.5) {
                continue;
            }
            let sy = clamp(i32(round(sample_pos)), 0, i32(src_dims.y) - 1);
            let w = mitchell_weight((f32(sy) - center) / scale);
            let c = textureLoad(t_scene, vec2<i32>(ix, sy), 0);
            acc = acc + c.rgb * w;
            w_sum = w_sum + w;
        }
    }

    var linear_rgb: vec3<f32>;
    if (abs(w_sum) > 1e-5) {
        linear_rgb = acc / w_sum;
    } else {
        let fallback_iy = clamp(i32(floor(mapped_uv.y * src_h)), 0, i32(src_dims.y) - 1);
        linear_rgb = textureLoad(t_scene, vec2<i32>(ix, fallback_iy), 0).rgb;
    }
    let out_rgb_encoded = linear_to_output(linear_rgb, mode);
    let out_rgb = select(out_rgb_encoded * u_blit.params.x, out_rgb_encoded, u_blit.params.x >= 0.999);
    return vec4<f32>(out_rgb, 1.0);
}

fn srgb_bt709_to_bt2020_pq(srgb: vec3<f32>, sdr_white_nits: f32) -> vec3<f32> {
    let lin709 = vec3<f32>(
        srgb_to_linear_ch(max(srgb.r, 0.0)),
        srgb_to_linear_ch(max(srgb.g, 0.0)),
        srgb_to_linear_ch(max(srgb.b, 0.0))
    );
    // ITU-R BT.709 -> BT.2020 linear primaries conversion
    let r2020 = 0.6274039 * lin709.r + 0.3292830 * lin709.g + 0.0433131 * lin709.b;
    let g2020 = 0.0690973 * lin709.r + 0.9195404 * lin709.g + 0.0113623 * lin709.b;
    let b2020 = 0.0163914 * lin709.r + 0.0880133 * lin709.g + 0.8955953 * lin709.b;
    let scale = max(sdr_white_nits, 80.0) / 10000.0;
    return vec3<f32>(
        linear_to_pq_ch(r2020 * scale),
        linear_to_pq_ch(g2020 * scale),
        linear_to_pq_ch(b2020 * scale)
    );
}

@fragment
fn fs_copy_present(in: VertexOut) -> @location(0) vec4<f32> {
    let col = textureSampleLevel(t_scene, s_scene, in.uv, 0.0);
    let mode = u_blit.params.y;
    if (mode > 1.5) {
        return vec4<f32>(srgb_bt709_to_bt2020_pq(col.rgb, u_blit.params.x), col.a);
    }
    if (mode > 0.5) {
        let scale = max(u_blit.params.x, 80.0) / 80.0;
        let lin = vec3<f32>(
            srgb_to_linear_ch(max(col.r, 0.0)) * scale,
            srgb_to_linear_ch(max(col.g, 0.0)) * scale,
            srgb_to_linear_ch(max(col.b, 0.0)) * scale
        );
        return vec4<f32>(lin, col.a);
    }
    return col;
}
