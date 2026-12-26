use super::*;

impl RenderThreadContext {
    pub(super) fn allocate_buffers(&mut self, width: u32, height: u32) -> bool {
        let target_w = width.max(1);
        let target_h = height.max(1);

        // Wait briefly for any non-pinned in-flight buffers before retiring/reallocating.
        // The retained VRAM frame and any unconsumed `latest_frame` stay `in_use = true`
        // across playback/pause and are safely deferred into `st.retired` by
        // `cleanup_slot(..., defer_if_in_use = true)`, so waiting on them would stall
        // startup/resize for 500ms.
        {
            let (lock, cvar) = &*self.shared;
            let guard = lock_unpoisoned(lock);
            let _ = cvar.wait_timeout_while(guard, Duration::from_millis(500), |st| {
                has_non_pinned_in_use_slot(st)
            });
        }

        let Some(d3d_dev) = self.d3d11_device.clone() else {
            return false;
        };
        if self.gl_hdevice == 0 {
            return false;
        }
        let gl_hdev = HANDLE(self.gl_hdevice as *mut c_void);

        let (old_gen, d3d12_dev) = {
            let (lock, _) = &*self.shared;
            let mut st = lock_unpoisoned(lock);
            let old_gen = st.generation;
            let consume_fence = st.d3d12_consume_fence.clone();
            for i in 0..NUM_BUFFERS {
                let mut slot = std::mem::take(&mut st.slots[i]);
                Self::cleanup_slot(
                    &mut slot,
                    i,
                    old_gen,
                    true,
                    consume_fence.as_ref(),
                    &mut st.retired,
                    self.procs.as_ref(),
                    gl_hdev,
                    self.hdc,
                    self.hglrc,
                );
            }
            st.latest_frame = None;
            drain_completed_retired(&mut st);
            st.buffers_allocated = false;
            st.generation = st.generation.wrapping_add(1);
            (old_gen, self.d3d12_device.clone())
        };
        let _ = old_gen;

        let (dxgi_format, wgpu_format, gl_internal_format, new_slots) = if self.use_10bit {
            if let Some(slots) = self.try_allocate_slots(
                target_w,
                target_h,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                wgpu::TextureFormat::Rgb10a2Unorm,
                &d3d_dev,
                &d3d12_dev,
                gl_hdev,
            ) {
                (
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    wgpu::TextureFormat::Rgb10a2Unorm,
                    GL_RGB10_A2,
                    slots,
                )
            } else {
                eprintln!("[mpv-dx-bridge] 10-bit R10G10B10A2 allocation unavailable; falling back to 8-bit RGBA8");
                self.use_10bit = false;
                let Some(slots) = self.try_allocate_slots(
                    target_w,
                    target_h,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    wgpu::TextureFormat::Rgba8Unorm,
                    &d3d_dev,
                    &d3d12_dev,
                    gl_hdev,
                ) else {
                    return false;
                };
                (
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    wgpu::TextureFormat::Rgba8Unorm,
                    GL_RGBA8,
                    slots,
                )
            }
        } else {
            let Some(slots) = self.try_allocate_slots(
                target_w,
                target_h,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                wgpu::TextureFormat::Rgba8Unorm,
                &d3d_dev,
                &d3d12_dev,
                gl_hdev,
            ) else {
                return false;
            };
            (
                DXGI_FORMAT_R8G8B8A8_UNORM,
                wgpu::TextureFormat::Rgba8Unorm,
                GL_RGBA8,
                slots,
            )
        };
        let _ = (dxgi_format, wgpu_format);

        let (lock, _) = &*self.shared;
        let mut st = lock_unpoisoned(lock);
        st.slots = new_slots;
        st.current_width = target_w;
        st.current_height = target_h;
        st.gl_internal_format = gl_internal_format;
        st.buffers_allocated = true;
        self.needs_recreate.store(false, Ordering::Release);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn try_allocate_slots(
        &self,
        target_w: u32,
        target_h: u32,
        dxgi_format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        wgpu_format: wgpu::TextureFormat,
        d3d_dev: &ID3D11Device5,
        d3d12_dev: &ID3D12Device,
        gl_hdev: HANDLE,
    ) -> Option<[BufferSlot; NUM_BUFFERS]> {
        let mut new_slots: [BufferSlot; NUM_BUFFERS] = [
            BufferSlot::default(),
            BufferSlot::default(),
            BufferSlot::default(),
        ];

        let cleanup_partial = |slots: &mut [BufferSlot; NUM_BUFFERS],
                               procs: Option<&GlProcs>,
                               gl_hdev: HANDLE,
                               hdc: HDC,
                               hglrc: HGLRC| {
            let mut dummy_retired = VecDeque::new();
            for (i, slot) in slots.iter_mut().enumerate() {
                Self::cleanup_slot(
                    slot,
                    i,
                    0,
                    false,
                    None,
                    &mut dummy_retired,
                    procs,
                    gl_hdev,
                    hdc,
                    hglrc,
                );
            }
        };

        let mut ok = true;
        for slot_out in &mut new_slots {
            let render_desc = D3D11_TEXTURE2D_DESC {
                Width: target_w,
                Height: target_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: dxgi_format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };

            let mut render_tex: Option<ID3D11Texture2D> = None;
            if let Err(e) =
                unsafe { d3d_dev.CreateTexture2D(&render_desc, None, Some(&mut render_tex)) }
            {
                eprintln!("[mpv-dx-bridge] CreateTexture2D(render) failed: {e}");
                ok = false;
                break;
            }
            let Some(render_tex) = render_tex else {
                ok = false;
                break;
            };

            let mut shared_desc = render_desc;
            shared_desc.MiscFlags =
                (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32;

            let mut shared_tex: Option<ID3D11Texture2D> = None;
            if let Err(e) =
                unsafe { d3d_dev.CreateTexture2D(&shared_desc, None, Some(&mut shared_tex)) }
            {
                eprintln!("[mpv-dx-bridge] CreateTexture2D(shared) failed: {e}");
                ok = false;
                break;
            }
            let Some(shared_tex) = shared_tex else {
                ok = false;
                break;
            };

            let Ok(dxgi_res) = shared_tex.cast::<IDXGIResource1>() else {
                eprintln!("[mpv-dx-bridge] shared_tex.cast::<IDXGIResource1>() failed");
                ok = false;
                break;
            };
            let nt_handle = match unsafe {
                dxgi_res.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    None,
                )
            } {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("[mpv-dx-bridge] CreateSharedHandle(shared_tex) failed: {e}");
                    ok = false;
                    break;
                }
            };

            let mut d3d12_res_opt: Option<ID3D12Resource> = None;
            let d3d12_res: ID3D12Resource =
                match unsafe { d3d12_dev.OpenSharedHandle(nt_handle, &mut d3d12_res_opt) } {
                    Ok(()) => match d3d12_res_opt {
                        Some(r) => r,
                        None => {
                            unsafe {
                                let _ = CloseHandle(nt_handle);
                            }
                            eprintln!("[mpv-dx-bridge] OpenSharedHandle returned None");
                            ok = false;
                            break;
                        }
                    },
                    Err(e) => {
                        unsafe {
                            let _ = CloseHandle(nt_handle);
                        }
                        eprintln!("[mpv-dx-bridge] d3d12 OpenSharedHandle(tex) failed: {e}");
                        ok = false;
                        break;
                    }
                };

            let hal_tex = unsafe {
                wgpu_hal::dx12::Device::texture_from_raw(
                    d3d12_res,
                    wgpu_format,
                    wgpu::TextureDimension::D2,
                    wgpu::Extent3d {
                        width: target_w,
                        height: target_h,
                        depth_or_array_layers: 1,
                    },
                    1,
                    1,
                )
            };
            let wgpu_tex = Arc::new(unsafe {
                self.wgpu_device
                    .create_texture_from_hal::<wgpu_hal::api::Dx12>(
                        hal_tex,
                        &wgpu::TextureDescriptor {
                            label: Some("mpv_dx12_shared_frame"),
                            size: wgpu::Extent3d {
                                width: target_w,
                                height: target_h,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu_format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        },
                        wgpu::TextureUses::UNINITIALIZED,
                    )
            });
            let wgpu_view = Arc::new(wgpu_tex.create_view(&wgpu::TextureViewDescriptor::default()));

            let Some(procs) = self.procs.as_ref() else {
                unsafe {
                    let _ = CloseHandle(nt_handle);
                }
                ok = false;
                break;
            };

            let mut gl_tex = 0u32;
            let mut gl_fbo = 0u32;
            let reg_obj: HANDLE;
            let slot_ok = unsafe {
                (procs.gl_gen_textures)(1, &mut gl_tex);
                (procs.gl_bind_texture)(GL_TEXTURE_2D, gl_tex);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (procs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                (procs.gl_bind_texture)(GL_TEXTURE_2D, 0);

                reg_obj = (procs.wgl_dx_register_object)(
                    gl_hdev,
                    render_tex.as_raw(),
                    gl_tex,
                    GL_TEXTURE_2D,
                    WGL_ACCESS_READ_WRITE_NV,
                );
                if reg_obj.is_invalid() {
                    eprintln!("[mpv-dx-bridge] wglDXRegisterObjectNV returned invalid handle");
                    (procs.gl_delete_textures)(1, &gl_tex);
                    let _ = CloseHandle(nt_handle);
                    false
                } else {
                    let mut reg_arr = [reg_obj];
                    let locked = (procs.wgl_dx_lock_objects)(gl_hdev, 1, reg_arr.as_mut_ptr()) != 0;
                    if !locked {
                        eprintln!("[mpv-dx-bridge] wglDXLockObjectsNV failed during FBO attach");
                        let _ = (procs.wgl_dx_unregister_object)(gl_hdev, reg_obj);
                        (procs.gl_delete_textures)(1, &gl_tex);
                        let _ = CloseHandle(nt_handle);
                        false
                    } else {
                        (procs.gl_gen_framebuffers)(1, &mut gl_fbo);
                        (procs.gl_bind_framebuffer)(GL_FRAMEBUFFER, gl_fbo);
                        (procs.gl_framebuffer_texture_2d)(
                            GL_FRAMEBUFFER,
                            GL_COLOR_ATTACHMENT0,
                            GL_TEXTURE_2D,
                            gl_tex,
                            0,
                        );
                        let status = (procs.gl_check_framebuffer_status)(GL_FRAMEBUFFER);
                        (procs.gl_bind_framebuffer)(GL_FRAMEBUFFER, 0);
                        let _ = (procs.wgl_dx_unlock_objects)(gl_hdev, 1, reg_arr.as_mut_ptr());
                        if status != GL_FRAMEBUFFER_COMPLETE {
                            eprintln!(
                                "[mpv-dx-bridge] glCheckFramebufferStatus failed: 0x{status:x}"
                            );
                            let _ = (procs.wgl_dx_unregister_object)(gl_hdev, reg_obj);
                            (procs.gl_delete_framebuffers)(1, &gl_fbo);
                            (procs.gl_delete_textures)(1, &gl_tex);
                            let _ = CloseHandle(nt_handle);
                            false
                        } else {
                            true
                        }
                    }
                }
            };
            if !slot_ok {
                ok = false;
                break;
            }

            *slot_out = BufferSlot {
                d3d_render_texture: Some(render_tex),
                d3d_shared_texture: Some(shared_tex),
                nt_handle: nt_handle.0 as isize,
                gl_texture: gl_tex,
                gl_fbo,
                gl_registered_obj: reg_obj.0 as isize,
                wgpu_texture: Some(wgpu_tex),
                wgpu_view: Some(wgpu_view),
                wgpu_done_fence: 0,
                in_use: false,
            };
        }

        if !ok {
            cleanup_partial(
                &mut new_slots,
                self.procs.as_ref(),
                gl_hdev,
                self.hdc,
                self.hglrc,
            );
            return None;
        }
        Some(new_slots)
    }

    #[allow(clippy::too_many_arguments)]
    fn cleanup_slot(
        slot: &mut BufferSlot,
        index: usize,
        generation: u64,
        defer_if_in_use: bool,
        consume_fence: Option<&ID3D12Fence>,
        retired: &mut VecDeque<RetiredSlot>,
        procs: Option<&GlProcs>,
        gl_hdev: HANDLE,
        hdc: HDC,
        hglrc: HGLRC,
    ) {
        if let Some(procs) = procs {
            if slot.gl_registered_obj != 0 && !gl_hdev.is_invalid() {
                unsafe {
                    let _ = (procs.wgl_dx_unregister_object)(
                        gl_hdev,
                        HANDLE(slot.gl_registered_obj as *mut c_void),
                    );
                }
                slot.gl_registered_obj = 0;
            }
            unsafe {
                let mut cur =
                    !hdc.is_invalid() && !hglrc.is_invalid() && wglGetCurrentContext() == hglrc;
                if !cur && !hdc.is_invalid() && !hglrc.is_invalid() {
                    cur = wglMakeCurrent(hdc, hglrc).is_ok();
                }
                if cur {
                    if slot.gl_fbo != 0 {
                        (procs.gl_delete_framebuffers)(1, &slot.gl_fbo);
                        slot.gl_fbo = 0;
                    }
                    if slot.gl_texture != 0 {
                        (procs.gl_delete_textures)(1, &slot.gl_texture);
                        slot.gl_texture = 0;
                    }
                }
            }
        }
        slot.d3d_render_texture = None;

        if defer_if_in_use
            && slot.in_use
            && (slot.nt_handle != 0
                || slot.d3d_shared_texture.is_some()
                || slot.wgpu_texture.is_some())
        {
            retired.push_back(RetiredSlot {
                d3d_shared_texture: slot.d3d_shared_texture.take(),
                nt_handle: std::mem::take(&mut slot.nt_handle),
                wgpu_texture: slot.wgpu_texture.take(),
                wgpu_view: slot.wgpu_view.take(),
                generation,
                index,
                wgpu_done_fence: slot.wgpu_done_fence,
                consume_fence: consume_fence.cloned(),
            });
        } else {
            slot.wgpu_view = None;
            slot.wgpu_texture = None;
            if slot.nt_handle != 0 {
                unsafe {
                    let _ = CloseHandle(HANDLE(slot.nt_handle as *mut c_void));
                }
                slot.nt_handle = 0;
            }
            slot.d3d_shared_texture = None;
        }
        slot.in_use = false;
    }

    pub(super) fn cleanup_retired_slot(rb: &mut RetiredSlot) {
        cleanup_retired_slot_raw(rb);
    }

    pub(super) fn cleanup_d3d11(&mut self, force_all_retired: bool) {
        let gl_hdev = HANDLE(self.gl_hdevice as *mut c_void);
        {
            let (lock, _) = &*self.shared;
            let mut st = lock_unpoisoned(lock);
            let gen = st.generation;
            let consume_fence = st.d3d12_consume_fence.clone();
            for i in 0..NUM_BUFFERS {
                let mut slot = std::mem::take(&mut st.slots[i]);
                Self::cleanup_slot(
                    &mut slot,
                    i,
                    gen,
                    !force_all_retired,
                    consume_fence.as_ref(),
                    &mut st.retired,
                    self.procs.as_ref(),
                    gl_hdev,
                    self.hdc,
                    self.hglrc,
                );
            }
            if force_all_retired {
                while let Some(mut rb) = st.retired.pop_front() {
                    Self::cleanup_retired_slot(&mut rb);
                }
            } else {
                drain_completed_retired(&mut st);
            }
            st.buffers_allocated = false;
            st.d3d12_produce_fence = None;
            st.d3d12_consume_fence = None;
        }

        if self.gl_hdevice != 0 {
            if let Some(procs) = self.procs.as_ref() {
                unsafe {
                    let _ = (procs.wgl_dx_close_device)(gl_hdev);
                }
            }
            self.gl_hdevice = 0;
        }
        self.d3d11_produce_fence = None;
        self.d3d11_consume_fence = None;
        self.d3d11_context = None;
        self.d3d11_device = None;
    }
}

pub(super) fn cleanup_retired_slot_raw(rb: &mut RetiredSlot) {
    rb.wgpu_view = None;
    rb.wgpu_texture = None;
    if rb.nt_handle != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(rb.nt_handle as *mut c_void));
        }
        rb.nt_handle = 0;
    }
    rb.d3d_shared_texture = None;
    rb.consume_fence = None;
}

pub(super) fn drain_completed_retired(st: &mut SharedState) {
    if st.retired.is_empty() {
        return;
    }
    let fallback_completed = st
        .d3d12_consume_fence
        .as_ref()
        .map(|f| unsafe { f.GetCompletedValue() })
        .unwrap_or(u64::MAX);
    let retained_ref = st
        .retained_frame
        .as_ref()
        .map(|f| (f.generation, f.buffer_index));
    let latest_ref = st
        .latest_frame
        .as_ref()
        .map(|f| (f.generation, f.buffer_index));

    let mut remaining = VecDeque::with_capacity(st.retired.len());
    while let Some(mut slot) = st.retired.pop_front() {
        let slot_id = (slot.generation, slot.index);
        let pinned = retained_ref == Some(slot_id) || latest_ref == Some(slot_id);
        let completed = slot
            .consume_fence
            .as_ref()
            .map(|f| unsafe { f.GetCompletedValue() })
            .unwrap_or(fallback_completed);
        if !pinned && completed >= slot.wgpu_done_fence {
            cleanup_retired_slot_raw(&mut slot);
        } else {
            remaining.push_back(slot);
        }
    }
    st.retired = remaining;
}

/// Clamps requested `DxBridge` texture dimensions to `[1, min(max_dim, 16384)]` while preserving aspect ratio.
pub fn clamp_dx_dimensions(width: u32, height: u32, max_dim: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let cap = max_dim.clamp(1, 16384);
    if width <= cap && height <= cap {
        return Some((width, height));
    }
    let scale = (cap as f64 / width as f64).min(cap as f64 / height as f64);
    Some((
        ((width as f64 * scale).round() as u32).clamp(1, cap),
        ((height as f64 * scale).round() as u32).clamp(1, cap),
    ))
}
