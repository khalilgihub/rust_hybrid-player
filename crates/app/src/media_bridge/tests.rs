use super::*;

/// Manual smoke test: opens the native Explorer file dialog used by VLC
/// so its appearance can be inspected without launching the player.
#[test]
#[ignore = "manual visual smoke test; close the dialog to finish"]
#[cfg(windows)]
fn native_shell_picker_visual_smoke() {
    let paths = pick_native_paths_shell(FileDialogKind::MediaMulti, None);
    assert!(paths.is_some());
}

#[test]
fn loading_media_seeds_playing_state_even_without_a_pause_event() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-load-play-state-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let mut bridge = MediaBridge::new(dir, rt);

    // Simulate the "Recently Played" path: the app was on Welcome (playing=false),
    // then a file is loaded. mpv starts playing but emits no `pause` event because
    // its pause property never changed.
    assert!(!bridge.ui.playing);
    bridge.current_file = Some("video.mkv".to_string());
    bridge.ui.welcome_active = false;
    bridge.ui.paused_frame_visible = true;
    bridge.apply_pause_ui_state(false);

    assert!(
        bridge.ui.playing,
        "UI must reflect that mpv started playing"
    );
    assert!(
        !bridge.ui.paused_frame_visible,
        "stale paused-frame overlay must be hidden"
    );
}

#[test]
fn youtube_sign_in_route_prefers_external_then_embedded_then_error() {
    assert_eq!(
        resolve_youtube_sign_in_route(true, true),
        YoutubeSignInRoute::External
    );
    assert_eq!(
        resolve_youtube_sign_in_route(true, false),
        YoutubeSignInRoute::External
    );
    assert_eq!(
        resolve_youtube_sign_in_route(false, true),
        YoutubeSignInRoute::Embedded
    );
    assert_eq!(
        resolve_youtube_sign_in_route(false, false),
        YoutubeSignInRoute::Unavailable
    );
}

#[test]
fn youtube_auth_finished_after_sign_out_does_not_claim_linked() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-auth-stale-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let mut bridge = MediaBridge::new(dir, rt);
    bridge.ui.toasts.clear();

    // The embedded/external flow wrote cookies, but the user signed out before
    // the completion message was pumped; the success toast must be suppressed.
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeAuthFinished(Ok(true)));
    assert!(!bridge.ui.youtube_signed_in);
    assert!(bridge
        .ui
        .toasts
        .iter()
        .all(|t| !t.message.contains("account linked")));
    assert!(bridge.auth_controller.is_none());
    assert!(!bridge.ui.youtube_auth_in_flight);
}

#[test]
fn resolve_pause_ui_state_stays_stopped_while_idle_on_welcome() {
    assert_eq!(
        resolve_pause_ui_state(false, false),
        (false, SmtcPlaybackStatus::Stopped)
    );
    assert_eq!(
        resolve_pause_ui_state(false, true),
        (false, SmtcPlaybackStatus::Stopped)
    );
    assert_eq!(
        resolve_pause_ui_state(true, false),
        (true, SmtcPlaybackStatus::Playing)
    );
    assert_eq!(
        resolve_pause_ui_state(true, true),
        (false, SmtcPlaybackStatus::Paused)
    );
}

#[test]
fn normalize_network_media_url_validates_allowed_schemes_and_length() {
    assert_eq!(
        normalize_network_media_url("  HTTPS://www.youtube.com/watch?v=dQw4w9WgXcQ  ")
            .as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );
    assert!(normalize_network_media_url("rtsp://192.168.1.10:554/stream").is_some());
    assert!(normalize_network_media_url("rtmp://live.example.com/app/key").is_some());
    assert!(normalize_network_media_url("rtmps://live.example.com:443/app").is_some());
    assert!(normalize_network_media_url("srt://example.com:9000?mode=caller").is_some());

    assert!(normalize_network_media_url("").is_none());
    assert!(normalize_network_media_url("   ").is_none());
    assert!(normalize_network_media_url("ftp://example.com/file.mp4").is_none());
    assert!(normalize_network_media_url("https://").is_none());
    assert!(normalize_network_media_url("https:///missing-host").is_none());
    assert!(normalize_network_media_url("https://example.com/has space").is_none());
    let too_long = format!("https://example.com/{}", "a".repeat(4096));
    assert!(normalize_network_media_url(&too_long).is_none());
}

#[test]
fn build_ytdl_format_handles_auto_audio_landscape_and_shorts() {
    assert_eq!(
        build_ytdl_format(
            "auto",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1920, 1080))
        ),
        "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format(
            "",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1920, 1080))
        ),
        "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format(
            "audio",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1920, 1080))
        ),
        "bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format(
            "audio only",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1920, 1080))
        ),
        "bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format(
            "720p",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1920, 1080))
        ),
        "bestvideo[height<=?720][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?720]+bestaudio/best[height<=?720]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "4k",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((3840, 2160))
        ),
        "bestvideo[height<=?2160][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "8k",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((7680, 4320))
        ),
        "bestvideo[height<=?4320][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?4320]+bestaudio/best[height<=?4320]/best"
    );
    assert_eq!(
        build_ytdl_format("1080p", Some("https://www.youtube.com/shorts/xyz"), None),
        "bestvideo[width<=?1080][dynamic_range?=SDR]+bestaudio/bestvideo[width<=?1080]+bestaudio/best[width<=?1080]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "720p",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((1080, 1920))
        ),
        "bestvideo[width<=?720][dynamic_range?=SDR]+bestaudio/bestvideo[width<=?720]+bestaudio/best[width<=?720]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "1440p (HD)",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((2560, 1440))
        ),
        "bestvideo[height<=?1440][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?1440]+bestaudio/best[height<=?1440]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "4K (UHD)",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((3840, 2160))
        ),
        "bestvideo[height<=?2160][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
    );
    assert_eq!(
        build_ytdl_format(
            "8K (UHD)",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((7680, 4320))
        ),
        "bestvideo[height<=?4320][dynamic_range?=SDR]+bestaudio/bestvideo[height<=?4320]+bestaudio/best[height<=?4320]/best"
    );
    assert_eq!(
        build_ytdl_format_with_hdr(
            "4k",
            Some("https://www.youtube.com/watch?v=abc"),
            Some((3840, 2160)),
            true
        ),
        "bestvideo[height<=?2160][dynamic_range][dynamic_range!=SDR]+bestaudio/bestvideo[height<=?2160]+bestaudio/best[height<=?2160]/best"
    );
    assert_eq!(
        build_ytdl_format_with_hdr(
            "auto",
            Some("https://www.youtube.com/watch?v=abc"),
            None,
            false
        ),
        "bestvideo[dynamic_range?=SDR]+bestaudio/bestvideo+bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format_with_hdr(
            "auto",
            Some("https://www.youtube.com/watch?v=abc"),
            None,
            true
        ),
        "bestvideo[dynamic_range][dynamic_range!=SDR]+bestaudio/bestvideo+bestaudio/best"
    );
    assert_eq!(
        build_ytdl_format_with_hdr(
            "audio",
            Some("https://www.youtube.com/watch?v=abc"),
            None,
            true
        ),
        "bestaudio/best"
    );
}

#[test]
fn burst_frame_captured_does_not_push_stale_pre_finalize_paths() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-burst-unit-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge.burst_session_id = Some("sess-1".into());
    bridge.burst_in_flight = true;

    bridge.handle_async_msg(BridgeAsyncMsg::BurstFrameCaptured {
        session_id: "sess-1".into(),
        result: Ok(dir
            .join("screenshots")
            .join("burst_sess-1")
            .join("frame_0001.jpg")),
    });

    assert!(!bridge.burst_in_flight);
    assert_eq!(bridge.burst_seq, 1);
    assert!(matches!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::BurstActive { count: 1 }
    ));
    assert!(bridge.session_screenshots.is_empty());
    assert!(bridge.single_screenshot_stack.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn loading_lifecycle_min_180ms_display_and_8s_failsafe() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-loading-test-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // 1. Begin loading
    bridge.begin_loading();
    assert!(bridge.loading_pending);
    assert!(bridge.ui.loading_visible);
    assert!(bridge.ui.video_curtain_visible);
    assert!(bridge.loading_failsafe_at.is_some());
    assert!(bridge.loading_complete_at.is_none());

    // 2. Finish loading early (< 180ms) -> Must NOT hide immediately, but schedule completion
    bridge.finish_loading(false);
    assert!(bridge.ui.loading_visible);
    assert!(bridge.ui.video_curtain_visible);
    assert!(bridge.loading_complete_at.is_some());

    // 3. Poll tick before deadline -> Still visible
    let _ = bridge.poll_events();
    assert!(bridge.ui.loading_visible);

    // 4. Advance time past complete deadline -> Poll tick hides loading
    bridge.loading_complete_at = Some(Instant::now() - Duration::from_millis(1));
    let dirty = bridge.poll_events();
    assert!(dirty);
    assert!(!bridge.ui.loading_visible);
    assert!(!bridge.ui.video_curtain_visible);
    assert!(!bridge.loading_pending);

    // 5. Finish loading after > 180ms -> Hides immediately
    bridge.begin_loading();
    bridge.loading_started_at = Some(Instant::now() - Duration::from_millis(250));
    bridge.finish_loading(false);
    assert!(!bridge.ui.loading_visible);
    assert!(!bridge.ui.video_curtain_visible);

    // 6. Failsafe (> 8s) -> Poll tick clears
    bridge.begin_loading();
    bridge.loading_failsafe_at = Some(Instant::now() - Duration::from_secs(1));
    let dirty = bridge.poll_events();
    assert!(dirty);
    assert!(!bridge.ui.loading_visible);
    assert!(!bridge.ui.video_curtain_visible);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audio_track_cycling_and_single_track_feedback_parity() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-audio-test-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // Case 1: 0 audio tracks -> "No audio tracks found"
    bridge.audio_tracks.clear();
    bridge.subtitle_tracks.clear();
    bridge.ui.toasts.clear();
    bridge.cycle_audio_track();
    assert_eq!(bridge.ui.toasts.len(), 1);
    assert_eq!(bridge.ui.toasts[0].message, "No audio tracks found");

    // Case 2: 1 audio track and 0 subtitles -> "No alternate audio or subtitle tracks found"
    bridge.ui.toasts.clear();
    bridge.audio_tracks = vec![MediaTrack {
        id: 1,
        title: "Stereo".into(),
        lang: "eng".into(),
        selected: true,
        external: false,
    }];
    bridge.subtitle_tracks.clear();
    bridge.cycle_audio_track();
    assert_eq!(bridge.ui.toasts.len(), 1);
    assert_eq!(
        bridge.ui.toasts[0].message,
        "No alternate audio or subtitle tracks found"
    );

    // Case 3: 1 audio track and subtitle tracks present -> Toggles subtitle visibility
    bridge.ui.toasts.clear();
    bridge.sub_visible = false;
    bridge.subtitle_tracks = vec![MediaTrack {
        id: 1,
        title: "English".into(),
        lang: "eng".into(),
        selected: true,
        external: false,
    }];
    bridge.cycle_audio_track();
    assert!(bridge.sub_visible);
    assert_eq!(bridge.ui.toasts.len(), 1);
    assert_eq!(bridge.ui.toasts[0].message, "Subtitles On (Subs)");

    bridge.ui.toasts.clear();
    bridge.cycle_audio_track();
    assert!(!bridge.sub_visible);
    assert_eq!(bridge.ui.toasts.len(), 1);
    assert_eq!(bridge.ui.toasts[0].message, "Subtitles Off");

    // Case 4: Multiple audio tracks -> Cycles without emitting "Audio: <label>" toast
    bridge.ui.toasts.clear();
    bridge.audio_tracks = vec![
        MediaTrack {
            id: 1,
            title: "English".into(),
            lang: "eng".into(),
            selected: true,
            external: false,
        },
        MediaTrack {
            id: 2,
            title: "Japanese".into(),
            lang: "jpn".into(),
            selected: false,
            external: false,
        },
    ];
    bridge.current_aid = Some(1);
    bridge.cycle_audio_track();
    assert_eq!(bridge.current_aid, Some(2));
    assert!(
        bridge.ui.toasts.is_empty(),
        "Normal audio cycling must NOT emit toast"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seek_thumbnail_decoded_triggers_hover_thumb_enter_animation_only_when_hovering() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-hover-thumb-unit-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let video_path = dir.join("video.mp4");
    std::fs::write(&video_path, b"mp4").unwrap();
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge.current_file = Some(video_path.to_string_lossy().into_owned());
    bridge.ui.duration_secs = 120.0;
    bridge.ui.welcome_active = false;

    // Fresh MediaBridge must start with hover_thumb_has_frame == false (no blank card on initial hover).
    assert!(!bridge.ui.hover_thumb_has_frame);

    // If cursor already left seekbar before FFmpeg returned, don't reveal stale popup.
    bridge.ui.hover_thumb_norm = None;
    bridge.ui.anim.hover_thumb_t = 1.0;
    bridge.handle_async_msg(BridgeAsyncMsg::SeekThumbnailDecoded {
        cache_key: "k-stale".into(),
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    });
    assert!(!bridge.ui.hover_thumb_has_frame);
    assert_eq!(bridge.ui.anim.hover_thumb_t, 1.0);

    // While hovering with no frame yet, SeekThumbnailDecoded reveals card AND restarts enter anim (`0.0`).
    bridge.ui.hover_thumb_norm = Some(0.5);
    bridge.ui.anim.hover_thumb_t = 1.0;
    bridge.handle_async_msg(BridgeAsyncMsg::SeekThumbnailDecoded {
        cache_key: "k-live".into(),
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    });
    assert!(bridge.ui.hover_thumb_has_frame);
    assert_eq!(bridge.ui.anim.hover_thumb_t, 0.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn youtube_quality_options_parity_and_lock_handling() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-yt-quality-test-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // 1. Electron order parity: auto, audio, then heights
    bridge.youtube_heights = vec![2160, 1440, 1080, 720];
    let opts = bridge.youtube_quality_options();
    assert_eq!(opts, vec!["auto", "audio", "2160", "1440", "1080", "720"]);

    // 2. Load lock: in-flight quality switch blocks concurrent switch requests
    bridge.is_youtube = true;
    bridge.current_file = Some("https://www.youtube.com/watch?v=test".into());
    bridge.current_youtube_quality = "1080".into();
    bridge.youtube_quality_switch_in_flight = true;
    let prev_session = bridge.playback_session_id;

    bridge.apply_youtube_quality("720");
    assert_eq!(
        bridge.playback_session_id, prev_session,
        "in-flight switch must be guarded by load lock"
    );
    assert_eq!(bridge.current_youtube_quality, "1080");

    // 3. Stale session error is discarded
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
        session_id: prev_session + 999,
        error: "network failed".into(),
    });
    assert!(
        bridge.youtube_quality_switch_in_flight,
        "stale session error must not alter active lock"
    );

    // 4. Same-session failure triggers fallback to Auto when fallback not yet tried
    bridge.youtube_quality_switch_fallback_tried = false;
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
        session_id: prev_session,
        error: "format unavailable".into(),
    });
    assert!(bridge.youtube_quality_switch_fallback_tried);
    assert_eq!(bridge.current_youtube_quality, "auto");
    assert_eq!(bridge.ui.youtube_quality_label, "Auto");

    // 5. Subsequent failure after fallback releases lock and resets
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeQualitySwitchFailed {
        session_id: bridge.playback_session_id,
        error: "auto also failed".into(),
    });
    assert!(!bridge.youtube_quality_switch_in_flight);
    assert!(!bridge.youtube_quality_switch_fallback_tried);
    assert!(bridge.ui.welcome_active);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_c1_c3_youtube_retry_playlist_pot_cache_and_updater_regressions() {
    use hybrid_media_services::ytdlp::{YoutubePlaylistEntry, POT_EXTRACTOR_ARGS};

    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-audit-c1-c3-test-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // C1-01: ensure_pot_ready_blocking drains startup POT check and preserves POT in startup config
    bridge.ensure_pot_ready_blocking(Duration::from_millis(500));
    bridge.ui.youtube_pot_active = true;
    let cfg = bridge.build_mpv_startup_config(None);
    assert!(cfg.ytdl_extractor_args.contains(POT_EXTRACTOR_ARGS));

    // C1-02 & C1-03: Persistent EndFileReason::Error uses fallback extractor ONCE and never infinite-loops
    bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert!(bridge.is_youtube);
    assert!(!bridge.yt_auto_retry_used);
    assert!(!bridge.yt_use_fallback_extractor);

    // First error -> schedules single auto-retry with fallback extractor
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: hybrid_mpv_engine::EndFileReason::Error,
        error: Some("HTTP 403".into()),
        playlist_entry_id: 0,
    });
    assert!(bridge.yt_auto_retry_used);
    assert!(bridge.yt_use_fallback_extractor);
    assert!(bridge.yt_retry_deadline.is_some());
    let fallback_cfg = bridge.build_mpv_startup_config(None);
    assert!(fallback_cfg.ytdl_extractor_args.contains("player_client="));
    assert!(fallback_cfg
        .ytdl_extractor_args
        .contains(POT_EXTRACTOR_ARGS));

    // Simulate retry timer firing
    bridge.yt_retry_deadline = Some((
        Instant::now() - Duration::from_millis(10),
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
    ));
    let _ = bridge.poll_events();
    assert!(
        bridge.yt_auto_retry_used,
        "auto-retry must NOT reset yt_auto_retry_used"
    );
    assert!(bridge.yt_use_fallback_extractor);

    // Second error -> must NOT schedule another auto-retry
    bridge.ui.toasts.clear();
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: hybrid_mpv_engine::EndFileReason::Error,
        error: Some("HTTP 403 again".into()),
        playlist_entry_id: 0,
    });
    assert!(
        bridge.yt_retry_deadline.is_none(),
        "second error must stop auto-retrying"
    );
    assert!(
        bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error),
        "persistent failure must surface manual error toast"
    );

    // Fresh user open resets both flags back to preferred 4K/8K config
    bridge.open_url_or_path("https://www.youtube.com/watch?v=BaW_jenozKc");
    assert!(!bridge.yt_auto_retry_used);
    assert!(!bridge.yt_use_fallback_extractor);

    // C1-04: /playlist?list=... without v= preserves is_youtube and accepts fetched entries
    bridge.open_url_or_path("https://www.youtube.com/playlist?list=PLtest123");
    assert!(
        bridge.is_youtube,
        "/playlist?list= must keep is_youtube = true"
    );
    assert!(
        bridge.ui.is_youtube,
        "#btnYoutubeQuality must remain visible for playlist URL"
    );
    let req_id = bridge.youtube_playlist_request_id;
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
        request_id: req_id,
        source_url: "https://www.youtube.com/playlist?list=PLtest123".into(),
        entries: vec![
            YoutubePlaylistEntry {
                id: "dQw4w9WgXcQ".into(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                title: Some("Track One".into()),
                duration: Some(120.0),
            },
            YoutubePlaylistEntry {
                id: "BaW_jenozKc".into(),
                url: "https://www.youtube.com/watch?v=BaW_jenozKc".into(),
                title: Some("Track Two".into()),
                duration: Some(60.0),
            },
        ],
    });
    assert_eq!(
        bridge.playlist.items.len(),
        2,
        "playlist entries must not be dropped"
    );
    assert_eq!(
        bridge.current_file.as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );

    // [H-1] & [H-2]: initial probe is deferred 3.5s until dropdown opens (or timer elapses)
    assert!(
        bridge.youtube_probe_deadline.is_some(),
        "initial YouTube probe must be deferred 3.5s"
    );
    assert!(!bridge.ui.youtube_qualities_loading);
    bridge.toggle_dropdown(DropdownKind::YoutubeQuality);
    assert!(
        bridge.youtube_probe_deadline.is_none(),
        "opening quality dropdown cancels pending timer"
    );

    // C3-01: Stale YoutubeInfoReady ignored; valid YoutubeInfoReady clears loading & validates current quality
    assert!(bridge.ui.youtube_qualities_loading);
    assert!(bridge
        .youtube_quality_options()
        .contains(&"loading...".to_string()));
    bridge.current_youtube_quality = "2160".into();
    bridge.ui.youtube_quality_label = "4K".into();
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
        session_id: bridge.playback_session_id,
        video_id: "OTHER_VIDEO".into(),
        used_fallback: false,
        result: Ok(Box::new(YoutubeVideoInfo {
            video_id: Some("OTHER_VIDEO".into()),
            heights: vec![360],
            title: Some("Stale".into()),
            uploader: None,
            duration: None,
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=OTHER_VIDEO".into(),
            error: None,
            code: None,
        })),
    });
    assert!(
        bridge.youtube_heights.is_empty(),
        "stale video_id must be ignored"
    );
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
        session_id: bridge.playback_session_id,
        video_id: "dQw4w9WgXcQ".into(),
        used_fallback: false,
        result: Ok(Box::new(YoutubeVideoInfo {
            video_id: Some("dQw4w9WgXcQ".into()),
            heights: vec![1080, 720],
            title: Some("Actual Title".into()),
            uploader: Some("Channel".into()),
            duration: Some(120.0),
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            error: None,
            code: None,
        })),
    });
    assert!(!bridge.ui.youtube_qualities_loading);
    assert_eq!(bridge.youtube_heights, vec![1080, 720]);
    assert_eq!(
        bridge.current_youtube_quality, "auto",
        "unavailable 2160 height must reset to auto"
    );
    assert!(!bridge
        .youtube_quality_options()
        .contains(&"loading...".to_string()));

    // C3-01: Cookie changes clear youtube_cache
    bridge.youtube_cache.insert(
        "dQw4w9WgXcQ",
        YoutubeVideoInfo {
            video_id: Some("dQw4w9WgXcQ".into()),
            heights: vec![1080],
            title: None,
            uploader: None,
            duration: None,
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            error: None,
            code: None,
        },
    );
    bridge.sign_out_youtube();
    assert!(bridge.youtube_cache.get("dQw4w9WgXcQ").is_none());

    // C1-04: stale YoutubePlaylistReady from an earlier playlist URL must be ignored after opening a standalone video
    let stale_pl_req = bridge.youtube_playlist_request_id;
    bridge.active_youtube_playlist_url =
        Some("https://www.youtube.com/playlist?list=PLold".into());
    bridge.open_url_or_path("https://www.youtube.com/watch?v=9bZkp7q19f0");
    assert!(bridge.active_youtube_playlist_url.is_none());
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
        request_id: stale_pl_req,
        source_url: "https://www.youtube.com/playlist?list=PLold".into(),
        entries: vec![YoutubePlaylistEntry {
            id: "dQw4w9WgXcQ".into(),
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            title: Some("Stale Track".into()),
            duration: Some(120.0),
        }],
    });
    assert_eq!(bridge.playlist.items.len(), 1);
    assert_eq!(
        bridge.current_file.as_deref(),
        Some("https://www.youtube.com/watch?v=9bZkp7q19f0")
    );

    // C3-02: Updater guard + YtdlpUpdateInstalled clears guard and preserves POT;
    // late YtdlpUpdateChecked does not clobber active update status text
    bridge.ui.youtube_pot_active = true;
    bridge.ui.ytdlp_updating = true;
    bridge.ui.ytdlp_status_text = "Downloading yt-dlp update...".into();
    bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateChecked(Err("timeout".into())));
    assert_eq!(bridge.ui.ytdlp_status_text, "Downloading yt-dlp update...");
    bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateInstalled(
        Ok("2025.05.01".into()),
    ));
    assert!(!bridge.ui.ytdlp_updating);
    assert_eq!(bridge.ui.ytdlp_version, "2025.05.01");
    assert!(bridge.ui.youtube_pot_active);

    // C3-03: pending_youtube_quality commits only on FileLoaded
    bridge.current_youtube_quality = "auto".into();
    bridge.ui.youtube_quality_label = "Auto".into();
    let sess = bridge.playback_session_id;
    bridge.pending_youtube_quality = Some((sess, "1080".into()));
    bridge.handle_mpv_event(MpvEvent::FileLoaded);
    assert_eq!(bridge.current_youtube_quality, "1080");
    assert_eq!(bridge.ui.youtube_quality_label, "1080p");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn youtube_audit_regressions_deferred_probe_retry_title_cookies_pot_auth_and_aspect() {
    let dir = std::env::temp_dir().join(format!(
        "hybrid_yt_audit_regressions_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let rt = Arc::new(Runtime::new().unwrap());
    let _ = std::fs::create_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // [H-4]: Cookie resolution uses resolve_yt_dlp_cookies_path and detects authenticated session
    let cookie_file = hybrid_media_services::youtube_auth::get_cookie_file_path(&dir);
    std::fs::write(
        &cookie_file,
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tSAPISID\tabc\n",
    )
    .unwrap();
    bridge.refresh_youtube_cookie_state();
    assert!(bridge.ui.youtube_signed_in);

    // [H-5]: load_media_item resets quality switch state and defers probe [H-1]
    bridge.youtube_quality_switch_in_flight = true;
    bridge.youtube_quality_switch_fallback_tried = true;
    bridge.youtube_quality_switch_time = 42.0;
    bridge.open_url_or_path("https://www.youtube.com/watch?v=aqz-KE-bpKQ");
    assert!(!bridge.youtube_quality_switch_in_flight);
    assert!(!bridge.youtube_quality_switch_fallback_tried);
    assert_eq!(bridge.youtube_quality_switch_time, 0.0);
    assert!(bridge.youtube_probe_deadline.is_some());
    assert!(!bridge.ui.youtube_qualities_loading);

    // [H-6]: POT init resolves asynchronously without blocking; YoutubePotStatus marks resolved & flushes.
    // POT provider is opt-in (disabled by default), so simulate the pending startup state.
    bridge.pot_init_resolved = false;
    bridge.pending_pot_mpv_load = Some((
        bridge.playback_session_id,
        "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
    ));
    bridge.pot_wait_deadline = Some(Instant::now() + Duration::from_secs(3));
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubePotStatus {
        active: true,
        guard: None,
    });
    assert!(bridge.pot_init_resolved);
    assert!(bridge.ui.youtube_pot_active);
    assert!(bridge.pending_pot_mpv_load.is_none());
    assert!(bridge.pot_wait_deadline.is_none());

    // [GUI-2]: Raw URL / watch?v=... / bare ID media-title updates are ignored for YouTube
    bridge.current_title = Some("Initial".into());
    for bad in [
        "watch?v=aqz-KE-bpKQ",
        "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
        "youtu.be/aqz-KE-bpKQ",
        "aqz-KE-bpKQ",
    ] {
        bridge.handle_mpv_property("media-title", &serde_json::Value::String(bad.into()));
        assert_eq!(
            bridge.current_title.as_deref(),
            Some("Initial"),
            "rejected fallback title `{bad}`"
        );
    }

    // [H-8]: YoutubeInfoReady does not reset current_youtube_quality while switch is in flight
    bridge.current_youtube_quality = "1080".into();
    bridge.ui.youtube_quality_label = "1080p".into();
    bridge.youtube_quality_switch_in_flight = true;
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
        session_id: bridge.playback_session_id,
        video_id: "aqz-KE-bpKQ".into(),
        used_fallback: false,
        result: Ok(Box::new(YoutubeVideoInfo {
            video_id: Some("aqz-KE-bpKQ".into()),
            heights: vec![720, 480],
            title: Some("Big Buck Bunny 60fps 4K".into()),
            uploader: Some("Blender Foundation".into()),
            duration: Some(634.0),
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
            error: None,
            code: None,
        })),
    });
    assert_eq!(bridge.current_youtube_quality, "1080");
    assert!(bridge.youtube_title_resolved);
    assert_eq!(
        bridge.current_title.as_deref(),
        Some("Big Buck Bunny 60fps 4K")
    );

    // [GUI-2]: Once resolved via YoutubeInfoReady, mpv media-title cannot clobber title
    bridge.handle_mpv_property(
        "media-title",
        &serde_json::Value::String("Something Else".into()),
    );
    assert_eq!(
        bridge.current_title.as_deref(),
        Some("Big Buck Bunny 60fps 4K")
    );

    // [C-2] & [H-3]: Primary probe failure triggers fallback retry when !used_fallback, and does not loop when used_fallback=true
    bridge.youtube_quality_switch_in_flight = false;
    bridge.ui.youtube_qualities_loading = true;
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
        session_id: bridge.playback_session_id,
        video_id: "aqz-KE-bpKQ".into(),
        used_fallback: true,
        result: Err("fallback failed".into()),
    });
    assert!(
        !bridge.ui.youtube_qualities_loading,
        "failed fallback probe must stop loading without infinite loop"
    );

    // [M-3]: Ultrawide video aspect ratio > 2.5 is preserved (not clamped at 2.5)
    bridge.handle_mpv_property("video-params", &serde_json::json!({ "w": 3840, "h": 1080 }));
    assert!(
        bridge.ui.video_aspect_ratio > 3.5,
        "aspect ratio {} was clamped",
        bridge.ui.video_aspect_ratio
    );

    // [H-7]: Missing Chromium browser falls back to the embedded WebView2 window;
    // when WebView2 is unavailable too, an error toast is shown and no auth starts.
    bridge.ui.toasts.clear();
    bridge.webview2_available_override = Some(false);
    bridge.start_youtube_sign_in_with_browser(false, None);
    assert!(bridge.auth_controller.is_none());
    assert!(bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error));
    assert_eq!(
        resolve_youtube_sign_in_route(false, true),
        YoutubeSignInRoute::Embedded
    );

    // [GUI-1]: First YouTube EndFile::Error keeps player/loading active during retry window
    bridge.ui.welcome_active = false;
    bridge.yt_auto_retry_used = false;
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: hybrid_mpv_engine::EndFileReason::Error,
        error: Some("Sign in to confirm".into()),
        playlist_entry_id: 0,
    });
    assert!(!bridge.ui.welcome_active);
    assert!(bridge.ui.loading_visible);
    assert!(bridge.current_file.is_some());
    assert!(bridge.yt_retry_deadline.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn youtube_deferred_probe_timer_and_mock_ytdlp_fallback_retry() {
    let dir = std::env::temp_dir().join(format!(
        "hybrid_yt_e2e_mock_{}_{}",
        std::process::id(),
        now_millis()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("calls.log");
    let mock_bin = dir.join("mock-yt-dlp.cmd");
    let script = format!(
        "@echo off\r\n\
         echo %*>>\"{}\"\r\n\
         echo %* | findstr /C:\"web_embedded\" >nul\r\n\
         if errorlevel 1 (\r\n\
           echo ERROR: Sign in to confirm you're not a bot 1>&2\r\n\
           exit /b 1\r\n\
         )\r\n\
         echo %* | findstr /C:\"flat-playlist\" >nul\r\n\
         if not errorlevel 1 (\r\n\
           echo {{\"title\":\"Mock PL\",\"entries\":[{{\"id\":\"aqz-KE-bpKQ\",\"title\":\"PL Track 1\",\"duration\":634}}]}}\r\n\
           exit /b 0\r\n\
         )\r\n\
         echo {{\"id\":\"aqz-KE-bpKQ\",\"title\":\"Big Buck Bunny 60fps 4K\",\"uploader\":\"Blender Foundation\",\"duration\":634,\"formats\":[{{\"height\":1080,\"vcodec\":\"avc1\"}},{{\"height\":720,\"vcodec\":\"avc1\"}}]}}\r\n\
         exit /b 0\r\n",
        log_path.display()
    );
    std::fs::write(&mock_bin, script).unwrap();

    let rt = Arc::new(Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge.ytdlp_bin_override = Some(mock_bin);

    // Ensure drain_pot_status_nonblocking clears cache when pot state changes
    bridge.youtube_cache.insert(
        "stale",
        YoutubeVideoInfo {
            video_id: Some("stale".into()),
            heights: vec![720],
            title: None,
            uploader: None,
            duration: None,
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=stale".into(),
            error: None,
            code: None,
        },
    );
    let _ = bridge.async_tx.send(BridgeAsyncMsg::YoutubePotStatus {
        active: true,
        guard: None,
    });
    bridge.drain_pot_status_nonblocking();
    assert!(bridge.pot_init_resolved);
    assert!(bridge.ui.youtube_pot_active);
    assert!(bridge.youtube_cache.get("stale").is_none());

    // [GUI-2]: shorts/ and playlist?list= fallback titles are rejected
    bridge.is_youtube = true;
    bridge.current_title = Some("Initial".into());
    for bad in ["shorts/aqz-KE-bpKQ", "playlist?list=PL123"] {
        bridge.handle_mpv_property("media-title", &serde_json::Value::String(bad.into()));
        assert_eq!(bridge.current_title.as_deref(), Some("Initial"));
    }

    // [H-1] & [C-2]/[H-3]: Open playlist + video URL, let 3.5s probe deadline fire via poll_events,
    // verify primary probe fails and automatically retries with fallback extractor args to completion.
    bridge.open_url_or_path("https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=PLfallback");
    assert!(bridge.youtube_probe_deadline.is_some());
    assert!(!bridge.ui.youtube_qualities_loading);

    // Expire the 3.5s deferred probe deadline and pump poll_events()
    if let Some((ref mut deadline, _, _, _)) = bridge.youtube_probe_deadline {
        *deadline = Instant::now() - Duration::from_millis(10);
    }
    assert!(bridge.poll_events());
    assert!(bridge.youtube_probe_deadline.is_none());
    assert!(bridge.ui.youtube_qualities_loading);

    let wait_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < wait_deadline {
        let _ = bridge.poll_events();
        let pl_ready = bridge
            .playlist
            .items
            .first()
            .is_some_and(|it| it.title == "PL Track 1");
        if !bridge.ui.youtube_qualities_loading && bridge.youtube_title_resolved && pl_ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        !bridge.ui.youtube_qualities_loading,
        "fallback probe must finish and clear loading flag"
    );
    assert_eq!(bridge.youtube_heights, vec![1080, 720]);
    assert!(bridge.youtube_title_resolved);
    assert_eq!(
        bridge.current_title.as_deref(),
        Some("Big Buck Bunny 60fps 4K")
    );
    assert_eq!(bridge.playlist.items[0].title, "PL Track 1");

    let logged = std::fs::read_to_string(&log_path).unwrap();
    assert!(logged.contains("aqz-KE-bpKQ"));
    assert!(
        logged.contains("web_embedded"),
        "fallback retry must pass web_embedded extractor args, log:\n{logged}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_fixes_yt_f1_f4_f5_f6_and_ux_c1_media_bridge_regressions() {
    let rt = Arc::new(Runtime::new().unwrap());
    let dir = std::env::temp_dir().join(format!(
        "hybrid-audit-bridge-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // YT-F1: parse_track_list sets is_audio_only explicitly both true and false, and load_media_item/clear resets it
    bridge.parse_track_list(&serde_json::json!([
        { "id": 1, "type": "audio", "selected": true },
        { "id": 2, "type": "video", "albumart": true, "selected": true }
    ]));
    assert!(
        bridge.ui.is_audio_only,
        "audio + albumart must be audio-only"
    );
    bridge.parse_track_list(&serde_json::json!([
        { "id": 1, "type": "audio", "selected": true },
        { "id": 2, "type": "video", "albumart": false, "selected": true }
    ]));
    assert!(
        !bridge.ui.is_audio_only,
        "subsequent real video track must clear is_audio_only"
    );

    bridge.ui.is_audio_only = true;
    bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert!(
        !bridge.ui.is_audio_only,
        "loading a new item must reset is_audio_only"
    );
    bridge.ui.is_audio_only = true;
    bridge.clear_playback_ui_state("Hybrid Player");
    assert!(
        !bridge.ui.is_audio_only,
        "clear_playback_ui_state must reset is_audio_only"
    );

    // YT-F4: Auto-retry preserves playlist & resets fallback flags on switching to next playlist track
    bridge.playlist.clear();
    bridge.playlist.add_item(PlaylistItem::from_path(
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        true,
    ));
    bridge.playlist.add_item(PlaylistItem::from_path(
        "https://www.youtube.com/watch?v=BaW_jenozKc",
        true,
    ));
    bridge.play_playlist_index(0);
    assert_eq!(bridge.playlist.items.len(), 2);
    bridge.ui.welcome_active = false;
    bridge.yt_auto_retry_used = false;
    bridge.handle_mpv_event(MpvEvent::EndFile {
        reason: hybrid_mpv_engine::EndFileReason::Error,
        error: Some("Sign in to confirm".into()),
        playlist_entry_id: 0,
    });
    assert!(bridge.yt_auto_retry_used);
    assert!(bridge.yt_use_fallback_extractor);
    if let Some((ref mut dl, _)) = bridge.yt_retry_deadline {
        *dl = Instant::now() - Duration::from_millis(10);
    }
    assert!(bridge.poll_events());
    assert_eq!(
        bridge.playlist.items.len(),
        2,
        "auto-retry must NOT wipe active playlist"
    );
    assert!(
        bridge.yt_auto_retry_used,
        "active retry preserves yt_auto_retry_used during reload"
    );
    assert!(
        bridge.yt_use_fallback_extractor,
        "active retry preserves fallback extractor during reload"
    );
    // Advancing to track 1 resets retry/fallback budget cleanly
    bridge.play_playlist_index(1);
    assert!(
        !bridge.yt_auto_retry_used,
        "next playlist track must reset yt_auto_retry_used"
    );
    assert!(
        !bridge.yt_use_fallback_extractor,
        "next playlist track must reset yt_use_fallback_extractor"
    );

    // YT-F5: YoutubeInfoReady ignores stale playback_session_id even for the SAME video_id
    bridge.youtube_heights.clear();
    let stale_sess = bridge.playback_session_id.saturating_sub(1);
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubeInfoReady {
        session_id: stale_sess,
        video_id: "BaW_jenozKc".into(),
        used_fallback: false,
        result: Ok(Box::new(YoutubeVideoInfo {
            video_id: Some("BaW_jenozKc".into()),
            heights: vec![360],
            title: Some("Stale Session Same ID".into()),
            uploader: None,
            duration: None,
            is_live: false,
            live_status: None,
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=BaW_jenozKc".into(),
            error: None,
            code: None,
        })),
    });
    assert!(
        bridge.youtube_heights.is_empty(),
        "stale playback_session_id must be ignored even for same video_id"
    );

    // YT-F5: quality switch failsafe deadline unlocks stuck youtube_quality_switch_in_flight
    bridge.youtube_quality_switch_in_flight = true;
    bridge.youtube_quality_switch_deadline = Some(Instant::now() - Duration::from_millis(10));
    assert!(bridge.poll_events());
    assert!(!bridge.youtube_quality_switch_in_flight);

    // L20: ytdl:// is rejected with the oracle's exact toast and is not opened
    bridge.ui.toasts.clear();
    bridge.open_url_or_path("ytdl://dQw4w9WgXcQ");
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message == "Enter a valid HTTP, RTSP, RTMP, or SRT URL"));

    // YT-F6: ToastKind::UpdateAvailable deduplicated cleanly
    bridge.ui.toasts.clear();
    bridge.handle_async_msg(BridgeAsyncMsg::YtdlpBackgroundUpdateChecked(
        UpdateCheckResult {
            has_update: true,
            current_version: Some("2025.01.01".into()),
            latest_version: Some("2025.03.31".into()),
            error: None,
        },
    ));
    bridge.handle_async_msg(BridgeAsyncMsg::YtdlpUpdateChecked(Ok(UpdateCheckResult {
        has_update: true,
        current_version: Some("2025.01.01".into()),
        latest_version: Some("2025.03.31".into()),
        error: None,
    })));
    let update_toasts = bridge
        .ui
        .toasts
        .iter()
        .filter(|t| t.kind == ToastKind::UpdateAvailable)
        .count();
    assert_eq!(
        update_toasts, 1,
        "UpdateAvailable toast must be deduplicated"
    );

    // UX-C1: switching to "audio" clears video_dimensions
    bridge.video_dimensions = Some((1920, 1080));
    bridge.apply_youtube_quality("audio");
    assert!(bridge.video_dimensions.is_none());

    // YT-F6: frame-drop-count=5 followed by decoder-frame-drop-count=0 does not clobber dropped_frames
    bridge.handle_mpv_property("frame-drop-count", &serde_json::json!(5));
    bridge.handle_mpv_property("decoder-frame-drop-count", &serde_json::json!(0));
    assert_eq!(bridge.ui.stats_overlay.dropped_frames, 5);
    bridge.handle_mpv_property("decoder-frame-drop-count", &serde_json::json!(2));
    assert_eq!(bridge.ui.stats_overlay.dropped_frames, 7);

    // YT-F5: standalone /playlist?list= clears prior current_file and loads entry 0 on YoutubePlaylistReady
    // even when entry 0 matches the previously playing video URL
    let mock_yt = dir.join("mock-yt-pl.cmd");
    std::fs::write(&mock_yt, "@echo off\r\necho {}\r\n").unwrap();
    bridge.ytdlp_bin_override = Some(mock_yt);
    bridge.open_url_or_path("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert_eq!(
        bridge.current_file.as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );
    let prev_sess = bridge.playback_session_id;
    bridge.open_url_or_path("https://www.youtube.com/playlist?list=PLstandalone123");
    assert!(
        bridge.current_file.is_none(),
        "standalone playlist startup must clear prior current_file while fetching"
    );
    assert!(bridge.playback_session_id > prev_sess);
    let req_id = bridge.youtube_playlist_request_id;
    bridge.handle_async_msg(BridgeAsyncMsg::YoutubePlaylistReady {
        request_id: req_id,
        source_url: "https://www.youtube.com/playlist?list=PLstandalone123".into(),
        entries: vec![hybrid_media_services::ytdlp::YoutubePlaylistEntry {
            id: "dQw4w9WgXcQ".into(),
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            title: Some("Entry 0".into()),
            duration: Some(212.0),
        }],
    });
    assert_eq!(
        bridge.current_file.as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
        "YoutubePlaylistReady must load entry 0 even if it matched the prior file"
    );
    assert_eq!(bridge.current_title.as_deref(), Some("Entry 0"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn poll_events_drains_after_lagged_and_burst_finalized_respects_active_burst() {
    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let dir =
        std::env::temp_dir().join(format!("hybrid-review-c02-c07-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // C-02: broadcast channel overflow (Lagged) must still drain remaining events
    let (tx, rx) = tokio::sync::broadcast::channel::<MpvEvent>(2);
    bridge.mpv_rx = Some(rx);
    let _ = tx.send(MpvEvent::PropertyChange {
        name: "speed".into(),
        value: serde_json::json!(1.25),
        userdata: 0,
    });
    let _ = tx.send(MpvEvent::PropertyChange {
        name: "speed".into(),
        value: serde_json::json!(1.5),
        userdata: 0,
    });
    // Overflow capacity=2 so next try_recv hits Lagged(1), followed by speed=2.0
    let _ = tx.send(MpvEvent::PropertyChange {
        name: "speed".into(),
        value: serde_json::json!(2.0),
        userdata: 0,
    });
    assert!(bridge.poll_events());
    assert!(
        (bridge.ui.speed - 2.0).abs() < 1e-6,
        "poll_events must keep draining after TryRecvError::Lagged, got speed={}",
        bridge.ui.speed
    );

    // C-07: stale BurstFinalized arriving while a newer burst is active must not clobber BurstActive
    bridge.start_burst_capture();
    assert!(matches!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::BurstActive { .. }
    ));
    let stale_path = dir.join("stale_burst_1.jpg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&stale_path, b"jpg").unwrap();
    let burst_session = bridge.playback_session_id;
    bridge.handle_async_msg(BridgeAsyncMsg::BurstFinalized {
        session_id: burst_session,
        result: hybrid_mpv_engine::BurstFinalizeResult {
            in_subfolder: false,
            count: 1,
            folder_name: String::new(),
            files: vec![hybrid_mpv_engine::BurstFileEntry {
                file_path: stale_path.clone(),
                file_name: "stale_burst_1.jpg".into(),
            }],
        },
    });
    assert!(
        matches!(
            bridge.ui.recording_indicator,
            RecordingIndicatorMode::BurstActive { .. }
        ),
        "stale BurstFinalized must not overwrite active BurstActive indicator"
    );
    assert!(
        bridge
            .session_screenshots
            .iter()
            .any(|s| s.file_path == stale_path),
        "stale BurstFinalized should still record captured files"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn move_file_with_cross_volume_fallback_preserves_existing_dst_when_src_missing() {
    let dir = std::env::temp_dir().join(format!(
        "hybrid-review-move-preserve-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let missing_src = dir.join("does_not_exist.jpg");
    let existing_dst = dir.join("important_existing.jpg");
    std::fs::write(&existing_dst, b"precious-bytes").unwrap();

    assert!(
        !MediaBridge::move_file_with_cross_volume_fallback(&missing_src, &existing_dst),
        "move with missing source must fail"
    );
    assert_eq!(
        std::fs::read(&existing_dst).unwrap(),
        b"precious-bytes",
        "failed cross-volume fallback must never delete a pre-existing destination file"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn local_file_title_is_not_overwritten_by_mpv_media_title() {
    let dir =
        std::env::temp_dir().join(format!("hybrid-local-title-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    let ep2 = PlaylistItem {
        id: "ep2".to_string(),
        path: "C:\\Videos\\[Judas] Boku no Hero Academia S2 - 02.mkv".to_string(),
        title: "[Judas] Boku no Hero Academia S2 - 02.mkv".to_string(),
        duration: None,
        is_url: false,
        thumbnail: None,
    };
    bridge.load_media_item(&ep2);
    assert_eq!(
        bridge.ui.window_title,
        "[Judas] Boku no Hero Academia S2 - 02.mkv — Hybrid Player"
    );

    // Embedded MKV metadata or stale mpv media-title from episode 00 must NOT overwrite local filename
    bridge.handle_mpv_property(
        "media-title",
        &serde_json::Value::String("My Hero Academia S2 - 00 - Hero Note".to_string()),
    );
    assert_eq!(
        bridge.ui.window_title,
        "[Judas] Boku no Hero Academia S2 - 02.mkv — Hybrid Player"
    );
    assert_eq!(
        bridge.current_title.as_deref(),
        Some("[Judas] Boku no Hero Academia S2 - 02.mkv")
    );

    // Network streams should still accept mpv media-title updates
    let stream = PlaylistItem {
        id: "stream".to_string(),
        path: "https://example.com/live/stream.m3u8".to_string(),
        title: "Network Stream".to_string(),
        duration: None,
        is_url: true,
        thumbnail: None,
    };
    bridge.load_media_item(&stream);
    bridge.handle_mpv_property(
        "media-title",
        &serde_json::Value::String("Live Channel HD".to_string()),
    );
    assert_eq!(bridge.ui.window_title, "Live Channel HD — Hybrid Player");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_screenshot_captured_pre_decodes_latest_rgba_immediately() {
    let dir = std::env::temp_dir().join(format!(
        "hybrid-screenshot-predecode-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    let session_id = bridge.playback_session_id;

    let p1 = dir.join("shot1.png");
    let p2 = dir.join("shot2.png");
    let rgba1 = vec![255, 0, 0, 255];
    let rgba2 = vec![0, 255, 0, 255];

    bridge.handle_async_msg(BridgeAsyncMsg::SingleScreenshotCaptured {
        session_id,
        result: Ok(p1.clone()),
        decoded: Some((1, 1, rgba1.clone())),
    });
    assert_eq!(bridge.ui.carousel_index, 0);
    assert_eq!(
        bridge.resolve_or_request_screenshot_rgba("screenshot:0", 0, false),
        Some((1, 1, rgba1))
    );

    // Second capture must immediately resolve its own pixels (never stale shot1)
    bridge.handle_async_msg(BridgeAsyncMsg::SingleScreenshotCaptured {
        session_id,
        result: Ok(p2.clone()),
        decoded: Some((1, 1, rgba2.clone())),
    });
    assert_eq!(bridge.ui.carousel_index, 1);
    assert_eq!(
        bridge.resolve_or_request_screenshot_rgba("screenshot:1", 1, false),
        Some((1, 1, rgba2))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn smtc_timeline_throttle_respects_interval_duration_jump_and_extremes() {
    let t0 = Instant::now();
    // Initial update always fires.
    assert!(should_update_smtc_timeline(None, -1, -1, 0, 120_000, t0));
    // Steady 24 Hz updates within 1 s are suppressed.
    assert!(!should_update_smtc_timeline(
        Some(t0),
        1_000,
        120_000,
        1_042,
        120_000,
        t0 + Duration::from_millis(42),
    ));
    assert!(!should_update_smtc_timeline(
        Some(t0),
        1_000,
        120_000,
        1_958,
        120_000,
        t0 + Duration::from_millis(958),
    ));
    // Fires once 1 s elapses.
    assert!(should_update_smtc_timeline(
        Some(t0),
        1_000,
        120_000,
        2_000,
        120_000,
        t0 + Duration::from_secs(1),
    ));
    // Fires immediately on duration change.
    assert!(should_update_smtc_timeline(
        Some(t0),
        1_000,
        120_000,
        1_042,
        240_000,
        t0 + Duration::from_millis(42),
    ));
    // Fires immediately on seek jump >= 1500 ms.
    assert!(should_update_smtc_timeline(
        Some(t0),
        10_000,
        120_000,
        11_500,
        120_000,
        t0 + Duration::from_millis(50),
    ));
    assert!(should_update_smtc_timeline(
        Some(t0),
        10_000,
        120_000,
        8_500,
        120_000,
        t0 + Duration::from_millis(50),
    ));
    // Extreme i64 values must not overflow/panic.
    assert!(should_update_smtc_timeline(
        Some(t0),
        -1,
        0,
        i64::MAX,
        i64::MAX,
        t0 + Duration::from_millis(1),
    ));
    assert!(should_update_smtc_timeline(
        Some(t0),
        i64::MAX,
        i64::MAX,
        i64::MIN,
        i64::MAX,
        t0 + Duration::from_millis(1),
    ));
}

#[test]
fn save_db_async_skips_stale_snapshot_after_sync_save_db() {
    let dir = std::env::temp_dir().join(format!("hybrid-save-db-async-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);

    // Hold db_write_lock so save_db_async queues behind us.
    let guard = bridge
        .db_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before_completed = bridge.db_async_completed.load(Ordering::Acquire);
    bridge.db.save_resume_position("C:\\v.mkv", 10.0);
    bridge.save_db_async();
    // Bump generation and write a newer state synchronously once lock is released.
    bridge.db.save_resume_position("C:\\v.mkv", 55.0);
    let newer_gen = bridge.db_save_gen.fetch_add(1, Ordering::AcqRel) + 1;
    hybrid_core::db::save_database_atomic(&bridge.db, &bridge.db_path).unwrap();
    drop(guard);

    // Wait deterministically for the queued async save task to actually finish running.
    let deadline = Instant::now() + Duration::from_secs(2);
    while bridge.db_async_completed.load(Ordering::Acquire) <= before_completed {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for queued save_db_async task to run"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let _guard = bridge
        .db_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert_eq!(bridge.db_save_gen.load(Ordering::Acquire), newer_gen);
    let persisted = hybrid_core::db::load_database(&bridge.db_path);
    assert_eq!(persisted.db.get_resume_position("C:\\v.mkv"), 55.0);
    drop(_guard);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shutdown_for_exit_cancels_in_flight_clip_export_and_removes_partial_output() {
    let dir = std::env::temp_dir().join(format!("hybrid-clip-shutdown-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out_dir = dir.join("clips");
    std::fs::create_dir_all(&out_dir).unwrap();

    let src = dir.join("sample.mp4");
    std::fs::write(&src, b"fake video bytes").unwrap();

    let mock_ffmpeg = dir.join("mock-ffmpeg-slow.cmd");
    std::fs::write(
        &mock_ffmpeg,
        "@echo off\r\nfor %%A in (%*) do set last=%%~A\r\necho partial > \"%last%\"\r\nping -n 30 127.0.0.1 > nul\r\nexit /b 0\r\n",
    )
    .unwrap();

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge.ffmpeg_bin_override = Some(mock_ffmpeg);
    bridge.db.preferences.screenshot_dir = out_dir.to_string_lossy().into_owned();
    bridge.db.preferences.auto_organize_screenshots = false;
    bridge.current_file = Some(src.to_string_lossy().into_owned());
    bridge.ui.current_secs = 2.0;

    bridge.toggle_clip_recording();
    assert!(bridge.clip_start_secs.is_some());
    bridge.ui.current_secs = 6.0;
    bridge.toggle_clip_recording();
    assert!(bridge.active_clip_export.is_some());
    assert_eq!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::ClipSaving
    );

    // Give the mock ffmpeg process a moment to spawn and create its temp output file.
    std::thread::sleep(Duration::from_millis(200));

    // Attempting to start a second clip while the first is still saving must be blocked
    // without clobbering or orphaning the active export.
    let active_id = bridge.active_clip_export.as_ref().unwrap().export_id;
    bridge.toggle_clip_recording();
    assert!(bridge.clip_start_secs.is_none());
    assert_eq!(
        bridge.active_clip_export.as_ref().map(|e| e.export_id),
        Some(active_id)
    );
    assert!(bridge
        .ui
        .toasts
        .iter()
        .any(|t| t.message.contains("finish saving")));

    let started = Instant::now();
    bridge.shutdown_for_exit();
    bridge.poll_events();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "shutdown_for_exit should cancel and drain clip export promptly"
    );
    assert!(bridge.active_clip_export.is_none());
    assert_eq!(
        bridge.ui.recording_indicator,
        RecordingIndicatorMode::Hidden
    );
    assert!(
        !bridge.ui.toasts.iter().any(|t| t.kind == ToastKind::Error),
        "cancelling an in-flight clip on exit must not emit an error toast"
    );
    assert_eq!(
        std::fs::read_dir(&out_dir).unwrap().count(),
        0,
        "shutdown_for_exit must not leave partial clip outputs on disk"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mpv_exit_fullscreen_message_triggers_exit_in_mini_player() {
    let dir =
        std::env::temp_dir().join(format!("hybrid-mpv-exit-fs-mini-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let mut bridge = MediaBridge::new(dir.clone(), rt);
    bridge.ui.mini_player = true;
    bridge.pending_fullscreen_exit = false;

    bridge.handle_mpv_client_message(&["hybrid-exit-fullscreen".to_string()]);
    assert!(
        bridge.pending_fullscreen_exit,
        "hybrid-exit-fullscreen must signal pending_fullscreen_exit while in mini-player"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
