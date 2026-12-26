use super::*;

impl RenderThreadContext {
    pub(super) fn initialize(&mut self, initial_w: u32, initial_h: u32) -> Result<()> {
        self.init_gl()?;
        self.init_d3d11()?;
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }
        let alloc_ok = self.allocate_buffers(initial_w, initial_h);
        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
        }
        if !alloc_ok {
            return Err(MpvError::D3dInterop(
                "initial allocate_buffers failed".to_owned(),
            ));
        }
        self.init_mpv_render()?;
        Ok(())
    }

    pub(super) fn render_loop(&mut self) {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }

        let mut consecutive_recover_failures: u32 = 0;
        let mut pending_frame = false;

        while self.running.load(Ordering::Acquire) {
            let has_retired = {
                let (lock, _) = &*self.shared;
                !lock_unpoisoned(lock).retired.is_empty()
            };
            let timeout = if self.needs_recreate.load(Ordering::Relaxed) || has_retired {
                16
            } else if pending_frame {
                8
            } else {
                INFINITE
            };
            let wait_started = Instant::now();
            unsafe {
                let _ = WaitForSingleObject(self.wake_event.handle(), timeout);
            }
            let wait_us = perf::elapsed_us(wait_started);
            let wake_wall_us = perf::now_wall_us();
            let wake_mono_us = perf::mono_now_us();
            perf::phase("dx.wait", wait_started, 100_000);
            if !self.running.load(Ordering::Acquire) {
                break;
            }

            let mut slot_wait_us = 0u64;
            let mut info_wall_us = 0u64;
            let mut info_us = 0u64;

            // 1. Check DXGI_ERROR_DEVICE_REMOVED / TDR or explicit recreate request
            let device_removed = match &self.d3d11_device {
                Some(dev) => unsafe { dev.GetDeviceRemovedReason() }.is_err(),
                None => true,
            };
            let recreate_requested = self.needs_recreate.load(Ordering::Acquire);
            if device_removed || recreate_requested {
                if device_removed {
                    eprintln!(
                        "[mpv-dx-bridge] D3D11 device removed/missing; attempting recovery ({}/{MAX_RECOVERY_ATTEMPTS})",
                        consecutive_recover_failures + 1
                    );
                } else {
                    eprintln!(
                        "[mpv-dx-bridge] Recreate requested; rebuilding D3D11/WGL interop ({}/{MAX_RECOVERY_ATTEMPTS})",
                        consecutive_recover_failures + 1
                    );
                }
                let recover_started = Instant::now();
                let recovered = self.recover_device();
                perf::phase("dx.recover", recover_started, 50_000);
                if !recovered {
                    consecutive_recover_failures += 1;
                    if consecutive_recover_failures >= MAX_RECOVERY_ATTEMPTS {
                        eprintln!(
                            "[mpv-dx-bridge] Exceeded max recovery attempts ({MAX_RECOVERY_ATTEMPTS}); stopping render loop."
                        );
                        self.fatal_tdr.store(true, Ordering::Release);
                        self.running.store(false, Ordering::Release);
                        break;
                    }
                    self.needs_recreate.store(true, Ordering::Release);
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                consecutive_recover_failures = 0;
                self.needs_recreate.store(false, Ordering::Release);
            }

            // 2. Process atomic resize requests
            let packed = self.pending_resize.swap(0, Ordering::AcqRel);
            if packed != 0 {
                let req_w = (packed >> 32) as u32;
                let req_h = (packed & 0xFFFF_FFFF) as u32;
                let needs_alloc = {
                    let (lock, _) = &*self.shared;
                    let st = lock_unpoisoned(lock);
                    req_w > 0
                        && req_h > 0
                        && (req_w != st.current_width
                            || req_h != st.current_height
                            || !st.buffers_allocated)
                };
                if needs_alloc {
                    let alloc_started = Instant::now();
                    let allocated_ok = self.allocate_buffers(req_w, req_h);
                    perf::phase("dx.allocate", alloc_started, 50_000);
                    if allocated_ok {
                        // Force an immediate re-render of the current frame (even while paused)
                        // into the newly allocated generation so stale old-generation retained
                        // frames are replaced and retired slots drain promptly.
                        pending_frame = true;
                    } else {
                        self.needs_recreate.store(true, Ordering::Release);
                    }
                }
            }

            {
                let (lock, _) = &*self.shared;
                let mut st = lock_unpoisoned(lock);
                drain_completed_retired(&mut st);
            }

            if self.mpv_gl_ctx.is_null() {
                continue;
            }

            let update_started = Instant::now();
            let update_wall_us = perf::now_wall_us();
            let update_flags =
                unsafe { (self.mpv_client.api().render_context_update)(self.mpv_gl_ctx) };
            let update_us = perf::elapsed_us(update_started);
            if (update_flags & MPV_RENDER_UPDATE_FRAME) != 0 {
                pending_frame = true;
            }
            if !pending_frame {
                continue;
            }

            let (allocated, mut buf_idx) = {
                let (lock, _) = &*self.shared;
                let st = lock_unpoisoned(lock);
                if !st.buffers_allocated {
                    (false, None)
                } else {
                    let completed = self
                        .d3d11_consume_fence
                        .as_ref()
                        .map(|f| unsafe { f.GetCompletedValue() })
                        .unwrap_or(u64::MAX);
                    let idx = (0..NUM_BUFFERS).find(|&i| {
                        !st.slots[i].in_use
                            && st.slots[i].gl_registered_obj != 0
                            && completed >= st.slots[i].wgpu_done_fence
                    });
                    (true, idx)
                }
            };
            if !allocated {
                continue;
            }

            if buf_idx.is_none() {
                let slot_wait_started = Instant::now();
                let (lock, cvar) = &*self.shared;
                let guard = lock_unpoisoned(lock);
                let (guard, _) =
                    match cvar.wait_timeout_while(guard, Duration::from_millis(12), |st| {
                        let completed = self
                            .d3d11_consume_fence
                            .as_ref()
                            .map(|f| unsafe { f.GetCompletedValue() })
                            .unwrap_or(u64::MAX);
                        !(0..NUM_BUFFERS).any(|i| {
                            !st.slots[i].in_use
                                && st.slots[i].gl_registered_obj != 0
                                && completed >= st.slots[i].wgpu_done_fence
                        })
                    }) {
                        Ok(v) => v,
                        Err(e) => e.into_inner(),
                    };
                slot_wait_us = perf::elapsed_us(slot_wait_started);
                let completed = self
                    .d3d11_consume_fence
                    .as_ref()
                    .map(|f| unsafe { f.GetCompletedValue() })
                    .unwrap_or(u64::MAX);
                buf_idx = (0..NUM_BUFFERS).find(|&i| {
                    !guard.slots[i].in_use
                        && guard.slots[i].gl_registered_obj != 0
                        && completed >= guard.slots[i].wgpu_done_fence
                });
                // Never fall back to a slot whose wgpu_done_fence has not yet completed:
                // issuing ctx4.Wait(consume_fence, pending) on D3D11 before DX12 submits
                // causes a GPU queue AB-BA deadlock against DX12's Wait(produce_fence).
            }

            let Some(idx) = buf_idx else {
                perf::log("dx.no_slot", "after_wait=true");
                continue;
            };
            pending_frame = false;

            let (
                reg_obj,
                gl_fbo,
                width,
                height,
                gl_internal_format,
                generation,
                render_tex,
                shared_tex,
            ) = {
                let (lock, _) = &*self.shared;
                let st = lock_unpoisoned(lock);
                let s = &st.slots[idx];
                (
                    HANDLE(s.gl_registered_obj as *mut c_void),
                    s.gl_fbo,
                    st.current_width,
                    st.current_height,
                    st.gl_internal_format,
                    st.generation,
                    s.d3d_render_texture.clone(),
                    s.d3d_shared_texture.clone(),
                )
            };

            if reg_obj.is_invalid() {
                continue;
            }

            let Some(procs) = self.procs.as_ref() else {
                continue;
            };

            let mut reg_arr = [reg_obj];
            let lock_started = Instant::now();
            let locked = unsafe {
                (procs.wgl_dx_lock_objects)(
                    HANDLE(self.gl_hdevice as *mut c_void),
                    1,
                    reg_arr.as_mut_ptr(),
                )
            };
            perf::phase("dx.gl_lock", lock_started, 8_000);
            if locked == 0 {
                if self
                    .d3d11_device
                    .as_ref()
                    .map(|dev| unsafe { dev.GetDeviceRemovedReason() }.is_err())
                    .unwrap_or(true)
                {
                    self.needs_recreate.store(true, Ordering::Release);
                    self.wake_event.signal();
                }
                continue;
            }

            let mut fbo = mpv_opengl_fbo {
                fbo: gl_fbo as c_int,
                w: width as c_int,
                h: height as c_int,
                internal_format: gl_internal_format,
            };
            let mut flip: c_int = if self.flip_y.load(Ordering::Acquire) {
                1
            } else {
                0
            };
            let probe_enabled = perf::enabled();
            let no_block = false;
            // Keep target-time blocking enabled by default so frames present on
            // mpv's exact cadence (prevents uneven 24 fps -> 144 Hz fullscreen pacing).
            // The historical `NtSetTimerResolution` stalls are handled by
            // `MPV_HRT=never` in `ffi.rs`.
            let mut block_time: c_int = 1;
            let mut render_params = [
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_OPENGL_FBO,
                    data: (&mut fbo as *mut mpv_opengl_fbo).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_FLIP_Y,
                    data: (&mut flip as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                    data: (&mut block_time as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];

            let mut frame_info = mpv_render_frame_info::default();
            let mut info_rc = 0;
            let mut mpv_t0_us = 0i64;
            if probe_enabled {
                info_wall_us = perf::now_wall_us();
                let info_started = Instant::now();
                let api = self.mpv_client.api();
                let info_param = mpv_render_param {
                    type_: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&mut frame_info as *mut mpv_render_frame_info).cast(),
                };
                info_rc = unsafe { (api.render_context_get_info)(self.mpv_gl_ctx, info_param) };
                info_us = perf::elapsed_us(info_started);
                mpv_t0_us = unsafe { (api.get_time_us)(self.mpv_client.raw_handle()) };
            }

            let render_start_wall_us = perf::now_wall_us();
            let render_start_mono_us = perf::mono_now_us();
            let cb_count_start = perf::cb_count();
            let (last_cb_mono_us, last_cb_wall_us) = perf::last_callback_snapshot();
            if probe_enabled {
                perf::mark_render_start();
            }
            let render_started = Instant::now();
            let render_rc = unsafe {
                (self.mpv_client.api().render_context_render)(
                    self.mpv_gl_ctx,
                    render_params.as_mut_ptr(),
                )
            };
            let render_call_done = Instant::now();
            if probe_enabled {
                perf::mark_render_end();
            }
            let cb_count_end = perf::cb_count();
            let unlock_started = Instant::now();
            let unlock_rc = unsafe {
                (procs.wgl_dx_unlock_objects)(
                    HANDLE(self.gl_hdevice as *mut c_void),
                    1,
                    reg_arr.as_mut_ptr(),
                )
            };
            let unlock_us = unlock_started
                .elapsed()
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let total_us = render_started
                .elapsed()
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let render_us = render_call_done
                .duration_since(render_started)
                .as_micros()
                .min(u128::from(u64::MAX)) as u64;
            let end_mono_us = perf::mono_now_us();
            let end_wall_us = perf::now_wall_us();
            perf::phase("dx.render", render_started, 80_000);
            if probe_enabled {
                let mpv_t1_us =
                    unsafe { (self.mpv_client.api().get_time_us)(self.mpv_client.raw_handle()) };
                let target_time_us = target_time_to_us(frame_info.target_time, mpv_t0_us);
                let target_delta_start_us = target_time_us - mpv_t0_us;
                let target_delta_end_us = target_time_us - mpv_t1_us;
                let cb_to_wake_us = if last_cb_mono_us != 0 {
                    wake_mono_us.saturating_sub(last_cb_mono_us)
                } else {
                    0
                };
                let cb_to_start_us = if last_cb_mono_us != 0 {
                    render_start_mono_us.saturating_sub(last_cb_mono_us)
                } else {
                    0
                };
                perf::record_render(perf::RenderSample {
                    seq: 0,
                    wake_wall_us,
                    wake_mono_us,
                    wait_us,
                    update_wall_us,
                    update_us,
                    update_flags,
                    slot_wait_us,
                    info_wall_us,
                    info_us,
                    info_flags: frame_info.flags,
                    target_time_us,
                    render_start_wall_us,
                    render_start_mono_us,
                    render_us,
                    unlock_us,
                    total_us,
                    end_wall_us,
                    end_mono_us,
                    mpv_t0_us,
                    mpv_t1_us,
                    target_delta_start_us,
                    target_delta_end_us,
                    no_block,
                    info_rc,
                    unlock_rc,
                    render_rc,
                    cb_count_start,
                    cb_count_end,
                    last_cb_mono_us,
                    last_cb_wall_us,
                    cb_to_wake_us,
                    cb_to_start_us,
                });
            }
            if render_rc < 0 {
                eprintln!(
                    "[mpv-dx-bridge] mpv_render_context_render failed (rc={render_rc}, fmt=0x{gl_internal_format:x}): {}",
                    self.mpv_client.api().error_message(render_rc)
                );
                if self.use_10bit && gl_internal_format == GL_RGB10_A2 {
                    self.use_10bit = false;
                    let realloc_started = Instant::now();
                    let _ = self.allocate_buffers(width, height);
                    perf::phase("dx.realloc", realloc_started, 50_000);
                    pending_frame = true;
                    self.wake_event.signal();
                }
                continue;
            }

            let copy_started = Instant::now();
            let mut signaled_val = 0u64;
            let mut signal_failed = false;
            if let (Some(ctx4), Some(produce_fence), Some(dst), Some(src)) = (
                &self.d3d11_context,
                &self.d3d11_produce_fence,
                &shared_tex,
                &render_tex,
            ) {
                unsafe {
                    // Slot selection above already verified consume_fence.GetCompletedValue() >= wgpu_done,
                    // so DX12 has finished reading this slot and D3D11 never stalls behind an unsubmitted DX12 fence.
                    ctx4.CopyResource(dst, src);
                    let next_val = {
                        let (lock, _) = &*self.shared;
                        lock_unpoisoned(lock).produce_fence_value.saturating_add(1)
                    };
                    match ctx4.Signal(produce_fence, next_val) {
                        Ok(()) => {
                            {
                                let (lock, _) = &*self.shared;
                                let mut st = lock_unpoisoned(lock);
                                st.produce_fence_value = next_val;
                            }
                            signaled_val = next_val;
                            // Flush outside `self.shared` so a driver/WDDM stall cannot block the UI thread.
                            ctx4.Flush();
                        }
                        Err(e) => {
                            eprintln!(
                                "[mpv-dx-bridge] ID3D11DeviceContext4::Signal failed ({e}); aborting frame and recovering device"
                            );
                            signal_failed = true;
                        }
                    }
                }
            }
            perf::phase("dx.copy", copy_started, 10_000);
            if signal_failed {
                // Route fence-signal failure through step 1's bounded recovery loop so
                // `MAX_RECOVERY_ATTEMPTS`, backoff, `fatal_tdr`, and paused-frame redraw
                // (`pending_frame = true`) are all respected cleanly.
                self.needs_recreate.store(true, Ordering::Release);
                pending_frame = true;
                self.wake_event.signal();
                continue;
            }

            let published = {
                let (lock, _) = &*self.shared;
                let mut st = lock_unpoisoned(lock);
                if st.generation == generation
                    && st.slots[idx].wgpu_texture.is_some()
                    && st.slots[idx].wgpu_view.is_some()
                {
                    st.slots[idx].in_use = true;
                    let frame = ImportedVideoFrame {
                        texture: st.slots[idx].wgpu_texture.clone().unwrap(),
                        view: st.slots[idx].wgpu_view.clone().unwrap(),
                        width,
                        height,
                        generation,
                        buffer_index: idx,
                        fence_value: signaled_val,
                        fence_epoch: st.fence_epoch,
                    };
                    // Release an older unconsumed `latest_frame` slot if different from retained
                    if let Some(prev_unconsumed) = st.latest_frame.replace(frame.clone()) {
                        let keep_retained = st
                            .retained_frame
                            .as_ref()
                            .map(|r| {
                                r.generation == prev_unconsumed.generation
                                    && r.buffer_index == prev_unconsumed.buffer_index
                            })
                            .unwrap_or(false);
                        if !keep_retained && prev_unconsumed.generation == st.generation {
                            st.slots[prev_unconsumed.buffer_index].in_use = false;
                        }
                    }
                    Some(frame)
                } else {
                    None
                }
            };

            perf::note_publish(published.is_some());
            if let (Some(cb), Some(frame)) = (&self.on_frame, &published) {
                cb(frame);
            }
        }

        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
        }
    }
}

pub(super) fn has_non_pinned_in_use_slot(st: &SharedState) -> bool {
    let retained_idx = st
        .retained_frame
        .as_ref()
        .filter(|f| f.generation == st.generation)
        .map(|f| f.buffer_index);
    let latest_idx = st
        .latest_frame
        .as_ref()
        .filter(|f| f.generation == st.generation)
        .map(|f| f.buffer_index);
    let in_use: [bool; NUM_BUFFERS] = std::array::from_fn(|i| st.slots[i].in_use);
    has_non_pinned_in_use_indices(&in_use, retained_idx, latest_idx)
}

pub(super) fn has_non_pinned_in_use_indices(
    in_use: &[bool],
    retained_idx: Option<usize>,
    latest_idx: Option<usize>,
) -> bool {
    in_use
        .iter()
        .enumerate()
        .any(|(i, &used)| used && Some(i) != retained_idx && Some(i) != latest_idx)
}

pub(super) fn target_time_to_us(target_time: i64, mpv_t0_us: i64) -> i64 {
    if target_time <= 0 {
        return 0;
    }
    let as_us_from_ns = target_time / 1000;
    if mpv_t0_us <= 0 {
        return as_us_from_ns;
    }
    // Geometric midpoint between 1x (microseconds) and 1000x (nanoseconds) is sqrt(1000) ~= 31.6.
    if target_time > mpv_t0_us.saturating_mul(32) {
        as_us_from_ns
    } else {
        target_time
    }
}
