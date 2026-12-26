use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hybrid_mpv_engine::{
    DxBridge, ImportedVideoFrame, MpvEngine, MpvStartupConfig, ScreenshotFormat,
};
use hybrid_shaders::{
    ClearContext, EffectInstanceConfig, RenderGraph, SceneSource, WelcomeBackgroundKind,
};
use hybrid_win32_shell::{
    apply_null_brush, extract_hwnd_from_winit, ShellWindowEvent, ThemeMode, WindowSubclass,
};
use tokio::sync::Notify;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_DPICHANGED};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::windows::EventLoopBuilderExtWindows;
use winit::window::{Window, WindowAttributes, WindowId};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/app should sit two levels under workspace root")
        .to_path_buf()
}

async fn readback_rgba_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bridge: &DxBridge,
    frame: &ImportedVideoFrame,
) -> Vec<u8> {
    let unpadded_row = frame.width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row.div_ceil(align) * align;
    let buf_size = (padded_row as u64) * (frame.height as u64);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("live_resilience_readback_buf"),
        size: buf_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("live_resilience_readback_enc"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &frame.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(frame.height),
            },
        },
        wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        },
    );

    bridge.stage_wgpu_done_signal(frame);
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wgpu device poll failed");

    let slice = staging.slice(..);
    let (tx, rx) = tokio::sync::oneshot::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wgpu map poll failed");
    rx.await
        .expect("map callback dropped")
        .expect("staging buffer map failed");

    let mapped = slice.get_mapped_range().expect("get_mapped_range failed");
    let mut pixels = Vec::with_capacity((unpadded_row * frame.height) as usize);
    for row in 0..frame.height as usize {
        let start = row * padded_row as usize;
        pixels.extend_from_slice(&mapped[start..start + unpadded_row as usize]);
    }
    drop(mapped);
    staging.unmap();
    pixels
}

/// Finding #6: Live Win32 `WM_DPICHANGED` propagation through `WindowSubclass` -> `DefSubclassProc` -> `winit`.
/// Verifies `window.scale_factor()`, `WindowEvent::ScaleFactorChanged`, and `ShellWindowEvent::DpiChanged`
/// all stay synchronized across 175% (168 DPI) <-> 100% (96 DPI) transitions.
#[test]
fn live_mixed_dpi_wm_dpichanged_updates_winit_scale_factor() {
    struct DpiTestApp {
        proxy: EventLoopProxy<ShellWindowEvent>,
        window: Option<Arc<Window>>,
        hwnd: Option<HWND>,
        subclass: Option<WindowSubclass>,
        shell_dpis: Vec<(u32, f64)>,
        winit_scales: Vec<f64>,
        observed_after_175: Option<f64>,
        observed_after_100: Option<f64>,
        step: u8,
        next_step_at: Option<Instant>,
    }

    impl ApplicationHandler<ShellWindowEvent> for DpiTestApp {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let attrs = WindowAttributes::default()
                .with_title("Hybrid Live DPI Test")
                .with_decorations(false)
                .with_inner_size(LogicalSize::new(960.0, 540.0))
                .with_visible(false);
            let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
            let hwnd = extract_hwnd_from_winit(&window).expect("hwnd");
            let _ = apply_null_brush(hwnd);
            let subclass =
                WindowSubclass::install(hwnd, ThemeMode::Dark).expect("install subclass");
            let proxy = self.proxy.clone();
            subclass.set_event_callback(move |ev| {
                let _ = proxy.send_event(ev);
            });
            self.window = Some(window);
            self.hwnd = Some(hwnd);
            self.subclass = Some(subclass);
            self.next_step_at = Some(Instant::now() + Duration::from_millis(60));
        }

        fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: ShellWindowEvent) {
            if let ShellWindowEvent::DpiChanged { dpi, scale_factor } = event {
                self.shell_dpis.push((dpi, scale_factor));
            }
        }

        fn window_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _window_id: WindowId,
            event: WindowEvent,
        ) {
            if let WindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
                self.winit_scales.push(scale_factor);
            }
        }

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            let Some(deadline) = self.next_step_at else {
                return;
            };
            let now = Instant::now();
            if now < deadline {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                return;
            }
            let Some(hwnd) = self.hwnd else { return };
            let Some(window) = &self.window else { return };
            match self.step {
                0 => {
                    // Simulate dragging onto a 4K 175% DPI (168 DPI) monitor.
                    let suggested = RECT {
                        left: 100,
                        top: 100,
                        right: 100 + 1680,
                        bottom: 100 + 945,
                    };
                    let wparam = WPARAM((168usize << 16) | 168usize);
                    unsafe {
                        let _ = SendMessageW(
                            hwnd,
                            WM_DPICHANGED,
                            Some(wparam),
                            Some(LPARAM((&suggested as *const RECT) as isize)),
                        );
                    }
                    self.observed_after_175 = Some(window.scale_factor());
                    self.step = 1;
                    self.next_step_at = Some(Instant::now() + Duration::from_millis(80));
                }
                1 => {
                    // Simulate dragging back onto a 1080p 100% DPI (96 DPI) monitor.
                    let suggested = RECT {
                        left: 120,
                        top: 120,
                        right: 120 + 960,
                        bottom: 120 + 540,
                    };
                    let wparam = WPARAM((96usize << 16) | 96usize);
                    unsafe {
                        let _ = SendMessageW(
                            hwnd,
                            WM_DPICHANGED,
                            Some(wparam),
                            Some(LPARAM((&suggested as *const RECT) as isize)),
                        );
                    }
                    self.observed_after_100 = Some(window.scale_factor());
                    self.step = 2;
                    self.next_step_at = Some(Instant::now() + Duration::from_millis(80));
                }
                _ => {
                    self.next_step_at = None;
                    event_loop.exit();
                }
            }
        }
    }

    let event_loop = EventLoop::<ShellWindowEvent>::with_user_event()
        .with_any_thread(true)
        .build()
        .expect("build event loop");
    let proxy = event_loop.create_proxy();
    let mut app = DpiTestApp {
        proxy,
        window: None,
        hwnd: None,
        subclass: None,
        shell_dpis: Vec::new(),
        winit_scales: Vec::new(),
        observed_after_175: None,
        observed_after_100: None,
        step: 0,
        next_step_at: None,
    };
    event_loop.run_app(&mut app).expect("run event loop");

    println!(
        "[live-dpi] shell_dpis={:?} winit_scales={:?} after_175={:?} after_100={:?}",
        app.shell_dpis, app.winit_scales, app.observed_after_175, app.observed_after_100
    );

    assert!(
        app.shell_dpis
            .iter()
            .any(|&(dpi, sf)| dpi == 168 && (sf - 1.75).abs() < 1e-3),
        "expected ShellWindowEvent::DpiChanged(168, 1.75), got {:?}",
        app.shell_dpis
    );
    assert!(
        app.shell_dpis
            .iter()
            .any(|&(dpi, sf)| dpi == 96 && (sf - 1.0).abs() < 1e-3),
        "expected ShellWindowEvent::DpiChanged(96, 1.0), got {:?}",
        app.shell_dpis
    );
    assert!(
        app.winit_scales.iter().any(|&s| (s - 1.75).abs() < 1e-3),
        "winit must receive WM_DPICHANGED and emit ScaleFactorChanged(1.75), got {:?}",
        app.winit_scales
    );
    assert!(
        app.winit_scales.iter().any(|&s| (s - 1.0).abs() < 1e-3),
        "winit must receive WM_DPICHANGED and emit ScaleFactorChanged(1.0), got {:?}",
        app.winit_scales
    );
    assert!(
        (app.observed_after_175.unwrap_or(0.0) - 1.75).abs() < 1e-3,
        "window.scale_factor() must update to 1.75 (was {:?})",
        app.observed_after_175
    );
    assert!(
        (app.observed_after_100.unwrap_or(0.0) - 1.0).abs() < 1e-3,
        "window.scale_factor() must update to 1.0 (was {:?})",
        app.observed_after_100
    );
}

/// Findings #1 & #2: Live DX12/WGL interop `request_recreate()` (TDR recovery pipeline) +
/// resize latency check while `retained_frame` is held (`in_use = true`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires local libmpv-2.dll and test-sample.mp4 (HYBRID_LIBMPV_PATH / HYBRID_TEST_SAMPLE or hybrid-player/)"]
async fn live_dx_bridge_recreate_recovery_and_fast_resize() {
    let root = workspace_root();
    let dll_path = std::env::var_os("HYBRID_LIBMPV_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("hybrid-player").join("mpv").join("libmpv-2.dll"));
    let sample_path = std::env::var_os("HYBRID_TEST_SAMPLE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("hybrid-player").join("test-sample.mp4"));
    assert!(dll_path.is_file(), "missing {}", dll_path.display());
    assert!(sample_path.is_file(), "missing {}", sample_path.display());

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        })
        .await
        .expect("DX12 adapter");
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("live_recreate_dx12_device"),
            ..Default::default()
        })
        .await
        .expect("DX12 device");
    let device = Arc::new(device);
    let queue = Arc::new(queue);

    let frame_notify = Arc::new(Notify::new());
    let frame_count = Arc::new(AtomicU64::new(0));
    let notify_cb = frame_notify.clone();
    let count_cb = frame_count.clone();
    let cb: hybrid_mpv_engine::FrameReadyCallback = Arc::new(move |_| {
        count_cb.fetch_add(1, Ordering::Relaxed);
        notify_cb.notify_one();
    });

    let cfg = MpvStartupConfig {
        libmpv_path: Some(dll_path),
        screenshot_format: ScreenshotFormat::Jpg,
        mute_audio_output: true,
        ..Default::default()
    };

    let engine = MpvEngine::new(
        cfg,
        device.clone(),
        queue.clone(),
        &adapter,
        640,
        360,
        false,
        Some(cb),
    )
    .expect("MpvEngine::new failed");

    let sample_str = sample_path.to_string_lossy().into_owned();
    engine
        .client
        .set_property_string("loop-file", "inf")
        .expect("loop-file=inf failed");
    engine
        .client
        .load_file(&sample_str)
        .await
        .expect("load_file failed");

    // 1. Wait for initial non-black frame (populates `retained_frame` with `in_use = true`).
    let mut initial_frame = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some((frame, is_new)) = engine.bridge.acquire_frame_for_submit() {
            if is_new && frame.width > 0 && frame.height > 0 {
                let pixels = readback_rgba_pixels(&device, &queue, &engine.bridge, &frame).await;
                if pixels
                    .chunks_exact(4)
                    .any(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
                {
                    initial_frame = Some(frame);
                    break;
                }
            }
        }
        let _ = tokio::time::timeout(Duration::from_millis(50), frame_notify.notified()).await;
    }
    let initial = initial_frame.expect("did not receive initial video frame");
    println!(
        "[live-dx] initial frame: {}x{} gen={}",
        initial.width, initial.height, initial.generation
    );

    // 2. Live resize while `retained_frame` is actively held: must NOT stall 500ms!
    let resize_start = Instant::now();
    engine.bridge.resize(800, 450);
    let mut resized_frame = None;
    let resize_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < resize_deadline {
        if let Some((frame, is_new)) = engine.bridge.acquire_frame_for_submit() {
            if is_new && frame.width == 800 && frame.height == 450 {
                let pixels = readback_rgba_pixels(&device, &queue, &engine.bridge, &frame).await;
                if pixels
                    .chunks_exact(4)
                    .any(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
                {
                    resized_frame = Some(frame);
                    break;
                }
            }
        }
        let _ = tokio::time::timeout(Duration::from_millis(20), frame_notify.notified()).await;
    }
    let resize_elapsed = resize_start.elapsed();
    let resized = resized_frame.expect("did not receive resized 800x450 frame");
    println!(
        "[live-dx] resize 800x450 gen={} completed in {:?}",
        resized.generation, resize_elapsed
    );
    assert!(
        resize_elapsed < Duration::from_millis(450),
        "resize took {:?} (>= 450ms — suggests 500ms retained_frame cvar stall!)",
        resize_elapsed
    );

    // 3. Trigger full D3D11/WGL/dual-fence device recreate (`recover_device()` path used on DXGI TDR).
    let pre_recreate_gen = resized.generation;
    let recreate_start = Instant::now();
    engine.bridge.request_recreate();

    let mut recovered_frame = None;
    let recover_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < recover_deadline {
        if let Some((frame, is_new)) = engine.bridge.acquire_frame_for_submit() {
            if is_new && frame.generation > pre_recreate_gen {
                let pixels = readback_rgba_pixels(&device, &queue, &engine.bridge, &frame).await;
                if pixels
                    .chunks_exact(4)
                    .any(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
                {
                    recovered_frame = Some(frame);
                    break;
                }
            }
        }
        let _ = tokio::time::timeout(Duration::from_millis(30), frame_notify.notified()).await;
    }
    let recover_elapsed = recreate_start.elapsed();
    let recovered = recovered_frame
        .expect("DxBridge did not recover non-black frames after request_recreate()");
    println!(
        "[live-dx] request_recreate() recovered gen={} ({}x{}) in {:?}",
        recovered.generation, recovered.width, recovered.height, recover_elapsed
    );
    assert!(recovered.generation > pre_recreate_gen);
    assert!(engine.bridge.is_running());

    drop(engine);
}

/// Finding #4: Live Microsoft WARP (`force_fallback_adapter: true`) software adapter fallback
/// initializes `wgpu::Device` + full `RenderGraph` shader pipeline without hardware DX12.
#[tokio::test]
async fn live_wgpu_warp_software_fallback_initializes_render_graph() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            ..Default::default()
        })
        .await
        .expect("Windows WARP fallback adapter should be available");
    let info = adapter.get_info();
    println!(
        "[live-warp] adapter: name='{}' device_type={:?} backend={:?}",
        info.name, info.device_type, info.backend
    );
    assert_eq!(info.device_type, wgpu::DeviceType::Cpu);

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("live_warp_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                .using_resolution(adapter.limits()),
            ..Default::default()
        })
        .await
        .expect("WARP request_device failed");

    let mut graph = RenderGraph::new(
        &device,
        &queue,
        wgpu::TextureFormat::Bgra8Unorm,
        320,
        180,
        EffectInstanceConfig {
            width: 320,
            height: 180,
            dpr: 1.0,
            ..EffectInstanceConfig::default()
        },
    )
    .expect("RenderGraph::new failed on WARP software adapter");

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("warp_target"),
        size: wgpu::Extent3d {
            width: 320,
            height: 180,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("warp_encoder"),
    });
    graph.encode(
        &device,
        &queue,
        &mut encoder,
        &view,
        ClearContext::default(),
        SceneSource::Welcome(WelcomeBackgroundKind::Dither),
        &[],
        0.5,
    );
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("WARP poll failed");
}
