use super::*;

impl ApplicationHandler<AppUserEvent> for DesktopApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }

        let attrs = WindowAttributes::default()
            .with_title("Hybrid Player")
            .with_decorations(false)
            .with_transparent(false)
            .with_window_icon(load_app_window_icon())
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_min_inner_size(LogicalSize::new(640.0, 360.0))
            .with_visible(false);

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to create application window: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let accesskit =
            AccessKitAdapter::with_event_loop_proxy(event_loop, &window, self.proxy.clone());

        let hwnd = match extract_hwnd_from_winit(&window) {
            Ok(h) => h,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to extract Win32 window handle: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let _ = apply_null_brush(hwnd);
        let subclass = match WindowSubclass::install(hwnd, to_shell_theme(self.bridge.ui.theme)) {
            Ok(sc) => sc,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Startup Error",
                    &format!("Failed to install Win32 window subclass: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let proxy_clone = self.proxy.clone();
        subclass.set_event_callback(move |ev| {
            let _ = proxy_clone.send_event(AppUserEvent::Shell(ev));
        });

        self.bridge.attach_smtc(hwnd);
        if self.bridge.mpv.is_none() {
            let _ = self.bridge.init_mpv_engine_with_wid(Some(hwnd.0 as isize));
        }

        // Try hardware DX12 first, then WARP software DX12, then any available wgpu backend.
        let acquire_gpu = |backends: wgpu::Backends,
                           force_fallback: bool|
         -> Result<(wgpu::Surface<'static>, wgpu::Adapter), String> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                flags: wgpu::InstanceFlags::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                backend_options: wgpu::BackendOptions::default(),
                display: None,
            });
            let surface = instance
                .create_surface(Arc::clone(&window))
                .map_err(|e| format!("create wgpu surface: {e}"))?;
            let adapter = self
                .rt
                .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: if force_fallback {
                        wgpu::PowerPreference::LowPower
                    } else {
                        wgpu::PowerPreference::HighPerformance
                    },
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: force_fallback,
                    apply_limit_buckets: true,
                }))
                .map_err(|e| format!("request adapter: {e}"))?;
            Ok((surface, adapter))
        };

        let (surface, adapter) = match acquire_gpu(wgpu::Backends::DX12, false)
            .or_else(|e1| {
                eprintln!(
                    "[hybrid-app] Hardware DX12 adapter unavailable ({e1}); trying WARP fallback"
                );
                acquire_gpu(wgpu::Backends::DX12, true)
            })
            .or_else(|e2| {
                eprintln!("[hybrid-app] DX12 WARP unavailable ({e2}); trying all wgpu backends");
                acquire_gpu(wgpu::Backends::all(), false)
            })
            .or_else(|e3| {
                eprintln!(
                    "[hybrid-app] Hardware backends unavailable ({e3}); trying software fallback"
                );
                acquire_gpu(wgpu::Backends::all(), true)
            }) {
            Ok(pair) => pair,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Graphics Error",
                    &format!(
                        "Could not initialize Direct3D 12 or fallback graphics adapter.\n\nDetails: {err}"
                    ),
                );
                event_loop.exit();
                return;
            }
        };

        let (device, queue) =
            match self
                .rt
                .block_on(
                    adapter.request_device(&wgpu::DeviceDescriptor {
                        label: Some("hybrid-app-device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                            .using_resolution(adapter.limits()),
                        memory_hints: wgpu::MemoryHints::MemoryUsage,
                        ..Default::default()
                    }),
                ) {
                Ok(pair) => pair,
                Err(err) => {
                    show_startup_error_dialog(
                        "Hybrid Player Graphics Error",
                        &format!("Failed to initialize GPU device: {err}"),
                    );
                    event_loop.exit();
                    return;
                }
            };
        let device = Arc::new(device);
        let queue = Arc::new(queue);

        let size = window.inner_size();
        let dpr = window.scale_factor() as f32;
        let logical_w = ((size.width as f32) / dpr).round().max(320.0) as u32;
        let logical_h = ((size.height as f32) / dpr).round().max(240.0) as u32;

        let caps = surface.get_capabilities(&adapter);
        let adapter_info = adapter.get_info();
        if perf_probe::enabled() {
            perf_probe::log("gpu.adapter", &format!("{adapter_info:?}"));
        }
        let hdr_info = surface.display_hdr_info(&adapter);
        let hdr_negotiation = negotiate_surface_color_config(&caps, &adapter_info, &hdr_info);
        let format = hdr_negotiation.format;
        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
            .or_else(|| caps.alpha_modes.first().copied())
            .unwrap_or(wgpu::CompositeAlphaMode::Opaque);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: hdr_negotiation.color_space,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);
        self.bridge.hdr_output = hdr_negotiation.output_mode != OutputColorMode::Sdr;

        let mut gpu_bridge = match UiGpuBridge::new(
            &device,
            &queue,
            format,
            surface_config.width,
            surface_config.height,
            EffectInstanceConfig {
                width: logical_w,
                height: logical_h,
                dpr,
                ..EffectInstanceConfig::default()
            },
        ) {
            Ok(gb) => gb,
            Err(err) => {
                show_startup_error_dialog(
                    "Hybrid Player Graphics Error",
                    &format!("Failed to initialize UI compositor: {err}"),
                );
                event_loop.exit();
                return;
            }
        };
        gpu_bridge
            .compositor
            .set_output_color_space(hdr_negotiation.output_mode, hdr_negotiation.sdr_white_nits);
        gpu_bridge
            .compositor
            .graph
            .effects
            .faulty
            .randomize_time_offset();

        let (dx_init_w, dx_init_h) = self
            .bridge
            .video_dimensions
            .unwrap_or((surface_config.width, surface_config.height));
        let dx_bridge = if let Some(mpv) = &self.bridge.mpv {
            let win_clone = Arc::clone(&window);
            match hybrid_mpv_engine::DxBridge::new(
                Arc::clone(mpv),
                Arc::clone(&device),
                Arc::clone(&queue),
                &adapter,
                dx_init_w,
                dx_init_h,
                // mpv's FLIP_Y is for rendering into the OpenGL *default*
                // framebuffer. We render into an FBO whose texture is later
                // sampled by our own top-left-UV blit, so flipping here would
                // display the video upside down.
                false,
                Some(Arc::new(move |_| win_clone.request_redraw())),
            ) {
                Ok(dx) => {
                    let is_10bit_surface = matches!(
                        surface_config.format,
                        wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
                    );
                    sync_mpv_hdr_options(mpv, hdr_negotiation, is_10bit_surface && dx.is_10bit());
                    Some(dx)
                }
                Err(err) => {
                    if !mpv.is_subprocess() {
                        eprintln!(
                            "[hybrid-app] DxBridge unavailable ({err}); trying mpv --wid subprocess fallback"
                        );
                        if let Err(sub_err) =
                            self.bridge.fallback_to_mpv_subprocess(hwnd.0 as isize)
                        {
                            eprintln!("[hybrid-app] mpv --wid fallback unavailable: {sub_err}");
                        }
                    }
                    None
                }
            }
        } else {
            None
        };

        if let Some(server) = &self.single_instance {
            let proxy = self.proxy.clone();
            server.start_listener(Some(hwnd), move |args| {
                let _ = proxy.send_event(AppUserEvent::SingleInstanceArgs(args));
            });
        }

        if !self.cli.focus_only && !self.cli.media_inputs.is_empty() {
            let first_url = self
                .cli
                .media_inputs
                .iter()
                .find(|s| is_network_media_arg(s))
                .cloned();
            let paths: Vec<PathBuf> = self
                .cli
                .media_inputs
                .iter()
                .filter(|s| !is_network_media_arg(s))
                .map(PathBuf::from)
                .collect();
            if !paths.is_empty() {
                self.bridge.open_files(&paths, true, true);
            } else if let Some(url) = first_url {
                self.bridge.open_url_or_path(&url);
            }
        }

        self.last_shell_theme = self.bridge.ui.theme;
        self.last_window_title = self.bridge.ui.window_title.clone();
        window.set_title(&self.bridge.ui.window_title);

        let last_dx_10bit = matches!(
            surface_config.format,
            wgpu::TextureFormat::Rgb10a2Unorm | wgpu::TextureFormat::Rgba16Float
        ) && dx_bridge.as_ref().is_some_and(|dx| dx.is_10bit());

        self.state = Some(DesktopSurfaceState {
            window: Arc::clone(&window),
            surface,
            surface_config,
            adapter,
            device,
            queue,
            gpu_bridge,
            subclass,
            accesskit,
            dx_bridge,
            last_dx_video_dims: self.bridge.video_dimensions,
            last_dx_10bit,
            hdr_negotiation,
            last_frame_output: None,
            uploaded_image_sources: HashMap::new(),
        });

        // Cloak in DWM before ShowWindow(SW_MAXIMIZE) so the window is never revealed
        // unpainted while maximizing, resizing the swapchain, and rendering the first frame.
        let _ = hybrid_win32_shell::set_window_cloaked(hwnd, true);
        if let Some(st) = &self.state {
            st.subclass.maximize();
            let sz = st.window.inner_size();
            let dpr = st.window.scale_factor() as f32;
            let lw = ((sz.width as f32) / dpr).round().max(320.0);
            let lh = ((sz.height as f32) / dpr).round().max(240.0);
            self.bridge.ui.viewport_w = lw;
            self.bridge.ui.viewport_h = lh;
            self.bridge.ui.dpr = dpr;
        }
        if let Some(st) = &mut self.state {
            let sz = st.window.inner_size();
            if sz.width > 0
                && sz.height > 0
                && (st.surface_config.width != sz.width || st.surface_config.height != sz.height)
            {
                st.surface_config.width = sz.width;
                st.surface_config.height = sz.height;
                st.surface.configure(&st.device, &st.surface_config);
                st.gpu_bridge.resize(&st.device, sz.width, sz.height);
                resize_idle_dx_bridge(st, sz.width, sz.height);
            }
        }
        self.sync_window_maximize_state();
        self.render_frame();
        window.set_visible(true);
        let _ = hybrid_win32_shell::set_window_cloaked(hwnd, false);
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppUserEvent) {
        match event {
            AppUserEvent::Wake => {}
            AppUserEvent::SingleInstanceArgs(args) => {
                let mut paths = Vec::new();
                let mut first_url = None;
                for raw in args {
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed == "--focus"
                        || (trimmed.starts_with("--") && !std::path::Path::new(trimmed).exists())
                    {
                        continue;
                    }
                    if is_network_media_arg(trimmed) {
                        if first_url.is_none() {
                            first_url = Some(trimmed.to_string());
                        }
                    } else {
                        paths.push(PathBuf::from(trimmed));
                    }
                }
                if !paths.is_empty() {
                    self.bridge.open_files(&paths, true, true);
                } else if let Some(url) = first_url {
                    self.bridge.open_url_or_path(&url);
                }
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    if st.window.is_minimized() == Some(true) {
                        st.window.set_minimized(false);
                    }
                    st.window.focus_window();
                    st.window.request_redraw();
                }
            }
            AppUserEvent::Shell(ev) => match ev {
                ShellWindowEvent::MaxButtonHovered(hovered) => {
                    let mut changed = false;
                    if hovered {
                        if self.bridge.ui.hovered_target != Some(HitTarget::TitlebarMaximize) {
                            self.bridge.ui.hovered_target = Some(HitTarget::TitlebarMaximize);
                            changed = true;
                        }
                    } else if self.bridge.ui.hovered_target == Some(HitTarget::TitlebarMaximize) {
                        self.bridge.ui.hovered_target = None;
                        changed = true;
                    }
                    if let Some(st) = &self.state {
                        if hovered {
                            st.window.set_cursor(CursorIcon::Pointer);
                        }
                        if changed {
                            self.ui_dirty = true;
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::MaxButtonClicked => {
                    self.handle_hit_action(&HitTarget::TitlebarMaximize, None, None, event_loop);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
                ShellWindowEvent::MiniPlayerDoubleClicked => {
                    if self.bridge.ui.mini_player {
                        self.set_mini_player(false);
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::DpiChanged { scale_factor, .. } => {
                    if let Some(st) = &mut self.state {
                        let dpr = scale_factor as f32;
                        let size = st.window.inner_size();
                        if size.width > 0 && size.height > 0 {
                            let lw = ((size.width as f32) / dpr).round().max(320.0) as u32;
                            let lh = ((size.height as f32) / dpr).round().max(240.0) as u32;
                            let _ = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                            st.surface_config.width = size.width;
                            st.surface_config.height = size.height;
                            st.surface.configure(&st.device, &st.surface_config);
                            st.gpu_bridge.resize(&st.device, size.width, size.height);
                            st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                            if self.bridge.video_dimensions.is_none() {
                                resize_idle_dx_bridge(st, size.width, size.height);
                            }
                            self.ui_dirty = true;
                            st.window.request_redraw();
                        }
                    }
                }
                ShellWindowEvent::FullscreenChanged(fs) => {
                    log_fullscreen_event(
                        "changed",
                        &format!("is_fullscreen={fs}"),
                        &self.bridge.user_data_dir,
                    );
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
                ShellWindowEvent::MaximizedChanged(_) | ShellWindowEvent::BoundsAnimating(_) => {
                    self.sync_window_maximize_state();
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            },
            AppUserEvent::AccessKit(ak_ev) => match ak_ev.window_event {
                accesskit_winit::WindowEvent::InitialTreeRequested => {
                    let frame = self.ui_engine.build_frame(&self.bridge.ui);
                    if let Some(st) = &mut self.state {
                        let a11y_dpr = st.window.scale_factor();
                        st.accesskit.update_if_active(|| {
                            scale_a11y_tree_for_window(&frame.a11y_tree, a11y_dpr)
                        });
                        st.last_frame_output = Some(frame);
                        st.window.request_redraw();
                    }
                }
                accesskit_winit::WindowEvent::ActionRequested(req) => {
                    let frame = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.clone())
                        .unwrap_or_else(|| self.ui_engine.build_frame(&self.bridge.ui));

                    if req.action == Action::Click {
                        if let Some(target) =
                            find_hit_target_for_accesskit_node(&frame, req.target_node)
                        {
                            if matches!(
                                target,
                                HitTarget::TitlebarMinimize
                                    | HitTarget::TitlebarMaximize
                                    | HitTarget::TitlebarClose
                                    | HitTarget::MiniPlayerToggle
                                    | HitTarget::FullscreenToggle
                            ) {
                                self.handle_hit_action(&target, None, None, event_loop);
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    if dispatch_accesskit_request(&mut self.bridge, &mut self.input, &frame, &req) {
                        self.ui_dirty = true;
                        if self.bridge.quit_requested {
                            event_loop.exit();
                        }
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                    }
                }
                accesskit_winit::WindowEvent::AccessibilityDeactivated => {}
            },
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(st) = &mut self.state {
            st.accesskit.process_event(&st.window, &event);
        }

        match event {
            WindowEvent::CloseRequested => {
                self.bridge.shutdown_for_exit();
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(st) = &mut self.state {
                    if new_size.width > 0 && new_size.height > 0 {
                        let dpr = st.window.scale_factor() as f32;
                        let lw = ((new_size.width as f32) / dpr).round().max(320.0) as u32;
                        let lh = ((new_size.height as f32) / dpr).round().max(240.0) as u32;
                        st.surface_config.width = new_size.width;
                        st.surface_config.height = new_size.height;
                        st.surface.configure(&st.device, &st.surface_config);
                        st.gpu_bridge
                            .resize(&st.device, new_size.width, new_size.height);
                        st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                        if self.bridge.video_dimensions.is_none() {
                            resize_idle_dx_bridge(st, new_size.width, new_size.height);
                        }
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Moved(_) => {
                if let Some(st) = &mut self.state {
                    let (changed, reconfig) = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                    if reconfig {
                        st.surface.configure(&st.device, &st.surface_config);
                    }
                    if changed {
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(st) = &mut self.state {
                    let dpr = scale_factor as f32;
                    let size = st.window.inner_size();
                    if size.width > 0 && size.height > 0 {
                        let lw = ((size.width as f32) / dpr).round().max(320.0) as u32;
                        let lh = ((size.height as f32) / dpr).round().max(240.0) as u32;
                        let _ = refresh_surface_hdr_if_needed(st, &mut self.bridge);
                        st.surface_config.width = size.width;
                        st.surface_config.height = size.height;
                        st.surface.configure(&st.device, &st.surface_config);
                        st.gpu_bridge.resize(&st.device, size.width, size.height);
                        st.gpu_bridge.update_instance_dpr(lw, lh, dpr);
                        if self.bridge.video_dimensions.is_none() {
                            resize_idle_dx_bridge(st, size.width, size.height);
                        }
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor())
                    .unwrap_or(1.0);
                self.cursor_dip = ((position.x / dpr) as f32, (position.y / dpr) as f32);
                self.input.cursor_tracker.record_activity(Instant::now());
                self.input.chrome_hide.record_activity(Instant::now());
                self.bridge.ui.notify_activity();

                let mut needs_redraw = false;

                if self.update_playlist_drag_at_cursor() {
                    needs_redraw = true;
                } else if let Some((ref slider_target, rect)) = self.active_slider_drag.clone() {
                    if *slider_target == HitTarget::VolumeSlider {
                        let boost = self.bridge.ui.volume_boost_enabled;
                        // Track is drawn inset 4px from the slider rect on each
                        // side (layout.rs), so use the same inset bounds here or
                        // the thumb and drag position won't line up (~4px drift).
                        let pct = self.bridge.ui.volume_spring.handle_drag(
                            self.cursor_dip.0,
                            rect.x + 4.0,
                            rect.x + rect.width - 4.0,
                            boost,
                        );
                        self.bridge.set_volume_pct(pct);
                    } else {
                        let rx = if rect.width > 0.0 {
                            ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        let ry = if rect.height > 0.0 {
                            ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        if *slider_target == HitTarget::ProgressSeek {
                            self.bridge.preview_seek_normalized(rx as f64);
                        } else {
                            self.bridge
                                .apply_hit_with_ratio(slider_target, Some(rx), Some(ry));
                        }
                    }
                    needs_redraw = true;
                }

                // Forward pointer coordinates to interactive welcome shaders
                if self.bridge.ui.welcome_active {
                    let vw = self.bridge.ui.viewport_w.max(1.0);
                    let vh = self.bridge.ui.viewport_h.max(1.0);
                    self.bridge.ui.dither_cfg.mouse_pos_px = [self.cursor_dip.0, self.cursor_dip.1];
                    self.bridge.ui.particles_cfg.mouse_ndc = [
                        (self.cursor_dip.0 / vw) * 2.0 - 1.0,
                        -((self.cursor_dip.1 / vh) * 2.0 - 1.0),
                    ];
                    self.bridge.ui.faulty_cfg.mouse_uv = [
                        (self.cursor_dip.0 / vw).clamp(0.0, 1.0),
                        (1.0 - (self.cursor_dip.1 / vh)).clamp(0.0, 1.0),
                    ];
                    self.bridge.ui.gridmotion_cfg.pointer_x = self.cursor_dip.0;
                    needs_redraw = true;
                }

                let hit_region = self
                    .state
                    .as_ref()
                    .and_then(|s| s.last_frame_output.as_ref())
                    .and_then(|f| {
                        self.ui_engine
                            .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                            .cloned()
                    });

                let next_hover = hit_region.as_ref().map(|r| r.target.clone());
                if self.bridge.ui.hovered_target != next_hover {
                    self.bridge.ui.hovered_target = next_hover.clone();
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                    if next_hover == Some(HitTarget::UnlockControls) {
                        self.bridge.ui.set_unlock_hovered(true);
                    }
                    needs_redraw = true;
                }
                if self.bridge.ui.hovered_target != Some(HitTarget::UnlockControls) {
                    self.bridge.ui.set_unlock_hovered(false);
                }

                let next_grid_card = if self.bridge.ui.welcome_active
                    && self.bridge.ui.welcome_background == WelcomeBackgroundKind::Gridmotion
                    && self.bridge.ui.active_modal.is_none()
                    && next_hover.is_none()
                {
                    self.state.as_ref().and_then(|st| {
                        st.gpu_bridge
                            .compositor
                            .graph
                            .effects
                            .grid_motion
                            .hit_test_card(
                                self.cursor_dip.0,
                                self.cursor_dip.1,
                                self.bridge.ui.viewport_w,
                                self.bridge.ui.viewport_h,
                            )
                    })
                } else {
                    None
                };
                if self.bridge.ui.gridmotion_cfg.hovered_card != next_grid_card {
                    self.bridge.ui.gridmotion_cfg.hovered_card = next_grid_card;
                    needs_redraw = true;
                }

                // Update seekbar hover thumbnail norm & async thumbnail extraction (suppressed while dragging)
                let next_thumb = if self.active_slider_drag.is_none() {
                    hit_region.as_ref().and_then(|region| {
                        if (region.target == HitTarget::ProgressSeek
                            || matches!(region.target, HitTarget::ChapterMarker(_)))
                            && !self.bridge.ui.welcome_active
                            && !self.bridge.ui.is_live_stream
                            && self.bridge.ui.duration_secs > 0.0
                            && self.bridge.has_local_seek_thumbnails()
                            && region.rect.width > 0.0
                        {
                            if let Some(prog_reg) = self
                                .state
                                .as_ref()
                                .and_then(|s| s.last_frame_output.as_ref())
                                .and_then(|f| {
                                    f.hit_regions
                                        .iter()
                                        .find(|r| r.target == HitTarget::ProgressSeek)
                                })
                            {
                                if prog_reg.rect.width > 0.0 {
                                    return Some(
                                        ((self.cursor_dip.0 - prog_reg.rect.x)
                                            / prog_reg.rect.width)
                                            .clamp(0.0, 1.0),
                                    );
                                }
                            }
                            Some(
                                ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                    .clamp(0.0, 1.0),
                            )
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };
                if self.bridge.ui.hover_thumb_norm != next_thumb {
                    let was_has_frame = self.bridge.ui.hover_thumb_has_frame;
                    let entered_seekbar = self.bridge.ui.hover_thumb_norm.is_none();
                    self.bridge.ui.hover_thumb_norm = next_thumb;
                    if let Some(norm) = next_thumb {
                        self.bridge.request_seek_thumbnail(norm);
                        let has_cur = self.bridge.get_seek_thumbnail_rgba(norm).is_some();
                        if has_cur {
                            self.bridge.ui.hover_thumb_has_frame = true;
                            if !was_has_frame {
                                self.bridge.ui.anim.trigger_hover_thumb_in();
                            }
                        } else if entered_seekbar {
                            self.bridge.ui.hover_thumb_has_frame = false;
                        }
                        self.bridge.ui.hover_thumb_loading =
                            !has_cur && self.bridge.is_seek_thumb_pending(norm);
                    } else {
                        self.bridge.ui.hover_thumb_has_frame = false;
                        self.bridge.ui.hover_thumb_loading = false;
                    }
                    needs_redraw = true;
                }

                if self.bridge.ui.auto_hide_controls {
                    self.bridge.ui.auto_hide_controls = false;
                    needs_redraw = true;
                }

                if let Some(st) = &self.state {
                    st.window.set_cursor_visible(true);
                    let icon = if self.playlist_resize_drag.is_some() {
                        CursorIcon::EwResize
                    } else if self.active_slider_drag.is_some()
                        || self.playlist_row_drag.is_some_and(|d| d.active)
                    {
                        CursorIcon::Grabbing
                    } else {
                        match hit_region.as_ref().map(|r| r.cursor) {
                            Some(CursorHint::Pointer) => CursorIcon::Pointer,
                            Some(CursorHint::Text) => CursorIcon::Text,
                            Some(CursorHint::Grab) => {
                                if self.mouse_down {
                                    CursorIcon::Grabbing
                                } else {
                                    CursorIcon::Grab
                                }
                            }
                            Some(CursorHint::ResizeEw) => CursorIcon::EwResize,
                            Some(CursorHint::Default) | None => CursorIcon::Default,
                        }
                    };
                    st.window.set_cursor(icon);
                    if needs_redraw {
                        self.ui_dirty = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.bridge.ui.hovered_target.is_some()
                    || self.bridge.ui.hover_thumb_norm.is_some()
                {
                    self.bridge.ui.hovered_target = None;
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                    self.bridge.ui.hover_thumb_norm = None;
                    self.bridge.ui.hover_thumb_has_frame = false;
                    self.bridge.ui.hover_thumb_loading = false;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.mouse_down = state == ElementState::Pressed;
                if state == ElementState::Pressed {
                    self.bridge.ui.focus_visible = false;
                    self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                }
                let ctx = self.current_input_context();
                if let Some(btn_code) = map_mouse_button(button) {
                    let actions = match state {
                        ElementState::Pressed => {
                            self.input
                                .on_mouse_button_down(Instant::now(), btn_code, &ctx)
                        }
                        ElementState::Released => self.input.on_mouse_button_up(btn_code),
                    };
                    self.dispatch_input_actions(actions, event_loop);
                }

                if button == MouseButton::Left && state == ElementState::Pressed {
                    self.suppress_next_left_release = false;
                    let hit = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .and_then(|f| {
                            self.ui_engine
                                .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                .cloned()
                        });
                    if let Some(region) = hit {
                        self.pending_video_click = None;
                        if !(self.bridge.ui.mini_player
                            && self.bridge.ui.active_dropdown.is_none()
                            && region.target == HitTarget::TitlebarDrag)
                        {
                            self.last_mini_drag_press = None;
                        }
                        if self.bridge.ui.mini_player
                            && self.bridge.ui.active_dropdown.is_none()
                            && region.target == HitTarget::TitlebarDrag
                        {
                            let now = Instant::now();
                            let is_double_click = self.last_mini_drag_press.take().is_some_and(
                                |(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                },
                            );
                            if is_double_click {
                                self.suppress_next_left_release = true;
                                self.set_mini_player(false);
                            } else {
                                self.last_mini_drag_press = Some((now, self.cursor_dip));
                                self.suppress_next_left_release = true;
                                if let Some(st) = &self.state {
                                    let pos_before = st.window.outer_position().ok();
                                    let _ = st.window.drag_window();
                                    if st.window.outer_position().ok() != pos_before {
                                        self.last_mini_drag_press = None;
                                    }
                                }
                            }
                            self.mouse_down = false;
                        } else if self.begin_playlist_drag_if_hit(&region) {
                        } else if is_slider_target(&region.target) {
                            self.active_slider_drag = Some((region.target.clone(), region.rect));
                            if region.target == HitTarget::ProgressSeek {
                                let rx = if region.rect.width > 0.0 {
                                    ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                self.bridge.is_dragging_progress = true;
                                self.bridge.ui.is_dragging_progress = true;
                                self.bridge.ui.hover_thumb_norm = None;
                                self.bridge.ui.hover_thumb_has_frame = false;
                                self.bridge.ui.hover_thumb_loading = false;
                                if !self.bridge.ui.is_live_stream
                                    && self.bridge.ui.duration_secs > 0.0
                                {
                                    self.bridge.seek_normalized(rx as f64);
                                }
                            } else if region.target == HitTarget::VolumeSlider {
                                self.bridge.ui.volume_spring.dragging = true;
                                let boost = self.bridge.ui.volume_boost_enabled;
                                // Match the inset track geometry (layout.rs).
                                let pct = self.bridge.ui.volume_spring.handle_drag(
                                    self.cursor_dip.0,
                                    region.rect.x + 4.0,
                                    region.rect.x + region.rect.width - 4.0,
                                    boost,
                                );
                                self.bridge.set_volume_pct(pct);
                            } else {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    } else if self.bridge.ui.mini_player && self.bridge.ui.active_dropdown.is_none()
                    {
                        self.pending_video_click = None;
                        let now = Instant::now();
                        let is_double_click =
                            self.last_mini_drag_press
                                .take()
                                .is_some_and(|(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                });
                        if is_double_click {
                            self.suppress_next_left_release = true;
                            self.set_mini_player(false);
                        } else {
                            self.last_mini_drag_press = Some((now, self.cursor_dip));
                            self.suppress_next_left_release = true;
                            if let Some(st) = &self.state {
                                let pos_before = st.window.outer_position().ok();
                                let _ = st.window.drag_window();
                                if st.window.outer_position().ok() != pos_before {
                                    self.last_mini_drag_press = None;
                                }
                            }
                        }
                        self.mouse_down = false;
                    }
                } else if button == MouseButton::Left && state == ElementState::Released {
                    if self.suppress_next_left_release {
                        self.suppress_next_left_release = false;
                        self.pending_video_click = None;
                        self.ui_dirty = true;
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                        return;
                    }
                    if self.finish_playlist_drag() {
                        return;
                    }
                    if let Some((slider_target, rect)) = self.active_slider_drag.take() {
                        if slider_target == HitTarget::ProgressSeek {
                            self.bridge.is_dragging_progress = false;
                            self.bridge.ui.is_dragging_progress = false;
                        }
                        if slider_target == HitTarget::VolumeSlider {
                            self.bridge.ui.volume_spring.release();
                        } else if matches!(slider_target, HitTarget::EqBandSlider(_)) {
                            self.handle_hit_action(
                                &slider_target,
                                Some(rect),
                                Some(self.cursor_dip),
                                event_loop,
                            );
                            self.bridge.flush_eq_debounce();
                        } else {
                            self.handle_hit_action(
                                &slider_target,
                                Some(rect),
                                Some(self.cursor_dip),
                                event_loop,
                            );
                            self.bridge.flush_pending_db_save();
                        }
                        self.ui_dirty = true;
                        if let Some(st) = &self.state {
                            st.window.request_redraw();
                        }
                        return;
                    }

                    let hit = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .and_then(|f| {
                            self.ui_engine
                                .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                .cloned()
                        });
                    if let Some(region) = hit {
                        self.pending_video_click = None;
                        if !matches!(
                            region.target,
                            HitTarget::PlaylistSearch
                                | HitTarget::NetworkStreamInput
                                | HitTarget::ShortcutSearch
                        ) {
                            self.bridge.set_focused_input(None);
                        }
                        if !matches!(
                            region.target,
                            HitTarget::ModalBackdrop
                                | HitTarget::ModalPanelSurface
                                | HitTarget::DropdownBackdrop
                                | HitTarget::PopoverSurface
                                | HitTarget::BgAccordionSurface
                                | HitTarget::ControlsBarSurface
                                | HitTarget::PlaylistSurface
                                | HitTarget::WelcomeContentSurface
                                | HitTarget::VolumeContainerSurface
                                | HitTarget::ShortcutScrollArea
                        ) {
                            self.bridge.ui.focused_target = Some(region.target.clone());
                        }
                        if self.bridge.ui.mini_player && region.target == HitTarget::TitlebarDrag {
                            let now = Instant::now();
                            let is_double_click =
                                self.last_left_release
                                    .take()
                                    .is_some_and(|(prev_at, (px, py))| {
                                        now.saturating_duration_since(prev_at)
                                            <= Duration::from_millis(450)
                                            && (self.cursor_dip.0 - px).abs() <= 6.0
                                            && (self.cursor_dip.1 - py).abs() <= 6.0
                                    });
                            if is_double_click {
                                self.set_mini_player(false);
                            } else {
                                self.last_left_release = Some((now, self.cursor_dip));
                            }
                        } else {
                            self.last_left_release = None;
                            if region.target == HitTarget::WelcomeContentSurface {
                                if self.bridge.ui.playlist.open && !self.bridge.ui.locked {
                                    self.bridge.toggle_playlist();
                                }
                            } else {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    } else {
                        self.bridge.set_focused_input(None);
                        self.bridge.ui.focused_target = None;
                        let now = Instant::now();
                        let is_double_click =
                            self.last_left_release
                                .take()
                                .is_some_and(|(prev_at, (px, py))| {
                                    now.saturating_duration_since(prev_at)
                                        <= Duration::from_millis(450)
                                        && (self.cursor_dip.0 - px).abs() <= 6.0
                                        && (self.cursor_dip.1 - py).abs() <= 6.0
                                });
                        if is_double_click {
                            self.pending_video_click = None;
                            if self.bridge.ui.mini_player {
                                self.set_mini_player(false);
                            } else if self.bridge.ui.double_click_fullscreen
                                && !self.bridge.ui.locked
                                && self.bridge.ui.active_modal.is_none()
                            {
                                if let Some(st) = &self.state {
                                    let next = !st.subclass.is_fullscreen();
                                    let _ = st.subclass.set_fullscreen(next);
                                }
                                self.sync_window_maximize_state();
                                self.ui_dirty = true;
                            }
                        } else {
                            self.last_left_release = Some((now, self.cursor_dip));
                            if !self.bridge.ui.mini_player
                                && !self.bridge.ui.locked
                                && self.bridge.ui.active_modal.is_none()
                            {
                                if self.bridge.ui.playlist.open {
                                    self.bridge.toggle_playlist();
                                } else if !self.bridge.ui.welcome_active
                                    && self.bridge.current_file.is_some()
                                {
                                    if !self.bridge.ui.double_click_fullscreen {
                                        self.bridge.toggle_play();
                                    } else {
                                        self.pending_video_click =
                                            Some(now + Duration::from_millis(250));
                                    }
                                }
                            }
                        }
                    }
                }

                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor() as f32)
                    .unwrap_or(1.0)
                    .max(0.5);
                let scroll_dy = match delta {
                    MouseScrollDelta::LineDelta(_x, y) => -y * 42.0,
                    MouseScrollDelta::PixelDelta(PhysicalPosition { x: _, y }) => -(y as f32) / dpr,
                };

                let hovered_target = self
                    .state
                    .as_ref()
                    .and_then(|s| s.last_frame_output.as_ref())
                    .and_then(|f| {
                        self.ui_engine
                            .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                    })
                    .map(|r| r.target.clone());
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => (x as f32, y as f32),
                };

                if let Some(kind) = self.bridge.ui.active_dropdown {
                    let total = dropdown_total_items(kind, &self.bridge.ui);
                    let full_h = 12.0 + (total as f32) * 30.0;
                    let menu_h = full_h
                        .min(240.0)
                        .min((self.bridge.ui.viewport_h - 48.0).max(96.0));
                    let max_scroll = (full_h - menu_h).max(0.0);
                    if max_scroll > 0.5
                        && matches!(
                            hovered_target,
                            Some(HitTarget::PopoverSurface | HitTarget::DropdownOption(_))
                        )
                    {
                        self.bridge.ui.dropdown_scroll_y =
                            (self.bridge.ui.dropdown_scroll_y + scroll_dy).clamp(0.0, max_scroll);
                    }
                } else if self.bridge.ui.active_modal == Some(ModalId::Settings) {
                    let over_shortcuts = self
                        .state
                        .as_ref()
                        .and_then(|s| s.last_frame_output.as_ref())
                        .is_some_and(|f| {
                            f.hit_regions.iter().any(|r| {
                                matches!(
                                    r.target,
                                    HitTarget::ShortcutScrollArea
                                        | HitTarget::ShortcutRebind(_)
                                        | HitTarget::ShortcutResetOne(_)
                                ) && r.contains(self.cursor_dip.0, self.cursor_dip.1)
                            })
                        });
                    if over_shortcuts {
                        let max_scroll = self.bridge.ui.shortcut_scroll_max();
                        self.bridge.ui.shortcut_scroll_y =
                            (self.bridge.ui.shortcut_scroll_y + scroll_dy).clamp(0.0, max_scroll);
                    } else {
                        self.bridge.scroll_settings_modal(scroll_dy);
                    }
                } else if self.bridge.ui.active_modal == Some(ModalId::BgSettings) {
                    self.bridge.scroll_bg_settings_modal(scroll_dy);
                } else if self.bridge.ui.active_modal.is_some() {
                    self.bridge.scroll_compact_modal(scroll_dy);
                } else if self.bridge.ui.playlist.open
                    && self.cursor_dip.0
                        >= (self.bridge.ui.viewport_w
                            - self
                                .bridge
                                .ui
                                .playlist
                                .effective_width(self.bridge.ui.viewport_w))
                        .max(0.0)
                {
                    let total = self.bridge.ui.playlist.filtered_items().len();
                    let client_h = (self.bridge.ui.viewport_h - 174.0).max(120.0);
                    let max_scroll = ((total as f32) * PLAYLIST_ITEM_HEIGHT - client_h).max(0.0);
                    self.bridge.ui.playlist.scroll_top_px =
                        (self.bridge.ui.playlist.scroll_top_px + scroll_dy).clamp(0.0, max_scroll);
                } else if !self.bridge.ui.locked
                    && matches!(
                        hovered_target,
                        Some(
                            HitTarget::VolumeSlider
                                | HitTarget::MuteToggle
                                | HitTarget::VolumeContainerSurface
                        )
                    )
                {
                    if dy.abs() >= 1.0 && dx.abs() <= dy.abs() {
                        let step = if dy > 0.0 { 5 } else { -5 };
                        self.bridge.adjust_volume(step);
                    }
                } else if self.bridge.ui.welcome_active
                    && self.bridge.ui.welcome_background == WelcomeBackgroundKind::Gridmotion
                    && !self.bridge.ui.bg_accordion_open
                    && hovered_target.is_none()
                {
                    if self.mods.control_key() {
                        let step = if scroll_dy < 0.0 { 0.05 } else { -0.05 };
                        let next_scale = self.bridge.ui.gridmotion_cfg.scale + step;
                        self.bridge.update_gridmotion_scale_from_wheel(next_scale);
                    } else if let Some(st) = &mut self.state {
                        st.gpu_bridge
                            .compositor
                            .graph
                            .effects
                            .grid_motion
                            .apply_wheel_scroll(scroll_dy);
                    }
                } else {
                    let ctx = self.current_input_context();
                    if let Some(act) = self.input.on_mouse_wheel(Instant::now(), dx, dy, &ctx) {
                        self.dispatch_input_actions(vec![act], event_loop);
                    }
                }

                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let web_code = map_key_code(code);
                    let mods = KeyModifiers {
                        ctrl: self.mods.control_key(),
                        alt: self.mods.alt_key(),
                        shift: self.mods.shift_key(),
                        meta: self.mods.super_key(),
                    };

                    // 1. Recording a shortcut rebind in Settings (`settings.js:1920-2184`)
                    if let Some(action_id) = self.bridge.ui.recording_shortcut_id.clone() {
                        let is_pure_mod = matches!(
                            code,
                            KeyCode::ControlLeft
                                | KeyCode::ControlRight
                                | KeyCode::AltLeft
                                | KeyCode::AltRight
                                | KeyCode::ShiftLeft
                                | KeyCode::ShiftRight
                                | KeyCode::SuperLeft
                                | KeyCode::SuperRight
                        );
                        if is_pure_mod {
                            let mut parts = Vec::new();
                            if mods.ctrl {
                                parts.push("Ctrl");
                            }
                            if mods.alt {
                                parts.push("Alt");
                            }
                            if mods.shift {
                                parts.push("Shift");
                            }
                            if mods.meta {
                                parts.push("Meta");
                            }
                            self.bridge.ui.recording_shortcut_preview = if parts.is_empty() {
                                None
                            } else {
                                Some(format!("{} + ...", parts.join(" + ")))
                            };
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                            return;
                        }
                        if event.state == ElementState::Pressed && !event.repeat {
                            if code == KeyCode::Escape && action_id != "exit-fullscreen" {
                                self.bridge.ui.recording_shortcut_id = None;
                                self.bridge.ui.recording_shortcut_preview = None;
                            } else if !web_code.is_empty() {
                                let combo = build_combo_string(web_code, mods);
                                self.bridge.commit_shortcut_rebind(&action_id, &combo);
                                self.input
                                    .shortcuts
                                    .apply_custom_shortcuts(&self.bridge.ui.custom_shortcuts);
                            }
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 1.5. Active dropdown keyboard navigation (`settings.js:1620-1655`)
                    if let Some(kind) = self.bridge.ui.active_dropdown {
                        if event.state == ElementState::Pressed {
                            let (trigger, count) = dropdown_meta(kind, &self.bridge.ui);
                            match code {
                                KeyCode::Escape => {
                                    self.bridge.ui.active_dropdown = None;
                                    self.bridge.ui.focused_target = Some(trigger);
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::Tab => {
                                    self.bridge.ui.active_dropdown = None;
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::ArrowDown => {
                                    let cur = match self.bridge.ui.focused_target {
                                        Some(HitTarget::DropdownOption(i)) => (i + 1) % count,
                                        _ => 0,
                                    };
                                    self.bridge.ui.focused_target =
                                        Some(HitTarget::DropdownOption(cur));
                                    self.bridge.ui.focus_visible = true;
                                    clamp_dropdown_scroll_to_focus(&mut self.bridge.ui, kind, cur);
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::ArrowUp => {
                                    let cur = match self.bridge.ui.focused_target {
                                        Some(HitTarget::DropdownOption(i)) => {
                                            if i == 0 {
                                                count.saturating_sub(1)
                                            } else {
                                                i - 1
                                            }
                                        }
                                        _ => count.saturating_sub(1),
                                    };
                                    self.bridge.ui.focused_target =
                                        Some(HitTarget::DropdownOption(cur));
                                    self.bridge.ui.focus_visible = true;
                                    clamp_dropdown_scroll_to_focus(&mut self.bridge.ui, kind, cur);
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                                    if let Some(HitTarget::DropdownOption(idx)) =
                                        self.bridge.ui.focused_target
                                    {
                                        self.bridge.apply_dropdown_option(idx);
                                        self.input.shortcuts.set_screenshot_mouse_button(
                                            self.bridge.db.preferences.screenshot_mouse_button,
                                        );
                                    } else {
                                        self.bridge.ui.active_dropdown = None;
                                    }
                                    self.bridge.ui.focused_target = Some(trigger);
                                    self.bridge.ui.focus_visible = true;
                                    self.ui_dirty = true;
                                    if let Some(st) = &self.state {
                                        st.window.request_redraw();
                                    }
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }

                    // 1.6. Focused slider keyboard adjustment (covers all interactive sliders)
                    if let Some(target) = self.bridge.ui.focused_target.clone() {
                        if event.state == ElementState::Pressed
                            && matches!(
                                code,
                                KeyCode::ArrowLeft
                                    | KeyCode::ArrowRight
                                    | KeyCode::ArrowUp
                                    | KeyCode::ArrowDown
                            )
                        {
                            let dir = match code {
                                KeyCode::ArrowLeft | KeyCode::ArrowDown => -1.0_f64,
                                _ => 1.0_f64,
                            };
                            let handled_slider = match target {
                                HitTarget::ProgressSeek => {
                                    self.bridge.seek_relative(
                                        dir * (self.bridge.ui.seek_step_secs as f64),
                                    );
                                    true
                                }
                                HitTarget::VolumeSlider => {
                                    self.bridge.adjust_volume((dir as i32) * 5);
                                    true
                                }
                                HitTarget::EqBandSlider(idx) => {
                                    let cur = self
                                        .bridge
                                        .equalizer
                                        .bands
                                        .get(idx)
                                        .copied()
                                        .unwrap_or(0.0);
                                    self.bridge.set_eq_band_debounced(idx, cur + dir * 0.5);
                                    true
                                }
                                HitTarget::SpeedSlider => {
                                    self.bridge.set_speed(self.bridge.ui.speed + dir * 0.25);
                                    true
                                }
                                HitTarget::SubDelaySlider => {
                                    self.bridge.adjust_subtitle_delay(dir * 0.1);
                                    true
                                }
                                HitTarget::SubtitleFontSizeSlider => {
                                    let next = (self.bridge.ui.subtitle_font_size as i32
                                        + (dir as i32) * 2)
                                        .clamp(
                                            SUBTITLE_FONT_SIZE_MIN as i32,
                                            SUBTITLE_FONT_SIZE_MAX as i32,
                                        ) as u32;
                                    self.bridge.set_subtitle_font_size(next);
                                    true
                                }
                                HitTarget::SubtitleBgOpacitySlider => {
                                    let next = ((self.bridge.ui.subtitle_bg_opacity_pct as f64)
                                        / 100.0
                                        + dir * 0.05)
                                        .clamp(0.0, 1.0);
                                    self.bridge.set_subtitle_bg_opacity(next);
                                    true
                                }
                                HitTarget::BgControlInput(ref id) => {
                                    if let Some(ctrl) = BG_CONTROLS_CATALOG.iter().find(|c| {
                                        c.id == id
                                            && matches!(
                                                c.input_type,
                                                BgControlInputType::Range { .. }
                                            )
                                    }) {
                                        if let BgControlInputType::Range { step, .. } =
                                            ctrl.input_type
                                        {
                                            let step_f =
                                                step.parse::<f32>().unwrap_or(0.1).max(1e-4);
                                            if let Some(cur) =
                                                self.bridge.current_bg_control_range_value(id)
                                            {
                                                self.bridge.set_bg_control_value(
                                                    id,
                                                    cur + (dir as f32) * step_f,
                                                )
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        }
                                    } else {
                                        false
                                    }
                                }
                                HitTarget::ColorPickerChannel(ch) => {
                                    if ch == 0 {
                                        let next_h = (self.bridge.ui.color_picker_hue
                                            + (dir as f32) * 5.0)
                                            .clamp(0.0, 360.0);
                                        self.bridge.apply_color_picker_channel(0, next_h / 360.0);
                                    } else {
                                        let rgb = self.bridge.current_color_picker_rgb();
                                        let idx = (ch - 1).min(2) as usize;
                                        let next_c = ((rgb[idx] * 255.0).round()
                                            + (dir as f32) * 5.0)
                                            .clamp(0.0, 255.0);
                                        self.bridge.apply_color_picker_channel(ch, next_c / 255.0);
                                    }
                                    true
                                }
                                _ => false,
                            };
                            if handled_slider {
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    // 2. Keyboard Tab / Shift+Tab focus traversal (modal focus trap with auto-scroll +
                    // non-modal landmark traversal across Welcome, Controls, Titlebar, and Playlist; `AUD-06`)
                    if code == KeyCode::Tab
                        && event.state == ElementState::Pressed
                        && !mods.ctrl
                        && !mods.alt
                        && !mods.meta
                        && !self.bridge.ui.locked
                    {
                        let frame_opt = self
                            .state
                            .as_ref()
                            .and_then(|s| s.last_frame_output.as_ref());
                        let next_target = if let Some(frame) = frame_opt {
                            advance_focus_tab(
                                &self.ui_engine,
                                &mut self.bridge.ui,
                                frame,
                                mods.shift,
                            )
                        } else {
                            let built = self.ui_engine.build_frame(&self.bridge.ui);
                            advance_focus_tab(
                                &self.ui_engine,
                                &mut self.bridge.ui,
                                &built,
                                mods.shift,
                            )
                        };
                        if let Some(next_target) = next_target {
                            let next_input = match next_target {
                                HitTarget::PlaylistSearch => Some(FocusedTextField::PlaylistSearch),
                                HitTarget::NetworkStreamInput => {
                                    Some(FocusedTextField::NetworkStreamUrl)
                                }
                                HitTarget::ShortcutSearch => Some(FocusedTextField::ShortcutSearch),
                                _ => None,
                            };
                            self.bridge.set_focused_input(next_input);
                            self.bridge.ui.focused_target = Some(next_target);
                            self.bridge.ui.focus_visible = true;
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 3. Typing into focused UI text fields (Playlist search, Network URL, Shortcut search)
                    if let Some(focused) = self.bridge.focused_input {
                        if event.state == ElementState::Pressed {
                            match code {
                                KeyCode::Escape => {
                                    self.bridge.set_focused_input(None);
                                    if self.bridge.ui.active_modal.is_some()
                                        || self.bridge.ui.active_dropdown.is_some()
                                        || self.bridge.ui.active_color_picker.is_some()
                                        || self.bridge.ui.bg_accordion_open
                                    {
                                        self.dispatch_input_actions(
                                            vec![InputAction::DismissModalOrPopover],
                                            event_loop,
                                        );
                                    }
                                }
                                KeyCode::Backspace => {
                                    self.bridge.backspace_focused_input();
                                }
                                KeyCode::Delete => {
                                    self.bridge.delete_focused_input();
                                }
                                KeyCode::ArrowLeft => {
                                    self.bridge.move_focused_input_left(mods.shift);
                                }
                                KeyCode::ArrowRight => {
                                    self.bridge.move_focused_input_right(mods.shift);
                                }
                                KeyCode::Home => {
                                    self.bridge.home_focused_input(mods.shift);
                                }
                                KeyCode::End => {
                                    self.bridge.end_focused_input(mods.shift);
                                }
                                KeyCode::KeyA if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.select_all_focused_input();
                                }
                                KeyCode::KeyC if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.copy_focused_input();
                                }
                                KeyCode::KeyX if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.cut_focused_input();
                                }
                                KeyCode::KeyV if mods.ctrl && !mods.alt && !mods.meta => {
                                    self.bridge.paste_focused_input();
                                }
                                KeyCode::Enter | KeyCode::NumpadEnter
                                    if focused == FocusedTextField::NetworkStreamUrl =>
                                {
                                    self.bridge.handle_hit_target(&HitTarget::NetworkStreamOpen);
                                }
                                _ if !mods.ctrl && !mods.alt && !mods.meta => {
                                    if let Some(text) = event.text.as_deref() {
                                        self.bridge.append_text_to_focused_input(text);
                                    }
                                }
                                _ => {}
                            }
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        }
                        return;
                    }

                    // 4. Keyboard activation (Enter / Space) on focused interactive controls
                    // (always inside modals; outside modals when keyboard focus is active via Tab; `AUD-06`)
                    if (self.bridge.ui.active_modal.is_some() || self.bridge.ui.focus_visible)
                        && event.state == ElementState::Pressed
                        && !event.repeat
                        && !mods.ctrl
                        && !mods.alt
                        && !mods.meta
                        && matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space)
                    {
                        if let Some(target) = self.bridge.ui.focused_target.clone() {
                            if is_interactive_control_for_space(&target) {
                                self.handle_hit_action(&target, None, None, event_loop);
                                self.ui_dirty = true;
                                if let Some(st) = &self.state {
                                    st.window.request_redraw();
                                }
                                return;
                            }
                        }
                    }

                    let ctx = self.current_input_context();
                    let actions = match event.state {
                        ElementState::Pressed => self.input.on_key_down(
                            Instant::now(),
                            web_code,
                            code as u32,
                            mods,
                            event.repeat,
                            &ctx,
                        ),
                        ElementState::Released => {
                            self.input.on_key_up(web_code, code as u32, mods, &ctx)
                        }
                    };
                    self.dispatch_input_actions(actions, event_loop);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::HoveredFile(_) => {
                if !self.bridge.ui.drop_overlay_active {
                    self.bridge.ui.drop_overlay_active = true;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::HoveredFileCancelled => {
                if self.bridge.ui.drop_overlay_active {
                    self.bridge.ui.drop_overlay_active = false;
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.bridge.ui.drop_overlay_active = false;
                self.pending_drop_paths.push(path);
                self.drop_flush_at = Some(Instant::now() + Duration::from_millis(100));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Touch(touch) => {
                let dpr = self
                    .state
                    .as_ref()
                    .map(|s| s.window.scale_factor())
                    .unwrap_or(1.0);
                self.cursor_dip = (
                    (touch.location.x / dpr) as f32,
                    (touch.location.y / dpr) as f32,
                );
                self.input.cursor_tracker.record_activity(Instant::now());
                self.input.chrome_hide.record_activity(Instant::now());
                self.bridge.ui.notify_activity();
                match touch.phase {
                    TouchPhase::Started => {
                        self.mouse_down = true;
                        let hit = self
                            .state
                            .as_ref()
                            .and_then(|s| s.last_frame_output.as_ref())
                            .and_then(|f| {
                                self.ui_engine
                                    .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                    .cloned()
                            });
                        if let Some(region) = hit {
                            self.pending_video_click = None;
                            if self.begin_playlist_drag_if_hit(&region) {
                            } else if is_slider_target(&region.target) {
                                self.active_slider_drag =
                                    Some((region.target.clone(), region.rect));
                                let rx = if region.rect.width > 0.0 {
                                    ((self.cursor_dip.0 - region.rect.x) / region.rect.width)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                let ry = if region.rect.height > 0.0 {
                                    ((self.cursor_dip.1 - region.rect.y) / region.rect.height)
                                        .clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                if region.target == HitTarget::ProgressSeek {
                                    self.bridge.is_dragging_progress = true;
                                    self.bridge.ui.is_dragging_progress = true;
                                    if !self.bridge.ui.is_live_stream
                                        && self.bridge.ui.duration_secs > 0.0
                                    {
                                        self.bridge.seek_normalized(rx as f64);
                                    }
                                } else {
                                    self.bridge.apply_hit_with_ratio(
                                        &region.target,
                                        Some(rx),
                                        Some(ry),
                                    );
                                }
                            }
                        }
                    }
                    TouchPhase::Moved => {
                        if self.update_playlist_drag_at_cursor() {
                            self.ui_dirty = true;
                            if let Some(st) = &self.state {
                                st.window.request_redraw();
                            }
                        } else if let Some((ref slider_target, rect)) =
                            self.active_slider_drag.clone()
                        {
                            let rx = if rect.width > 0.0 {
                                ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let ry = if rect.height > 0.0 {
                                ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            if *slider_target == HitTarget::ProgressSeek {
                                self.bridge.preview_seek_normalized(rx as f64);
                            } else {
                                self.bridge
                                    .apply_hit_with_ratio(slider_target, Some(rx), Some(ry));
                            }
                        }
                    }
                    TouchPhase::Ended => {
                        self.mouse_down = false;
                        if self.finish_playlist_drag() {
                            return;
                        }
                        if let Some((slider_target, rect)) = self.active_slider_drag.take() {
                            let rx = if rect.width > 0.0 {
                                ((self.cursor_dip.0 - rect.x) / rect.width).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let ry = if rect.height > 0.0 {
                                ((self.cursor_dip.1 - rect.y) / rect.height).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            if slider_target == HitTarget::ProgressSeek {
                                self.bridge.seek_normalized(rx as f64);
                                self.bridge.is_dragging_progress = false;
                                self.bridge.ui.is_dragging_progress = false;
                            } else {
                                self.bridge.apply_hit_with_ratio(
                                    &slider_target,
                                    Some(rx),
                                    Some(ry),
                                );
                            }
                        } else {
                            let hit = self
                                .state
                                .as_ref()
                                .and_then(|s| s.last_frame_output.as_ref())
                                .and_then(|f| {
                                    self.ui_engine
                                        .hit_test(f, self.cursor_dip.0, self.cursor_dip.1)
                                        .cloned()
                                });
                            if let Some(region) = hit {
                                self.handle_hit_action(
                                    &region.target,
                                    Some(region.rect),
                                    Some(self.cursor_dip),
                                    event_loop,
                                );
                            }
                        }
                    }
                    TouchPhase::Cancelled => {
                        self.mouse_down = false;
                        self.playlist_resize_drag = None;
                        self.playlist_row_drag = None;
                        self.bridge.ui.playlist.resizing = false;
                        self.bridge.ui.playlist.clear_drag();
                        if let Some((slider_target, _)) = self.active_slider_drag.take() {
                            if slider_target == HitTarget::ProgressSeek {
                                self.bridge.is_dragging_progress = false;
                                self.bridge.ui.is_dragging_progress = false;
                            }
                        }
                    }
                }
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Ime(winit::event::Ime::Preedit(text, cursor)) => {
                if self.bridge.focused_input.is_some() {
                    self.bridge.ui.set_ime_preedit(text, cursor);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) => {
                self.bridge.ui.ime_preedit = None;
                if self.bridge.focused_input.is_some() && !text.is_empty() {
                    self.bridge.append_text_to_focused_input(&text);
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Ime(winit::event::Ime::Disabled) => {
                if self.bridge.ui.ime_preedit.take().is_some() {
                    self.ui_dirty = true;
                    if let Some(st) = &self.state {
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(true) => {
                self.window_focused = true;
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(80));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                self.window_focused = false;
                self.mouse_down = false;
                self.active_slider_drag = None;
                self.playlist_resize_drag = None;
                self.playlist_row_drag = None;
                self.bridge.ui.playlist.resizing = false;
                self.bridge.ui.playlist.clear_drag();
                self.bridge.is_dragging_progress = false;
                self.bridge.ui.is_dragging_progress = false;
                self.bridge.flush_eq_debounce();
                self.bridge.flush_pending_db_save();
                self.bridge.ui.ime_preedit = None;
                self.bridge.ui.volume_spring.release();
                self.bridge.ui.hovered_target = None;
                self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
                self.bridge.ui.hover_thumb_norm = None;
                self.bridge.ui.hover_thumb_has_frame = false;
                self.bridge.ui.hover_thumb_loading = false;
                self.pending_video_click = None;
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(120));
                let actions = self.input.on_focus_lost();
                self.dispatch_input_actions(actions, event_loop);
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::Occluded(false) => {
                self.bridge
                    .schedule_paused_frame_capture(Duration::from_millis(120));
                self.ui_dirty = true;
                if let Some(st) = &self.state {
                    st.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let atw_started = Instant::now();
        let now = Instant::now();
        if self.drop_flush_at.is_some_and(|deadline| now >= deadline) {
            self.drop_flush_at = None;
            self.process_drop_batch();
        }
        if self
            .companion_subtitle_flush_at
            .is_some_and(|deadline| now >= deadline)
        {
            self.companion_subtitle_flush_at = None;
            let subs = std::mem::take(&mut self.pending_companion_subtitles);
            if !subs.is_empty() {
                self.bridge.add_companion_subtitles(&subs);
            }
        }
        let mut dirty_bridge = self.bridge.poll_events();
        if self.bridge.quit_requested {
            event_loop.exit();
            return;
        }

        if self.bridge.pending_fullscreen_toggle {
            self.bridge.pending_fullscreen_toggle = false;
            if self.bridge.ui.mini_player {
                self.exit_mini_player_to_fullscreen();
            } else if let Some(st) = self.state.as_mut() {
                let next = !st.subclass.is_fullscreen();
                log_fullscreen_event(
                    "native_mpv_toggle_fullscreen",
                    &format!("target_fullscreen={next}"),
                    &self.bridge.user_data_dir,
                );
                let _ = st.subclass.set_fullscreen(next);
                self.ui_dirty = true;
            }
        }
        if self.bridge.pending_fullscreen_exit {
            self.bridge.pending_fullscreen_exit = false;
            if self.bridge.ui.mini_player {
                self.set_mini_player(false);
            } else if let Some(st) = self.state.as_mut() {
                if st.subclass.is_fullscreen() {
                    log_fullscreen_event(
                        "native_mpv_exit_fullscreen",
                        "target_fullscreen=false",
                        &self.bridge.user_data_dir,
                    );
                    let _ = st.subclass.set_fullscreen(false);
                    self.ui_dirty = true;
                }
            }
        }

        let mut network_changed = false;
        while self.network_rx.try_recv().is_ok() {
            network_changed = true;
        }
        if network_changed {
            let online = has_online_network_adapter();
            if online != self.last_network_online {
                self.bridge.handle_network_connectivity(online);
                self.last_network_online = online;
                dirty_bridge = true;
            }
        }

        if let Some(deadline) = self.pending_video_click {
            if now >= deadline {
                self.pending_video_click = None;
                if !self.bridge.ui.locked
                    && self.bridge.ui.active_modal.is_none()
                    && !self.bridge.ui.bg_accordion_open
                    && !self.bridge.ui.welcome_active
                {
                    self.bridge.toggle_play();
                    self.ui_dirty = true;
                }
            }
        }

        self.input.burst_in_flight = self.bridge.burst_in_flight;
        if let Some(fps) = self.bridge.video_fps {
            self.input.set_burst_fps(fps);
        }
        let ctx = self.current_input_context();
        let (actions, hide_cursor, hide_chrome) = self.input.tick(now, &ctx);
        let had_actions = !actions.is_empty();
        self.dispatch_input_actions(actions, event_loop);

        let auto_hide_changed = self.last_auto_hide != hide_chrome;
        self.last_auto_hide = hide_chrome;
        self.bridge.ui.auto_hide_controls = hide_chrome;
        if auto_hide_changed && hide_chrome {
            self.bridge.ui.hovered_target = None;
            self.bridge.ui.hover_tooltip_elapsed_secs = 0.0;
            self.bridge.ui.hover_thumb_norm = None;
            self.bridge.ui.hover_thumb_has_frame = false;
            self.bridge.ui.hover_thumb_loading = false;
        }

        let should_inhibit_sleep = self.bridge.ui.playing
            && !self.bridge.ui.welcome_active
            && !self.bridge.ui.is_audio_only
            && self.bridge.current_file.is_some();
        self.sleep_inhibitor.set_inhibited(should_inhibit_sleep);

        // Keep OS IME enabled and positioned over the active text input (`AUD-25`).
        let want_ime = self.bridge.focused_input.is_some();
        if want_ime != self.last_ime_allowed {
            if let Some(st) = &self.state {
                st.window.set_ime_allowed(want_ime);
                self.last_ime_allowed = want_ime;
                if !want_ime {
                    self.last_ime_cursor_area = None;
                    self.bridge.ui.ime_preedit = None;
                }
            }
        }
        if want_ime {
            let input_target = match self.bridge.focused_input {
                Some(FocusedTextField::PlaylistSearch) => Some(HitTarget::PlaylistSearch),
                Some(FocusedTextField::NetworkStreamUrl) => Some(HitTarget::NetworkStreamInput),
                Some(FocusedTextField::ShortcutSearch) => Some(HitTarget::ShortcutSearch),
                None => None,
            };
            if let (Some(target), Some(st)) = (input_target, &self.state) {
                if let Some(r) = st
                    .last_frame_output
                    .as_ref()
                    .and_then(|f| f.hit_regions.iter().find(|h| h.target == target))
                    .map(|h| h.rect)
                {
                    if self.last_ime_cursor_area != Some(r) {
                        st.window.set_ime_cursor_area(
                            LogicalPosition::new(r.x as f64, r.y as f64),
                            LogicalSize::new(r.width.max(1.0) as f64, r.height.max(1.0) as f64),
                        );
                        self.last_ime_cursor_area = Some(r);
                    }
                }
            }
        }

        // Surface fatal D3D11/WGL TDR stoppage as a visible UI notification once.
        if !self.fatal_tdr_notified
            && self
                .state
                .as_ref()
                .and_then(|s| s.dx_bridge.as_ref())
                .is_some_and(|dx| dx.is_fatal_tdr())
        {
            self.fatal_tdr_notified = true;
            self.bridge.push_toast(
                ToastKind::Error,
                "GPU video rendering stopped after repeated driver resets. Please reopen the file or restart.",
            );
            self.ui_dirty = true;
        }

        // Keep auto-scrolling playlist when dragging a row and holding cursor in the top/bottom edge zone.
        let mut drag_edge_scrolling = false;
        if self.playlist_row_drag.is_some_and(|d| d.active) {
            let list_y = 138.0;
            let list_h = (self.bridge.ui.viewport_h - list_y - 36.0).max(40.0);
            if (self.cursor_dip.1 < list_y + 28.0 || self.cursor_dip.1 > list_y + list_h - 28.0)
                && self.update_playlist_drag_at_cursor()
            {
                drag_edge_scrolling = true;
                self.ui_dirty = true;
            }
        }

        let anim_active = has_active_ui_animations(&self.bridge.ui) || drag_edge_scrolling;
        let is_minimized = self
            .state
            .as_ref()
            .and_then(|s| s.window.is_minimized())
            .unwrap_or(false);
        let welcome_shader_running = self.bridge.ui.welcome_active
            && self.bridge.ui.welcome_background != WelcomeBackgroundKind::None
            && self.window_focused
            && !is_minimized
            && self.bridge.ui.motion_profile != hybrid_ui::motion::MotionProfile::Reduced;

        if let Some(st) = &self.state {
            st.window.set_cursor_visible(!hide_cursor);
            if dirty_bridge
                || had_actions
                || self.ui_dirty
                || auto_hide_changed
                || anim_active
                || welcome_shader_running
                || (self.bridge.ui.playing && self.bridge.ui.is_audio_only)
                || self.bridge.clip_started_at.is_some()
            {
                st.window.request_redraw();
            }
        }

        let mut next_wake = self.input.next_wake_deadline(now, &ctx);
        for candidate in [
            self.pending_video_click,
            self.drop_flush_at,
            self.companion_subtitle_flush_at,
            self.bridge.next_deadline(),
        ]
        .into_iter()
        .flatten()
        {
            next_wake = Some(match next_wake {
                Some(d) => d.min(candidate),
                None => candidate,
            });
        }
        if anim_active || welcome_shader_running {
            let anim_deadline = now + Duration::from_millis(16);
            next_wake = Some(match next_wake {
                Some(d) => d.min(anim_deadline),
                None => anim_deadline,
            });
        }

        perf_probe::phase("ui.atw", atw_started, 12_000);
        if let Some(deadline) = next_wake {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline.max(now)));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

pub(super) fn has_active_ui_animations(ui: &UiState) -> bool {
    let controls_target = if ui.auto_hide_controls || ui.locked {
        0.0
    } else {
        1.0
    };
    let unlock_target = if ui.locked
        && ui.show_unlock_button
        && (ui.anim.unlock_ttl_secs > 0.0 || ui.unlock_hovered)
    {
        1.0
    } else {
        0.0
    };
    let unlock_ttl_active =
        ui.locked && ui.show_unlock_button && ui.anim.unlock_ttl_secs > 0.0 && !ui.unlock_hovered;
    let target_progress = if ui.is_live_stream {
        1.0
    } else if ui.duration_secs > 0.0 {
        (ui.current_secs / ui.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let target_buffer = if ui.duration_secs > 0.0 {
        (ui.buffered_secs / ui.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let reduced = ui.motion_profile == hybrid_ui::motion::MotionProfile::Reduced;
    ui.volume_spring.overflow.abs() > 0.05
        || ui.volume_spring.velocity.abs() > 0.05
        || ui.anim.modal_t < 1.0
        || ui.anim.modal_closing
        || ui.anim.playlist_t < 1.0
        || ui.anim.playlist_closing
        || ui.anim.dropdown_t < 1.0
        || ui.anim.bg_section_t < 1.0
        || ui.anim.bg_accordion_t < 1.0
        || ui.anim.bg_accordion_closing
        || ui.anim.accordion_card_animating()
        || (ui.anim.controls_t - controls_target).abs() > 0.002
        || unlock_ttl_active
        || (ui.anim.unlock_t - unlock_target).abs() > 0.002
        || ui.anim.recording_pill_t < 1.0
        || ui.anim.recording_digit_t > 0.0
        || ui.anim.welcome_t < 1.0
        || (!ui.welcome_active
            && !ui.locked
            && ((ui.anim.progress_fill_ratio - target_progress).abs() > 0.001
                || (ui.anim.progress_buffer_ratio - target_buffer).abs() > 0.001))
        || ui.anim.hover_thumb_t < 1.0
        || ui.anim.toast_t < 1.0
        || ui
            .toasts
            .iter()
            .any(|t| t.downloading || t.remaining_secs > 0.0 || t.enter_t < 1.0 || t.closing)
        || ui.anim.skip_t < 1.0
        || ui.anim.screenshot_t < 1.0
        || (ui.carousel_mode != CarouselMode::Hidden
            && (ui.anim.screenshot_ttl_secs > 0.0
                || ui.anim.screenshot_hiding
                || ui.anim.screenshot_deleting))
        || (ui.screenshot_notice.is_some()
            && (ui.anim.screenshot_notice_ttl_secs > 0.0
                || ui.anim.screenshot_notice_t < 1.0
                || ui.anim.screenshot_notice_hiding))
        || ui.skip_indicator.visible
        || ui.volume_osd.visible
        || ui.loading_visible
        || ui.network_loading_visible
        || (ui.hover_thumb_loading && ui.hover_thumb_norm.is_some())
        || matches!(
            ui.recording_indicator,
            RecordingIndicatorMode::BurstActive { .. }
                | RecordingIndicatorMode::ClipActive { .. }
                | RecordingIndicatorMode::ClipSaving
                | RecordingIndicatorMode::Saved { .. }
        )
        || (ui.playlist.open && ui.playing && ui.playlist.current_index.is_some() && !reduced)
        || ui.playlist.has_row_animations()
        || (ui.ab_loop != hybrid_ui::state::AbLoopState::Off && !reduced)
        || (ui.hover_tooltip_elapsed_secs < hybrid_ui::state::HOVER_TOOLTIP_DELAY_SECS
            && ui
                .hovered_target
                .as_ref()
                .is_some_and(|t| hybrid_ui::layout::target_has_tooltip(ui, t)))
}

pub(super) fn is_slider_target(target: &HitTarget) -> bool {
    match target {
        HitTarget::ProgressSeek
        | HitTarget::VolumeSlider
        | HitTarget::EqBandSlider(_)
        | HitTarget::SpeedSlider
        | HitTarget::SubDelaySlider
        | HitTarget::SubtitleFontSizeSlider
        | HitTarget::SubtitleBgOpacitySlider
        | HitTarget::ColorPickerSpectrum
        | HitTarget::ColorPickerChannel(_) => true,
        HitTarget::BgControlInput(id) => BG_CONTROLS_CATALOG
            .iter()
            .any(|c| c.id == id && matches!(c.input_type, BgControlInputType::Range { .. })),
        _ => false,
    }
}
