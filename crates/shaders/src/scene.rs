use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::error::ShaderError;
use crate::types::{ClearContext, OutputColorMode, VideoFrameTransform};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SceneBlitUniforms {
    uv_rect: [f32; 4],
    params: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SceneColorTransfer {
    #[default]
    Srgb,
    Linear,
    Pq,
    /// Decodes BT.2020 PQ UNORM video frames directly into linear scRGB (`Rgba16Float`, 1.0 = 80 nits).
    PqToScRgb,
}

impl SceneColorTransfer {
    fn mode_f32(self) -> f32 {
        match self {
            Self::Srgb => 1.0,
            Self::Linear => 2.0,
            Self::Pq => 3.0,
            Self::PqToScRgb => 4.0,
        }
    }
}

/// Pass 0 (`SceneTex`): offscreen scene target holding aspect-fitted video or active Welcome shader.
pub struct ScenePass {
    format: wgpu::TextureFormat,
    present_format: wgpu::TextureFormat,
    color_transfer: SceneColorTransfer,
    output_mode: OutputColorMode,
    sdr_white_nits: f32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    blit_pipeline: wgpu::RenderPipeline,
    mitchell_h_pipeline: wgpu::RenderPipeline,
    mitchell_v_pipeline: wgpu::RenderPipeline,
    present_blit_pipeline: Option<wgpu::RenderPipeline>,
    present_mitchell_v_pipeline: Option<wgpu::RenderPipeline>,
    copy_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    copy_sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
    horiz_uniform_buf: wgpu::Buffer,
    copy_uniform_buf: wgpu::Buffer,
    _fallback_tex: wgpu::Texture,
    fallback_view: wgpu::TextureView,
    copy_bind_group: wgpu::BindGroup,
    /// Small cache of `(video_view, is_exact_1to1, bind_group)` so 3-slot ring buffers avoid per-frame allocations.
    video_bg_cache: Vec<(wgpu::TextureView, bool, wgpu::BindGroup)>,
    inter_target: Option<(u32, u32, wgpu::Texture, wgpu::TextureView, wgpu::BindGroup)>,
}

impl ScenePass {
    /// Creates Pass 0 (`SceneTex`) and the aspect-fit video blit + present copy pipelines.
    pub fn new(
        device: &wgpu::Device,
        scene_format: wgpu::TextureFormat,
        present_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Result<Self, ShaderError> {
        if width == 0 || height == 0 {
            return Err(ShaderError::InvalidDimensions { width, height });
        }

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fullscreen-scene-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/fullscreen.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-blit-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene-blit-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let create_video_pipeline = |label: &str, entry: &str, target_fmt: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_fmt,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let blit_pipeline =
            create_video_pipeline("scene-video-blit", "fs_scene_blit", scene_format);
        // Pass H writes linear-light un-clamped Rgba16Float intermediates so negative Mitchell
        // sharpening lobes are preserved without gamma distortion or [0, 1] quantization.
        let mitchell_h_pipeline = create_video_pipeline(
            "scene-video-mitchell-h",
            "fs_mitchell_h",
            wgpu::TextureFormat::Rgba16Float,
        );
        let mitchell_v_pipeline =
            create_video_pipeline("scene-video-mitchell-v", "fs_mitchell_v", scene_format);
        let (present_blit_pipeline, present_mitchell_v_pipeline) = if present_format != scene_format
        {
            (
                Some(create_video_pipeline(
                    "present-video-blit",
                    "fs_scene_blit",
                    present_format,
                )),
                Some(create_video_pipeline(
                    "present-video-mitchell-v",
                    "fs_mitchell_v",
                    present_format,
                )),
            )
        } else {
            (None, None)
        };

        let copy_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene-copy-present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_copy_present"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: present_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        // 1:1 direct presentation copy sampler: nearest-neighbor to eliminate double-bilinear softening
        let copy_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene-copy-nearest-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let uniform = SceneBlitUniforms {
            uv_rect: [1.0, 1.0, 0.0, 0.0],
            params: [1.0, 0.0, 0.0, 0.0],
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene-blit-uniform"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let horiz_uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene-mitchell-h-uniform"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let copy_uniform = SceneBlitUniforms {
            uv_rect: [1.0, 1.0, 0.0, 0.0],
            params: [203.0, 0.0, 0.0, 0.0],
        };
        let copy_uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene-copy-uniform"),
            contents: bytemuck::bytes_of(&copy_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let fallback_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene-fallback-1x1"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: scene_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fallback_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let (texture, view) = Self::create_scene_target(device, scene_format, width, height);

        let copy_bind_group = Self::make_bind_group(
            device,
            &bind_group_layout,
            &copy_uniform_buf,
            &view,
            &copy_sampler,
        );

        Ok(Self {
            format: scene_format,
            present_format,
            color_transfer: SceneColorTransfer::Srgb,
            output_mode: OutputColorMode::Sdr,
            sdr_white_nits: 203.0,
            texture,
            view,
            width,
            height,
            blit_pipeline,
            mitchell_h_pipeline,
            mitchell_v_pipeline,
            present_blit_pipeline,
            present_mitchell_v_pipeline,
            copy_pipeline,
            bind_group_layout,
            sampler,
            copy_sampler,
            uniform_buf,
            horiz_uniform_buf,
            copy_uniform_buf,
            _fallback_tex: fallback_tex,
            fallback_view,
            copy_bind_group,
            video_bg_cache: Vec::with_capacity(4),
            inter_target: None,
        })
    }

    fn create_scene_target(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SceneTex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    fn make_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        tex_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene-blit-bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Resizes `SceneTex` if needed.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<bool, ShaderError> {
        if width == 0 || height == 0 {
            return Err(ShaderError::InvalidDimensions { width, height });
        }
        if self.width == width && self.height == height {
            return Ok(false);
        }
        let (texture, view) = Self::create_scene_target(device, self.format, width, height);
        self.texture = texture;
        self.view = view;
        self.width = width;
        self.height = height;
        self.video_bg_cache.clear();
        self.copy_bind_group = Self::make_bind_group(
            device,
            &self.bind_group_layout,
            &self.copy_uniform_buf,
            &self.view,
            &self.copy_sampler,
        );
        Ok(true)
    }

    /// Drops cached video `TextureView`/`BindGroup` references and the Mitchell
    /// intermediate `Rgba16Float` target so VRAM is released when playback stops.
    pub fn clear_video_cache(&mut self) {
        self.video_bg_cache.clear();
        self.inter_target = None;
    }

    pub fn has_video_cache(&self) -> bool {
        !self.video_bg_cache.is_empty() || self.inter_target.is_some()
    }

    /// Clears `SceneTex` to `#0c0d12` or `#000000` depending on `ClearContext`.
    pub fn encode_clear(&self, encoder: &mut wgpu::CommandEncoder, clear: ClearContext) {
        self.encode_clear_to(encoder, &self.view, clear);
    }

    /// Clears an arbitrary render target view to `#0c0d12` or `#000000` depending on `ClearContext`.
    pub fn encode_clear_to(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear: ClearContext,
    ) {
        let col = if !std::ptr::eq(target_view, &self.view) {
            encode_clear_color(clear.clear_color(), self.output_mode, self.sdr_white_nits)
        } else {
            clear.clear_color()
        };
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-clear-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(col),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    /// Clears `SceneTex` and blits an aspect-fitted video texture into it.
    pub fn encode_video(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        clear: ClearContext,
        video_view: &wgpu::TextureView,
        transform: VideoFrameTransform,
    ) {
        self.encode_video_in_viewport(
            device,
            queue,
            encoder,
            clear,
            video_view,
            transform,
            [0.0, 0.0, 1.0, 1.0],
        );
    }

    /// Clears `SceneTex` and blits an aspect-fitted video texture inside `vp_norm` `[x, y, w, h]`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_video_in_viewport(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        clear: ClearContext,
        video_view: &wgpu::TextureView,
        transform: VideoFrameTransform,
        vp_norm: [f32; 4],
    ) {
        self.encode_video_to_view(
            device, queue, encoder, None, clear, video_view, transform, vp_norm,
        );
    }

    /// Blits an aspect-fitted video texture into `target_view` (or `SceneTex` when `None`).
    #[allow(clippy::too_many_arguments)]
    pub fn encode_video_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: Option<&wgpu::TextureView>,
        clear: ClearContext,
        video_view: &wgpu::TextureView,
        transform: VideoFrameTransform,
        vp_norm: [f32; 4],
    ) {
        let dest_view = target_view.unwrap_or(&self.view);
        let clear_col = if target_view.is_some() || self.output_mode != OutputColorMode::Sdr {
            encode_clear_color(clear.clear_color(), self.output_mode, self.sdr_white_nits)
        } else {
            clear.clear_color()
        };
        let active_blit_pipeline = if target_view.is_some() {
            self.present_blit_pipeline
                .as_ref()
                .unwrap_or(&self.blit_pipeline)
        } else {
            &self.blit_pipeline
        };
        let active_mitchell_v_pipeline = if target_view.is_some() {
            self.present_mitchell_v_pipeline
                .as_ref()
                .unwrap_or(&self.mitchell_v_pipeline)
        } else {
            &self.mitchell_v_pipeline
        };

        // Clamp video output strictly to the normalized viewport rectangle so
        // `VideoFitMode::Cover` cannot bleed into adjacent chrome (e.g. open playlist).
        let sx = ((vp_norm[0].clamp(0.0, 1.0)) * (self.width as f32)).floor() as u32;
        let sy = ((vp_norm[1].clamp(0.0, 1.0)) * (self.height as f32)).floor() as u32;
        let ex = (((vp_norm[0] + vp_norm[2]).clamp(0.0, 1.0)) * (self.width as f32)).ceil() as u32;
        let ey = (((vp_norm[1] + vp_norm[3]).clamp(0.0, 1.0)) * (self.height as f32)).ceil() as u32;
        let sw = ex.min(self.width).saturating_sub(sx.min(self.width));
        let sh = ey.min(self.height).saturating_sub(sy.min(self.height));

        let uv_rect = transform.uv_rect_in_viewport(self.width, self.height, vp_norm);
        let fitted_w = (uv_rect[0] * (self.width as f32)).max(1.0);
        let fitted_h = (uv_rect[1] * (self.height as f32)).max(1.0);
        let origin_x = uv_rect[2] * (self.width as f32);
        let origin_y = uv_rect[3] * (self.height as f32);
        let origin_aligned = (origin_x - origin_x.round()).abs() < 0.01
            && (origin_y - origin_y.round()).abs() < 0.01;
        let is_exact_1to1 = (fitted_w - transform.video_width as f32).abs() < 0.01
            && (fitted_h - transform.video_height as f32).abs() < 0.01
            && origin_aligned;

        if is_exact_1to1 {
            let transfer_mode = self.color_transfer.mode_f32();
            let uniform = SceneBlitUniforms {
                uv_rect,
                params: [
                    transform.opacity.clamp(0.0, 1.0),
                    transfer_mode,
                    fitted_w,
                    fitted_h,
                ],
            };
            queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniform));
            let bg_idx = if let Some(pos) = self
                .video_bg_cache
                .iter()
                .position(|(v, exact, _)| *exact && v == video_view)
            {
                pos
            } else {
                let bg = Self::make_bind_group(
                    device,
                    &self.bind_group_layout,
                    &self.uniform_buf,
                    video_view,
                    &self.copy_sampler,
                );
                if self.video_bg_cache.len() >= 4 {
                    self.video_bg_cache.remove(0);
                }
                self.video_bg_cache.push((video_view.clone(), true, bg));
                self.video_bg_cache.len() - 1
            };

            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-video-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dest_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_col),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if sw > 0 && sh > 0 {
                pass.set_scissor_rect(sx, sy, sw, sh);
                pass.set_pipeline(active_blit_pipeline);
                pass.set_bind_group(0, &self.video_bg_cache[bg_idx].2, &[]);
                pass.draw(0..3, 0..1);
            }
            return;
        }

        // Separable 2-pass Mitchell-Netravali (B=1/3, C=1/3) scaling matching mpv `dscale=mitchell`:
        // Pass H: `video_view` (src_w x src_h) -> `inter_target` (Rgba16Float linear, inter_w x inter_h)
        // Pass V: `inter_target` -> destination target (fitted_w x fitted_h inside uv_rect)
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let inter_w = (fitted_w.round() as u32).clamp(1, max_dim);
        let inter_h = transform.video_height.clamp(1, max_dim);
        let needs_inter = self
            .inter_target
            .as_ref()
            .is_none_or(|(w, h, _, _, _)| *w != inter_w || *h != inter_h);
        if needs_inter {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("SceneMitchellInter"),
                size: wgpu::Extent3d {
                    width: inter_w,
                    height: inter_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let vert_bg = Self::make_bind_group(
                device,
                &self.bind_group_layout,
                &self.uniform_buf,
                &view,
                &self.sampler,
            );
            self.inter_target = Some((inter_w, inter_h, tex, view, vert_bg));
        }
        let transfer_mode = self.color_transfer.mode_f32();

        let horiz_uniform = SceneBlitUniforms {
            uv_rect: [1.0, 1.0, 0.0, 0.0],
            params: [1.0, transfer_mode, inter_w as f32, inter_h as f32],
        };
        queue.write_buffer(
            &self.horiz_uniform_buf,
            0,
            bytemuck::bytes_of(&horiz_uniform),
        );
        let horiz_idx = if let Some(pos) = self
            .video_bg_cache
            .iter()
            .position(|(v, exact, _)| !*exact && v == video_view)
        {
            pos
        } else {
            let bg = Self::make_bind_group(
                device,
                &self.bind_group_layout,
                &self.horiz_uniform_buf,
                video_view,
                &self.sampler,
            );
            if self.video_bg_cache.len() >= 4 {
                self.video_bg_cache.remove(0);
            }
            self.video_bg_cache.push((video_view.clone(), false, bg));
            self.video_bg_cache.len() - 1
        };

        let vert_uniform = SceneBlitUniforms {
            uv_rect,
            params: [
                transform.opacity.clamp(0.0, 1.0),
                transfer_mode,
                fitted_w,
                fitted_h,
            ],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&vert_uniform));

        let (_, _, _, inter_view, inter_vert_bg) = self
            .inter_target
            .as_ref()
            .expect("inter_target initialized");

        {
            let mut h_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-video-mitchell-h-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: inter_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            h_pass.set_pipeline(&self.mitchell_h_pipeline);
            h_pass.set_bind_group(0, &self.video_bg_cache[horiz_idx].2, &[]);
            h_pass.draw(0..3, 0..1);
        }

        let mut v_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-video-mitchell-v-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dest_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_col),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if sw > 0 && sh > 0 {
            v_pass.set_scissor_rect(sx, sy, sw, sh);
            v_pass.set_pipeline(active_mitchell_v_pipeline);
            v_pass.set_bind_group(0, inter_vert_bg, &[]);
            v_pass.draw(0..3, 0..1);
        }
    }

    /// Copies `SceneTex` to the final target view before Pass 2 SDF glass overlays.
    pub fn encode_copy_to(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene-copy-to-present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.copy_pipeline);
        pass.set_bind_group(0, &self.copy_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    pub fn present_format(&self) -> wgpu::TextureFormat {
        self.present_format
    }

    pub fn color_transfer(&self) -> SceneColorTransfer {
        self.color_transfer
    }

    pub fn set_color_transfer(&mut self, transfer: SceneColorTransfer) {
        self.color_transfer = transfer;
    }

    pub fn output_mode(&self) -> OutputColorMode {
        self.output_mode
    }

    pub fn set_output_color_space(&mut self, mode: OutputColorMode, sdr_white_nits: f32) {
        self.output_mode = mode;
        self.sdr_white_nits = sdr_white_nits.max(80.0);
    }

    pub fn prepare_copy_uniform(&self, queue: &wgpu::Queue, source_is_sdr: bool) {
        let copy_mode = if source_is_sdr {
            self.output_mode as u32 as f32
        } else {
            0.0
        };
        let uniform = SceneBlitUniforms {
            uv_rect: [1.0, 1.0, 0.0, 0.0],
            params: [self.sdr_white_nits, copy_mode, 0.0, 0.0],
        };
        queue.write_buffer(&self.copy_uniform_buf, 0, bytemuck::bytes_of(&uniform));
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn fallback_view(&self) -> &wgpu::TextureView {
        &self.fallback_view
    }
}

fn srgb_to_linear_f64(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_pq_f64(l: f64) -> f64 {
    let l = l.clamp(0.0, 1.0);
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let lp = l.powf(m1);
    ((c1 + c2 * lp) / (1.0 + c3 * lp)).powf(m2)
}

fn encode_clear_color(c: wgpu::Color, mode: OutputColorMode, sdr_white_nits: f32) -> wgpu::Color {
    match mode {
        OutputColorMode::Sdr => c,
        OutputColorMode::ScRgbLinear => {
            let scale = (sdr_white_nits.max(80.0) as f64) / 80.0;
            wgpu::Color {
                r: srgb_to_linear_f64(c.r) * scale,
                g: srgb_to_linear_f64(c.g) * scale,
                b: srgb_to_linear_f64(c.b) * scale,
                a: c.a,
            }
        }
        OutputColorMode::Hdr10Pq => {
            let r = srgb_to_linear_f64(c.r);
            let g = srgb_to_linear_f64(c.g);
            let b = srgb_to_linear_f64(c.b);
            let r2020 = 0.6274039 * r + 0.3292830 * g + 0.0433131 * b;
            let g2020 = 0.0690973 * r + 0.9195404 * g + 0.0113623 * b;
            let b2020 = 0.0163914 * r + 0.0880133 * g + 0.8955953 * b;
            let scale = (sdr_white_nits.max(80.0) as f64) / 10000.0;
            wgpu::Color {
                r: linear_to_pq_f64(r2020 * scale),
                g: linear_to_pq_f64(g2020 * scale),
                b: linear_to_pq_f64(b2020 * scale),
                a: c.a,
            }
        }
    }
}
