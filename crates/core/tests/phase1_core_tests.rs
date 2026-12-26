use hybrid_core::binary_resolver::{
    is_usable_file, resolve_ffmpeg_binary, resolve_lib_mpv, resolve_mpv_binary,
    resolve_yt_dlp_binary, ResolveOptions,
};
use hybrid_core::db::{
    load_database, normalize_string, sanitize_custom_shortcuts, sanitize_equalizer_bands,
    sanitize_preference, save_database_atomic, Database, Preferences, ALL_PREFERENCE_KEYS,
    HISTORY_LIMIT, MEMORY_MAP_LIMIT, RECENT_FILES_LIMIT, SUBTITLE_DELAY_MAX_MS,
    SUBTITLE_DELAY_MIN_MS,
};
use hybrid_core::equalizer::{
    build_mpv_af_value, generate_filter_string, EqualizerPreset, EqualizerState, EQ_BAND_COUNT,
};
use hybrid_core::media_scanner::{
    is_cloud_placeholder_reparse_tag, is_disallowed_windows_reparse_tag, is_media_extension,
    natural_cmp, resolve_screenshot_subfolder, sanitize_windows_name, scan_folder_for_media,
    strip_bracket_tags, MediaScanError, FOLDER_SCAN_MAX_FILES, IO_REPARSE_TAG_MOUNT_POINT,
    IO_REPARSE_TAG_SYMLINK, MEDIA_EXTENSIONS,
};
use hybrid_core::playlist::{NavigationAction, PlaylistItem, PlaylistState, RepeatMode};
use hybrid_core::shortcuts::{
    format_combo_compact, format_combo_for_display, normalize_combo, ShortcutManager,
    SHORTCUT_CATALOG, SHORTCUT_CATEGORIES, VALID_SCREENSHOT_MOUSE_BUTTONS,
};
use hybrid_core::tracks::{
    clamp_audio_sync_ms, color_with_alpha, compute_subs_dubs_toggle, next_audio_track,
    next_subtitle_track, normalize_subtitle_sync_sec, MediaTrack, SubsDubsMode, SubtitleStyle,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ── Database & Persistence ──────────────────────────────────────────────────

#[test]
fn db_load_missing_returns_default_without_error() {
    let dir = TempDirGuard::new("hybrid-db-missing");
    let db_path = dir.path().join("hybrid-player-db.json");
    let res = load_database(&db_path);
    assert!(res.diagnostic.is_none());
    assert!(res.backup_path.is_none());
    assert_eq!(res.db.preferences, Preferences::default());
    assert!(res.db.history.is_empty());
}

#[test]
fn db_corrupt_json_creates_timestamped_backup_and_returns_defaults() {
    let dir = TempDirGuard::new("hybrid-db-corrupt");
    let db_path = dir.path().join("hybrid-player-db.json");
    fs::write(&db_path, "{ not valid json !!!").unwrap();

    let res = load_database(&db_path);
    assert_eq!(res.db.preferences, Preferences::default());
    assert!(res.diagnostic.is_some());
    let backup_path = res.backup_path.expect("expected corrupt backup file");
    let backup_name = backup_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(backup_name.starts_with("hybrid-player-db.corrupt-"));
    assert!(backup_path.exists());
    assert!(!db_path.exists());
}

#[test]
fn db_atomic_save_and_reload_roundtrip_all_27_preferences_and_caps() {
    let dir = TempDirGuard::new("hybrid-db-atomic");
    let db_path = dir.path().join("hybrid-player-db.json");

    assert_eq!(ALL_PREFERENCE_KEYS.len(), 28);

    let mut db = Database::default();
    let patch = json!({
        "theme": "light",
        "accentColor": "#ff1122",
        "autoResume": false,
        "brandFontEnabled": false,
        "autoOrganizeScreenshots": false,
        "doubleClickFullscreen": false,
        "showUnlockButton": false,
        "volumeBoost": true,
        "volume": 250.0,
        "subFontSize": 100.0,
        "subBgOpacity": 2.0,
        "subFontColor": "#112233",
        "subBgColor": "#445566",
        "equalizerPreset": "rock",
        "equalizerBands": [12.0, 20.0, -20.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        "motionProfile": "showcase",
        "welcomeBackground": "particles",
        "welcomeQuality": "high",
        "screenshotDir": "C:/Shots",
        "screenshotFormat": "webp",
        "seekStep": 10,
        "customShortcuts": { "fullscreen": "KeyG" },
        "screenshotMouseButton": 4,
        "bgOpts_dither": "{\"speed\":0.5}",
        "bgOpts_particles": "{\"count\":40}",
        "bgOpts_faulty": "{\"scale\":1.2}",
        "bgOpts_gridmotion": "{\"zoom\":1.0}",
        "unknownIgnoredKey": "nope"
    });
    db.preferences.apply_patch(patch.as_object().unwrap());

    assert_eq!(db.preferences.theme, "light");
    assert_eq!(db.preferences.accent_color, "#ff1122");
    assert!(!db.preferences.auto_resume);
    assert!(!db.preferences.brand_font_enabled);
    assert!(!db.preferences.auto_organize_screenshots);
    assert!(!db.preferences.double_click_fullscreen);
    assert!(!db.preferences.show_unlock_button);
    assert!(db.preferences.volume_boost);
    assert!((db.preferences.volume - 2.0).abs() < 1e-6);
    assert!((db.preferences.sub_font_size - 96.0).abs() < 1e-6);
    assert!((db.preferences.sub_bg_opacity - 1.0).abs() < 1e-6);
    assert_eq!(db.preferences.sub_font_color, "#112233");
    assert_eq!(db.preferences.sub_bg_color, "#445566");
    assert_eq!(db.preferences.equalizer_preset, "rock");
    assert!((db.preferences.equalizer_bands[1] - 12.0).abs() < 1e-6);
    assert!((db.preferences.equalizer_bands[2] - (-12.0)).abs() < 1e-6);
    assert_eq!(db.preferences.motion_profile, "showcase");
    assert_eq!(db.preferences.welcome_background, "particles");
    assert_eq!(db.preferences.welcome_quality, "high");
    assert_eq!(db.preferences.screenshot_dir, "C:/Shots");
    assert_eq!(db.preferences.screenshot_format, "webp");
    assert_eq!(db.preferences.seek_step, 10);
    assert_eq!(
        db.preferences
            .custom_shortcuts
            .get("fullscreen")
            .map(String::as_str),
        Some("KeyG")
    );
    assert_eq!(db.preferences.screenshot_mouse_button, 4);
    assert_eq!(
        db.preferences.bg_opts_dither.as_deref(),
        Some("{\"speed\":0.5}")
    );

    // Invalid hex color rejected (retains previous valid value)
    assert!(!db.preferences.set("accentColor", &json!("not-a-color")));
    assert_eq!(db.preferences.accent_color, "#ff1122");

    // Bounded history (100), recent_files (50), memory maps (1000)
    for i in 0..120 {
        db.add_history(
            &format!("C:/video_{i}.mkv"),
            Some(&format!("Video {i}")),
            120.0,
        );
    }
    assert_eq!(db.history.len(), HISTORY_LIMIT);
    assert_eq!(db.history[0].path, "C:/video_119.mkv");
    assert_eq!(db.recent_files.len(), RECENT_FILES_LIMIT);
    assert_eq!(db.recent_files[0], "C:/video_119.mkv");

    for i in 0..1050 {
        db.save_resume_position(&format!("k_{i}"), i as f64);
        db.save_speed(&format!("s_{i}"), 1.25);
        db.save_subtitle_delay(&format!("d_{i}"), i as f64 * 1000.0);
    }
    assert_eq!(db.resume_positions.len(), MEMORY_MAP_LIMIT);
    assert!(db.resume_positions.get("k_0").is_none());
    assert_eq!(db.resume_positions.get("k_1049"), Some(&1049.0));
    assert_eq!(db.speed_memory.len(), MEMORY_MAP_LIMIT);
    assert_eq!(db.subtitle_delay_memory.len(), MEMORY_MAP_LIMIT);
    assert_eq!(
        db.subtitle_delay_memory.get("d_1049"),
        Some(&SUBTITLE_DELAY_MAX_MS)
    );
    db.save_subtitle_delay("neg", -9_999_999.0);
    assert_eq!(
        db.subtitle_delay_memory.get("neg"),
        Some(&SUBTITLE_DELAY_MIN_MS)
    );

    save_database_atomic(&db, &db_path).unwrap();
    let loaded = load_database(&db_path);
    assert!(loaded.diagnostic.is_none());
    assert_eq!(loaded.db.preferences.theme, "light");
    assert_eq!(loaded.db.history.len(), HISTORY_LIMIT);
    assert_eq!(loaded.db.recent_files.len(), RECENT_FILES_LIMIT);
    assert_eq!(loaded.db.resume_positions.len(), MEMORY_MAP_LIMIT);
    assert_eq!(loaded.db.resume_positions.get("k_50"), Some(&50.0));
}

// ── Equalizer ───────────────────────────────────────────────────────────────

#[test]
fn equalizer_18_band_positional_syntax_and_zero_reset() {
    let mut eq = EqualizerState::default();
    assert_eq!(eq.bands.len(), EQ_BAND_COUNT);
    assert_eq!(eq.mpv_af_value(), "");

    // Equal +6 dB across all 10 UI bands -> peak attenuation brings every one of 18 FFmpeg bands to 1.00
    eq.bands = [6.0; EQ_BAND_COUNT];
    let af = eq.mpv_af_value();
    assert!(af.starts_with("lavfi=[superequalizer="));
    assert!(!af.contains("g0:"));
    assert!(!af.contains("b0="));
    let inner = af
        .strip_prefix("lavfi=[superequalizer=")
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    let parts: Vec<&str> = inner.split(':').collect();
    assert_eq!(parts.len(), 18);
    for p in parts {
        assert_eq!(p, "1.00");
    }

    // Extreme cuts clamp at 0.25 (10^(-12/20) = 0.251...) -> within [0.05, 20.0]
    let cut_af = generate_filter_string(&[-12.0; 10]);
    assert!(cut_af.starts_with("lavfi=[superequalizer=0.25:"));

    // 9 builtin presets + custom
    assert_eq!(EqualizerPreset::BUILTIN_PRESETS.len(), 9);
    assert!(eq.apply_preset(EqualizerPreset::BassBoost));
    assert_eq!(eq.preset, EqualizerPreset::BassBoost);
    assert_ne!(build_mpv_af_value(&eq.bands), "");
    eq.set_band(0, 3.0);
    assert_eq!(eq.preset, EqualizerPreset::Custom);
    assert!(eq.apply_preset(EqualizerPreset::Flat));
    assert_eq!(build_mpv_af_value(&eq.bands), "");
}

// ── Shortcuts ───────────────────────────────────────────────────────────────

#[test]
fn shortcuts_catalog_53_entries_6_categories_and_rebinding() {
    assert_eq!(SHORTCUT_CATALOG.len(), 53);
    assert_eq!(SHORTCUT_CATEGORIES.len(), 6);
    assert_eq!(VALID_SCREENSHOT_MOUSE_BUTTONS, [-1, 1, 3, 4]);

    let mut mgr = ShortcutManager::default();
    assert_eq!(mgr.screenshot_mouse_button(), 3);
    assert_eq!(mgr.set_screenshot_mouse_button(2), 3); // invalid retains default
    assert_eq!(mgr.set_screenshot_mouse_button(4), 4);

    assert_eq!(mgr.resolve_action("KeyF"), Some("toggle-fullscreen"));
    // Shift+KeyF fallback alias -> toggle-fullscreen
    assert_eq!(mgr.resolve_action("Shift+KeyF"), Some("toggle-fullscreen"));

    // Conflict displaces existing owner
    let outcome = mgr.set_shortcut("screenshot", "Space").unwrap();
    assert_eq!(outcome.displaced_action_id.as_deref(), Some("toggle-play"));
    assert_eq!(mgr.get_binding("toggle-play"), "");
    assert_eq!(mgr.get_binding("screenshot"), "Space");

    // Lock screen only allows unlock-ui, toggle-lock, screenshot, screenshot-png
    assert!(!ShortcutManager::is_action_allowed_when_locked(
        "toggle-play"
    ));
    assert!(ShortcutManager::is_action_allowed_when_locked(
        "toggle-lock"
    ));
    assert!(ShortcutManager::is_action_allowed_when_locked("unlock-ui"));
    assert!(ShortcutManager::is_action_allowed_when_locked("screenshot"));

    // Roundtrip custom overrides
    let overrides = mgr.get_custom_overrides();
    let mut mgr2 = ShortcutManager::default();
    mgr2.apply_custom_shortcuts(&overrides);
    assert_eq!(mgr2.get_binding("screenshot"), "Space");
    assert_eq!(mgr2.get_binding("toggle-play"), "");

    assert_eq!(normalize_combo("Shift+Equal"), "Shift+Equal");
    assert_eq!(format_combo_for_display("Shift+KeyF"), "Shift + F");
    assert_eq!(format_combo_compact("Ctrl+KeyO"), "Ctrl+O");
}

#[test]
fn shortcuts_catalog_matches_tokens_and_metrics_doc() {
    let doc_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/core has crates parent")
        .parent()
        .expect("crates has workspace root parent")
        .join(".rust-migration")
        .join("tokens-and-metrics.md");
    let content = fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", doc_path.display()));

    let expected_count = SHORTCUT_CATALOG.len();
    assert!(
        content.contains(&format!(
            "## 9. Keyboard Shortcuts (`SHORTCUT_CATALOG` — {expected_count} Actions)"
        )),
        "tokens-and-metrics.md Section 9 heading must reflect {expected_count} actions"
    );
    assert!(
        content.contains(&format!(
            "### 9.2 Complete {expected_count}-Entry `SHORTCUT_CATALOG` ({} Categories)",
            SHORTCUT_CATEGORIES.len()
        )),
        "tokens-and-metrics.md Section 9.2 heading must reflect {expected_count} entries and {} categories",
        SHORTCUT_CATEGORIES.len()
    );

    let section = content
        .split("### 9.2 Complete ")
        .nth(1)
        .expect("Section 9.2 must exist in tokens-and-metrics.md");

    let mut rows = Vec::new();
    let mut in_table = false;
    for line in section.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("|---") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        if !trimmed.starts_with('|') {
            break;
        }
        let cols: Vec<&str> = trimmed
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        assert_eq!(
            cols.len(),
            6,
            "unexpected column count in shortcut doc row: {trimmed}"
        );
        let idx: usize = cols[0]
            .parse()
            .unwrap_or_else(|e| panic!("invalid row index '{}': {e}", cols[0]));
        let category = cols[1];
        let id = cols[2].trim_matches('`');
        let action = cols[3].trim_matches('`');
        let label = cols[4];
        let default_combo = if cols[5].contains("empty") {
            ""
        } else {
            cols[5].trim_matches('`')
        };
        rows.push((idx, category, id, action, label, default_combo));
    }

    assert_eq!(
        rows.len(),
        SHORTCUT_CATALOG.len(),
        "tokens-and-metrics.md shortcut table row count ({}) must equal SHORTCUT_CATALOG.len() ({})",
        rows.len(),
        SHORTCUT_CATALOG.len()
    );

    let mut seen_ids = std::collections::HashSet::new();
    for (i, ((idx, category, id, action, label, default_combo), entry)) in
        rows.into_iter().zip(SHORTCUT_CATALOG.iter()).enumerate()
    {
        assert_eq!(idx, i + 1, "shortcut table row numbers must be sequential");
        assert!(
            seen_ids.insert(id),
            "duplicate shortcut id '{id}' in tokens-and-metrics.md"
        );
        assert_eq!(id, entry.id, "shortcut id mismatch at row {idx}");
        assert_eq!(action, entry.action, "shortcut action mismatch for '{id}'");
        assert_eq!(
            category, entry.category,
            "shortcut category mismatch for '{id}'"
        );
        assert_eq!(label, entry.label, "shortcut label mismatch for '{id}'");
        assert_eq!(
            default_combo, entry.default_combo,
            "shortcut default_combo mismatch for '{id}'"
        );
    }
}

// ── Tracks & Playlist ───────────────────────────────────────────────────────

#[test]
fn tracks_sync_clamping_style_and_subs_dubs() {
    assert_eq!(clamp_audio_sync_ms(999_999), 600_000);
    assert_eq!(clamp_audio_sync_ms(-999_999), -600_000);
    assert!((normalize_subtitle_sync_sec(1500.0, false) - 1.5).abs() < 1e-6);
    assert!((normalize_subtitle_sync_sec(250.0, true) - 0.25).abs() < 1e-6);
    assert!((normalize_subtitle_sync_sec(900.0, false) - 600.0).abs() < 1e-6);

    assert_eq!(color_with_alpha("#000000", 0.6), "#99000000");
    assert_eq!(color_with_alpha("#112233", 0.5), "#80112233");
    assert_eq!(color_with_alpha("#ffffff", 0.0), "#00ffffff");
    assert_eq!(color_with_alpha("#abcdef", 1.0), "#ffabcdef");
    assert_eq!(color_with_alpha("#000000", f64::NAN), "#99000000");
    let mut style = SubtitleStyle::default();
    assert!(!style.has_custom_style());
    style.font_size = 40;
    assert!(style.has_custom_style());

    let audio = vec![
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
            title: "English Dub".into(),
            selected: false,
            external: false,
        },
    ];
    let subs = vec![
        MediaTrack {
            id: 10,
            lang: "en".into(),
            title: "English Signs & Songs".into(),
            selected: false,
            external: false,
        },
        MediaTrack {
            id: 11,
            lang: "en".into(),
            title: "English Full".into(),
            selected: false,
            external: false,
        },
    ];
    let dubs = compute_subs_dubs_toggle(&audio, &subs, Some(1)).unwrap();
    assert_eq!(dubs.mode, SubsDubsMode::Dubs);
    assert_eq!(dubs.audio_track_id, Some(2));
    assert_eq!(dubs.subtitle_track_id, Some(10));
    assert!(dubs.subtitle_visible);

    let back_to_subs = compute_subs_dubs_toggle(&audio, &subs, Some(2)).unwrap();
    assert_eq!(back_to_subs.mode, SubsDubsMode::Subs);
    assert_eq!(back_to_subs.audio_track_id, Some(1));
    assert_eq!(back_to_subs.subtitle_track_id, Some(11));

    assert_eq!(next_audio_track(&audio, Some(1)).unwrap().id, 2);
    assert_eq!(next_subtitle_track(&subs, Some(10)).unwrap().id, 11);
    assert!(next_subtitle_track(&subs, Some(11)).is_none());
}

#[test]
fn playlist_filters_subs_shuffles_without_repeat_and_restarts_previous() {
    let mut pl = PlaylistState::new();
    let first = pl.add_paths([
        ("C:/vids/ep1.mkv".to_string(), false),
        ("C:/vids/ep1.srt".to_string(), false),
        ("C:/vids/ep2.mkv".to_string(), false),
        ("C:/vids/ep3.mkv".to_string(), false),
    ]);
    assert_eq!(first, Some(0));
    assert_eq!(pl.items.len(), 3);
    pl.set_current_index(0);

    // >3s restarts current; <=3s at index 0 with RepeatMode::None also restarts/seeks to 0 without reload
    assert_eq!(pl.play_previous(4.5), NavigationAction::RestartCurrent);
    assert_eq!(pl.play_previous(1.0), NavigationAction::RestartCurrent);

    pl.set_shuffle(true);
    let mut visited = vec![0usize];
    for _ in 0..2 {
        match pl.play_next(true) {
            NavigationAction::PlayIndex(idx) => visited.push(idx),
            other => panic!("expected PlayIndex, got {other:?}"),
        }
    }
    visited.sort();
    assert_eq!(visited, vec![0, 1, 2]);
    // With repeat::None, exhaustion clears the shuffle cycle and ends playback;
    // the next request starts a fresh cycle (oracle playlist.js:282-286).
    assert_eq!(pl.play_next(true), NavigationAction::None);
    match pl.play_next(false) {
        NavigationAction::PlayIndex(idx) => assert!(idx < 3),
        other => panic!("expected fresh shuffle cycle, got {other:?}"),
    }

    pl.repeat = RepeatMode::One;
    let cur = pl.current_index as usize;
    assert_eq!(pl.play_next(true), NavigationAction::PlayIndex(cur));

    for i in 0..85 {
        pl.add_item(PlaylistItem::from_path(
            format!("C:/vids/extra_{i}.mp4"),
            false,
        ));
    }
    assert!(pl.should_virtualize());
}

#[test]
fn playlist_manual_next_at_end_stops_except_for_repeat_all() {
    let mut pl = PlaylistState::new();
    pl.add_paths([
        ("C:/vids/ep1.mkv".to_string(), false),
        ("C:/vids/ep2.mkv".to_string(), false),
    ]);
    pl.set_current_index(0);

    // Repeat-one only repeats during automatic advancement; manual Next still advances.
    pl.repeat = RepeatMode::One;
    assert_eq!(pl.play_next(false), NavigationAction::PlayIndex(1));
    assert_eq!(pl.play_next(false), NavigationAction::None);
    assert_eq!(pl.current_index, 1);
    assert_eq!(pl.play_next(true), NavigationAction::PlayIndex(1));

    pl.repeat = RepeatMode::All;
    assert_eq!(pl.play_next(false), NavigationAction::PlayIndex(0));
    pl.set_current_index(1);
    assert_eq!(pl.play_next(true), NavigationAction::PlayIndex(0));

    pl.repeat = RepeatMode::None;
    pl.set_current_index(1);
    assert_eq!(pl.play_next(false), NavigationAction::None);
    assert_eq!(pl.current_index, 1);
    assert_eq!(pl.play_next(true), NavigationAction::None);
}

#[test]
fn playlist_add_paths_dedups_only_within_batch_and_allows_queue_duplicates() {
    let mut pl = PlaylistState::new();
    let first = pl.add_paths([
        ("C:/vids/ignored.srt".to_string(), false),
        ("C:/vids/ep1.mkv".to_string(), false),
        ("C:/vids/ep1.mkv".to_string(), false),
        ("C:/vids/ep2.mkv".to_string(), false),
    ]);
    assert_eq!(first, Some(0));
    assert_eq!(pl.items.len(), 2);

    // Existing queue entries do not suppress appends; return the newly added index.
    let first = pl.add_paths([
        ("C:/vids/ep1.mkv".to_string(), false),
        ("C:/vids/ep3.mkv".to_string(), false),
        ("C:/vids/ep3.mkv".to_string(), false),
    ]);
    assert_eq!(first, Some(2));
    let paths: Vec<&str> = pl.items.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "C:/vids/ep1.mkv",
            "C:/vids/ep2.mkv",
            "C:/vids/ep1.mkv",
            "C:/vids/ep3.mkv",
        ]
    );

    let duplicate = PlaylistItem::from_path("C:/vids/ep1.mkv", false);
    assert_eq!(pl.add_item(duplicate), Some(4));
    assert_eq!(pl.items.len(), 5);
    assert_eq!(pl.items[4].path, "C:/vids/ep1.mkv");
    assert_eq!(
        pl.add_item(PlaylistItem::from_path("C:/vids/ignored.srt", false)),
        None
    );
    assert_eq!(pl.items.len(), 5);
}

// ── Media Scanner & Folder Resolver ─────────────────────────────────────────

#[test]
fn media_scanner_extensions_unc_natural_sort_and_limits() {
    assert_eq!(MEDIA_EXTENSIONS.len(), 30);
    assert!(is_media_extension(Path::new("movie.MKV")));
    assert!(!is_media_extension(Path::new("notes.txt")));

    let err = scan_folder_for_media(Path::new(r"\\server\share\media")).unwrap_err();
    assert!(matches!(err, MediaScanError::UncPathRejected(_)));
    let err2 = scan_folder_for_media(Path::new("//server/share")).unwrap_err();
    assert!(matches!(err2, MediaScanError::UncPathRejected(_)));

    let dir = TempDirGuard::new("hybrid-scan");
    let sub = dir.path().join("Season 1");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("ep10.mkv"), b"x").unwrap();
    fs::write(sub.join("ep2.mkv"), b"x").unwrap();
    fs::write(sub.join("ep1.mkv"), b"x").unwrap();
    fs::write(sub.join("ep1.srt"), b"x").unwrap();

    let stats = scan_folder_for_media(dir.path()).unwrap();
    assert_eq!(stats.files.len(), 3);
    let names: Vec<String> = stats
        .files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["ep1.mkv", "ep2.mkv", "ep10.mkv"]);
    assert!(!stats.hit_file_limit);
    assert_eq!(FOLDER_SCAN_MAX_FILES, 2000);
    assert!(natural_cmp("ep2", "ep10").is_lt());
}

#[test]
fn media_folder_resolver_all_8_scenarios_plus_dos_reserved() {
    // Scenario 1
    let w = resolve_screenshot_subfolder(r"E:\vid\mob psycho 100 season 1 episode 2.mkv", "");
    let c = resolve_screenshot_subfolder(r"E:\vid\mob psycho 100 S01E03.mkv", "");
    assert_eq!(w, PathBuf::from("Mob Psycho 100").join("Season 1"));
    assert_eq!(w, c);

    // Scenario 2
    assert_eq!(
        resolve_screenshot_subfolder(
            r"E:\vid\[Judas] Mob Psycho 100 (Season 3) [1080p]\[Judas] Mob Psycho 100 - S03E01v2.mkv",
            ""
        ),
        PathBuf::from("Mob Psycho 100").join("Season 3")
    );
    assert_eq!(
        resolve_screenshot_subfolder(
            r"C:\Downloads\[SubsPlease] Mob Psycho 100 - S03E01 (1080p) [A1B2C3D4].mkv",
            ""
        ),
        PathBuf::from("Mob Psycho 100").join("Season 3")
    );

    // Scenario 3
    assert_eq!(
        resolve_screenshot_subfolder(r"E:\vid\Mob Psycho 100 III - 01.mkv", ""),
        PathBuf::from("Mob Psycho 100").join("Season 3")
    );
    assert_eq!(
        resolve_screenshot_subfolder(r"E:\vid\Mob Psycho 100 II - 05.mkv", ""),
        PathBuf::from("Mob Psycho 100").join("Season 2")
    );

    // Scenario 4
    assert_eq!(
        resolve_screenshot_subfolder(
            r"E:\vid\[Judas] Mob Psycho 100 - Consultation Office [OVA].mkv",
            ""
        ),
        PathBuf::from("Mob Psycho 100").join("Specials")
    );

    // Scenario 5
    assert_eq!(
        resolve_screenshot_subfolder(r"D:\Torrents\Mob.Psycho.100.S02E05.1080p.mkv", ""),
        PathBuf::from("Mob Psycho 100").join("Season 2")
    );

    // Scenario 6
    assert_eq!(
        resolve_screenshot_subfolder(r"E:\Movies\Inception (2010).mp4", ""),
        PathBuf::from("Inception (2010)")
    );
    assert_eq!(
        resolve_screenshot_subfolder(r"C:\Users\User\Videos\VID_20260902_142030.mp4", ""),
        PathBuf::new()
    );

    // Scenario 7
    assert_eq!(
        resolve_screenshot_subfolder(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "YOASOBI「Idol」| Official MV / 4K"
        ),
        PathBuf::from("YouTube").join("YOASOBI「Idol」 - Official MV - 4K")
    );

    // Scenario 8
    assert_eq!(
        resolve_screenshot_subfolder(
            "https://www.youtube.com/watch?v=trailer123",
            "Mob Psycho 100 Season 3 - Official Trailer | Crunchyroll"
        ),
        PathBuf::from("Mob Psycho 100").join("Trailers")
    );

    // DOS reserved device names & bracket stripping
    assert_eq!(sanitize_windows_name("CON"), "CON_");
    assert_eq!(sanitize_windows_name("com9"), "com9_");
    assert_eq!(sanitize_windows_name("LPT1"), "LPT1_");
    assert_eq!(sanitize_windows_name("nul"), "nul_");
    assert_eq!(sanitize_windows_name("CON.txt"), "CON_.txt");
    assert_eq!(sanitize_windows_name("nul .tar.gz"), "nul_.tar.gz");
    // Trailing characters exposed by the 80-char cap must be trimmed too.
    let long_space = format!("{} ", "a".repeat(79));
    assert_eq!(sanitize_windows_name(&long_space), "a".repeat(79));
    let long_dot = format!("{}.", "b".repeat(79));
    assert_eq!(sanitize_windows_name(&long_dot), "b".repeat(79));
    assert_eq!(sanitize_windows_name("."), "");
    assert_eq!(sanitize_windows_name(".."), "");
    assert_eq!(sanitize_windows_name("   "), "");
    assert_eq!(sanitize_windows_name(" - "), "");
    assert_eq!(
        strip_bracket_tags("[Judas] Inception (2010) [1080p] (x265)"),
        "Inception (2010)"
    );
}

// ── Binary Resolver (ported from binary-resolver.spec.js) ───────────────────

#[test]
fn binary_resolver_prefers_bundled_ffmpeg_without_path_lookup() {
    let dir = TempDirGuard::new("hybrid-binary-test-");
    let resources_dir = dir.path().join("resources");
    let exec_dir = dir.path().join("exec");
    let app_dir = dir.path().join("app").join("src").join("main");
    let bin_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let bundled = resources_dir.join("ffmpeg").join(bin_name);

    fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    fs::create_dir_all(&exec_dir).unwrap();
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(&bundled, b"").unwrap();

    let exec_path = exec_dir.join(if cfg!(windows) { "app.exe" } else { "app" });
    let found = resolve_ffmpeg_binary(
        Some(&resources_dir),
        Some(&exec_path),
        Some(&app_dir),
        ResolveOptions {
            allow_path_lookup: false,
        },
    );
    assert_eq!(found.as_deref(), Some(bundled.as_path()));
}

#[test]
fn binary_resolver_resolves_ffmpeg_static_in_dev_without_path_lookup() {
    let dir = TempDirGuard::new("hybrid-binary-test-");
    let resources_dir = dir.path().join("resources");
    let exec_dir = dir.path().join("exec");
    let app_dir = dir.path().join("app").join("src").join("main");
    let project_root = dir.path().join("app");
    let bin_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let static_bin = project_root
        .join("node_modules")
        .join("ffmpeg-static")
        .join(bin_name);

    fs::create_dir_all(&resources_dir).unwrap();
    fs::create_dir_all(&exec_dir).unwrap();
    fs::create_dir_all(static_bin.parent().unwrap()).unwrap();
    fs::write(&static_bin, b"").unwrap();

    let exec_path = exec_dir.join(if cfg!(windows) { "app.exe" } else { "app" });
    let found = resolve_ffmpeg_binary(
        Some(&resources_dir),
        Some(&exec_path),
        Some(&app_dir),
        ResolveOptions {
            allow_path_lookup: false,
        },
    );
    assert_eq!(
        fs::canonicalize(found.unwrap()).unwrap(),
        fs::canonicalize(static_bin).unwrap()
    );
}

#[test]
fn binary_resolver_ytdlp_prefers_user_data_bin_and_enforces_size_guard() {
    let dir = TempDirGuard::new("hybrid-real-size");
    let user_data = dir.path().join("userData");
    let resources_dir = dir.path().join("resources");
    let exec_path = dir.path().join("exec").join("app.exe");
    let app_dir = dir.path().join("app").join("src").join("main");

    let bin_name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let ud_ytdlp = user_data.join("bin").join(bin_name);
    let res_ytdlp = resources_dir.join("mpv").join(bin_name);
    fs::create_dir_all(ud_ytdlp.parent().unwrap()).unwrap();
    fs::create_dir_all(res_ytdlp.parent().unwrap()).unwrap();
    fs::create_dir_all(exec_path.parent().unwrap()).unwrap();
    fs::create_dir_all(&app_dir).unwrap();

    fs::write(&ud_ytdlp, b"tiny").unwrap();
    assert!(!is_usable_file(&ud_ytdlp));
    fs::write(&res_ytdlp, vec![b'x'; 2048]).unwrap();
    let fallback = resolve_yt_dlp_binary(
        Some(&user_data),
        Some(&resources_dir),
        Some(&exec_path),
        Some(&app_dir),
        ResolveOptions {
            allow_path_lookup: false,
        },
    );
    assert_eq!(fallback.as_deref(), Some(res_ytdlp.as_path()));

    fs::write(&ud_ytdlp, vec![b'y'; 2048]).unwrap();
    let preferred = resolve_yt_dlp_binary(
        Some(&user_data),
        Some(&resources_dir),
        Some(&exec_path),
        Some(&app_dir),
        ResolveOptions {
            allow_path_lookup: false,
        },
    );
    assert_eq!(preferred.as_deref(), Some(ud_ytdlp.as_path()));

    let libmpv_name = if cfg!(windows) {
        "libmpv-2.dll"
    } else {
        "libmpv.so"
    };
    let libmpv_path = resources_dir.join("mpv").join(libmpv_name);
    fs::write(&libmpv_path, vec![b'z'; 2048]).unwrap();
    assert_eq!(
        resolve_lib_mpv(Some(&resources_dir), Some(&exec_path), Some(&app_dir)).as_deref(),
        Some(libmpv_path.as_path())
    );
    let _ = resolve_mpv_binary(
        Some(&resources_dir),
        Some(&exec_path),
        Some(&app_dir),
        ResolveOptions {
            allow_path_lookup: false,
        },
    );
}

#[test]
fn binary_resolver_from_env_and_repo_root_app_dir() {
    use hybrid_core::binary_resolver::BinarySearchPaths;

    let search = BinarySearchPaths::from_env();
    assert!(
        search.exec_path.is_some(),
        "expected BinarySearchPaths::from_env() to populate exec_path"
    );
    let legacy_main = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("hybrid-player")
        .join("src")
        .join("main");
    if legacy_main.exists() {
        assert!(
            search.app_dir.is_some(),
            "expected BinarySearchPaths::from_env() to locate hybrid-player/src/main when present"
        );
    }

    let dir = TempDirGuard::new("hybrid-binary-test-repo-root");
    let repo_root = dir.path();
    let hybrid_dir = repo_root.join("hybrid-player");
    let libmpv_name = if cfg!(windows) {
        "libmpv-2.dll"
    } else {
        "libmpv.so"
    };
    let dll = hybrid_dir.join("mpv").join(libmpv_name);
    fs::create_dir_all(dll.parent().unwrap()).unwrap();
    fs::write(&dll, vec![1u8; 2048]).unwrap();

    let resolved = resolve_lib_mpv(None, None, Some(repo_root));
    assert_eq!(resolved.as_deref(), Some(dll.as_path()));
}

#[test]
fn youtube_resume_history_and_memory_keys_canonicalized() {
    let mut db = Database::default();
    let watch_base = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
    let watch_playlist = "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL12345&index=3&t=42s";
    let short_url = "https://youtu.be/dQw4w9WgXcQ?si=tracking123&t=99";
    let ytdl_url = "ytdl://dQw4w9WgXcQ";

    assert!(db.save_resume_position(watch_playlist, 123.5));
    assert_eq!(db.get_resume_position(watch_base), 123.5);
    assert_eq!(db.get_resume_position(short_url), 123.5);
    assert_eq!(db.get_resume_position(ytdl_url), 123.5);
    assert_eq!(db.resume_positions.len(), 1);

    assert!(db.save_speed(short_url, 1.5));
    assert_eq!(db.get_speed(watch_playlist), Some(1.5));

    assert!(db.save_subtitle_delay(watch_playlist, -250.0));
    assert_eq!(db.get_subtitle_delay(short_url), -250.0);

    assert!(db.add_history(watch_playlist, Some("First"), 212.0));
    assert!(db.add_history(short_url, Some("Second"), 212.0));
    assert_eq!(db.history.len(), 1);
    assert_eq!(db.history[0].path, watch_base);
    assert_eq!(db.history[0].name, "Second");

    assert!(db.clear_resume_position(short_url));
    assert_eq!(db.get_resume_position(watch_base), 0.0);
}

#[test]
fn non_ascii_paths_straddling_byte_seven_do_not_panic_in_db() {
    use hybrid_core::db::normalize_youtube_watch_key;

    // `C:\動画\a.mp4`: byte 7 lands inside the 3-byte UTF-8 sequence for '画'
    let path = r"C:\動画\a.mp4";
    assert!(!path.is_char_boundary(7));
    assert_eq!(normalize_youtube_watch_key(path), None);

    let mut db = Database::default();
    assert!(db.save_resume_position(path, 42.0));
    assert_eq!(db.get_resume_position(path), 42.0);
    assert!(db.add_history(path, None, 100.0));
    assert_eq!(db.history[0].path, path);
}

#[test]
fn bounded_memory_map_preserves_lru_order_across_save_and_reload() {
    let dir = TempDirGuard::new("hybrid-db-lru-order");
    let db_path = dir.path().join("hybrid-player-db.json");

    let mut db = Database::default();
    // Insert in non-alphabetical order so lexicographical sorting would reorder them
    let keys = ["z_oldest.mp4", "a_middle.mp4", "m_newest.mp4"];
    for (idx, k) in keys.iter().enumerate() {
        db.save_resume_position(k, (idx as f64 + 1.0) * 10.0);
    }
    save_database_atomic(&db, &db_path).unwrap();

    let reloaded = load_database(&db_path).db;
    let reloaded_keys: Vec<&str> = reloaded.resume_positions.iter().map(|(k, _)| k).collect();
    assert_eq!(reloaded_keys, keys);
}

#[cfg(windows)]
#[test]
fn media_scanner_rejects_windows_ntfs_directory_junction() {
    let dir = TempDirGuard::new("hybrid-junction-test");
    let target = dir.path().join("target_media");
    let scan_root = dir.path().join("scan_root");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&scan_root).unwrap();
    fs::write(target.join("hidden.mp4"), b"dummy").unwrap();
    fs::write(scan_root.join("visible.mp4"), b"dummy").unwrap();

    let junction = scan_root.join("linked_dir");
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &junction.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .status()
        .expect("spawn mklink /J");
    assert!(status.success(), "mklink /J must succeed in temp dir");

    // Direct scan on junction root must be rejected (not followed)
    assert!(
        matches!(
            scan_folder_for_media(&junction),
            Err(MediaScanError::InvalidRoot(_))
        ),
        "NTFS junction root must be rejected"
    );

    // Parent scan must skip the NTFS junction child and only yield `visible.mp4`
    let stats = scan_folder_for_media(&scan_root).unwrap();
    assert_eq!(stats.files.len(), 1);
    assert!(stats.files[0].ends_with("visible.mp4"));

    // Clean up junction cleanly before TempDirGuard drops
    let _ = fs::remove_dir(&junction);
}

#[test]
fn media_scanner_classifies_windows_reparse_tags_for_onedrive_and_junctions() {
    // NTFS junctions, symlinks, other name surrogates, DFS/NFS network links, and zero/unknown must be rejected
    assert!(is_disallowed_windows_reparse_tag(
        IO_REPARSE_TAG_MOUNT_POINT
    ));
    assert!(is_disallowed_windows_reparse_tag(IO_REPARSE_TAG_SYMLINK));
    assert!(is_disallowed_windows_reparse_tag(0xA000_001D)); // IO_REPARSE_TAG_LX_SYMLINK
    assert!(is_disallowed_windows_reparse_tag(0x2000_1234)); // custom name surrogate
    assert!(is_disallowed_windows_reparse_tag(0x8000_000A)); // IO_REPARSE_TAG_DFS
    assert!(is_disallowed_windows_reparse_tag(0x8000_0012)); // IO_REPARSE_TAG_DFSR
    assert!(is_disallowed_windows_reparse_tag(0x8000_0014)); // IO_REPARSE_TAG_NFS
    assert!(is_disallowed_windows_reparse_tag(0));

    // Name-surrogate bit combined with cloud low bits must NOT be misclassified as a safe cloud placeholder
    assert!(!is_cloud_placeholder_reparse_tag(0xB000_001A));
    assert!(is_disallowed_windows_reparse_tag(0xB000_001A));

    // All 16 OneDrive Files On-Demand cloud placeholder tags (IO_REPARSE_TAG_CLOUD..CLOUD_F) must be allowed
    for variant in 0u32..=0xF {
        let tag = 0x9000_001A | (variant << 12);
        assert!(
            is_cloud_placeholder_reparse_tag(tag),
            "expected cloud placeholder tag for 0x{tag:08X}"
        );
        assert!(
            !is_disallowed_windows_reparse_tag(tag),
            "OneDrive cloud placeholder tag 0x{tag:08X} must not be rejected"
        );
    }

    // Benign non-surrogate storage filters (WOF CompactOS / NTFS Dedup) must also remain allowed
    assert!(!is_cloud_placeholder_reparse_tag(0x8000_0017));
    assert!(!is_disallowed_windows_reparse_tag(0x8000_0017)); // IO_REPARSE_TAG_WOF
    assert!(!is_disallowed_windows_reparse_tag(0x8000_0013)); // IO_REPARSE_TAG_DEDUP
}

#[test]
fn preference_sanitizer_emulates_js_coercion_and_utf16_lengths() {
    // `clampNumber` uses `Number(value)`: null/[]/"" coerce to 0, {} to NaN.
    for nullish in [json!(null), json!([]), json!("")] {
        assert_eq!(
            sanitize_preference("subFontSize", &nullish),
            Some(json!(12.0))
        );
        assert_eq!(
            sanitize_preference("subBgOpacity", &nullish),
            Some(json!(0.0))
        );
    }
    assert_eq!(
        sanitize_preference("subFontSize", &json!({})),
        Some(json!(28.0))
    );
    assert_eq!(
        sanitize_preference("subBgOpacity", &json!({})),
        Some(json!(0.6))
    );
    assert_eq!(
        sanitize_preference("subFontSize", &json!("48")),
        Some(json!(48.0))
    );
    assert_eq!(
        sanitize_preference("seekStep", &json!("0x0a")),
        Some(json!(10))
    );
    assert_eq!(sanitize_preference("seekStep", &json!(null)), None);
    assert_eq!(
        sanitize_preference("screenshotMouseButton", &json!(true)),
        Some(json!(1))
    );
    assert_eq!(
        sanitize_preference("screenshotMouseButton", &json!("-1")),
        Some(json!(-1))
    );
    assert_eq!(
        sanitize_preference("screenshotFormat", &json!(["JPEG"])),
        Some(json!("jpg"))
    );
    assert_eq!(sanitize_preference("screenshotFormat", &json!(null)), None);

    // `!!value` boolean coercion.
    assert_eq!(
        sanitize_preference("volumeBoost", &json!([])),
        Some(json!(true))
    );
    assert_eq!(
        sanitize_preference("volumeBoost", &json!(0)),
        Some(json!(false))
    );
    assert_eq!(
        sanitize_preference("volumeBoost", &json!("0")),
        Some(json!(true))
    );

    assert_eq!(
        sanitize_equalizer_bands(&json!([null, "3", [], "x", true])),
        Some(vec![0.0, 3.0, 0.0, 0.0, 1.0])
    );

    // JS string `.length` counts UTF-16 code units, not Unicode scalars.
    let emoji = "\u{1F600}";
    assert!(normalize_string(&emoji.repeat(40), 80, true).is_some());
    assert_eq!(normalize_string(&emoji.repeat(41), 80, true), None);
    assert_eq!(
        normalize_string(&"a".repeat(80), 80, true).map(|s| s.len()),
        Some(80)
    );
    assert_eq!(normalize_string(&"a".repeat(81), 80, true), None);

    let shortcut_obj = json!({
        "fullscreen": emoji.repeat(40),
        emoji.repeat(40): "KeyG",
        emoji.repeat(41): "KeyH",
        "badBinding": emoji.repeat(41),
    });
    let shortcuts = sanitize_custom_shortcuts(&shortcut_obj).unwrap();
    assert_eq!(shortcuts.len(), 2);
    assert_eq!(
        shortcuts.get("fullscreen").map(String::as_str),
        Some(emoji.repeat(40).as_str())
    );
    assert_eq!(
        shortcuts.get(emoji.repeat(40).as_str()).map(String::as_str),
        Some("KeyG")
    );
}

#[test]
fn playlist_filter_title_only_and_shuffle_repeat_edges() {
    let mut pl = PlaylistState::new();
    let mut title_only = PlaylistItem::from_path("C:/vids/needle.mp4", false);
    title_only.title = "Other Name".to_string();
    let mut path_only = PlaylistItem::from_path("C:/vids/other.mp4", false);
    path_only.title = "Needle In Title".to_string();
    pl.add_item(title_only);
    pl.add_item(path_only);
    pl.search_query = "needle".to_string();
    assert_eq!(pl.filtered_indices(), vec![1]);
    pl.search_query = "needle.mp4".to_string();
    assert!(pl.filtered_indices().is_empty());

    // Single-item shuffle with no current index still starts the sole item.
    let mut single = PlaylistState::new();
    single.add_item(PlaylistItem::from_path("C:/vids/one.mp4", false));
    single.set_shuffle(true);
    assert_eq!(single.play_next(false), NavigationAction::PlayIndex(0));
    assert_eq!(single.play_next(false), NavigationAction::None);

    // Shuffle exhaustion clears the cycle; repeat-all picks a fresh random index.
    let mut all = PlaylistState::new();
    all.add_paths([
        ("C:/vids/a.mp4".to_string(), false),
        ("C:/vids/b.mp4".to_string(), false),
        ("C:/vids/c.mp4".to_string(), false),
    ]);
    all.set_current_index(0);
    all.set_shuffle(true);
    all.repeat = RepeatMode::All;
    for _ in 0..2 {
        assert!(matches!(
            all.play_next(false),
            NavigationAction::PlayIndex(_)
        ));
    }
    match all.play_next(false) {
        NavigationAction::PlayIndex(idx) => assert!(idx < 3),
        other => panic!("repeat-all shuffle should start a new cycle, got {other:?}"),
    }

    // Repeat-one repeats only on auto-advance; manual advance at shuffle exhaustion stops.
    all.repeat = RepeatMode::One;
    let current = all.current_index as usize;
    assert_eq!(all.play_next(true), NavigationAction::PlayIndex(current));
    let mut one = PlaylistState::new();
    one.add_paths([
        ("C:/vids/a.mp4".to_string(), false),
        ("C:/vids/b.mp4".to_string(), false),
    ]);
    one.set_current_index(0);
    one.set_shuffle(true);
    one.repeat = RepeatMode::One;
    assert!(matches!(
        one.play_next(false),
        NavigationAction::PlayIndex(_)
    ));
    assert_eq!(one.play_next(false), NavigationAction::None);
    assert!(matches!(
        one.play_next(false),
        NavigationAction::PlayIndex(_)
    ));
}

#[test]
fn audit_core_fixes_regression_suite() {
    // F-32: bare modifier names must be rejected by normalize_combo
    for bad in [
        "Ctrl",
        "Shift",
        "Alt",
        "Meta",
        "Control",
        "Ctrl+Shift",
        "Alt+Meta",
    ] {
        assert_eq!(
            normalize_combo(bad),
            "",
            "bare modifier should be rejected: {bad}"
        );
    }
    assert_eq!(normalize_combo("Ctrl+KeyK"), "Ctrl+KeyK");

    // F-51: js_string_to_number via sanitize_preference rejects "+inf" / "-inf" / "+NaN"
    let mut prefs = hybrid_core::db::Preferences::default();
    assert!(prefs.set("subFontSize", &serde_json::json!("+inf")));
    assert_eq!(prefs.sub_font_size, 28.0);
    assert!(prefs.set("subFontSize", &serde_json::json!("-inf")));
    assert_eq!(prefs.sub_font_size, 28.0);
    assert!(prefs.set("subFontSize", &serde_json::json!("+NaN")));
    assert_eq!(prefs.sub_font_size, 28.0);

    // F-13: playlistWidthPx preference persists and clamps
    assert!(prefs.set("playlistWidthPx", &serde_json::json!(420.0)));
    assert_eq!(prefs.playlist_width_px, Some(420.0));
    assert!(prefs.set("playlistWidthPx", &serde_json::json!(9999.0)));
    assert_eq!(prefs.playlist_width_px, Some(640.0));
    assert!(!prefs.set("playlistWidthPx", &serde_json::json!("not-a-number")));

    // F-28: Unicode search, shuffle RepeatAll never immediately repeats current, shuffle play_previous uses history, remove preserves current in played_shuffle_indices
    let mut pl = PlaylistState::new();
    pl.add_paths([
        ("C:/vids/Café.mp4".to_string(), false),
        ("C:/vids/Über.mp4".to_string(), false),
        ("C:/vids/Alpha.mp4".to_string(), false),
    ]);
    pl.search_query = "über".to_string();
    assert_eq!(pl.filtered_indices(), vec![1]);
    pl.search_query.clear();

    pl.set_current_index(0);
    pl.set_shuffle(true);
    pl.repeat = RepeatMode::All;
    let mut prev = 0usize;
    for _ in 0..20 {
        let NavigationAction::PlayIndex(next) = pl.play_next(false) else {
            panic!("expected PlayIndex in RepeatAll shuffle");
        };
        assert_ne!(
            next, prev,
            "RepeatAll shuffle should not immediately repeat current_index"
        );
        prev = next;
    }
    let before_prev = pl.current_index as usize;
    let NavigationAction::PlayIndex(went_back) = pl.play_previous(0.5) else {
        panic!("expected PlayIndex from shuffle history");
    };
    assert_ne!(went_back, before_prev);

    // remove keeps current_index marked as played in shuffle mode
    let mut pl2 = PlaylistState::new();
    pl2.add_paths([
        ("C:/vids/0.mp4".to_string(), false),
        ("C:/vids/1.mp4".to_string(), false),
        ("C:/vids/2.mp4".to_string(), false),
    ]);
    pl2.set_current_index(1);
    pl2.set_shuffle(true);
    pl2.remove(0); // current_index shifts from 1 -> 0
    assert_eq!(pl2.current_index, 0);
    assert_eq!(pl2.play_next(false), NavigationAction::PlayIndex(1));

    // F-50: rtmps:// and srt:// treated as stream URLs in resolve_screenshot_subfolder
    let rtmps_sub = hybrid_core::media_scanner::resolve_screenshot_subfolder(
        "rtmps://live.example.com/app/key",
        "My Stream",
    );
    assert_eq!(rtmps_sub, PathBuf::from("YouTube").join("My Stream"));
    let srt_sub = hybrid_core::media_scanner::resolve_screenshot_subfolder(
        "srt://ingest.example.com:9000",
        "",
    );
    assert_eq!(srt_sub, PathBuf::from("Streams"));

    // F-15: fast classification avoids DNS for hostnames and flags literal private IPs
    use hybrid_core::network::{classify_network_url_fast, NetworkUrlClassification};
    assert_eq!(
        classify_network_url_fast("http://127.0.0.1/test"),
        NetworkUrlClassification::Private
    );
    assert_eq!(
        classify_network_url_fast("https://8.8.8.8/test"),
        NetworkUrlClassification::NotNetworkOrPublic
    );
    assert_eq!(
        classify_network_url_fast("https://www.youtube.com/watch?v=abc"),
        NetworkUrlClassification::NeedsDnsLookup
    );
}

#[test]
fn audit_core_regressions_shuffle_history_windows_controls_and_pref_schema() {
    use hybrid_core::db::{sanitize_background_options, Preferences, ALL_PREFERENCE_KEYS};
    use hybrid_core::media_scanner::sanitize_windows_name;
    use hybrid_core::playlist::{NavigationAction, PlaylistState};
    use serde_json::json;

    // AUD-19: reorder() remaps shuffle_history and clear() empties shuffle_history
    let mut pl = PlaylistState::new();
    pl.add_paths([
        ("a.mp4".to_string(), false),
        ("b.mp4".to_string(), false),
        ("c.mp4".to_string(), false),
    ]);
    pl.set_current_index(0);
    pl.set_shuffle(true);
    let next = pl.play_next(false);
    let current_after_next = match next {
        NavigationAction::PlayIndex(idx) => idx,
        other => panic!("expected PlayIndex, got {other:?}"),
    };
    assert_ne!(current_after_next, 0);
    // Move track 0 (which is in shuffle_history) to index 2
    assert!(pl.reorder(0, 2));
    // play_previous() must return track "a.mp4" which is now at index 2
    assert_eq!(pl.play_previous(0.0), NavigationAction::PlayIndex(2));
    assert_eq!(pl.items[2].title, "a.mp4");

    // Push again then clear & repopulate with 1 track; stale history must not fire
    let _ = pl.play_next(false);
    pl.clear();
    pl.add_paths([("only.mp4".to_string(), false)]);
    pl.set_current_index(0);
    assert_eq!(pl.play_previous(0.0), NavigationAction::RestartCurrent);

    // AUD-21: sanitize_windows_name strips ASCII control bytes 0x00..=0x1F
    let cleaned = sanitize_windows_name("clip\x00\x07\x08\x0e\x1bname");
    assert_eq!(cleaned, "clipname");
    assert!(!cleaned.chars().any(char::is_control));

    // AUD-39: ALL_PREFERENCE_KEYS covers every serialized Preferences key
    let prefs = Preferences {
        bg_opts_dither: Some("{}".to_string()),
        bg_opts_particles: Some("{}".to_string()),
        bg_opts_faulty: Some("{}".to_string()),
        bg_opts_gridmotion: Some("{}".to_string()),
        playlist_width_px: Some(320.0),
        ..Default::default()
    };
    let serialized = serde_json::to_value(&prefs).unwrap();
    let map = serialized.as_object().unwrap();
    for key in map.keys() {
        assert!(
            ALL_PREFERENCE_KEYS.contains(&key.as_str()),
            "Preferences key '{key}' missing from ALL_PREFERENCE_KEYS"
        );
    }

    // AUD-39: sanitize_background_options rejects oversized Value::Object
    let huge = "x".repeat(20_000);
    assert_eq!(
        sanitize_background_options(&json!({ "blob": huge }), "bgOpts_dither"),
        None
    );
    assert!(sanitize_background_options(&json!({ "speed": 1.0 }), "bgOpts_dither").is_some());
}
