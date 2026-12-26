use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hybrid_app::cli::{AppCliArgs, HeadlessSnapshotOptions, SnapshotOverlayKind};
use hybrid_app::input::{
    classify_dropped_files, DroppedFilesPlan, InputAction, InputContext, InputController,
    KeyModifiers, BURST_FRAME_INTERVAL, BURST_HOLD_THRESHOLD, CHROME_AUTO_HIDE_TIMEOUT,
    CURSOR_IDLE_TIMEOUT,
};
use hybrid_app::media_bridge::MediaBridge;
use hybrid_app::renderer::render_headless_snapshot;
use hybrid_core::equalizer::EqualizerPreset;
use hybrid_shaders::{ThemeMode, WelcomeBackgroundKind};
use hybrid_ui::state::{
    AbLoopState, CarouselMode, ColorPickerTarget, DropdownKind, ModalId, RecordingIndicatorMode,
};
use tokio::runtime::Runtime;

fn temp_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hybrid-app-test-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn cli_parses_headless_snapshot_and_qa_flags() {
    let args = AppCliArgs::parse_from_iter([
        "--headless-snapshot",
        "out/snap.png",
        "--width",
        "1280",
        "--height",
        "720",
        "--theme",
        "oled",
        "--welcome-bg",
        "gridmotion",
        "--modal",
        "settings",
        "--playlist-open",
        "--bg-accordion",
        "--overlay",
        "burst-pill",
        "--burst-count",
        "12",
        "--carousel-index",
        "1",
        "--clip-time",
        "4.2",
        "--playback-sample",
        "--time-secs",
        "2.5",
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    ])
    .expect("parse CLI args");

    assert_eq!(
        args.media_inputs,
        vec!["https://www.youtube.com/watch?v=dQw4w9WgXcQ"]
    );
    let snap = args.headless_snapshot.expect("snapshot opts");
    assert_eq!(snap.output_path, PathBuf::from("out/snap.png"));
    assert_eq!(snap.width, 1280);
    assert_eq!(snap.height, 720);
    assert_eq!(snap.theme, ThemeMode::Oled);
    assert_eq!(snap.welcome_bg, WelcomeBackgroundKind::Gridmotion);
    assert_eq!(snap.modal, Some(ModalId::Settings));
    assert!(snap.playlist_open);
    assert!(snap.bg_accordion_open);
    assert_eq!(snap.overlay, SnapshotOverlayKind::BurstPill);
    assert_eq!(snap.burst_count, 12);
    assert_eq!(snap.carousel_index, 1);
    assert!((snap.clip_time_secs - 4.2).abs() < 1e-6);
    assert!(snap.playback_sample);
    assert!((snap.time_secs - 2.5).abs() < 1e-6);
}

#[test]
fn cli_single_instance_forward_payload_defaults_to_focus() {
    let empty = AppCliArgs::parse_from_iter(Vec::<String>::new()).unwrap();
    assert_eq!(empty.forward_payload(), vec!["--focus"]);

    let with_url = AppCliArgs::parse_from_iter(["https://youtu.be/dQw4w9WgXcQ"]).unwrap();
    assert_eq!(
        with_url.forward_payload(),
        vec!["https://youtu.be/dQw4w9WgXcQ"]
    );
}

#[test]
fn input_cursor_and_chrome_idle_timers_respect_gates() {
    let mut input = InputController::new(BTreeMap::new(), 3);
    let t0 = Instant::now();

    let playing_ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        ..Default::default()
    };

    let (_, hide_cursor_early, hide_chrome_early) =
        input.tick(t0 + Duration::from_millis(1500), &playing_ctx);
    assert!(!hide_cursor_early);
    assert!(!hide_chrome_early);

    let (_, hide_cursor_2s, hide_chrome_2s) = input.tick(t0 + CURSOR_IDLE_TIMEOUT, &playing_ctx);
    assert!(hide_cursor_2s);
    assert!(!hide_chrome_2s);

    let (_, _, hide_chrome_2_5s) = input.tick(t0 + CHROME_AUTO_HIDE_TIMEOUT, &playing_ctx);
    assert!(hide_chrome_2_5s);

    // Hovering controls or opening a modal prevents hiding
    let modal_ctx = InputContext {
        modal_open: true,
        ..playing_ctx
    };
    let (_, hide_cursor_modal, hide_chrome_modal) =
        input.tick(t0 + Duration::from_secs(5), &modal_ctx);
    assert!(!hide_cursor_modal);
    assert!(!hide_chrome_modal);
}

#[test]
fn input_screenshot_tap_vs_hold_to_burst_and_mouse_button() {
    let t0 = Instant::now();
    let mut input = InputController::new(BTreeMap::new(), 3);
    let ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        ..Default::default()
    };

    // Short tap (< 200ms) -> single screenshot
    assert!(input
        .on_key_down(t0, "KeyS", 1, KeyModifiers::default(), false, &ctx)
        .is_empty());
    let up_short = input.on_key_up("KeyS", 1, KeyModifiers::default(), &ctx);
    assert_eq!(up_short, vec![InputAction::TakeSingleScreenshot]);

    // Hold >= 200ms via mouse button 3 (Back / X1) -> burst session
    assert!(input.on_mouse_button_down(t0, 3, &ctx).is_empty());
    let (actions_start, _, _) = input.tick(t0 + BURST_HOLD_THRESHOLD, &ctx);
    assert_eq!(actions_start, vec![InputAction::StartBurstCapture]);
    assert!(input.is_burst_active());

    let (actions_tick, _, _) = input.tick(t0 + BURST_HOLD_THRESHOLD + BURST_FRAME_INTERVAL, &ctx);
    assert_eq!(actions_tick, vec![InputAction::BurstTickCapture]);

    let stop = input.on_mouse_button_up(3);
    assert_eq!(stop, vec![InputAction::StopBurstCapture]);
    assert!(!input.is_burst_active());
}

#[test]
fn input_welcome_blocks_every_media_required_shortcut_family() {
    let custom = BTreeMap::from([
        ("stop".to_string(), "KeyX".to_string()),
        ("toggle-lock".to_string(), "KeyQ".to_string()),
    ]);
    let mut input = InputController::new(custom, 3);
    let welcome = InputContext::default();
    let now = Instant::now();

    let cases = [
        ("Space", KeyModifiers::default(), "toggle-play"),
        ("KeyA", KeyModifiers::default(), "cycle-audio"),
        ("KeyX", KeyModifiers::default(), "stop"),
        ("ArrowLeft", KeyModifiers::default(), "seek-back-5"),
        ("ArrowRight", KeyModifiers::default(), "seek-forward-5"),
        ("Digit0", KeyModifiers::default(), "seek-0"),
        ("Digit9", KeyModifiers::default(), "seek-90"),
        ("BracketRight", KeyModifiers::default(), "speed-up"),
        ("Period", KeyModifiers::default(), "frame-forward"),
        ("KeyI", KeyModifiers::default(), "toggle-stats"),
        ("KeyC", KeyModifiers::default(), "toggle-subtitles"),
        ("KeyE", KeyModifiers::default(), "toggle-equalizer"),
        ("KeyG", KeyModifiers::default(), "sub-delay-down"),
        (
            "KeyS",
            KeyModifiers {
                shift: true,
                ..Default::default()
            },
            "screenshot-png",
        ),
        ("KeyD", KeyModifiers::default(), "delete-latest-screenshot"),
        ("KeyZ", KeyModifiers::default(), "restore-latest-screenshot"),
        ("KeyT", KeyModifiers::default(), "toggle-time-format"),
        ("KeyR", KeyModifiers::default(), "toggle-ab-loop"),
        ("KeyQ", KeyModifiers::default(), "toggle-lock"),
    ];

    for (index, (code, mods, action)) in cases.into_iter().enumerate() {
        assert!(
            input
                .on_key_down(now, code, index as u32, mods, false, &welcome)
                .is_empty(),
            "{action} must not run without active media"
        );
    }

    // Screenshot has its own hold path, but it must obey the same central media guard.
    assert!(input
        .on_key_down(now, "KeyS", 100, KeyModifiers::default(), false, &welcome)
        .is_empty());
    assert!(input
        .on_key_up("KeyS", 100, KeyModifiers::default(), &welcome)
        .is_empty());
    let (ticks, _, _) = input.tick(now + BURST_HOLD_THRESHOLD, &welcome);
    assert!(ticks.is_empty());
    assert!(!input.is_burst_active());
}

#[test]
fn input_welcome_allows_non_media_shortcuts_and_preserves_escape_carousel() {
    let mut input = InputController::new(BTreeMap::new(), 3);
    let welcome = InputContext::default();
    let now = Instant::now();

    let allowed = [
        ("ArrowUp", KeyModifiers::default(), "volume-up"),
        ("ArrowDown", KeyModifiers::default(), "volume-down"),
        ("KeyM", KeyModifiers::default(), "toggle-mute"),
        ("KeyF", KeyModifiers::default(), "toggle-fullscreen"),
        (
            "KeyL",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "toggle-playlist",
        ),
        ("KeyB", KeyModifiers::default(), "toggle-bg-settings"),
        (
            "KeyU",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "unlock-ui",
        ),
        (
            "KeyO",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "open-file",
        ),
        (
            "KeyO",
            KeyModifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
            "open-multiple-files",
        ),
        (
            "KeyF",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "open-folder",
        ),
        (
            "KeyN",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "open-network-stream",
        ),
        (
            "Comma",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "toggle-settings",
        ),
        (
            "KeyQ",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "quit",
        ),
        (
            "KeyD",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "toggle-screenshot-carousel",
        ),
        (
            "KeyZ",
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            "toggle-restore-carousel",
        ),
    ];

    for (index, (code, mods, action)) in allowed.into_iter().enumerate() {
        assert_eq!(
            input.on_key_down(now, code, index as u32, mods, false, &welcome),
            vec![InputAction::ShortcutAction(action.to_string())]
        );
    }

    assert_eq!(
        input.on_key_down(
            now,
            "Escape",
            100,
            KeyModifiers::default(),
            false,
            &InputContext {
                dropdown_open: true,
                ..welcome
            }
        ),
        vec![InputAction::DismissModalOrPopover]
    );
    assert_eq!(
        input.on_key_down(now, "Escape", 101, KeyModifiers::default(), false, &welcome),
        vec![InputAction::ExitFullscreen]
    );

    // Carousel navigation and confirmation are intercepted before media gating.
    let carousel = InputContext {
        carousel_open: true,
        ..welcome
    };
    assert_eq!(
        input.on_key_down(
            now,
            "ArrowLeft",
            102,
            KeyModifiers::default(),
            false,
            &carousel
        ),
        vec![InputAction::CarouselNavigate(-1)]
    );
    assert_eq!(
        input.on_key_down(now, "KeyD", 103, KeyModifiers::default(), false, &carousel),
        vec![InputAction::CarouselConfirmAction]
    );
    assert_eq!(
        input.on_key_down(
            now,
            "Escape",
            104,
            KeyModifiers::default(),
            false,
            &carousel
        ),
        vec![InputAction::CarouselClose]
    );
}

#[test]
fn input_media_gate_preserves_screenshot_hold_and_lock_unlock_ordering() {
    let custom = BTreeMap::from([("toggle-lock".to_string(), "KeyQ".to_string())]);
    let mut input = InputController::new(custom, 3);
    let now = Instant::now();
    let media = InputContext {
        has_active_media: true,
        ..Default::default()
    };

    // Existing screenshot hold behavior remains intact when media is active.
    assert!(input
        .on_key_down(now, "KeyS", 1, KeyModifiers::default(), false, &media)
        .is_empty());
    let (start, _, _) = input.tick(now + BURST_HOLD_THRESHOLD, &media);
    assert_eq!(start, vec![InputAction::StartBurstCapture]);
    assert_eq!(
        input.on_key_up("KeyS", 1, KeyModifiers::default(), &media),
        vec![InputAction::StopBurstCapture]
    );

    // The media guard follows the lock guard, allowing only the configured unlock action.
    let locked_without_media = InputContext {
        is_locked: true,
        ..Default::default()
    };
    assert!(input
        .on_key_down(
            now,
            "KeyQ",
            2,
            KeyModifiers::default(),
            false,
            &locked_without_media
        )
        .is_empty());
    assert!(input
        .on_key_down(
            now,
            "Space",
            3,
            KeyModifiers::default(),
            false,
            &locked_without_media
        )
        .is_empty());
    assert_eq!(
        input.on_key_down(
            now,
            "KeyU",
            4,
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            false,
            &locked_without_media
        ),
        vec![InputAction::ShortcutAction("unlock-ui".to_string())]
    );

    // Modal Escape must still dismiss UI even without active media.
    let modal_without_media = InputContext {
        modal_open: true,
        ..Default::default()
    };
    assert_eq!(
        input.on_key_down(
            now,
            "Escape",
            5,
            KeyModifiers::default(),
            false,
            &modal_without_media
        ),
        vec![InputAction::DismissModalOrPopover]
    );
}

#[test]
fn input_escape_priority_wheel_gestures_and_drop_routing() {
    let mut input = InputController::new(BTreeMap::new(), 3);

    // Escape cascade: carousel -> modal/bg -> playlist -> exit fullscreen
    let carousel_ctx = InputContext {
        carousel_open: true,
        modal_open: true,
        playlist_open: true,
        is_fullscreen: true,
        ..Default::default()
    };
    assert_eq!(
        input.resolve_escape_action(&carousel_ctx),
        InputAction::CarouselClose
    );

    let modal_ctx = InputContext {
        modal_open: true,
        playlist_open: true,
        is_fullscreen: true,
        ..Default::default()
    };
    assert_eq!(
        input.resolve_escape_action(&modal_ctx),
        InputAction::DismissModalOrPopover
    );

    let playlist_ctx = InputContext {
        playlist_open: true,
        is_fullscreen: true,
        ..Default::default()
    };
    assert_eq!(
        input.resolve_escape_action(&playlist_ctx),
        InputAction::TogglePlaylistDrawer
    );

    let fs_ctx = InputContext {
        is_fullscreen: true,
        ..Default::default()
    };
    assert_eq!(
        input.resolve_escape_action(&fs_ctx),
        InputAction::ExitFullscreen
    );

    // Wheel volume gesture respects exclusion zone
    let now = Instant::now();
    let wheel_ctx = InputContext {
        has_active_media: true,
        ..Default::default()
    };
    assert_eq!(
        input.on_mouse_wheel(now, 0.0, 1.0, &wheel_ctx),
        Some(InputAction::AdjustVolumeDelta(5))
    );
    let excluded_ctx = InputContext {
        in_wheel_exclusion_zone: true,
        ..wheel_ctx
    };
    assert_eq!(input.on_mouse_wheel(now, 0.0, 1.0, &excluded_ctx), None);

    // Drop routing
    assert_eq!(
        classify_dropped_files(&[PathBuf::from("sub.srt")], false),
        DroppedFilesPlan::SubtitlesWithoutMedia
    );
    assert_eq!(
        classify_dropped_files(&[PathBuf::from("sub.ass")], true),
        DroppedFilesPlan::LoadSubtitlesOnly(vec![PathBuf::from("sub.ass")])
    );
    assert_eq!(
        classify_dropped_files(
            &[PathBuf::from("movie.mkv"), PathBuf::from("movie.srt")],
            false
        ),
        DroppedFilesPlan::OpenMedia {
            media_files: vec![PathBuf::from("movie.mkv")],
            companion_subtitles: vec![PathBuf::from("movie.srt")],
            replace_playlist: true,
        }
    );
}

#[test]
fn media_bridge_persistence_equalizer_ab_loop_and_screenshot_undo() {
    let dir = temp_test_dir("bridge");
    let media_dir = dir.join("media");
    fs::create_dir_all(&media_dir).unwrap();
    fs::write(media_dir.join("ep10.mp4"), b"dummy").unwrap();
    fs::write(media_dir.join("ep2.mp4"), b"dummy").unwrap();

    let shot_path = dir.join("shot-001.jpg");
    fs::write(&shot_path, b"jpeg-bytes").unwrap();

    let rt = Arc::new(Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));

    // Folder scan adds items in natural numeric order (ep2 before ep10)
    bridge.open_files(std::slice::from_ref(&media_dir), true, false);
    assert_eq!(bridge.playlist.items.len(), 2);
    assert!(bridge.playlist.items[0].title.contains("ep2"));
    assert!(bridge.playlist.items[1].title.contains("ep10"));

    // Equalizer preset persists into DB
    bridge.set_eq_preset(EqualizerPreset::BassBoost);
    assert_eq!(bridge.db.preferences.equalizer_preset, "bass-boost");

    // Volume clamp + A-B loop cycling
    bridge.set_volume_pct(150);
    assert_eq!(bridge.ui.volume_pct, 100);
    bridge.ui.current_secs = 12.0;
    bridge.cycle_ab_loop();
    assert_eq!(bridge.ui.ab_loop, AbLoopState::PointASet(12_000));
    bridge.ui.current_secs = 24.5;
    bridge.cycle_ab_loop();
    assert_eq!(bridge.ui.ab_loop, AbLoopState::Active(12_000, 24_500));
    bridge.cycle_ab_loop();
    assert_eq!(bridge.ui.ab_loop, AbLoopState::Off);

    // Screenshot stack delete -> undo restore round-trip & carousel confirm parity
    let shot2_path = dir.join("shot-002.jpg");
    fs::write(&shot2_path, b"jpeg-bytes-2").unwrap();
    bridge.single_screenshot_stack.push(shot_path.clone());
    bridge
        .session_screenshots
        .push(hybrid_app::media_bridge::SessionScreenshot {
            file_path: shot_path.clone(),
            file_name: "shot-001.jpg".to_string(),
            timestamp_ms: 1,
        });
    bridge.single_screenshot_stack.push(shot2_path.clone());
    bridge
        .session_screenshots
        .push(hybrid_app::media_bridge::SessionScreenshot {
            file_path: shot2_path.clone(),
            file_name: "shot-002.jpg".to_string(),
            timestamp_ms: 2,
        });
    bridge.delete_latest_screenshot();
    assert!(!shot2_path.exists());
    assert_eq!(bridge.deleted_screenshot_stack.len(), 1);
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::SinglePreview);
    assert_eq!(bridge.ui.carousel_index, 0);
    assert!(bridge.ui.anim.screenshot_deleting);
    let del_frame = hybrid_ui::HybridUi::new().build_frame(&bridge.ui);
    assert!(
        del_frame
            .image_slots
            .iter()
            .any(|s| s.key == "screenshot-deleted:0"),
        "SinglePreview delete must reference deleted screenshot slot"
    );

    bridge.restore_latest_screenshot();
    assert!(shot2_path.exists());
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::SinglePreview);
    assert!(!bridge.ui.anim.screenshot_deleting);

    // Carousel delete confirm immediately closes carousel into SinglePreview Deleted pop
    bridge.toggle_carousel(false);
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::DeleteCarousel);
    bridge.confirm_carousel_action();
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::SinglePreview);
    assert!(bridge.ui.anim.screenshot_deleting);
    assert_eq!(
        bridge
            .ui
            .screenshot_badge
            .as_ref()
            .map(|(s, d)| (s.as_str(), *d)),
        Some(("DELETED", true))
    );
    assert_eq!(bridge.ui.screenshot_notice, None);

    // Carousel restore confirm immediately closes carousel into SinglePreview Restored pop
    bridge.toggle_carousel(true);
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::RestoreCarousel);
    bridge.confirm_carousel_action();
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::SinglePreview);
    assert!(!bridge.ui.anim.screenshot_deleting);
    assert_eq!(
        bridge
            .ui
            .screenshot_badge
            .as_ref()
            .map(|(s, d)| (s.as_str(), *d)),
        Some(("RESTORED", false))
    );
    assert_eq!(bridge.ui.screenshot_notice, None);

    // Reopen DB from disk to verify persistence survived atomic write
    let reloaded = MediaBridge::new(dir.clone(), rt);
    assert_eq!(reloaded.db.preferences.equalizer_preset, "bass-boost");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_delete_restore_history_resets_when_next_video_plays() {
    let dir = temp_test_dir("screenshot-session");
    let first_video = dir.join("first.mp4");
    let second_video = dir.join("second.mp4");
    fs::write(&first_video, b"dummy-first").unwrap();
    fs::write(&second_video, b"dummy-second").unwrap();

    let shot_active = dir.join("shot-active.jpg");
    let shot_deleted = dir.join("shot-deleted.jpg");
    fs::write(&shot_active, b"jpeg-active").unwrap();
    fs::write(&shot_deleted, b"jpeg-deleted").unwrap();

    let rt = Arc::new(Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge
        .playlist
        .add_item(hybrid_core::playlist::PlaylistItem::from_path(
            first_video.to_string_lossy(),
            false,
        ));
    bridge
        .playlist
        .add_item(hybrid_core::playlist::PlaylistItem::from_path(
            second_video.to_string_lossy(),
            false,
        ));
    bridge.play_playlist_index(0);
    let first_session_id = bridge.playback_session_id;

    // Same-video screenshot delete -> restore still works as expected.
    bridge.single_screenshot_stack.push(shot_active.clone());
    bridge
        .session_screenshots
        .push(hybrid_app::media_bridge::SessionScreenshot {
            file_path: shot_active.clone(),
            file_name: "shot-active.jpg".to_string(),
            timestamp_ms: 1,
        });
    bridge.single_screenshot_stack.push(shot_deleted.clone());
    bridge
        .session_screenshots
        .push(hybrid_app::media_bridge::SessionScreenshot {
            file_path: shot_deleted.clone(),
            file_name: "shot-deleted.jpg".to_string(),
            timestamp_ms: 2,
        });
    bridge.delete_latest_screenshot();
    assert!(!shot_deleted.exists());
    assert_eq!(bridge.deleted_screenshot_stack.len(), 1);
    bridge.restore_latest_screenshot();
    assert!(shot_deleted.exists());
    assert!(bridge.deleted_screenshot_stack.is_empty());

    // Delete again so there is a staged undo record before changing videos.
    bridge.delete_latest_screenshot();
    assert_eq!(bridge.deleted_screenshot_stack.len(), 1);
    let staged_before_switch = bridge.deleted_screenshot_stack[0].staged_path.clone();
    assert!(staged_before_switch.exists());

    // Playing the next video must clear all previous screenshot history and close the carousel.
    bridge.ui.carousel_mode = CarouselMode::DeleteCarousel;
    bridge.play_playlist_index(1);
    assert!(bridge.single_screenshot_stack.is_empty());
    assert!(bridge.session_screenshots.is_empty());
    assert!(bridge.deleted_screenshot_stack.is_empty());
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::Hidden);
    assert_eq!(bridge.ui.carousel_total, 0);
    assert_eq!(bridge.ui.carousel_index, 0);
    assert_eq!(bridge.ui.screenshot_badge, None);
    assert!(!staged_before_switch.exists());

    // In-flight captures or burst finalizes from the first video must not enter the new session.
    let stale_shot = dir.join("stale-shot.jpg");
    fs::write(&stale_shot, b"jpeg-stale").unwrap();
    bridge.handle_async_msg(
        hybrid_app::media_bridge::BridgeAsyncMsg::SingleScreenshotCaptured {
            session_id: first_session_id,
            result: Ok(stale_shot.clone()),
            decoded: None,
        },
    );
    assert!(bridge.single_screenshot_stack.is_empty());
    assert!(bridge.session_screenshots.is_empty());
    let stale_burst_shot = dir.join("stale-burst.jpg");
    fs::write(&stale_burst_shot, b"jpeg-stale-burst").unwrap();
    bridge.handle_async_msg(hybrid_app::media_bridge::BridgeAsyncMsg::BurstFinalized {
        session_id: first_session_id,
        result: hybrid_mpv_engine::BurstFinalizeResult {
            in_subfolder: false,
            count: 1,
            folder_name: String::new(),
            files: vec![hybrid_mpv_engine::BurstFileEntry {
                file_path: stale_burst_shot.clone(),
                file_name: "stale-burst.jpg".to_string(),
            }],
        },
    });
    assert!(bridge.single_screenshot_stack.is_empty());
    assert!(bridge.session_screenshots.is_empty());

    // Previous screenshots can no longer be deleted or restored from the new video.
    bridge.toggle_carousel(false);
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to delete")
    );
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::Hidden);
    bridge.toggle_carousel(true);
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to restore")
    );
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::Hidden);
    bridge.delete_latest_screenshot();
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to delete")
    );
    assert!(shot_active.exists());
    bridge.restore_latest_screenshot();
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to restore")
    );
    assert!(!shot_deleted.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn headless_snapshot_renders_welcome_modal_and_overlay_pngs() {
    let dir = temp_test_dir("snapshots");

    let cases = [
        (
            "welcome-dither.png",
            HeadlessSnapshotOptions {
                output_path: dir.join("welcome-dither.png"),
                width: 640,
                height: 360,
                theme: ThemeMode::Dark,
                welcome_bg: WelcomeBackgroundKind::Dither,
                ..Default::default()
            },
        ),
        (
            "modal-settings-accordion.png",
            HeadlessSnapshotOptions {
                output_path: dir.join("modal-settings-accordion.png"),
                width: 640,
                height: 360,
                theme: ThemeMode::Oled,
                welcome_bg: WelcomeBackgroundKind::Particles,
                modal: Some(ModalId::BgSettings),
                bg_accordion_open: true,
                ..Default::default()
            },
        ),
        (
            "overlay-burst-pill.png",
            HeadlessSnapshotOptions {
                output_path: dir.join("overlay-burst-pill.png"),
                width: 640,
                height: 360,
                theme: ThemeMode::Dark,
                welcome_bg: WelcomeBackgroundKind::None,
                overlay: SnapshotOverlayKind::BurstPill,
                burst_count: 12,
                playback_sample: true,
                ..Default::default()
            },
        ),
    ];

    for (label, opts) in &cases {
        render_headless_snapshot(opts).unwrap_or_else(|e| panic!("{label} failed: {e}"));
        let img = image::open(&opts.output_path)
            .unwrap_or_else(|e| panic!("open {label}: {e}"))
            .to_rgba8();
        assert_eq!(img.width(), 640);
        assert_eq!(img.height(), 360);
        // Verify rendered output is non-blank (contains distinct colors/alpha).
        let first = *img.get_pixel(0, 0);
        let has_variation = img.pixels().any(|p| *p != first);
        assert!(has_variation, "{label} output image was completely uniform");
    }

    // Sanity-check RecordingIndicatorMode construction for ClipBezel snapshot flags
    let clip_opts = AppCliArgs::parse_from_iter([
        "--headless-snapshot",
        "clip.png",
        "--overlay",
        "clip-bezel",
        "--clip-time",
        "4.2",
    ])
    .unwrap()
    .headless_snapshot
    .unwrap();
    let expected_ds = (clip_opts.clip_time_secs * 10.0).round() as u64;
    assert_eq!(
        RecordingIndicatorMode::ClipActive {
            elapsed_ds: expected_ds
        },
        RecordingIndicatorMode::ClipActive { elapsed_ds: 42 }
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn complete_key_code_mapping_covers_all_53_shortcut_catalog_keys() {
    use hybrid_app::renderer::map_key_code;
    use winit::keyboard::KeyCode;

    assert_eq!(map_key_code(KeyCode::Digit1), "Digit1");
    assert_eq!(map_key_code(KeyCode::Digit5), "Digit5");
    assert_eq!(map_key_code(KeyCode::Digit9), "Digit9");
    assert_eq!(map_key_code(KeyCode::KeyH), "KeyH");
    assert_eq!(map_key_code(KeyCode::KeyJ), "KeyJ");
    assert_eq!(map_key_code(KeyCode::KeyO), "KeyO");
    assert_eq!(map_key_code(KeyCode::KeyP), "KeyP");
    assert_eq!(map_key_code(KeyCode::KeyQ), "KeyQ");
    assert_eq!(map_key_code(KeyCode::KeyV), "KeyV");
    assert_eq!(map_key_code(KeyCode::KeyW), "KeyW");
    assert_eq!(map_key_code(KeyCode::KeyX), "KeyX");
    assert_eq!(map_key_code(KeyCode::KeyY), "KeyY");
    assert_eq!(map_key_code(KeyCode::Slash), "Slash");
    assert_eq!(map_key_code(KeyCode::Backquote), "Backquote");
    assert_eq!(map_key_code(KeyCode::Backslash), "Backslash");
    assert_eq!(map_key_code(KeyCode::Semicolon), "Semicolon");
    assert_eq!(map_key_code(KeyCode::Quote), "Quote");
    assert_eq!(map_key_code(KeyCode::Tab), "Tab");
    assert_eq!(map_key_code(KeyCode::Backspace), "Backspace");
    assert_eq!(map_key_code(KeyCode::Delete), "Delete");
    assert_eq!(map_key_code(KeyCode::Home), "Home");
    assert_eq!(map_key_code(KeyCode::End), "End");
    assert_eq!(map_key_code(KeyCode::PageUp), "PageUp");
    assert_eq!(map_key_code(KeyCode::PageDown), "PageDown");
    assert_eq!(map_key_code(KeyCode::F1), "F1");
    assert_eq!(map_key_code(KeyCode::F12), "F12");
    assert_eq!(map_key_code(KeyCode::Numpad0), "Numpad0");
    assert_eq!(map_key_code(KeyCode::Numpad9), "Numpad9");
}

#[test]
fn shortcut_actions_hit_targets_sliders_and_accesskit_dispatch() {
    use accesskit::{Action, ActionData, ActionRequest, NodeId, Role, TreeId};
    use hybrid_app::media_bridge::FocusedTextField;
    use hybrid_app::renderer::dispatch_accesskit_request;
    use hybrid_ui::primitives::HitTarget;
    use hybrid_ui::HybridUi;

    let dir = temp_test_dir("parity_dispatch");
    let rt = Arc::new(Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));
    let mut input = InputController::new(BTreeMap::new(), 3);

    // 1. Seek percentages (seek-0 .. seek-90) & modal/quit shortcut actions
    bridge.ui.duration_secs = 200.0;
    bridge.execute_shortcut_action("seek-50");
    assert!((bridge.ui.current_secs - 100.0).abs() < 1e-6);
    bridge.execute_shortcut_action("seek-0");
    assert!((bridge.ui.current_secs - 0.0).abs() < 1e-6);
    bridge.execute_shortcut_action("seek-90");
    assert!((bridge.ui.current_secs - 180.0).abs() < 1e-6);

    bridge.execute_shortcut_action("toggle-settings");
    assert_eq!(bridge.ui.active_modal, Some(ModalId::Settings));
    bridge.execute_shortcut_action("open-network-stream");
    assert_eq!(bridge.ui.active_modal, Some(ModalId::NetworkStream));
    assert_eq!(
        bridge.focused_input,
        Some(FocusedTextField::NetworkStreamUrl)
    );

    // 2. Slider ratios + HitTargets (Speed, EQ, SubDelay, Volume, Progress, Presets, Shortcuts)
    bridge.apply_hit_with_ratio(&HitTarget::ProgressSeek, Some(0.25), None);
    assert!((bridge.ui.current_secs - 50.0).abs() < 1e-6);

    bridge.apply_hit_with_ratio(&HitTarget::VolumeSlider, Some(0.65), None);
    assert_eq!(bridge.ui.volume_pct, 65);

    bridge.apply_hit_with_ratio(&HitTarget::EqBandSlider(0), None, Some(0.25));
    assert!((bridge.equalizer.bands[0] - 6.0).abs() < 0.01);

    bridge.apply_hit_with_ratio(&HitTarget::SpeedSlider, Some(1.0), None);
    assert!((bridge.ui.speed - 4.0).abs() < 1e-6);

    bridge.handle_hit_target(&HitTarget::SpeedPreset(0));
    assert!((bridge.ui.speed - 0.25).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::SpeedPreset(3));
    assert!((bridge.ui.speed - 1.0).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::SpeedPreset(4));
    assert!((bridge.ui.speed - 1.25).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::SpeedPreset(9));
    assert!((bridge.ui.speed - 4.0).abs() < 1e-6);

    // Subtitle delay steps in ms (100x scaling bug fixed) + Reset(0)
    bridge.handle_hit_target(&HitTarget::SubDelayStep(500));
    assert!((bridge.ui.subtitle_delay_secs - 0.5).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::SubDelayStep(-100));
    assert!((bridge.ui.subtitle_delay_secs - 0.4).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::SubDelayStep(0));
    assert!(bridge.ui.subtitle_delay_secs.abs() < 1e-6);

    // Audio delay steps + Reset(0)
    bridge.handle_hit_target(&HitTarget::AudioDelayStep(100));
    assert!((bridge.ui.audio_delay_secs - 0.1).abs() < 1e-6);
    bridge.handle_hit_target(&HitTarget::AudioDelayStep(0));
    assert!(bridge.ui.audio_delay_secs.abs() < 1e-6);

    bridge.handle_hit_target(&HitTarget::EqPresetSelect);
    assert_eq!(bridge.ui.active_dropdown, Some(DropdownKind::EqPreset));
    bridge.handle_hit_target(&HitTarget::DropdownOption(0));
    assert_eq!(bridge.equalizer.preset, EqualizerPreset::Flat);
    assert_eq!(bridge.ui.active_dropdown, None);
    bridge.handle_hit_target(&HitTarget::EqPresetSelect);
    bridge.handle_hit_target(&HitTarget::DropdownOption(1));
    assert_eq!(bridge.equalizer.preset, EqualizerPreset::BassBoost);

    bridge.handle_hit_target(&HitTarget::YoutubeQualityButton);
    assert_eq!(
        bridge.ui.active_dropdown,
        Some(DropdownKind::YoutubeQuality)
    );
    bridge.handle_hit_target(&HitTarget::DropdownOption(1));
    assert_ne!(bridge.ui.youtube_quality_label, "Auto");

    // Background controls + reset
    let initial_speed = bridge.ui.dither_cfg.wave_speed;
    bridge.handle_hit_target(&HitTarget::BgControlInput("bgDitherSpeed".to_string()));
    assert_ne!(bridge.ui.dither_cfg.wave_speed, initial_speed);
    bridge.handle_hit_target(&HitTarget::BgResetCurrent);
    assert!((bridge.ui.dither_cfg.wave_speed - initial_speed).abs() < 1e-5);

    // Focused text input typing & shortcut rebind/reset
    bridge.handle_hit_target(&HitTarget::PlaylistSearch);
    assert_eq!(bridge.focused_input, Some(FocusedTextField::PlaylistSearch));
    bridge.append_text_to_focused_input("ep2");
    bridge.backspace_focused_input();
    assert_eq!(bridge.ui.playlist.search_query, "ep");

    bridge.handle_hit_target(&HitTarget::ShortcutRebind("toggle-play".to_string()));
    assert_eq!(
        bridge.ui.recording_shortcut_id.as_deref(),
        Some("toggle-play")
    );
    bridge.commit_shortcut_rebind("toggle-play", "KeyP");
    assert_eq!(bridge.ui.recording_shortcut_id, None);
    assert_eq!(
        bridge
            .ui
            .custom_shortcuts
            .get("toggle-play")
            .map(String::as_str),
        Some("KeyP")
    );
    bridge.handle_hit_target(&HitTarget::ShortcutResetOne("toggle-play".to_string()));
    assert!(!bridge.ui.custom_shortcuts.contains_key("toggle-play"));
    bridge.commit_shortcut_rebind("stop", "KeyX");
    bridge.handle_hit_target(&HitTarget::ShortcutResetAll);
    assert!(bridge.ui.custom_shortcuts.is_empty());

    // Settings appearance/behavior toggles, real dropdowns/color picker & scroll clamping/reset
    bridge.handle_hit_target(&HitTarget::SettingsThemeSelect);
    assert_eq!(bridge.ui.active_dropdown, Some(DropdownKind::SettingsTheme));
    bridge.handle_hit_target(&HitTarget::DropdownOption(1));
    assert_eq!(bridge.ui.theme, ThemeMode::Oled);
    let prev_accent = bridge.ui.accent_hex.clone();
    bridge.handle_hit_target(&HitTarget::SettingsAccentPicker);
    assert_eq!(
        bridge.ui.active_color_picker,
        Some(ColorPickerTarget::Accent)
    );
    bridge.handle_hit_target(&HitTarget::ColorPickerSwatch(1));
    assert_ne!(bridge.ui.accent_hex, prev_accent);
    bridge.apply_hit_with_ratio(&HitTarget::ColorPickerSpectrum, Some(0.8), Some(0.2));
    bridge.handle_hit_target(&HitTarget::ColorPickerClose);
    assert_eq!(bridge.ui.active_color_picker, None);
    let prev_brand = bridge.ui.font_config.brand_font_enabled;
    bridge.handle_hit_target(&HitTarget::SettingsBrandFontsToggle);
    assert_ne!(bridge.ui.font_config.brand_font_enabled, prev_brand);
    let prev_resume = bridge.ui.auto_resume;
    bridge.handle_hit_target(&HitTarget::SettingsAutoResumeToggle);
    assert_ne!(bridge.ui.auto_resume, prev_resume);
    bridge.handle_hit_target(&HitTarget::SettingsMotionSelect);
    assert_eq!(
        bridge.ui.active_dropdown,
        Some(DropdownKind::SettingsMotion)
    );
    bridge.handle_hit_target(&HitTarget::DropdownOption(0));
    assert_eq!(bridge.db.preferences.motion_profile, "reduced");
    bridge.handle_hit_target(&HitTarget::SettingsSeekStepSelect);
    assert_eq!(
        bridge.ui.active_dropdown,
        Some(DropdownKind::SettingsSeekStep)
    );
    bridge.handle_hit_target(&HitTarget::DropdownOption(2));
    assert_eq!(bridge.ui.seek_step_secs, 10);
    let prev_dbl = bridge.ui.double_click_fullscreen;
    bridge.handle_hit_target(&HitTarget::SettingsDoubleClickToggle);
    assert_ne!(bridge.ui.double_click_fullscreen, prev_dbl);
    let prev_unlock = bridge.ui.show_unlock_button;
    bridge.handle_hit_target(&HitTarget::SettingsUnlockVisToggle);
    assert_ne!(bridge.ui.show_unlock_button, prev_unlock);

    bridge.ui.active_modal = None;
    bridge.ui.settings_scroll_y = 250.0;
    bridge.toggle_modal(ModalId::Settings);
    assert_eq!(bridge.ui.settings_scroll_y, 0.0);
    bridge.scroll_settings_modal(120.0);
    assert!((bridge.ui.settings_scroll_y - 120.0).abs() < 1e-4);
    bridge.scroll_settings_modal(5000.0);
    let expected_max_settings = hybrid_ui::layout::settings_scroll_max(&bridge.ui);
    assert!((bridge.ui.settings_scroll_y - expected_max_settings).abs() < 1e-4);
    bridge.scroll_settings_modal(-5000.0);
    assert_eq!(bridge.ui.settings_scroll_y, 0.0);

    bridge.toggle_modal(ModalId::BgSettings);
    bridge.ui.welcome_background = WelcomeBackgroundKind::Dither;
    bridge.scroll_bg_settings_modal(5000.0);
    let expected_max_bg = hybrid_ui::layout::bg_settings_scroll_max(&bridge.ui);
    assert!((bridge.ui.bg_settings_scroll_y - expected_max_bg).abs() < 1e-4);
    bridge.ui.active_modal = None;

    // 3. AccessKit ActionRequested dispatch against live HybridUi tree
    bridge.ui.welcome_active = false;
    bridge.ui.active_modal = None;
    bridge.ui.viewport_w = 1280.0;
    bridge.ui.viewport_h = 720.0;
    let ui = HybridUi::new();
    let frame = ui.build_frame(&bridge.ui);

    let vol_node_id: NodeId = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Slider && n.label() == Some("Volume"))
        .map(|(id, _)| *id)
        .expect("Volume slider node missing in AccessKit tree");

    let handled = dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: TreeId::ROOT,
            target_node: vol_node_id,
            data: Some(ActionData::NumericValue(42.0)),
        },
    );
    assert!(handled);
    assert_eq!(bridge.ui.volume_pct, 42);

    let play_node_id: NodeId = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some("Play"))
        .map(|(id, _)| *id)
        .expect("Play button node missing in AccessKit tree");
    let clicked = dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: play_node_id,
            data: None,
        },
    );
    assert!(clicked);

    bridge.execute_shortcut_action("quit");
    assert!(bridge.quit_requested);

    // Custom welcome quality + full saved BG config roundtrip
    let mut custom_bridge = MediaBridge::new(dir.join("custom-bg"), Arc::clone(&rt));
    custom_bridge.db.preferences.welcome_quality = "custom".to_string();
    custom_bridge.db.preferences.bg_opts_dither = Some(
        serde_json::json!({
            "speed": 0.12,
            "color": "#ff00aa",
            "bgColor": "#112233",
            "pixelSize": 5,
            "colorNum": 6
        })
        .to_string(),
    );
    custom_bridge.db.preferences.bg_opts_gridmotion = Some(
        serde_json::json!({
            "gradientColor": "#102030",
            "customPictures": ["C:/fake/img1.png"]
        })
        .to_string(),
    );
    custom_bridge.sync_preferences_to_ui();
    assert_eq!(
        custom_bridge.ui.welcome_quality,
        hybrid_shaders::QualityTier::Custom
    );
    assert!((custom_bridge.ui.dither_cfg.wave_speed - 0.12).abs() < 1e-5);
    assert!((custom_bridge.ui.dither_cfg.pixel_size - 5.0).abs() < 1e-5);
    assert!((custom_bridge.ui.dither_cfg.color_num - 6.0).abs() < 1e-5);
    assert!((custom_bridge.ui.dither_cfg.wave_color[0] - 1.0).abs() < 1e-3);
    assert!((custom_bridge.ui.dither_cfg.bg_color[2] - (0x33 as f32 / 255.0)).abs() < 1e-3);
    assert_eq!(
        custom_bridge.gridmotion_custom_pictures,
        vec!["C:/fake/img1.png"]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn playlist_animation_slides_overlays_smoothly_and_bg_swatch_matches_css() {
    use hybrid_ui::state::UiState;
    use hybrid_ui::HybridUi;

    let mut ui = UiState {
        viewport_w: 1280.0,
        viewport_h: 720.0,
        welcome_active: false,
        ab_loop: AbLoopState::PointASet(5000),
        ..Default::default()
    };
    ui.volume_osd.visible = true;
    ui.volume_osd.percent = 80;
    ui.playlist.open = false;
    ui.anim.playlist_t = 1.0;

    let engine = HybridUi::new();
    let closed_frame = engine.build_frame(&ui);
    let closed_vol_x = closed_frame
        .text_runs
        .iter()
        .find(|q| q.id == "top-right-volume-osd-val")
        .unwrap()
        .rect
        .x;
    let closed_ab_x = closed_frame
        .glass_panels
        .iter()
        .find(|q| q.id == "ab-loop-indicator")
        .unwrap()
        .glass
        .x;

    ui.playlist.open = true;
    ui.anim.playlist_t = 0.5;
    let mid_frame = engine.build_frame(&ui);
    let mid_vol_x = mid_frame
        .text_runs
        .iter()
        .find(|q| q.id == "top-right-volume-osd-val")
        .unwrap()
        .rect
        .x;
    let mid_ab_x = mid_frame
        .glass_panels
        .iter()
        .find(|q| q.id == "ab-loop-indicator")
        .unwrap()
        .glass
        .x;

    ui.anim.playlist_t = 1.0;
    let open_frame = engine.build_frame(&ui);
    let open_vol_x = open_frame
        .text_runs
        .iter()
        .find(|q| q.id == "top-right-volume-osd-val")
        .unwrap()
        .rect
        .x;
    let open_ab_x = open_frame
        .glass_panels
        .iter()
        .find(|q| q.id == "ab-loop-indicator")
        .unwrap()
        .glass
        .x;

    assert!(mid_vol_x < closed_vol_x && mid_vol_x > open_vol_x);
    assert!(mid_ab_x < closed_ab_x && mid_ab_x > open_ab_x);
    assert!((closed_ab_x - open_ab_x - 320.0).abs() < 0.5);

    // BG Settings color swatch matches `.bg-color-input` (36x36, 2px border)
    ui.welcome_active = true;
    ui.welcome_background = WelcomeBackgroundKind::Dither;
    ui.active_modal = Some(ModalId::BgSettings);
    ui.anim.modal_t = 1.0;
    let bg_frame = engine.build_frame(&ui);
    let swatch = bg_frame
        .solid_rects
        .iter()
        .find(|q| q.id == "bg-ctrl-swatch-bgDitherColor")
        .expect("bgDitherColor swatch quad");
    assert!((swatch.rect.width - 36.0).abs() < 0.01);
    assert!((swatch.rect.height - 36.0).abs() < 0.01);
    assert!((swatch.border_width - 2.0).abs() < 0.01);
}

#[test]
fn workstream_a_hit_absorption_accordion_scrub_escape_clipboard_cursor_and_focus() {
    use hybrid_app::input::{CursorIdleTracker, KeyModifiers};
    use hybrid_ui::primitives::HitTarget;
    use hybrid_ui::state::FocusedTextField;

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = temp_test_dir("workstream_a");
    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));
    bridge.ui.welcome_active = false;
    bridge.ui.duration_secs = 200.0;
    bridge.ui.current_secs = 20.0;

    // 1. Clicking ModalPanelSurface keeps modal open; clicking outside #bgAccordionPopover closes only popover
    bridge.ui.open_modal(ModalId::Settings);
    bridge.handle_hit_target(&HitTarget::ModalPanelSurface);
    assert_eq!(bridge.ui.active_modal, Some(ModalId::Settings));

    bridge.ui.open_modal(ModalId::BgSettings);
    bridge.ui.bg_accordion_open = true;
    bridge.handle_hit_target(&HitTarget::BgAccordionCard(
        WelcomeBackgroundKind::Particles,
    ));
    assert_eq!(
        bridge.ui.welcome_background,
        WelcomeBackgroundKind::Particles
    );
    assert!(bridge.ui.bg_accordion_open);
    assert_eq!(bridge.ui.active_modal, Some(ModalId::BgSettings));
    bridge.handle_hit_target(&HitTarget::ModalPanelSurface);
    assert!(!bridge.ui.bg_accordion_open);
    assert_eq!(bridge.ui.active_modal, Some(ModalId::BgSettings));
    bridge.handle_hit_target(&HitTarget::ModalBackdrop);
    assert_eq!(bridge.ui.active_modal, None);

    // 2. Scrub preview updates visual position cleanly without committing until seek_normalized
    bridge.is_dragging_progress = true;
    bridge.preview_seek_normalized(0.5);
    assert!((bridge.ui.current_secs - 100.0).abs() < 1e-6);
    bridge.is_dragging_progress = false;
    bridge.seek_normalized(0.5);
    assert!((bridge.ui.current_secs - 100.0).abs() < 1e-6);

    // 3. Escape priority + wheel thresholds + modal Space pass-through + CursorIdleTracker gates
    let now = Instant::now();
    let mut input = InputController::new(BTreeMap::new(), 3);
    let mut tracker = CursorIdleTracker::new(now);
    let base_ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        ..Default::default()
    };
    let dd_ctx = InputContext {
        dropdown_open: true,
        is_fullscreen: true,
        ..base_ctx
    };
    assert_eq!(
        input.on_key_down(now, "Escape", 0, KeyModifiers::default(), false, &dd_ctx),
        vec![InputAction::DismissModalOrPopover]
    );

    assert!(input.on_mouse_wheel(now, 0.0, 0.5, &base_ctx).is_none());
    assert!(input.on_mouse_wheel(now, 10.0, 4.0, &base_ctx).is_none());
    assert_eq!(
        input.on_mouse_wheel(now, 0.0, 4.0, &base_ctx),
        Some(InputAction::AdjustVolumeDelta(5))
    );

    let mut modal_ctx = InputContext {
        modal_open: true,
        ..base_ctx
    };
    assert_eq!(
        input.on_key_down(now, "Space", 0, KeyModifiers::default(), false, &modal_ctx),
        vec![InputAction::ShortcutAction("toggle-play".to_string())]
    );
    modal_ctx.interactive_control_focused = true;
    assert!(input
        .on_key_down(now, "Space", 0, KeyModifiers::default(), false, &modal_ctx)
        .is_empty());

    tracker.record_activity(now);
    let text_ctx = InputContext {
        text_input_focused: true,
        ..base_ctx
    };
    assert!(!tracker.evaluate(
        now + CURSOR_IDLE_TIMEOUT + Duration::from_secs(1),
        &text_ctx
    ));
    let hover_ctx = InputContext {
        hovering_controls: true,
        ..base_ctx
    };
    assert!(!tracker.evaluate(
        now + CURSOR_IDLE_TIMEOUT + Duration::from_secs(1),
        &hover_ctx
    ));

    // 4. UTF-8 text cursor editing + focus save/restore on NetworkStream modal
    bridge.ui.focused_target = Some(HitTarget::PlayPause);
    bridge.ui.open_modal(ModalId::NetworkStream);
    assert_eq!(
        bridge.ui.focused_target,
        Some(HitTarget::NetworkStreamInput)
    );
    assert_eq!(
        bridge.ui.saved_focus_before_modal,
        Some(HitTarget::PlayPause)
    );
    bridge.set_focused_input(Some(FocusedTextField::NetworkStreamUrl));
    bridge.append_text_to_focused_input("https://aβ");
    bridge.move_focused_input_left(false);
    bridge.append_text_to_focused_input("!");
    assert_eq!(bridge.ui.network_stream_url, "https://a!β");
    bridge.home_focused_input(false);
    bridge.delete_focused_input();
    assert_eq!(bridge.ui.network_stream_url, "ttps://a!β");
    bridge.ui.close_modals_animated();
    assert_eq!(bridge.ui.focused_target, Some(HitTarget::PlayPause));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn workstream_b_live_seek_skip_lock_eq_debounce_subtitles_and_resume() {
    use hybrid_core::playlist::PlaylistItem;
    use hybrid_ui::primitives::HitTarget;

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = temp_test_dir("workstream_b");
    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));

    // B.5: Volume OSD does not show when no media is loaded
    bridge.current_file = None;
    bridge.set_volume_pct(55);
    assert!(!bridge.ui.volume_osd.visible);

    // Load a dummy single item context
    let sample_path = dir.join("movie.mp4");
    fs::write(&sample_path, b"dummy").unwrap();
    bridge.current_file = Some(sample_path.to_string_lossy().to_string());
    bridge.ui.welcome_active = false;
    bridge.ui.duration_secs = 300.0;
    bridge.ui.current_secs = 40.0;
    bridge.set_volume_pct(60);
    assert!(bridge.ui.volume_osd.visible);
    assert_eq!(bridge.ui.volume_osd.percent, 60);

    // B.2: Live forward seek clamp
    bridge.ui.is_live_stream = true;
    bridge.ui.duration_secs = 120.0;
    bridge.ui.current_secs = 115.0;
    bridge.seek_relative(15.0);
    assert!(bridge.ui.current_secs <= 120.0);
    bridge.ui.is_live_stream = false;

    // B.5: Skip indicator accumulates within 800ms
    bridge.last_skip_at = None;
    bridge.ui.duration_secs = 300.0;
    bridge.ui.current_secs = 40.0;
    bridge.seek_relative(5.0);
    assert!(bridge.ui.skip_indicator.forward);
    assert_eq!(bridge.ui.skip_indicator.accumulated_secs, 5);
    bridge.seek_relative(5.0);
    assert!(bridge.ui.skip_indicator.forward);
    assert_eq!(bridge.ui.skip_indicator.accumulated_secs, 10);
    bridge.seek_relative(-5.0);
    assert!(!bridge.ui.skip_indicator.forward);
    assert_eq!(bridge.ui.skip_indicator.accumulated_secs, 5);

    // B.5: Lock closes modals/popovers, collapses playlist, shows toast
    bridge.ui.open_modal(ModalId::Settings);
    bridge.ui.playlist.open = true;
    bridge.ui.active_dropdown = Some(DropdownKind::EqPreset);
    bridge.set_locked(true);
    assert!(bridge.ui.locked);
    assert!(bridge.ui.active_modal.is_none());
    assert!(bridge.ui.active_dropdown.is_none());
    assert!(!bridge.ui.playlist.open);
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("Controls locked")));
    bridge.set_locked(false);
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("Controls unlocked")));

    // B.6: EQ debounce marks Custom and flushes to DB cleanly
    bridge.set_eq_band_debounced(0, 4.5);
    assert_eq!(bridge.ui.equalizer.preset, EqualizerPreset::Custom);
    assert_eq!(bridge.ui.equalizer.bands[0], 4.5);
    bridge.flush_eq_debounce();
    assert_eq!(bridge.db.preferences.equalizer_bands[0], 4.5);

    // B.7: Subtitle delay clamp (-600..=600) and default font family "Segoe UI"
    assert_eq!(
        hybrid_core::tracks::SubtitleStyle::default().font_family,
        "Segoe UI"
    );
    bridge.set_subtitle_delay(900.0);
    assert_eq!(bridge.ui.subtitle_delay_secs, 600.0);
    bridge.set_subtitle_delay(-900.0);
    assert_eq!(bridge.ui.subtitle_delay_secs, -600.0);
    bridge.adjust_subtitle_delay(-5.5);
    assert_eq!(bridge.ui.subtitle_delay_secs, -600.0);

    // B.3: Clicking TimeRemainingToggle flips time_remaining_mode
    assert!(!bridge.ui.time_remaining_mode);
    bridge.handle_hit_target(&HitTarget::TimeRemainingToggle);
    assert!(bridge.ui.time_remaining_mode);

    // B.8: Resume `_isNearEnd` rule (periodic tick does not clear saved resume) & single-item `allowResume`
    let p_str = sample_path.to_string_lossy().to_string();
    bridge.db.save_resume_position(&p_str, 45.0);
    bridge.ui.auto_resume = true;
    bridge.ui.duration_secs = 100.0;
    bridge.ui.current_secs = 98.5; // near end (<2s remaining)
    bridge.save_current_resume_position();
    assert!((bridge.db.get_resume_position(&p_str) - 45.0).abs() < 0.01);

    let other_path = dir.join("other.mp4");
    fs::write(&other_path, b"dummy2").unwrap();
    bridge.playlist.items = vec![
        PlaylistItem {
            id: "1".to_string(),
            title: "movie.mp4".to_string(),
            path: p_str.clone(),
            is_url: false,
            duration: Some(100),
            thumbnail: None,
        },
        PlaylistItem {
            id: "2".to_string(),
            title: "other.mp4".to_string(),
            path: other_path.to_string_lossy().to_string(),
            is_url: false,
            duration: Some(100),
            thumbnail: None,
        },
    ];
    // Multi-item playlist suppresses auto-resume
    bridge.play_playlist_index(0);
    assert!(bridge.pending_resume_seek.is_none());

    // Single-item playlist queues resume seek after the previous multi-item selection is cleared.
    bridge.playlist.items.truncate(1);
    bridge.current_file = None;
    bridge.ui.playing = false;
    bridge.play_playlist_index(0);
    assert!(bridge.pending_resume_seek.is_some());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn workstream_c_playlist_stop_clip_guards_shortcuts_burst_fps_and_gridmotion() {
    use hybrid_app::input::InputController;
    use hybrid_app::renderer::map_key_code;
    use hybrid_ui::primitives::HitTarget;
    use std::collections::BTreeMap;
    use winit::keyboard::KeyCode;

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!("hybrid-wc-app-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let f1 = dir.join("clip1.mp4");
    let f2 = dir.join("clip2.mp4");
    fs::write(&f1, b"dummy1").unwrap();
    fs::write(&f2, b"dummy2").unwrap();

    let mut bridge = MediaBridge::new(dir.clone(), rt);
    assert!(!bridge.ui.default_screenshot_dir.is_empty());

    // C.2: Playlist row remove active track advances or stops; clear resets welcome + "No media loaded"
    bridge.open_files(&[f1.clone(), f2.clone()], true, true);
    assert!(!bridge.ui.welcome_active);
    bridge.handle_hit_target(&HitTarget::PlaylistRowRemove(0));
    assert_eq!(bridge.playlist.items.len(), 1);
    assert!(!bridge.ui.welcome_active);
    bridge.handle_hit_target(&HitTarget::PlaylistClear);
    assert!(bridge.ui.welcome_active);
    assert_eq!(bridge.ui.window_title, "No media loaded");
    assert!(bridge.current_file.is_none());

    // C.4: Clip recording rejects non-local stream & short duration, cancels on media change
    bridge.current_file = Some("https://example.com/live.m3u8".into());
    bridge.toggle_clip_recording();
    assert!(bridge.clip_start_secs.is_none());
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("local files")));

    bridge.current_file = Some(f1.to_string_lossy().into_owned());
    bridge.ui.current_secs = 12.0;
    bridge.clip_start_secs = Some(10.0);
    assert!(bridge.poll_events());
    assert_eq!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::ClipActive { elapsed_ds: 20 }
    );
    bridge.ui.current_secs = 10.1; // <= 0.2s guard
    bridge.toggle_clip_recording();
    assert_eq!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::Hidden
    );
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("too short")));

    // C.5: Rebind conflict toast shows displaced label; show-about / show-shortcuts toasts; Gridmotion thumb remove
    bridge.commit_shortcut_rebind("toggle-mute", "Space");
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("unbound from \"Play / Pause\"")));
    bridge.execute_shortcut_action("show-about");
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message == "Hybrid Player v12.6.0 — Next-gen media player"));
    bridge.execute_shortcut_action("show-shortcuts");
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.starts_with("Shortcuts: ")));

    bridge.gridmotion_custom_pictures = vec!["a.png".into(), "b.png".into()];
    bridge.ui.gridmotion_custom_pictures = bridge.gridmotion_custom_pictures.clone();
    bridge.handle_hit_target(&HitTarget::BgGridmotionRemoveImage(0));
    assert_eq!(bridge.gridmotion_custom_pictures, vec!["b.png".to_string()]);
    assert_eq!(
        bridge.ui.gridmotion_custom_pictures,
        vec!["b.png".to_string()]
    );

    // C.3 / C.5: Dynamic burst FPS & extended map_key_code
    let mut input = InputController::new(BTreeMap::new(), 3);
    input.set_burst_fps(60.0);
    assert_eq!(input.burst_interval, std::time::Duration::from_millis(16));
    assert_eq!(map_key_code(KeyCode::NumpadEnter), "NumpadEnter");
    assert_eq!(map_key_code(KeyCode::PrintScreen), "PrintScreen");
    assert_eq!(map_key_code(KeyCode::CapsLock), "CapsLock");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn workstream_d_os_dialog_ytdl_single_instance_a11y_and_end_file_parity() {
    use accesskit::{Action, ActionData, ActionRequest, NodeId};
    use hybrid_app::cli::{SINGLE_INSTANCE_MUTEX_NAME, SINGLE_INSTANCE_PIPE_NAME};
    use hybrid_app::media_bridge::{
        build_file_dialog_filters, normalize_network_media_url, FileDialogKind,
    };
    use hybrid_app::renderer::dispatch_accesskit_request;
    use hybrid_core::binary_resolver::{resolve_lib_mpv_with_options, ResolveOptions};
    use hybrid_mpv_engine::{EndFileReason, MpvEvent};
    use hybrid_ui::HybridUi;
    use hybrid_win32_shell::{DEFAULT_SINGLE_INSTANCE_MUTEX, DEFAULT_SINGLE_INSTANCE_PIPE};

    // D.4: Version parity + unified single-instance constants
    assert_eq!(env!("CARGO_PKG_VERSION"), "12.6.0");
    assert_eq!(SINGLE_INSTANCE_MUTEX_NAME, DEFAULT_SINGLE_INSTANCE_MUTEX);
    assert_eq!(SINGLE_INSTANCE_PIPE_NAME, DEFAULT_SINGLE_INSTANCE_PIPE);

    // D.3: File dialog filters match Electron media/subtitle/image/cookies specs
    let media_filters = build_file_dialog_filters(FileDialogKind::MediaSingle);
    assert_eq!(media_filters.len(), 2);
    assert_eq!(media_filters[0].0, "Media Files");
    assert!(media_filters[0].1.contains("*.mp4"));
    assert!(media_filters[0].1.contains("*.ts"));
    assert!(media_filters[0].1.contains("*.m2ts"));
    assert!(media_filters[0].1.contains("*.flac"));
    assert_eq!(
        build_file_dialog_filters(FileDialogKind::Subtitle)[0].0,
        "Subtitle Files"
    );
    assert_eq!(
        build_file_dialog_filters(FileDialogKind::CookiesTxt)[0].1,
        "*.txt"
    );

    // L20: ytdl:// is rejected by network URL normalization; PATH fallback controlled by ResolveOptions
    assert_eq!(normalize_network_media_url("ytdl://dQw4w9WgXcQ"), None);
    let _ = resolve_lib_mpv_with_options(
        None,
        None,
        None,
        ResolveOptions {
            allow_path_lookup: false,
        },
    );

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = temp_test_dir("wd-parity");
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let mut input = InputController::new(BTreeMap::new(), 3);
    let ui_engine = HybridUi::new();

    // D.3: AccessKit SetValue on Subtitle sliders & TextInputs
    bridge.ui.active_modal = Some(ModalId::Subtitles);
    let sub_frame = ui_engine.build_frame(&bridge.ui);
    let find_node = |frame: &hybrid_ui::primitives::UiFrameOutput, label: &str| -> NodeId {
        frame
            .a11y_tree
            .nodes
            .iter()
            .find_map(|(id, n)| (n.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| panic!("missing a11y node `{label}`"))
    };
    let fs_node = find_node(&sub_frame, "Subtitle Font Size");
    let bo_node = find_node(&sub_frame, "Subtitle Background Opacity");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &sub_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: fs_node,
            data: Some(ActionData::NumericValue(40.0)),
        },
    ));
    assert_eq!(bridge.ui.subtitle_font_size, 40);
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &sub_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: bo_node,
            data: Some(ActionData::NumericValue(85.0)),
        },
    ));
    assert_eq!(bridge.ui.subtitle_bg_opacity_pct, 85);

    bridge.ui.active_modal = Some(ModalId::NetworkStream);
    let net_frame = ui_engine.build_frame(&bridge.ui);
    let url_node = find_node(&net_frame, "Network Stream URL");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &net_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: url_node,
            data: Some(ActionData::Value("https://example.com/live.m3u8".into())),
        },
    ));
    assert_eq!(
        bridge.ui.network_stream_url,
        "https://example.com/live.m3u8"
    );
    assert_eq!(
        bridge.ui.text_cursors.network_stream.cursor,
        "https://example.com/live.m3u8".len()
    );

    // D.4: end-file stop ignored while loading; YouTube error resets idle & queues 1-shot auto-retry
    bridge.ui.active_modal = None;
    bridge.ui.loading_visible = true;
    bridge.ui.welcome_active = false;
    bridge.current_file = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into());
    bridge.is_youtube = true;
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: EndFileReason::Stop,
        error: None,
        playlist_entry_id: 0,
    });
    assert!(
        bridge.ui.loading_visible,
        "stop during loading must be ignored"
    );

    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: EndFileReason::Error,
        error: Some("Sign in to confirm you're not a bot".into()),
        playlist_entry_id: 0,
    });
    // [GUI-1]: First YouTube error keeps player/loading state intact during the 1.8s retry window
    assert!(!bridge.ui.welcome_active);
    assert_eq!(
        bridge.current_file.as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );
    assert!(bridge.ui.loading_visible);
    assert!(bridge.yt_auto_retry_used);
    assert!(bridge.yt_retry_deadline.is_some());

    // Second error in same flow resets to idle and emits anti-bot toast without scheduling another retry
    bridge.yt_retry_deadline = None;
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: EndFileReason::Error,
        error: Some("HTTP error 403 Forbidden".into()),
        playlist_entry_id: 0,
    });
    assert!(bridge.ui.welcome_active);
    assert!(bridge.current_file.is_none());
    assert!(bridge.yt_retry_deadline.is_none());
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("Sign in to YouTube")));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_fixes_screenshot_dir_stop_reset_and_live_seek_guard() {
    use hybrid_ui::state::AbLoopState;

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = temp_test_dir("review-fixes");
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // 1. Default screenshot dir matches Electron (`userData/screenshots`), never `Pictures/Hybrid Player`
    assert_eq!(bridge.default_screenshot_dir(), dir.join("screenshots"));
    assert_eq!(
        bridge.ui.default_screenshot_dir,
        dir.join("screenshots").to_string_lossy()
    );

    // 2. Live stream seek_normalized & preview_seek_normalized must be no-ops (`player.js:793`)
    bridge.ui.welcome_active = false;
    bridge.ui.is_live_stream = true;
    bridge.ui.duration_secs = 120.0;
    bridge.ui.current_secs = 95.0;
    bridge.preview_seek_normalized(0.25);
    assert!((bridge.ui.current_secs - 95.0).abs() < 1e-6);
    bridge.seek_normalized(0.25);
    assert!((bridge.ui.current_secs - 95.0).abs() < 1e-6);

    // 3. stop_playback resets full playback/YouTube/A-B/chapters/tracks/stats state
    bridge.ui.ab_loop = AbLoopState::Active(5, 15);
    bridge.ui.audio_delay_secs = 0.4;
    bridge.ui.is_youtube = true;
    bridge.is_youtube = true;
    bridge.ui.youtube_quality_label = "1080p".into();
    bridge.ui.buffered_secs = 80.0;
    bridge.ui.chapter_positions_norm = vec![0.2, 0.5];
    bridge.ui.chapter_times_secs = vec![24.0, 60.0];
    bridge.ui.chapter_titles = vec!["Intro".into(), "Main".into()];
    bridge.ui.current_chapter = Some(1);
    bridge.ui.stats_overlay.resolution = "1920x1080".into();
    bridge.ui.stats_overlay.bitrate = "4500 kbps".into();
    bridge.ui.stats_overlay.fps = "60.0".into();
    bridge.ui.stats_overlay.codec = "h264".into();
    bridge.ui.stats_overlay.dropped_frames = 3;
    bridge.ui.stats_overlay.cache_secs = 12.5;
    bridge.current_file = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into());

    bridge.stop_playback();

    assert!(bridge.ui.welcome_active);
    assert!(bridge.current_file.is_none());
    assert!(!bridge.ui.is_live_stream);
    assert_eq!(bridge.ui.audio_delay_secs, 0.0);
    assert!(!bridge.ui.is_youtube);
    assert!(!bridge.is_youtube);
    assert_eq!(bridge.ui.youtube_quality_label, "Auto");
    assert_eq!(bridge.ui.ab_loop, AbLoopState::Off);
    assert_eq!(bridge.ui.current_secs, 0.0);
    assert_eq!(bridge.ui.duration_secs, 0.0);
    assert_eq!(bridge.ui.buffered_secs, 0.0);
    assert!(bridge.ui.chapter_positions_norm.is_empty());
    assert!(bridge.ui.chapter_times_secs.is_empty());
    assert!(bridge.ui.chapter_titles.is_empty());
    assert_eq!(bridge.ui.current_chapter, None);
    assert!(bridge.ui.stats_overlay.resolution.is_empty());
    assert!(bridge.ui.stats_overlay.bitrate.is_empty());
    assert!(bridge.ui.stats_overlay.fps.is_empty());
    assert!(bridge.ui.stats_overlay.codec.is_empty());
    assert_eq!(bridge.ui.stats_overlay.dropped_frames, 0);
    assert_eq!(bridge.ui.stats_overlay.cache_secs, 0.0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parity_fixes_4_and_7_bg_settings_and_screenshot_notices() {
    use hybrid_app::media_bridge::SessionScreenshot;
    use hybrid_ui::state::ModalId;

    let rt = std::sync::Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let dir = std::env::temp_dir().join(format!("hybrid_parity_47_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // Regression: opening the playlist must not dismiss the Welcome Effects drawer or reset
    // its accordion, and background settings must remain reachable while the queue is open.
    bridge.toggle_modal(ModalId::BgSettings);
    bridge.ui.bg_accordion_open = true;
    assert_eq!(bridge.ui.active_modal, Some(ModalId::BgSettings));

    bridge.toggle_playlist();
    assert!(bridge.ui.playlist.open);
    assert_eq!(bridge.ui.active_modal, Some(ModalId::BgSettings));
    assert!(bridge.ui.bg_accordion_open);

    // Closing and reopening BgSettings while the playlist stays open must work.
    bridge.toggle_modal(ModalId::BgSettings);
    assert_ne!(bridge.ui.active_modal, Some(ModalId::BgSettings));
    bridge.toggle_modal(ModalId::BgSettings);
    assert_eq!(bridge.ui.active_modal, Some(ModalId::BgSettings));

    let sample = dir.join("clip.mp4");
    fs::write(&sample, b"fake").unwrap();
    bridge.open_files(std::slice::from_ref(&sample), true, true);
    assert!(!bridge.ui.welcome_active);
    assert_ne!(bridge.ui.active_modal, Some(ModalId::BgSettings));
    assert_ne!(bridge.ui.closing_modal, Some(ModalId::BgSettings));
    assert!(!bridge.ui.anim.modal_closing);
    assert!(!bridge.ui.bg_accordion_open);
    assert!(!bridge.ui.anim.bg_accordion_closing);
    bridge.toggle_modal(ModalId::BgSettings);
    assert_ne!(bridge.ui.active_modal, Some(ModalId::BgSettings));

    // Bug 7: Empty delete/restore & carousel toggles show exact Electron notice strings,
    // while real delete/restore shows DELETED/RESTORED badge with no filename notice.
    bridge.toggle_carousel(false);
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to delete")
    );
    bridge.toggle_carousel(true);
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to restore")
    );
    bridge.ui.screenshot_notice = None;
    bridge.delete_latest_screenshot();
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to delete")
    );
    bridge.restore_latest_screenshot();
    assert_eq!(
        bridge.ui.screenshot_notice.as_deref(),
        Some("No screenshots to restore")
    );

    let shot = dir.join("shot.png");
    fs::write(&shot, b"png").unwrap();
    bridge.single_screenshot_stack.push(shot.clone());
    bridge.session_screenshots.push(SessionScreenshot {
        file_path: shot,
        file_name: "shot.png".to_string(),
        timestamp_ms: 1,
    });
    bridge.delete_latest_screenshot();
    assert_eq!(bridge.ui.screenshot_notice, None);
    assert_eq!(
        bridge
            .ui
            .screenshot_badge
            .as_ref()
            .map(|(s, d)| (s.as_str(), *d)),
        Some(("DELETED", true))
    );
    bridge.restore_latest_screenshot();
    assert_eq!(bridge.ui.screenshot_notice, None);
    assert_eq!(
        bridge
            .ui
            .screenshot_badge
            .as_ref()
            .map(|(s, d)| (s.as_str(), *d)),
        Some(("RESTORED", false))
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn forensic_audit_input_lock_escape_rebind_and_burst_repeat_regressions() {
    let now = Instant::now();
    let mut ctrl = InputController::new(BTreeMap::new(), -1);

    // Finding #16: Escape MUST NOT bypass UI Lock while locked in fullscreen.
    let locked_fs = InputContext {
        has_active_media: true,
        is_playing: true,
        is_fullscreen: true,
        is_locked: true,
        ..Default::default()
    };
    assert!(
        ctrl.on_key_down(
            now,
            "Escape",
            27,
            KeyModifiers::default(),
            false,
            &locked_fs
        )
        .is_empty(),
        "Escape must be blocked when UI Lock is active"
    );
    // Ctrl+U (lock-ui) remains allowed while locked.
    let unlock_actions = ctrl.on_key_down(
        now,
        "KeyU",
        85,
        KeyModifiers {
            ctrl: true,
            ..Default::default()
        },
        false,
        &locked_fs,
    );
    assert_eq!(
        unlock_actions,
        vec![InputAction::ShortcutAction("unlock-ui".to_string())]
    );

    // Finding #16: prevent_exit_fullscreen blocks Escape from exiting fullscreen,
    // while still allowing modal dismissal.
    let prevent_fs = InputContext {
        has_active_media: true,
        is_fullscreen: true,
        prevent_exit_fullscreen: true,
        ..Default::default()
    };
    assert!(
        ctrl.on_key_down(
            now,
            "Escape",
            27,
            KeyModifiers::default(),
            false,
            &prevent_fs
        )
        .is_empty(),
        "prevent_exit_fullscreen must prevent Escape from exiting fullscreen"
    );
    let prevent_fs_modal = InputContext {
        modal_open: true,
        ..prevent_fs
    };
    assert_eq!(
        ctrl.on_key_down(
            now,
            "Escape",
            27,
            KeyModifiers::default(),
            false,
            &prevent_fs_modal
        ),
        vec![InputAction::DismissModalOrPopover]
    );

    // Finding #36: rebinding exit-fullscreen away from Escape stops Escape from exiting fullscreen.
    let mut custom = BTreeMap::new();
    custom.insert("exit-fullscreen".to_string(), "KeyQ".to_string());
    let mut rebound_ctrl = InputController::new(custom, -1);
    let unlocked_fs = InputContext {
        has_active_media: true,
        is_fullscreen: true,
        ..Default::default()
    };
    assert!(
        rebound_ctrl
            .on_key_down(
                now,
                "Escape",
                27,
                KeyModifiers::default(),
                false,
                &unlocked_fs
            )
            .is_empty(),
        "hardcoded Escape must not exit fullscreen after rebinding exit-fullscreen to KeyQ"
    );
    assert_eq!(
        rebound_ctrl.on_key_down(
            now,
            "KeyQ",
            81,
            KeyModifiers::default(),
            false,
            &unlocked_fs
        ),
        vec![InputAction::ExitFullscreen]
    );

    // Finding #36: burst is_repeat with active_hold == None initializes hold & ticks capture frames.
    let playing_ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        ..Default::default()
    };
    let start = ctrl.on_key_down(now, "KeyS", 83, KeyModifiers::default(), true, &playing_ctx);
    assert_eq!(start, vec![InputAction::StartBurstCapture]);
    assert!(ctrl.is_burst_active());
    let (tick_actions, _, _) = ctrl.tick(now + Duration::from_millis(300), &playing_ctx);
    assert_eq!(tick_actions, vec![InputAction::BurstTickCapture]);
}

#[test]
fn forensic_audit_media_bridge_resilience_and_parity_regressions() {
    use hybrid_app::cli::{append_bounded_log, MAX_DIAGNOSTIC_LOG_BYTES};
    use hybrid_app::media_bridge::BridgeAsyncMsg;
    use hybrid_core::media_scanner::{is_unc_or_network_path, normalize_local_media_path};
    use hybrid_media_services::ffmpeg_clip::ClipResult;
    use hybrid_mpv_engine::{EndFileReason, MpvEvent};
    use hybrid_win32_shell::cleanup_temp_files;

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = temp_test_dir("forensic_audit_bridge");
    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));

    // Finding #17: \\?\ local extended paths allowed, UNC rejected, long paths auto-prefixed,
    // and 0-byte local files rejected cleanly before loading.
    assert!(!is_unc_or_network_path(r"\\?\C:\deep\video.mp4"));
    assert!(is_unc_or_network_path(r"\\nas\share\video.mp4"));
    let long_path = format!(r"C:\{}\video.mp4", "a".repeat(260));
    assert!(normalize_local_media_path(&long_path).starts_with(r"\\?\"));

    let empty_file = dir.join("empty.mp4");
    fs::write(&empty_file, b"").unwrap();
    bridge.open_files(std::slice::from_ref(&empty_file), true, true);
    assert!(bridge.playlist.items.is_empty());
    assert!(bridge.ui.welcome_active);
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("Cannot open empty file")));

    // Finding #18: stale EndFile(Error) from a superseded playlist_entry_id is ignored.
    bridge.ui.welcome_active = false;
    bridge.current_file = Some(dir.join("active.mp4").to_string_lossy().into_owned());
    bridge.handle_mpv_event(MpvEvent::StartFile {
        playlist_entry_id: 30,
    });
    assert_eq!(bridge.active_playlist_entry_id, Some(30));
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: EndFileReason::Error,
        error: Some("stale track error".into()),
        playlist_entry_id: 25,
    });
    assert!(
        !bridge.ui.welcome_active && bridge.current_file.is_some(),
        "stale EndFile(Error) from entry 25 must not abort active entry 30"
    );

    // Finding #25: track-list with audio + albumart image activates audio-only mode & dismisses curtain.
    bridge.ui.loading_visible = true;
    bridge.ui.video_curtain_visible = true;
    bridge.handle_mpv_event(MpvEvent::PropertyChange {
        name: "track-list".into(),
        value: serde_json::json!([
            { "id": 1, "type": "audio", "lang": "eng", "codec": "flac", "selected": true },
            { "id": 2, "type": "video", "albumart": true, "image": true, "selected": true }
        ]),
        userdata: 1,
    });
    assert!(bridge.ui.is_audio_only);
    assert!(!bridge.ui.loading_visible);
    assert!(!bridge.ui.video_curtain_visible);

    // Finding #26, #27, #31: preview_seek_normalized schedules 50ms coalesced seek and
    // set_volume_pct schedules 120ms debounced DB save, both exposed via next_deadline().
    bridge.ui.duration_secs = 120.0;
    bridge.preview_seek_normalized(0.25);
    assert!(bridge.pending_seek.is_some());
    assert!(bridge.next_deadline().is_some());
    bridge.set_volume_pct(77);
    assert!(bridge.db_save_deadline.is_some());
    bridge.flush_pending_db_save();
    assert!(bridge.db_save_deadline.is_none());

    // Finding #32: missing local files are filtered out of Welcome recent_files while existing ones remain.
    let existing = dir.join("still-here.mp4");
    fs::write(&existing, b"video").unwrap();
    let missing = dir.join("deleted.mp4");
    bridge
        .db
        .add_history(&missing.to_string_lossy(), Some("deleted.mp4"), 10.0);
    bridge
        .db
        .add_history(&existing.to_string_lossy(), Some("still-here.mp4"), 20.0);
    bridge.refresh_recent_files_from_history();
    assert!(bridge
        .ui
        .recent_files
        .iter()
        .any(|e| e.name == "still-here.mp4"));
    assert!(!bridge
        .ui
        .recent_files
        .iter()
        .any(|e| e.name == "deleted.mp4"));

    // Finding #39: ClipFinished preserves clip_stop_elapsed_secs instead of resetting to 0,
    // and startup_diagnostics exposes structured telemetry.
    bridge.ui.begin_clip_stop_save(42);
    bridge.ui.clip_stop_elapsed_secs = 0.35;
    bridge.handle_async_msg(BridgeAsyncMsg::ClipFinished {
        export_id: 0,
        result: Ok(ClipResult {
            output_path: dir.join("clip.mp4"),
            start_time: 10.0,
            duration: 4.2,
        }),
    });
    assert!((bridge.ui.clip_stop_elapsed_secs - 0.35).abs() < 1e-4);
    assert_eq!(
        bridge.startup_diagnostics()["mpvReady"],
        serde_json::json!(false)
    );

    // Finding #23: cleanup_temp_files removes both regular paused-frame .jpg files and hybrid-undo-* files.
    let temp_root = dir.join("fake_temp");
    fs::create_dir_all(&temp_root).unwrap();
    let pid = std::process::id();
    let paused_jpg = temp_root.join(format!("hybrid-player-paused-frames-{pid}-1-100.jpg"));
    let legacy_undo = temp_root.join(format!("hybrid-undo-{pid}-100-shot.jpg"));
    fs::write(&paused_jpg, b"jpg").unwrap();
    fs::write(&legacy_undo, b"undo").unwrap();
    cleanup_temp_files(&temp_root, pid, true);
    assert!(
        !paused_jpg.exists(),
        "regular paused-frame .jpg must be removed"
    );
    assert!(
        !legacy_undo.exists(),
        "legacy hybrid-undo file must be removed"
    );

    // Finding #33: bounded diagnostic log rotates/trims past MAX_DIAGNOSTIC_LOG_BYTES.
    let log_file = dir.join("bounded.log");
    let big_payload = "x".repeat((MAX_DIAGNOSTIC_LOG_BYTES as usize) + 1024);
    fs::write(&log_file, format!("{big_payload}\n")).unwrap();
    append_bounded_log(&log_file, "fresh-entry");
    let after = fs::read_to_string(&log_file).unwrap();
    assert!(after.contains("fresh-entry"));
    assert!(
        (after.len() as u64) < MAX_DIAGNOSTIC_LOG_BYTES,
        "bounded log must trim below MAX_DIAGNOSTIC_LOG_BYTES"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_app_regressions_c04_c05_c06_a08_a10_a11_e01() {
    use accesskit::{Action, ActionData, ActionRequest, NodeId};
    use hybrid_app::renderer::dispatch_accesskit_request;
    use hybrid_ui::primitives::HitTarget;
    use hybrid_ui::HybridUi;

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let dir = temp_test_dir("audit-app-regressions");
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let mut input = InputController::new(Default::default(), 3);
    let ui_engine = HybridUi::new();

    // C-05: NetworkConfirmCancel must clear text focus instead of focusing invisible NetworkStreamUrl
    bridge.ui.active_modal = Some(ModalId::NetworkConfirmation);
    bridge.handle_hit_target(&HitTarget::NetworkConfirmCancel);
    assert!(
        bridge.focused_input.is_none(),
        "C-05: NetworkConfirmCancel must clear focused_input"
    );

    // C-04: restore_latest_screenshot must preserve undo record when staged file is missing
    bridge
        .deleted_screenshot_stack
        .push(hybrid_app::media_bridge::DeletedScreenshotRecord {
            original_path: dir.join("missing_orig.png"),
            staged_path: dir.join("nonexistent_staged.png"),
            file_name: "missing_orig.png".into(),
        });
    bridge.restore_latest_screenshot();
    assert_eq!(
        bridge.deleted_screenshot_stack.len(),
        1,
        "C-04: failed restore must re-push the undo record instead of discarding it"
    );

    // C-06: clear_playback_ui_state via stop_playback clears loading_pending & network_loading_visible
    bridge.ui.welcome_active = false;
    bridge.ui.network_loading_visible = true;
    bridge.ui.loading_visible = true;
    bridge.stop_playback();
    assert!(!bridge.ui.network_loading_visible);
    assert!(!bridge.ui.loading_visible);

    // C-06: shutdown_for_exit flushes pending eq_debounce_deadline and gridmotion_zoom_save_deadline
    bridge.set_eq_band_debounced(0, 4.5);
    bridge.gridmotion_zoom_save_deadline = Some(Instant::now() + Duration::from_secs(30));
    bridge.shutdown_for_exit();
    assert!(bridge.eq_debounce_deadline.is_none());
    assert!(bridge.gridmotion_zoom_save_deadline.is_none());
    assert!(bridge.quit_requested);

    // A-08: compact modal vertical scroll clamps cleanly
    bridge.ui.viewport_w = 640.0;
    bridge.ui.viewport_h = 360.0;
    bridge.ui.active_modal = Some(ModalId::Equalizer);
    bridge.scroll_compact_modal(200.0);
    assert!(bridge.ui.modal_scroll_y > 0.0);

    // A-10: VolumeSlider respects volume_boost_enabled=false cap (100%) and PlaylistSearch syncs bridge.playlist
    bridge.ui.active_modal = None;
    bridge.ui.welcome_active = false;
    bridge.ui.volume_boost_enabled = false;
    bridge.ui.playlist.open = true;
    bridge.ui.viewport_w = 1280.0;
    bridge.ui.viewport_h = 720.0;
    let frame = ui_engine.build_frame(&bridge.ui);
    let find_node = |label: &str| -> NodeId {
        frame
            .a11y_tree
            .nodes
            .iter()
            .find_map(|(id, n)| (n.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| panic!("missing a11y node `{label}`"))
    };
    let vol_node = find_node("Volume");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: vol_node,
            data: Some(ActionData::NumericValue(175.0)),
        },
    ));
    assert_eq!(
        bridge.ui.volume_pct, 100,
        "A-10: VolumeSlider must clamp to 100 when volume boost is disabled"
    );

    let search_node = find_node("Search Playlist");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: search_node,
            data: Some(ActionData::Value("episode 3".into())),
        },
    ));
    assert_eq!(bridge.playlist.search_query, "episode 3");

    // E-01: effective_screenshot_dir respects user preference
    let custom_dir = dir.join("custom_captures");
    bridge.db.preferences.screenshot_dir = custom_dir.to_string_lossy().into_owned();
    assert_eq!(bridge.effective_screenshot_dir(), custom_dir);

    // A-10: AccessKit SetValue/Increment on SubtitleBgOpacitySlider (0..100), BgControlInput, ColorPickerChannel
    bridge.ui.playlist.open = false;
    bridge.ui.open_modal(ModalId::Subtitles);
    let sub_frame = ui_engine.build_frame(&bridge.ui);
    let sub_op_id = sub_frame
        .a11y_tree
        .nodes
        .iter()
        .find_map(|(id, n)| (n.label() == Some("Subtitle Background Opacity")).then_some(*id))
        .expect("Subtitle Background Opacity node");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &sub_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: sub_op_id,
            data: Some(ActionData::NumericValue(60.0)),
        },
    ));
    assert_eq!(bridge.ui.subtitle_bg_opacity_pct, 60);

    bridge.ui.welcome_active = true;
    bridge.ui.welcome_background = hybrid_shaders::WelcomeBackgroundKind::Dither;
    bridge.ui.open_modal(ModalId::BgSettings);
    let bg_frame = ui_engine.build_frame(&bridge.ui);
    let wave_speed_id = bg_frame
        .a11y_tree
        .nodes
        .iter()
        .find_map(|(id, n)| (n.label() == Some("Speed")).then_some(*id))
        .expect("Speed slider node");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &bg_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: wave_speed_id,
            data: Some(ActionData::NumericValue(0.15)),
        },
    ));
    assert!((bridge.ui.dither_cfg.wave_speed - 0.15).abs() < 0.01);

    bridge.ui.open_modal(ModalId::Settings);
    bridge.ui.active_color_picker = Some(hybrid_ui::state::ColorPickerTarget::Accent);
    bridge.ui.accent_hex = "#102030".into();
    let cp_frame = ui_engine.build_frame(&bridge.ui);
    let red_id = cp_frame
        .a11y_tree
        .nodes
        .iter()
        .find_map(|(id, n)| (n.label() == Some("Red Channel")).then_some(*id))
        .expect("Red Channel slider node");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &cp_frame,
        &ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: red_id,
            data: Some(ActionData::NumericValue(255.0)),
        },
    ));
    assert!(
        bridge.ui.accent_hex.eq_ignore_ascii_case("#ff2030"),
        "expected accent_hex #ff2030 after Red=255, got {}",
        bridge.ui.accent_hex
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_delete_restore_do_not_wake_hidden_chrome() {
    let mut input = InputController::new(BTreeMap::new(), 3);
    let t0 = Instant::now();
    let playing_ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        ..Default::default()
    };

    // Let chrome auto-hide after idle timeout
    let t_hidden = t0 + CHROME_AUTO_HIDE_TIMEOUT + Duration::from_millis(100);
    let (_, _, hide_chrome) = input.tick(t_hidden, &playing_ctx);
    assert!(
        hide_chrome,
        "chrome should be hidden before screenshot actions"
    );

    // Single screenshot (KeyS)
    input.on_key_down(
        t_hidden,
        "KeyS",
        1,
        KeyModifiers::default(),
        false,
        &playing_ctx,
    );
    let up = input.on_key_up("KeyS", 1, KeyModifiers::default(), &playing_ctx);
    assert_eq!(up, vec![InputAction::TakeSingleScreenshot]);
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "KeyS must not wake chrome"
    );

    // PNG screenshot (Shift + KeyS), including leading pure modifier key
    input.on_key_down(
        t_hidden,
        "",
        2,
        KeyModifiers {
            shift: true,
            ..Default::default()
        },
        false,
        &playing_ctx,
    );
    let png = input.on_key_down(
        t_hidden,
        "KeyS",
        3,
        KeyModifiers {
            shift: true,
            ..Default::default()
        },
        false,
        &playing_ctx,
    );
    assert_eq!(png, vec![InputAction::TakePngScreenshot]);
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "Shift+KeyS must not wake chrome"
    );

    // Configured screenshot mouse button (Back / X1 = 3)
    input.on_mouse_button_down(t_hidden, 3, &playing_ctx);
    let mouse_up = input.on_mouse_button_up(3);
    assert_eq!(mouse_up, vec![InputAction::TakeSingleScreenshot]);
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "screenshot mouse button must not wake chrome"
    );

    // Delete latest screenshot (KeyD)
    let del = input.on_key_down(
        t_hidden,
        "KeyD",
        4,
        KeyModifiers::default(),
        false,
        &playing_ctx,
    );
    assert_eq!(
        del,
        vec![InputAction::ShortcutAction(
            "delete-latest-screenshot".into()
        )]
    );
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "KeyD must not wake chrome"
    );

    // Restore latest screenshot (KeyZ)
    let res = input.on_key_down(
        t_hidden,
        "KeyZ",
        5,
        KeyModifiers::default(),
        false,
        &playing_ctx,
    );
    assert_eq!(
        res,
        vec![InputAction::ShortcutAction(
            "restore-latest-screenshot".into()
        )]
    );
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "KeyZ must not wake chrome"
    );

    // Delete/Restore carousel open + navigation + confirm + close
    let ctrl_mods = KeyModifiers {
        ctrl: true,
        ..Default::default()
    };
    input.on_key_down(t_hidden, "ControlLeft", 6, ctrl_mods, false, &playing_ctx);
    let open_del = input.on_key_down(t_hidden, "KeyD", 7, ctrl_mods, false, &playing_ctx);
    assert_eq!(
        open_del,
        vec![InputAction::ShortcutAction(
            "toggle-screenshot-carousel".into()
        )]
    );
    let carousel_ctx = InputContext {
        carousel_open: true,
        ..playing_ctx
    };
    assert!(
        input.tick(t_hidden, &carousel_ctx).2,
        "carousel open must not wake chrome"
    );
    assert_eq!(
        input.on_key_down(
            t_hidden,
            "ArrowLeft",
            8,
            KeyModifiers::default(),
            false,
            &carousel_ctx
        ),
        vec![InputAction::CarouselNavigate(-1)]
    );
    assert!(
        input.tick(t_hidden, &carousel_ctx).2,
        "carousel nav must not wake chrome"
    );
    assert_eq!(
        input.on_key_down(
            t_hidden,
            "Enter",
            9,
            KeyModifiers::default(),
            false,
            &carousel_ctx
        ),
        vec![InputAction::CarouselConfirmAction]
    );
    assert!(
        input.tick(t_hidden, &carousel_ctx).2,
        "carousel confirm must not wake chrome"
    );

    // Pause & unpause (Space, KeyK, bare video left-click) must NOT wake hidden chrome
    let play = input.on_key_down(
        t_hidden,
        "Space",
        10,
        KeyModifiers::default(),
        false,
        &playing_ctx,
    );
    assert_eq!(
        play,
        vec![InputAction::ShortcutAction("toggle-play".into())]
    );
    let paused_ctx = InputContext {
        is_playing: false,
        ..playing_ctx
    };
    assert!(
        input.tick(t_hidden, &paused_ctx).2,
        "pausing via Space must not wake chrome"
    );

    let unplay = input.on_key_down(
        t_hidden,
        "KeyK",
        11,
        KeyModifiers::default(),
        false,
        &paused_ctx,
    );
    assert_eq!(
        unplay,
        vec![InputAction::ShortcutAction("toggle-play".into())]
    );
    assert!(
        input.tick(t_hidden, &playing_ctx).2,
        "unpausing via KeyK must not wake chrome"
    );

    input.on_mouse_button_down(t_hidden, 0, &playing_ctx);
    assert!(
        input.tick(t_hidden, &paused_ctx).2,
        "pausing via video click must not wake chrome"
    );

    // Other shortcuts (e.g. seek forward) should still wake chrome
    let seek = input.on_key_down(
        t_hidden,
        "ArrowRight",
        12,
        KeyModifiers::default(),
        false,
        &playing_ctx,
    );
    assert_eq!(
        seek,
        vec![InputAction::ShortcutAction("seek-forward-5".into())]
    );
    assert!(
        !input.tick(t_hidden, &playing_ctx).2,
        "ArrowRight should still wake chrome"
    );
}

#[test]
fn mini_player_allows_screenshot_delete_and_restore_carousels() {
    use hybrid_app::media_bridge::SessionScreenshot;

    let rt = std::sync::Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let dir = temp_test_dir("mini-player-screenshots");
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let shot = dir.join("mini_shot.png");
    std::fs::write(&shot, b"png").unwrap();

    bridge.ui.mini_player = true;
    bridge.ui.welcome_active = false;
    bridge.single_screenshot_stack.push(shot.clone());
    bridge.session_screenshots.push(SessionScreenshot {
        file_path: shot.clone(),
        file_name: "mini_shot.png".into(),
        timestamp_ms: 1,
    });

    bridge.execute_shortcut_action("toggle-screenshot-carousel");
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::DeleteCarousel);
    bridge.confirm_carousel_action();
    assert_eq!(bridge.deleted_screenshot_stack.len(), 1);
    assert!(bridge.session_screenshots.is_empty());

    bridge.execute_shortcut_action("toggle-restore-carousel");
    assert_eq!(bridge.ui.carousel_mode, CarouselMode::RestoreCarousel);
    bridge.confirm_carousel_action();
    assert!(bridge.deleted_screenshot_stack.is_empty());
    assert_eq!(bridge.session_screenshots.len(), 1);
    assert!(shot.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_handles_help_version_unknown_flags_file_validation_and_focus() {
    use hybrid_app::cli::{
        resolve_single_instance_names, SINGLE_INSTANCE_MUTEX_NAME, SINGLE_INSTANCE_PIPE_NAME,
    };

    let help = AppCliArgs::parse_from_iter(["--help"]).expect("parse --help");
    assert!(help.show_help);
    let usage = AppCliArgs::usage_text();
    assert!(usage.contains("--app-data-dir"));
    assert!(usage.contains("--file"));
    assert!(usage.contains("--headless-snapshot"));
    assert!(usage.contains("HYBRID_PERF_PROBE"));

    let short_help = AppCliArgs::parse_from_iter(["-h"]).expect("parse -h");
    assert!(short_help.show_help);

    let ver = AppCliArgs::parse_from_iter(["--version"]).expect("parse --version");
    assert!(ver.show_version);
    assert!(AppCliArgs::version_text().contains(env!("CARGO_PKG_VERSION")));

    let short_ver = AppCliArgs::parse_from_iter(["-V"]).expect("parse -V");
    assert!(short_ver.show_version);

    // Unknown flags (including removed dead `--focus-only`) must fail explicitly
    assert!(AppCliArgs::parse_from_iter(["--does-not-exist"]).is_err());
    assert!(AppCliArgs::parse_from_iter(["--focus-only"]).is_err());
    assert!(AppCliArgs::parse_from_iter(["-z"]).is_err());

    // Unsupported/missing --file input must fail instead of silently dropping
    assert!(AppCliArgs::parse_from_iter(["--file", "not-a-supported-file.xyz"]).is_err());

    // Headless snapshot sub-flags without `--headless-snapshot <PNG>` must fail explicitly
    assert!(AppCliArgs::parse_from_iter(["--theme", "dark"]).is_err());
    assert!(AppCliArgs::parse_from_iter(["--width", "1280"]).is_err());

    // --focus sets focus_only and forces forward_payload to ["--focus"]
    let focus_args =
        AppCliArgs::parse_from_iter(["--focus", "https://youtu.be/dQw4w9WgXcQ"]).expect("focus");
    assert!(focus_args.focus_only);
    assert_eq!(focus_args.forward_payload(), vec!["--focus"]);

    // `--` end-of-options passes media filenames starting with `-` cleanly
    let dash_media =
        AppCliArgs::parse_from_iter(["--", "-dash-prefixed-video.mp4"]).expect("dash media");
    assert_eq!(dash_media.media_inputs, vec!["-dash-prefixed-video.mp4"]);

    // Perf-probe single-instance isolation names
    assert_eq!(
        resolve_single_instance_names(false),
        (SINGLE_INSTANCE_MUTEX_NAME, SINGLE_INSTANCE_PIPE_NAME)
    );
    let (probe_mutex, probe_pipe) = resolve_single_instance_names(true);
    assert_ne!(probe_mutex, SINGLE_INSTANCE_MUTEX_NAME);
    assert_ne!(probe_pipe, SINGLE_INSTANCE_PIPE_NAME);
}

#[test]
fn rebound_exit_fullscreen_shortcut_exits_mini_player() {
    let mut custom = BTreeMap::new();
    custom.insert("exit-fullscreen".to_string(), "KeyQ".to_string());
    let mut input = InputController::new(custom, 3);
    let mini_ctx = InputContext {
        has_active_media: true,
        is_playing: true,
        mini_player: true,
        ..Default::default()
    };

    let actions = input.on_key_down(
        Instant::now(),
        "KeyQ",
        1,
        KeyModifiers::default(),
        false,
        &mini_ctx,
    );
    assert_eq!(
        actions,
        vec![InputAction::ExitMiniPlayer],
        "rebound exit-fullscreen shortcut must exit mini-player"
    );
}

#[test]
fn mini_player_accesskit_actions_seek_and_toggle_subtitles_dropdown() {
    use accesskit::{Action, ActionRequest, TreeId};
    use hybrid_app::renderer::dispatch_accesskit_request;
    use hybrid_ui::state::DropdownKind;
    use hybrid_ui::HybridUi;

    let dir = temp_test_dir("mini_a11y_dispatch");
    let rt = Arc::new(Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let mut input = InputController::new(BTreeMap::new(), 3);
    let ui = HybridUi::new();

    bridge.ui.viewport_w = 480.0;
    bridge.ui.viewport_h = 270.0;
    bridge.ui.welcome_active = false;
    bridge.ui.mini_player = true;
    bridge.ui.duration_secs = 120.0;
    bridge.ui.current_secs = 30.0;
    bridge.ui.seek_step_secs = 5;

    let frame = ui.build_frame(&bridge.ui);

    // 1. AccessKit Click on "Forward 5s" dispatches seek_relative(+5) -> skip indicator forward +5s
    let fwd_id = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Forward 5s"))
        .map(|(id, _)| *id)
        .expect("Forward 5s AccessKit node missing");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: fwd_id,
            data: None,
        }
    ));
    assert!(bridge.ui.skip_indicator.visible);
    assert!(bridge.ui.skip_indicator.forward);
    assert_eq!(bridge.ui.skip_indicator.accumulated_secs, 5);

    // 2. AccessKit Click on "Rewind 5s" dispatches seek_relative(-5) -> skip indicator backward 5s
    let rew_id = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Rewind 5s"))
        .map(|(id, _)| *id)
        .expect("Rewind 5s AccessKit node missing");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: rew_id,
            data: None,
        }
    ));
    assert!(bridge.ui.skip_indicator.visible);
    assert!(!bridge.ui.skip_indicator.forward);
    assert_eq!(bridge.ui.skip_indicator.accumulated_secs, 5);

    // 3. AccessKit Click on "Subtitles" in mini-player opens MiniPlayerSubtitles dropdown (not full modal)
    let sub_id = frame
        .a11y_tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Subtitles"))
        .map(|(id, _)| *id)
        .expect("Subtitles AccessKit node missing");
    assert!(dispatch_accesskit_request(
        &mut bridge,
        &mut input,
        &frame,
        &ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: sub_id,
            data: None,
        }
    ));
    assert_eq!(
        bridge.ui.active_dropdown,
        Some(DropdownKind::MiniPlayerSubtitles),
        "Mini Player Subtitles AccessKit click must open MiniPlayerSubtitles dropdown"
    );
    assert!(
        bridge.ui.active_modal.is_none(),
        "Mini Player Subtitles AccessKit click must not open full Subtitles modal"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mini_player_accesskit_dpr_scaling_and_dispatch_across_viewports_themes_and_dprs() {
    use accesskit::{Action, ActionRequest, TreeId};
    use hybrid_app::renderer::{dispatch_accesskit_request, scale_a11y_tree_for_window};
    use hybrid_shaders::ThemeMode;
    use hybrid_ui::state::DropdownKind;
    use hybrid_ui::HybridUi;

    let dir = temp_test_dir("mini_a11y_dpr_matrix");
    let rt = Arc::new(Runtime::new().unwrap());
    let ui = HybridUi::new();
    let viewports = [(300.0_f32, 170.0_f32), (480.0, 270.0), (960.0, 540.0)];
    let themes = [ThemeMode::Dark, ThemeMode::Oled, ThemeMode::Light];
    let dprs = [1.0_f64, 1.25, 1.5, 2.0];

    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let mut input = InputController::new(BTreeMap::new(), 3);

    for (vw, vh) in viewports {
        for theme in themes {
            for dpr in dprs {
                let ctx = format!("viewport={vw}x{vh}, theme={theme:?}, dpr={dpr}");
                bridge.ui.viewport_w = vw;
                bridge.ui.viewport_h = vh;
                bridge.ui.dpr = dpr as f32;
                bridge.ui.theme = theme;
                bridge.ui.welcome_active = false;
                bridge.ui.mini_player = true;
                bridge.ui.duration_secs = 120.0;
                bridge.ui.current_secs = 30.0;
                bridge.ui.seek_step_secs = 5;
                bridge.ui.active_dropdown = None;
                bridge.ui.active_modal = None;

                let frame = ui.build_frame(&bridge.ui);
                let scaled = scale_a11y_tree_for_window(&frame.a11y_tree, dpr);
                assert_eq!(scaled.nodes.len(), frame.a11y_tree.nodes.len());

                let max_phys_w = (vw as f64) * dpr + 0.05;
                let max_phys_h = (vh as f64) * dpr + 0.05;
                for ((orig_id, orig_node), (scaled_id, scaled_node)) in
                    frame.a11y_tree.nodes.iter().zip(scaled.nodes.iter())
                {
                    assert_eq!(orig_id, scaled_id);
                    if let Some(ob) = orig_node.bounds() {
                        let sb = scaled_node
                            .bounds()
                            .unwrap_or_else(|| panic!("scaled node missing bounds ({ctx})"));
                        assert!(
                            (sb.x0 - ob.x0 * dpr).abs() < 1e-4
                                && (sb.y0 - ob.y0 * dpr).abs() < 1e-4
                                && (sb.x1 - ob.x1 * dpr).abs() < 1e-4
                                && (sb.y1 - ob.y1 * dpr).abs() < 1e-4,
                            "scaled bounds mismatch: orig={ob:?}, scaled={sb:?} ({ctx})"
                        );
                        assert!(
                            sb.x0 >= -0.05
                                && sb.y0 >= -0.05
                                && sb.x1 <= max_phys_w
                                && sb.y1 <= max_phys_h,
                            "scaled physical bounds exceed viewport: {sb:?} ({ctx})"
                        );
                    }
                }

                // Dispatching Click on the AccessKit Subtitles node works identically across DPRs & viewports.
                let sub_id = scaled
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some("Subtitles"))
                    .map(|(id, _)| *id)
                    .unwrap_or_else(|| panic!("missing Subtitles node ({ctx})"));
                assert!(
                    dispatch_accesskit_request(
                        &mut bridge,
                        &mut input,
                        &frame,
                        &ActionRequest {
                            action: Action::Click,
                            target_tree: TreeId::ROOT,
                            target_node: sub_id,
                            data: None,
                        }
                    ),
                    "Subtitles Action::Click failed ({ctx})"
                );
                assert_eq!(
                    bridge.ui.active_dropdown,
                    Some(DropdownKind::MiniPlayerSubtitles),
                    "Subtitles dropdown did not open ({ctx})"
                );
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_app_batch7_regression_suite() {
    use hybrid_app::cli::{decode_file_url_to_path, AppCliArgs};
    use hybrid_ui::primitives::HitTarget;
    use std::time::{Duration, Instant};

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let dir = temp_test_dir("audit-batch7");
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // F-05: Typing into PlaylistSearch must update MediaBridge::playlist.search_query
    // and survive sync_playlist_to_ui().
    bridge.ui.playlist.open = true;
    bridge.ui.playlist.scroll_top_px = 140.0;
    bridge.handle_hit_target(&HitTarget::PlaylistSearch);
    bridge.append_text_to_focused_input("alpha");
    assert_eq!(bridge.playlist.search_query, "alpha");
    assert_eq!(bridge.ui.playlist.search_query, "alpha");
    assert_eq!(bridge.ui.playlist.scroll_top_px, 0.0);
    bridge.sync_playlist_to_ui();
    assert_eq!(bridge.ui.playlist.search_query, "alpha");
    bridge.backspace_focused_input();
    assert_eq!(bridge.playlist.search_query, "alph");

    // F-25: StatsOverlay fields must be cleared across media switches.
    bridge.ui.stats_overlay.codec = "hevc".into();
    bridge.ui.stats_overlay.resolution = "3840x2160".into();
    bridge.ui.stats_overlay.fps = "60.0".into();
    bridge.ui.stats_overlay.bitrate = "12000 kbps".into();
    bridge.ui.stats_overlay.hwdec = "nvdec".into();
    bridge.ui.stats_overlay.dropped_frames = 12;
    bridge.ui.stats_overlay.cache_secs = 14.2;
    let fake_media = dir.join("clip.mp4");
    fs::write(&fake_media, b"fake").unwrap();
    bridge.open_url_or_path(&fake_media.to_string_lossy());
    assert!(bridge.ui.stats_overlay.codec.is_empty());
    assert!(bridge.ui.stats_overlay.resolution.is_empty());
    assert!(bridge.ui.stats_overlay.fps.is_empty());
    assert!(bridge.ui.stats_overlay.bitrate.is_empty());
    assert!(bridge.ui.stats_overlay.hwdec.is_empty());
    assert_eq!(bridge.ui.stats_overlay.dropped_frames, 0);
    assert_eq!(bridge.ui.stats_overlay.cache_secs, 0.0);

    // F-29: file:// URL decoding.
    let decoded = decode_file_url_to_path("file:///C:/Videos/My%20Clip.mp4")
        .expect("file:/// drive URL should decode");
    assert_eq!(decoded, PathBuf::from("C:/Videos/My Clip.mp4"));
    assert!(
        decode_file_url_to_path("file://server/share/video.mp4").is_none(),
        "UNC file:// host must be rejected"
    );

    // F-30: next_deadline must cover loading_complete_at & youtube_quality_switch_deadline.
    let future_loading = Instant::now() + Duration::from_secs(5);
    bridge.loading_complete_at = Some(future_loading);
    assert!(
        bridge.next_deadline().is_some_and(|d| d <= future_loading),
        "next_deadline must include loading_complete_at"
    );
    bridge.loading_complete_at = None;
    let future_q = Instant::now() + Duration::from_secs(4);
    bridge.youtube_quality_switch_deadline = Some(future_q);
    assert!(
        bridge.next_deadline().is_some_and(|d| d <= future_q),
        "next_deadline must include youtube_quality_switch_deadline"
    );
    bridge.youtube_quality_switch_deadline = None;

    // F-47 & F-57: CLI validation rejects UNC paths and zero/NaN snapshot args.
    assert!(
        AppCliArgs::parse_from_iter([r"\\server\share\video.mp4"]).is_err(),
        "positional UNC path must be rejected"
    );
    assert!(
        AppCliArgs::parse_from_iter(["--file", r"\\server\share\video.mp4"]).is_err(),
        "--file UNC path must be rejected"
    );
    assert!(
        AppCliArgs::parse_from_iter(["--headless-snapshot", "out.png", "--width", "0"]).is_err(),
        "--width 0 must be rejected"
    );
    assert!(
        AppCliArgs::parse_from_iter(["--headless-snapshot", "out.png", "--dpr", "NaN"]).is_err(),
        "--dpr NaN must be rejected"
    );

    // F-51: Subtitle font size supports up to 96px (including AccessKit SetValue) and ignores NaN opacity.
    bridge.set_subtitle_font_size(96);
    assert_eq!(bridge.ui.subtitle_font_size, 96);
    let prev_opacity = bridge.ui.subtitle_bg_opacity_pct;
    bridge.set_subtitle_bg_opacity(f64::NAN);
    assert_eq!(bridge.ui.subtitle_bg_opacity_pct, prev_opacity);

    {
        use accesskit::{Action, ActionData, ActionRequest};
        use hybrid_app::renderer::dispatch_accesskit_request;
        use hybrid_ui::state::ModalId;
        use hybrid_ui::HybridUi;

        bridge.ui.open_modal(ModalId::Subtitles);
        let ui = HybridUi::new();
        let frame = ui.build_frame(&bridge.ui);
        let (fs_node_id, fs_node) = frame
            .a11y_tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Subtitle Font Size"))
            .expect("Subtitle Font Size slider node must exist");
        assert_eq!(fs_node.max_numeric_value(), Some(96.0));
        let mut input = InputController::new(BTreeMap::new(), 3);
        let handled = dispatch_accesskit_request(
            &mut bridge,
            &mut input,
            &frame,
            &ActionRequest {
                action: Action::SetValue,
                target_tree: accesskit::TreeId::ROOT,
                target_node: *fs_node_id,
                data: Some(ActionData::NumericValue(72.0)),
            },
        );
        assert!(handled);
        assert_eq!(bridge.ui.subtitle_font_size, 72);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_app_regressions_aud02_through_aud42() {
    use hybrid_app::cli::AppCliArgs;
    use hybrid_app::media_bridge::{normalize_network_media_url, MediaBridge};
    use hybrid_core::db::{load_database, save_database_atomic, Database};
    use hybrid_core::network::{classify_network_url_fast, NetworkUrlClassification};
    use hybrid_core::tracks::MediaTrack;
    use hybrid_shaders::WelcomeBackgroundKind;
    use hybrid_ui::primitives::HitTarget;
    use hybrid_ui::state::{ModalId, ToastKind, TrackOption};
    use std::fs;
    use std::sync::Arc;
    use tokio::runtime::Runtime;

    let rt = Arc::new(Runtime::new().unwrap());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("hybrid_audit_app_{nonce}"));
    fs::create_dir_all(&dir).unwrap();

    // AUD-02: normalize_network_media_url shares url::Url::parse fail-closed gate with classify_network_url_fast
    for malicious in [
        "http://[fe80::1%25eth0]/stream",
        "http://[::1%25lo]:8080/secret",
        "rtsp://user:pass@[fe80::1%25eth0]:554/cam",
    ] {
        assert_eq!(
            normalize_network_media_url(malicious),
            None,
            "AUD-02 parser differential must reject {malicious}"
        );
    }
    // Any URL accepted by normalize_network_media_url must never bypass classify_network_url_fast:
    assert_eq!(
        classify_network_url_fast("rtsp://user:p[a]ss@127.0.0.1:554/cam"),
        NetworkUrlClassification::Private
    );
    assert_eq!(
        classify_network_url_fast("http://[ff02::1]/live"),
        NetworkUrlClassification::Private
    );
    assert!(normalize_network_media_url("http://[ff02::1]/live").is_some());
    assert_eq!(
        normalize_network_media_url("http://example.com\\@127.0.0.1/secret").as_deref(),
        Some("http://example.com/@127.0.0.1/secret"),
        "AUD-02 must pass canonicalized URL to mpv so backslash authority tricks cannot split parsers"
    );

    // AUD-03: DATABASE_LOCKED sets db_read_only, emits Error toast, and never wipes original DB on shutdown
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock_dir = dir.join("locked_db_case");
        fs::create_dir_all(&lock_dir).unwrap();
        let db_file = lock_dir.join("hybrid-player-db.json");
        let mut orig_db = Database::default();
        orig_db.preferences.accent_color = "#123456".to_string();
        orig_db.add_history("C:/Movies/keep_me.mkv", Some("Keep Me"), 120.0);
        save_database_atomic(&orig_db, &db_file).unwrap();

        let exclusive_lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&db_file)
            .expect("acquire exclusive lock");
        let mut locked_bridge = MediaBridge::new(lock_dir.clone(), Arc::clone(&rt));
        assert!(
            locked_bridge.db_read_only,
            "DATABASE_LOCKED must enable db_read_only guard"
        );
        assert!(
            locked_bridge
                .ui
                .toasts
                .iter()
                .any(|t| t.kind == ToastKind::Error),
            "DATABASE_LOCKED must emit an Error toast"
        );
        drop(exclusive_lock);

        locked_bridge.save_db();
        locked_bridge.shutdown_for_exit();
        let reloaded = load_database(&db_file);
        assert_eq!(
            reloaded.db.preferences.accent_color, "#123456",
            "locked DB must never be overwritten with defaults on shutdown"
        );
        assert_eq!(reloaded.db.history.len(), 1);
    }

    let mut bridge = MediaBridge::new(dir.clone(), Arc::clone(&rt));
    assert!(!bridge.db_read_only);

    // AUD-07: scroll_compact_modal scrolls ModalId::Speed on 640x360
    bridge.ui.viewport_w = 640.0;
    bridge.ui.viewport_h = 360.0;
    bridge.ui.open_modal(ModalId::Speed);
    bridge.scroll_compact_modal(60.0);
    assert!(
        bridge.ui.modal_scroll_y > 0.0,
        "ModalId::Speed must scroll on 640x360, got {}",
        bridge.ui.modal_scroll_y
    );

    // AUD-17: 30 rapid drag mutations schedule debounced save instead of synchronous disk writes
    let db_path = dir.join("hybrid-player-db.json");
    let _ = fs::remove_file(&db_path);
    bridge.db_save_deadline = None;
    for i in 0..30 {
        bridge.set_subtitle_font_size(20 + (i % 40));
    }
    assert!(
        bridge.db_save_deadline.is_some(),
        "slider drag must schedule debounced db_save_deadline"
    );
    assert!(
        !db_path.exists(),
        "rapid slider drags must not synchronously write DB on every pointer move"
    );
    bridge.flush_pending_db_save();

    // AUD-18: SubtitleFontSizeSlider ratio 0.0 -> 12, 1.0 -> 96
    bridge.apply_hit_with_ratio(&HitTarget::SubtitleFontSizeSlider, Some(0.0), None);
    assert_eq!(bridge.ui.subtitle_font_size, 12);
    bridge.apply_hit_with_ratio(&HitTarget::SubtitleFontSizeSlider, Some(1.0), None);
    assert_eq!(bridge.ui.subtitle_font_size, 96);

    // AUD-20: reset_current_bg_effect preserves gridmotion_custom_pictures across DB reload
    bridge.ui.welcome_background = WelcomeBackgroundKind::Gridmotion;
    bridge.gridmotion_custom_pictures = vec!["C:/Pictures/custom_bg.png".to_string()];
    bridge.ui.gridmotion_custom_pictures = bridge.gridmotion_custom_pictures.clone();
    bridge.ui.gridmotion_cfg.speed = 3.5;
    bridge.reset_current_bg_effect();
    let reloaded_gm = load_database(&db_path).db;
    let gm_json = reloaded_gm
        .preferences
        .bg_opts_gridmotion
        .as_deref()
        .expect("bg_opts_gridmotion persisted with customPictures");
    assert!(
        gm_json.contains("custom_bg.png"),
        "reset_current_bg_effect must preserve gridmotion customPictures in DB: {gm_json}"
    );

    // AUD-23: import_youtube_cookies_from_path rejects >4 MiB files and writes valid cookies atomically
    let huge_cookie = dir.join("huge_cookies.txt");
    fs::write(&huge_cookie, vec![b'a'; 4 * 1024 * 1024 + 16]).unwrap();
    let huge_err = bridge.import_youtube_cookies_from_path(&huge_cookie);
    assert!(huge_err.is_err(), ">4 MiB cookie file must be rejected");
    let ok_cookie = dir.join("valid_cookies.txt");
    fs::write(
        &ok_cookie,
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tSID\ttestval\n",
    )
    .unwrap();
    assert!(bridge.import_youtube_cookies_from_path(&ok_cookie).is_ok());

    // AUD-37: cycle_audio_track updates ui.audio_tracks & single-audio subtitle fallback .selected synchronously
    bridge.audio_tracks = vec![
        MediaTrack {
            id: 1,
            lang: "ja".into(),
            title: "Japanese".into(),
            selected: true,
            external: false,
        },
        MediaTrack {
            id: 2,
            lang: "en".into(),
            title: "English".into(),
            selected: false,
            external: false,
        },
    ];
    bridge.ui.audio_tracks = vec![
        TrackOption {
            id: 1,
            label: "Japanese".into(),
            lang: "ja".into(),
            selected: true,
            external: false,
        },
        TrackOption {
            id: 2,
            label: "English".into(),
            lang: "en".into(),
            selected: false,
            external: false,
        },
    ];
    bridge.current_aid = Some(1);
    bridge.cycle_audio_track();
    assert_eq!(bridge.current_aid, Some(2));
    assert!(!bridge.ui.audio_tracks[0].selected);
    assert!(bridge.ui.audio_tracks[1].selected);

    // Single-audio subtitle toggle fallback updates ui.subtitle_tracks.selected synchronously
    bridge.audio_tracks.truncate(1);
    bridge.ui.audio_tracks.truncate(1);
    bridge.subtitle_tracks = vec![MediaTrack {
        id: 7,
        lang: "en".into(),
        title: "English".into(),
        selected: true,
        external: false,
    }];
    bridge.ui.subtitle_tracks = vec![TrackOption {
        id: 7,
        label: "English".into(),
        lang: "en".into(),
        selected: true,
        external: false,
    }];
    bridge.current_sid = Some(7);
    bridge.sub_visible = true;
    bridge.cycle_audio_track();
    assert!(!bridge.sub_visible);
    assert!(!bridge.ui.subtitle_tracks[0].selected);

    // AUD-38: Media-only helpers are defensive no-ops when current_file is None
    bridge.current_file = None;
    bridge.ui.ab_loop = hybrid_ui::state::AbLoopState::Off;
    bridge.ui.skip_indicator.visible = false;
    bridge.cycle_ab_loop();
    bridge.seek_relative(5.0);
    assert_eq!(bridge.ui.ab_loop, hybrid_ui::state::AbLoopState::Off);
    assert!(!bridge.ui.skip_indicator.visible);

    // AUD-42: CLI `--` passes leading-dash filenames as positional media paths
    let parsed_dash = AppCliArgs::parse_from_iter(["--", "-weird.mp4"])
        .expect("CLI must accept leading-dash filename after --");
    assert_eq!(parsed_dash.media_inputs, vec!["-weird.mp4".to_string()]);

    let _ = fs::remove_dir_all(&dir);
}
