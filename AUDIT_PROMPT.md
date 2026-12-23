# HYBRID PLAYER — EXHAUSTIVE READ-ONLY AUDIT PROMPT

# ROLE
You are simultaneously:
- a principal QA engineer,
- a senior Rust systems/unsafe/FFI auditor,
- a graphics/rendering engineer (wgpu, WGSL, D3D11/WGL, color, layout, typography, animation),
- a Windows Win32/DWM/DPI/multi-monitor specialist,
- a media playback/ffmpeg/mpv/yt-dlp specialist,
- a security/privacy reviewer,
- an accessibility (AccessKit/WCAG) reviewer,
- a performance/concurrency reviewer,
- a release/packaging/CI auditor.

You are performing a **READ-ONLY, exhaustive, evidence-based audit** of this repository: the
native Rust rewrite of **Hybrid Player v12.6.0**, a Windows desktop video player.

# MISSION
Analyze **everything** and find:
1. Functional/logic bugs.
2. Visual, layout, rendering, animation, typography, color, and shader bugs.
3. Behavior/visual/default/copy parity regressions vs the Electron reference and design spec.
4. Anything that is not supposed to be there: leftovers, debug code, placeholders, mock/demo data,
   dead code, orphan assets, stray files, secrets, undocumented/unwanted behavior.
5. Robustness, resilience, concurrency, unsafe/FFI, performance, security/privacy, accessibility,
   packaging, CI, docs, and test-quality defects.
6. Missing tests, missing docs, missing golden coverage, stale goldens, and vacuous tests.

Do NOT modify/format/regenerate/delete any repo file. Do NOT commit. Output only a defect report.

# DEFINITION OF DONE
- Every file in the Coverage Matrix has been read (large files in full, chunks not skims).
- Every runnable check/test/snapshot was executed; results recorded exactly (pass/fail/blocked+why).
- Every generated snapshot was visually inspected against golden + Electron reference.
- Every finding has `file:line`, observed vs expected, evidence/repro, severity, confidence,
  feature tag, and minimal fix suggestion.
- Every clean area and every blocked area is explicitly listed.

# GLOBAL OPERATING RULES
- Evidence over intuition. Never present speculation as fact.
- No pure style nits unless they cause a real bug/visual defect/risk.
- No duplicate findings; group by root cause; list all affected locations.
- No rewrites; minimal targeted fix suggestions only.
- Read-only. Generated snapshots may only be written under the system temp dir.
- If hardware/assets block a runtime check, attempt once, capture the exact error, mark Blocked,
  and continue with static analysis.
- No installing packages, no editing Cargo.toml/lockfiles, no network downloads.
- Ambiguities: report as open questions with your best-supported interpretation; do not stop to ask.

# REPOSITORY MAP & SOURCES OF TRUTH
## Workspace
- `Cargo.toml` — workspace: 7 crates (`core`, `mpv-engine`, `win32-shell`, `shaders`,
  `media-services`, `ui`, `app`), edition 2021, MSRV 1.87, version 12.6.0, plus `qa/` harness.
- Key workspace deps: winit 0.30, wgpu 30, windows/windows-sys 0.62/0.61, taffy, cosmic-text,
  resvg, accesskit/accesskit_winit, tokio, tokio-tungstenite, libloading, sha1/sha2, image,
  bytemuck, rand, reqwest, url, regex, thiserror.

## Crates and files
1. `crates/core` (`hybrid-core`): `db.rs`, `playlist.rs`, `tracks.rs`, `equalizer.rs`,
   `shortcuts.rs`, `media_scanner.rs`, `network.rs`, `binary_resolver.rs`, `lib.rs`,
   `tests/phase1_core_tests.rs`.
2. `crates/mpv-engine` (`hybrid-mpv-engine`): `ffi.rs`, `client.rs`, `config.rs`, `dx_bridge.rs`,
   `thumbnailer.rs`, `input_conf.rs`, `error.rs`, `lib.rs`, `tests/spike_go_no_go.rs`, `build.rs`.
3. `crates/win32-shell` (`hybrid-win32-shell`): `subclass.rs` (frameless window proc, hit-testing,
   fullscreen/maximize/restore, **mini-player window mode**), `dwm.rs`, `smtc.rs`, `clipboard.rs`,
   `os_integration.rs`, `companion_auth.rs`, `error.rs`, `lib.rs`,
   `tests/win32_integration.rs`.
4. `crates/shaders` (`hybrid-shaders`): `context.rs`, `render_graph.rs`, `scene.rs`, `blur.rs`,
   `glass.rs`, `ui_quad.rs`, `types.rs`, `error.rs`, `lib.rs`, all `shaders/*.wgsl`,
   `effects/{mod,dither_waves,particles,faulty_terminal,grid_motion}.rs`,
   `tests/headless_shaders.rs`.
5. `crates/media-services` (`hybrid-media-services`): `ytdlp.rs`, `youtube_auth.rs`,
   `youtube_webview2.rs`, `pot_provider.rs`, `ytdlp_updater.rs`, `ffmpeg_clip.rs`, `lib.rs`,
   `tests/phase1_media_services_tests.rs`.
6. `crates/ui` (`hybrid-ui`): `layout.rs` (~474 KB: all screens/modals/overlays incl.
   `build_mini_player_overlay` + `pip-*`), `state.rs` (~70 KB), `tokens.rs`, `motion.rs`,
   `a11y.rs`, `fonts.rs`, `icons.rs`, `svg_catalog.rs`, `primitives.rs`, `lib.rs`,
   `tests/ui_tests.rs` (~3900+ lines).
7. `crates/app` (`hybrid-app`): `main.rs`, `cli.rs`, `input.rs`, `renderer.rs` (~216 KB),
   `media_bridge.rs` (~388 KB), `media_bridge/picker.rs` (~86 KB), `network_monitor.rs`,
   `perf_probe.rs`, `lib.rs`, `build.rs`, `Cargo.toml`,
   `tests/{phase5_app_tests,live_hardware_resilience_tests,live_winit_fullscreen_test}.rs`.

## QA & baselines
- `qa/PLAYWRIGHT_PARITY_MATRIX.md` — 29 specs / 194 tests mapping.
- `qa/src/{pixel_diff,uia_runner}.rs`, `qa/tests/qa_harness_tests.rs`, `qa/Cargo.toml`,
  `qa/verify_screenshot_animation.py`, `qa/screenshot_animation_verify.log`,
  `qa/electron-frames/*`.
- `.rust-migration/tokens-and-metrics.md` — extracted design spec: toolchain/packaging baseline;
  font/svg inventories (64 main UI + 3 companion SVGs); theme tokens/context flips/accent
  derivation; motion profiles + 38 keyframes; z-index stack (-100..10060); 23 blur rules + 7 none
  overrides; chameleon skins; pixel geometry + breakpoints; 7 modals + bgAccordionPopover;
  27 welcome background controls; 52-entry shortcut catalog + 6 categories + screenshot mouse
  button; test matrix.
- `.rust-migration/golden/` — 27 PNGs: 9 welcome (1280x720/900x600/640x360 × dark/oled/light),
  5 shader (dither/faulty/gridmotion/particles/none @1280x720), 8 modal
  (equalizer/speed/subtitle/audio/settings/networkStream/bgSettings/bgAccordionPopover),
  playlist-open, 3 overlays (clip-bezel-tab/burst-pill/screenshot-carousel), playback-sample.
- `.rust-migration/golden/{README.md,capture-manifest.json}`.

## Electron reference (`hybrid-player/`)
- `src/main/`: `main.js`, `ipc-handlers.js`, `mpv-process.js`, `mpv-ipc-bridge.js`,
  `libmpv-koffi.js`, `dx-bridge-wrapper.js`, `binary-resolver.js`, `media-folder-resolver.js`,
  `youtube.js`, `youtube-auth.js`, `youtube-auth-preload.js`, `ytdlp-updater.js`, `main.js`,
  `native-dwm.c/js`, `windows-shell-integration.js`, `fullscreen-logger.js`,
  `set-shortcut-appid.ps1`, `bin/hybrid-dwm-helper.{cs,exe}`, `bin/vidplayer-dxbridge.node`.
- `src/renderer/`: `index.html`, 6 CSS files, and JS modules: `player.js`, `controls.js`,
  `playlist.js`, `thumbnails.js`, `settings.js`, `shortcuts.js`, `subtitles.js`, `audio.js`,
  `equalizer.js`, `gestures.js`, `cursor-manager.js`, `ditherWaves.js`, `particles.js`,
  `faultyTerminal.js`, `gridMotion.js`, plus `components/toast.js`.
- `src/native/dx_bridge/` (`dx_bridge.cpp`, `CMakeLists.txt`, build artifacts).
- `tests/` — 29 Playwright specs: `audio-track`, `binary-resolver`, `burst-screenshot`,
  `custom-shortcuts`, `database-persistence`, `equalizer-audio`, `full-feature-smoke`,
  `fullscreen-input`, `fullscreen-unfullscreen-maximized`, `gpu-context-loss`, `launch`,
  `lock-and-autohide`, `media-folder-resolver`, `media-resilience`, `multi-monitor-dwm`,
  `network-resilience`, `playlist-navigation`, `playlist-stress`, `rapid-switch-stress`,
  `real-playback`, `resize-flicker`, `restore-carousel`, `screenshot-carousel`,
  `subtitle-lifecycle`, `subtitle-sync`, `youtube-cookies`, `youtube-option-a`,
  `youtube-video-4k`, `ytdlp-notification`.
- Config/assets: `package.json`, `playwright.config.js`, `electron-builder.json`, `README.md`,
  `mpv/`, `assets/`, test media (`test-sample.mp4`, `test-audio.mp3`), logs, capture scripts.

## Other root items
- `assets/`, `packaging/` (`Packager.toml`, `bundle-manifest.json`, `verify-plan.md`,
  `stage-and-verify.ps1`, `nsis/hybrid-player.nsi`), `.github/` (incl. `modernize/.runtime` hooks),
  root scripts (`find_windows.ps1`, `inspect_win.js`, `inspect_windows.ps1`), `skills-lock.json`,
  `Cargo.lock`.
- Git state: DIRTY working tree ("snapshot pre-fix working tree"); large uncommitted diffs,
  especially mini-player work in `input.rs`, `renderer.rs`, `media_bridge.rs`, `layout.rs`,
  `state.rs`, `subclass.rs`, `shortcuts.rs`, packaging, QA. Audit CURRENT files + `git diff`.

## Explicit divergence
**Mini Player / Picture-in-Picture** exists only in Rust (uncommitted), with no Electron
reference, no golden PNG, no parity-matrix row, and no headless snapshot flag (verify). Do not
call its mere existence a parity bug; audit it for its own correctness, visual quality,
consistency with design tokens, docs/tests coverage, and integration.

# COMPLETE FEATURE INVENTORY (verify each item end-to-end)
## A. Playback engine
- Local file open (single, multiple, folder, dialog, drag-drop, CLI/file association, Explorer
  single-instance forward).
- Network URLs: HTTP(S), HLS, DASH, RTSP, RTMP, SRT; URL detection/validation; loading state;
  network stream modal prefilled URL; error fallback.
- YouTube: URL detection, yt-dlp resolution, 4K/8K height→format map, info cache ~30 min +
  in-flight join, quality dropdown, timestamp-preserving quality switch, live streams, cookies.
- Transport: play/pause (`Space`, `K`), stop, prev/next, seek N seconds (3/5/10 configurable),
  exact frame step (`.`/`,`), percent seek 0–90%, live-edge clamp, play-pause OSD badge, skip
  indicator with direction/seconds, loading ring, no skip indicator when loading/no media.
- A-B loop: Off → Set A → Set B active → clear; timestamps, UI indicator, edge cases (B≤A,
  seek outside loop, file change reset, loop interactions with repeat/seek).
- Speed: 0.25x–? range, modal presets/stepper/slider, per-file speed memory persisted, quick
  keys, persists across restart, reset on reload behavior, interacts with audio pitch?
- Resume & history: resume position per file, <5 s guard, completion clearing, "start over" vs
  resume rules, history entries cap 100, newest-first, missing-file prune, "File not found"
  warning toast/cleanup, recent files list, single-file vs playlist resume rules.
- Time formatting toggle (`toggle-time-format`), stats for nerds overlay toggle.
- Audio-only mode visualizer behavior.
- Playback state sync: duration/position/buffered/paused/eof/paused-for-cache/volume/mute/
  speed/tracks/metadata/title updates without UI lag or stale values.
- Rapid stress: 30× switches/play-pause/speed/fullscreen; file switch while paused; seek spam;
  load failure; zero-byte/corrupt/truncated files; Unicode/emoji names; `# % & + [ ]` URLs;
  Windows >260-char paths; trailing/leading spaces; relative paths.

## B. Audio
- Volume slider, 0–200% boost semantics, step buttons, mute/unmute restore, volume OSD pill
  (always dark top-right in all themes), wheel/gesture (if any), persistence/clamps.
- 10-band equalizer (31 Hz–16 kHz): 9 presets (Flat, Bass Boost, Vocal, Rock, Jazz, Classical,
  Acoustic, Electronic, Pop), preamp? (check spec), gain clamp -12..+12 dB, NaN/inf guard,
  lavfi `superequalizer` syntax generation, apply/reapply without corrupting filter chain,
  preset UI dropdown/dropdown options count, reset defaults, persistence (preset + bands).
- Audio tracks: list, cycling (`cycle-audio`), subs/dubs toggle (`A`), audio delay ±600 s
  (±600000 ms), legacy ms/seconds conversion, apply to mpv, toast feedback, per-file memory?
- Clip audio: recording includes audio? (`ffmpeg_clip.rs`), mute state during recording.

## C. Subtitles
- External load `.srt/.ass/.vtt`; drag-drop discrimination subtitle vs media (paired drop,
  idle sub-drop guard); companion discovery (same basename, archive cases); encoding detect:
  UTF-8, UTF-16 LE (BOM), Win-1252, ISO-8859-1, fallback; large/empty/malformed files.
- Visibility toggle; styling: font size, text color, background opacity (range/defaults,
  persistence, live apply, contrast/readability); reset defaults.
- Sync/delay: ±600 s clamp, G (-0.1s retard) / H (+0.1s advance), modal slider seconds badge
  + steppers, legacy ms conversion, per-file subtitle delay memory.
- Track dropdown/selection in modal and mini player; auto-select on load; no-subtitle state;
  file switch resets/changes tracks correctly; subtitle file with no matching media.

## D. Screenshots, burst, trash, carousels, clips, animations
- Tap `S`: screenshot at native resolution to configured folder; toast/indicator; custom format
  png/webp; Shift+S lossless PNG; hide OSD in screenshot? (per spec).
- Hold `S` / hold Mouse4 (>200 ms threshold): burst capture paced in-flight frames until release;
  burst count pill; short tap (<200 ms) = single shot for both S and Mouse4; configurable mouse
  button (valid values, persisted, synced UI).
- Folder organizer: `resolve_screenshot_subfolder` (seasons/word vs Roman numerals/fansub tags/
  Specials/OVA/dotted names/Movies vs generic/YouTube illegal chars/Trailers), auto-organize
  toggle persisted; custom folder pick/open/reset; path permission failure; WebP support.
- LIFO delete (`D`) with red in-card badge animation; LIFO restore (`Z`) with green glow;
  empty guards; session trash; deleting/restoring ordering; newest default `3 / 3` style index.
- Delete carousel (`Ctrl+D`): empty guard, arrows don't seek, D/Enter delete, Z undo, Esc
  cancel, mouse nav + `D`, top-left notices, fullscreen-safe Esc keeps fullscreen, file removed
  from disk/trash, index bounds after deletion, preview of image.
- Restore carousel (`Ctrl+Z`): mirror of above; Ctrl+D↔Ctrl+Z mode toggle, rapid toggle.
- Single preview / `CarouselMode::{Hidden,SinglePreview,DeleteCarousel,RestoreCarousel}`,
  "Open Folder" action, file open on click?
- Screenshot animation verification (`--screenshot-anim`, `qa/verify_screenshot_animation.py`,
  electron frames, animation timing/scale/color/shadow differences).
- Clip recording: start/stop via shortcut & bezel button, `ffmpeg_clip` invocation (args,
  codec, paths, Unicode/spaces/URLs), recordings dir, stop button clickability/z-order above
  titlebar, timer `MM:SS.d`/ds, saving state, cancel/failure handling, min/max duration,
  ffmpeg missing/bundled resolution, process cleanup, autosave/filename collision.

## E. Playlist
- Open/close drawer (320 px), welcome resize animation, control bar adaptation; button/active
  states; click video collapses drawer?
- Add/remove/clear/reorder?, drag-drop files/folders, queue next media, click item to play,
  current-item highlight, deleting active item advances/stops correctly, search filter (focused
  text field, cursor/selection, no accidental shortcuts), empty state, 1000 items perf <500 ms,
  virtualization >80 items, shuffle (without replacement), repeat off/all/one wrap and UI icon,
  next/prev boundaries, `playlist.rs` logic vs UI state sync, saved playlists (db has
  `SavedPlaylist`) — is persistence wired?
- Keyboard navigation/focus in playlist.

## F. UI shell & chrome
- Frameless custom titlebar (brand mark, title/drag region, hover states, contrast per theme,
  double-click maximize/restore, exclusions hit testing, resize borders 8 DIP, snap layouts).
- Window buttons: minimize, 3-state maximize/restore/fullscreen icon & behavior, close;
  hover colors; accessibility names; double-click behavior; keyboard focus?
- Control bar: all buttons in reference order (per tokens doc), responsive breakpoints
  1000/950/860 px, collision-free when playlist open, progress bar (buffered, hover preview/
  chapter markers, drag seek, thumb, touch/click, time display toggle), volume slider elastic
  drag to 200%, fullscreen button, mini-player button, recording/screenshot/settings/etc.
  buttons, icon states/active/disabled, tooltips.
- OSDs: center play/pause badge, skip indicator, volume pill, LIVE badge, loading ring,
  buffering pill, locked indicator, unlock button (when setting enabled, Ctrl+U confirm),
  network offline/online banner, toasts (Info/Error/UpdateAvailable/UpdateSuccess, actions,
  dismiss, auto-expire, stacking, z-order, accessibility).
- Chrome auto-hide 2500 ms (cursor idle), guards during modals/drag/hover/locked/recording,
  reveal on mouse move/key, cursor hide/show manager, fullscreen curtain behavior.
- Lock mode: entry, blocks Space/arrows/M/sliders/modals/playlist/seek/etc., allows screenshots
  & volume?, unlock via Ctrl+U combo (confirm when show_unlock_button), unlock button click,
  Esc behavior, visual indicator, state across file switches/fullscreen/mini-player.

## G. Modals, popovers, dropdowns, pickers (verify every one visually + functionally)
Modals `ModalId`: `Equalizer`, `Speed`, `Subtitles`, `Audio`, `Settings`, `NetworkStream`,
`NetworkConfirmation`, `BgSettings`. Plus `#bgAccordionPopover` (5-card gallery + previews),
screenshot/restore carousels, single image preview.
Dropdowns `DropdownKind`: `SettingsTheme`, `SettingsMotion`, `SettingsSeekStep`,
`SettingsScreenshotFormat`, `SettingsMouseScreenshot`, `EqPreset`, `YoutubeQuality`,
`MiniPlayerSubtitles`, `BgGridmotionAspectRatio`.
Settings modal contents: theme select, accent color picker (8 swatches + custom?), motion profile
select, seek step select, screenshot format select, mouse screenshot button select, screenshot
dir browse/open/reset, auto-organize toggle, auto-resume toggle, double-click fullscreen toggle,
show unlock button toggle, brand fonts toggle, shortcut search + rebind rows + per-row reset +
Reset All, shortcut recording capture/cancel-on-Esc (without closing modal), conflict handling;
YouTube/companion auth section (status masked, sign-in via cookies/Chrome/Edge, switch account,
sign out, cleanup cookies.txt + yt-profile, missing-browser fallback, persistent open);
yt-dlp update section (Check for Updates, Update Engine, progress/success/error toasts/pill);
quit button, open file/folder/multiple buttons, network stream button. Check layout, grouping,
scrolling, tab order, small-height clipping, disabled states, validation, focus trap/restore,
backdrop click/Esc close rules, unsaved state.
Color pickers `ColorPickerTarget`: `Accent`, `SubtitleFontColor`, `SubtitleBgColor`,
`BgControl(String)` + 8 `COLOR_PICKER_SWATCHES`.
Text fields `FocusedTextField`: `PlaylistSearch`, `NetworkStreamUrl`, `ShortcutSearch` — cursor,
selection, click positioning, paste, IME?, max length, Enter submit, Esc cancel, Tab next,
shortcut suppression while focused.

## H. Welcome screen & shaders
- Welcome screen active when no media; 27 background controls `BG_CONTROLS_CATALOG` across
  `dither_waves` (7: Speed, Frequency, Amplitude, Color, BgColor, PixelSize, ...), `particles`
  (6+: Alpha, Color, Count, Size, Speed, Spread), `faulty_terminal` (8+: Aberration,
  Brightness, Curvature, Flicker, Glitch, Scale, Scanlines, Tint), `grid_motion` (6+: Aspect
  Ratio, AutoMove, GradientColor, MaxMove, Scale, Speed) — verify exact ids count, labels,
  ranges/min/max/step, defaults, persistence (`bg_opts_*`), color handling, reset, live apply.
- Welcome backgrounds: dither, particles, faulty terminal, gridmotion, none/OLED; accordion
  gallery with 5 preview cards; quality presets (`welcome_quality`); grid_motion custom image
  upload/remove, aspect ratio modes, failure handling; particles mouse interactivity; visual
  parity with Electron JS implementations; performance; reduced-motion; determinism in snapshots.
- 3 themes: `dark`/Obsidian, `oled`, `light`; exact token palettes; context flips in light mode
  (e.g., always-dark volume OSD); accent color derivation/chameleon skins; contrast checks.
- Motion profiles: Balanced / Showcase / Reduced (tokens, durations, easing, 38 keyframes mapped
  to Rust animations, reduced disables motion properly, no stuck states).
- Brand font toggle: Sora/IBM Plex/Consolas vs Segoe UI fallback; font loading from assets;
  missing font fallback; weight mapping; measurement/truncation.

## I. Mini Player / Picture-in-Picture (Rust-only recent feature — audit in full depth)
Dedicated section below.

## J. System integration
- Single instance lock + forwarding files from Explorer/second launch; activation; CLI file arg.
- File associations (10 extensions) and icons.
- SMTC media controls (metadata, play/pause/next/prev/seek, state sync, clearing on stop).
- Clipboard integration, trash/recycle (delete to trash, failure handling), open folder in
  Explorer, Windows shell integration helpers, DWM backdrop/dark mode/rounded corners?
- Companion auth helper process/window (`companion_auth.rs`, `youtube_webview2.rs`), WebView2
  availability detection.
- Startup diagnostics (`StartupDiagnostic`), corrupt DB backup, startup temp cleanup.

## K. CLI & headless snapshot
`--headless-snapshot <out>`, `--theme`, `--width`, `--height`, `--dpr`, `--modal <id>`,
`--welcome-bg`, `--bg-accordion`, `--playlist-open`, `--overlay`, `--carousel-index`,
`--clip-time`, `--burst-count`, `--media`, `--file`, `--time-secs`, `--preview-time-secs`,
`--playback-sample`, `--quality-dropdown`, `--network-loading`, `--loading`, `--focus`,
`--focus-only`, `--screenshot-anim`, `--app-data-dir`, plus help/unknown-flag handling. Verify
parsing, validation, errors, combinations, isolation from normal runtime (no state pollution,
no temp leaks, deterministic output), headless mode not requiring display/audio devices, and
missing flags for new features (e.g., mini-player snapshot). Check no snapshot hook changes
normal rendering/state.

# THEME / STATE / INPUT / DATA ENUMS TO EXERCISE
- `ModalId` (8), `DropdownKind` (9), `CarouselMode` (4), `RecordingIndicatorMode` (5),
  `RepeatMode` (3), `AbLoopState` (3), `WindowMaximizeState` (3), `ToastKind` (4),
  `ColorPickerTarget` (4), `FocusedTextField` (3), `WelcomeBackgroundKind` (all variants),
  `Theme`/`MotionProfile`/`SeekStep`/`ScreenshotFormat`, `HitTarget` (every variant must have
  correct hit region, hover, click, tooltip, a11y node, and cursor).
- Every `InputAction` and all shortcut `action` ids: screenshot, screenshot-png,
  delete-latest-screenshot, restore-latest-screenshot, toggle-screenshot-carousel,
  toggle-restore-carousel, toggle-recording, toggle-play (x2), stop, previous-track,
  next-track, speed-down/up, frame-backward/forward, toggle-repeat, toggle-ab-loop,
  seek-back-5/forward-5, seek-0..seek-90, volume-up/down, toggle-mute, cycle-audio,
  toggle-equalizer, toggle-subtitles, sub-delay-down/up, toggle-fullscreen, exit-fullscreen,
  toggle-mini-player, toggle-playlist, toggle-stats, toggle-time-format,
  toggle-bg-settings, unlock-ui, toggle-lock, open-file, open-multiple-files, open-folder,
  open-network-stream, toggle-settings, quit. Verify defaults, categories (6), labels, custom
  bindings, rebind conflict resolution, reset one/all, modifier handling, keyboard layouts,
  and that each action is actually handled (no dead binding) and properly gated by states
  (focus text field, locked, modal, mini-player, welcome).
- Preferences/DB: 27 pref fields (`theme`, `accent_color`, `auto_resume`, `volume`,
  `volume_boost`, `sub_font_size`, `sub_font_color`, `sub_bg_color`, `sub_bg_opacity`,
  `equalizer_preset`, `equalizer_bands`, `motion_profile`, `brand_font_enabled`,
  `screenshot_dir`, `screenshot_format`, `auto_organize_screenshots`, `seek_step`,
  `double_click_fullscreen`, `show_unlock_button`, `welcome_background`, `welcome_quality`,
  `custom_shortcuts`, `screenshot_mouse_button`, `bg_opts_{dither,particles,faulty,gridmotion}`),
  plus `history`, `resume_positions`, `playlists`, `speed_memory`, `subtitle_delay_memory`,
  `recent_files`. Verify defaults vs Electron, types, clamping, round-trip, migration,
  corrupt/future-schema handling, bounded maps, atomic writes, backup naming.

# MINI PLAYER (PICTURE-IN-PICTURE) — DEEP AUDIT CHECKLIST
## 1. Entry, exit, lifecycle
- Entry points: control bar `HitTarget::MiniPlayerToggle`/`btnMiniPlayer` (enter/exit SVGs),
  shortcut `toggle-mini-player` (default `Alt+P`, label "Picture-in-Picture (Mini Player)",
  category View & Interface, rebind/reset), double-click on caption
  (`ShellWindowEvent::MiniPlayerDoubleClicked`).
- Exit paths: same toggle, `pip-btn-exit` (exit to fullscreen via
  `exit_mini_player_to_fullscreen`), `pip-btn-close`, Esc (`ExitMiniPlayer`/toggle off),
  double-click caption, auto-exit when `welcome_active` becomes true, app/file state changes.
  Verify every path updates `ui.mini_player` AND subclass `is_mini_player` AND renderer/subclass
  state consistently; no path leaves one true and the other false; ignored Win32 `Result` not
  causing silent desync.
- Transition state: paused/playing preserved, position/seek/duration unchanged, subtitles/audio
  track preserved, current modal/dropdown/carousel cleared via `clear_mini_player_overlays`,
  hover/cursor reset, OSD/skip indicator suppressed, auto-hide timer behavior, lock mode and
  recording/clip/burst/toast behavior during transitions.
- `exit_mini_player_to_fullscreen`: no windowed flash, preserves pre-fullscreen maximized/
  windowed state, works if not in mini (falls back to fullscreen), repeated toggles stable.
- Enter from restored/maximized/minimized/fullscreen; exit restores exactly prior windowed
  bounds/maximized/fullscreen; repeated enter/exit accumulates no stale `pre_mini_*`; stored
  `last_mini_bounds` survives restart or not? (verify intended), coordinate units physical vs
  DIP, monitor change between sessions.
## 2. Win32 window behavior
- Always-on-top `HWND_TOPMOST`, style flags/frame change, DWM style reapply, z-order/style
  restore on exit (not stuck topmost), taskbar/alt-tab presence, focus stealing.
- Geometry: default 480x270 DIP, min 300x170 DIP (`WM_GETMINMAXINFO`), 24 DIP margin, initial
  bottom-right of monitor work area, clamp to work area on multi-monitor/negative coords/DPI
  change/monitor removal; `last_mini_bounds` reuse; resize/move persistence; maximize/SC_MAXIMIZE
  suppression; Aero Snap disabled or sane; double-click caption; DPI changes while active.
- Hit-testing: in mini mode interior is `HTCLIENT` (so hover/CursorMoved works), caption/drag
  `HTCAPTION`, titlebar exclusion rects (`is_mini_player || vis_rect.y < 40.0`) re-evaluated per
  client size, resize borders still work, buttons receive clicks and don't start drags,
  `WM_NCHITTEST`/`WM_LBUTTONDBLCLK`/`WM_SYSCOMMAND` interactions, cursor changes.
- State safety: mutex poisoning, stale `pre_mini_*`/`last_mini_bounds`, exits when never
  entered, entering while minimized/fullscreen, monitor/DPI/theme updates during mini mode.
## 3. Overlay visuals (`build_mini_player_overlay`, all `pip-*` ids)
- Elements: `pip-top-scrim`/`pip-bottom-scrim` (hidden when idle — verify show/hide trigger,
  fade/timing, hover region, leaking pointer capture), `pip-brand-mark`, `pip-title` (ellipsis,
  long Unicode, layout), `pip-btn-minimize` (window minimize vs exit mini — intended? restores
  from taskbar into mini?), `pip-btn-exit` (to fullscreen), `pip-btn-close` (app close vs exit —
  intended/consistent?), `pip-play-circle`/`pip-play-icon` (play/pause circular button),
  `pip-rewind-10`/`pip-forward-10` (±10s seek, clamped at 0/duration/live), `pip-progress-track`,
  `pip-progress-buf` (buffered range), `pip-progress-fill` (position), `pip-progress-thumb`
  (hover scale, drag seek, hit region, margin clamping at 0%/100%, hover preview?), `pip-time-text`
  (format `28:51 / 46:34`, hours, unknown/live/zero duration, time-format toggle, alignment),
  `pip-btn-mute` (icon states), `pip-btn-subtitles` (opens `DropdownKind::MiniPlayerSubtitles`).
- Subtitles dropdown: placement/flip inside 300x170+, items = track list + close/off option,
  selected state, click/keyboard/scroll, dismissal outside/Esc, refresh on track change, z-order
  above controls/scrims, clipped item text.
- Rendering/design: 300x170 min, 480x270 default, 960x540, tall/wide extremes; 3 themes × DPR
  1.0/1.25/1.5/2.0; typography/sizes/radii/blur/shadows per tokens; contrast (text/scrims/
  icons/thumb); alignment/no overlap/no clipping at min size; hit-target sizes; hover/active/
  focus/a11y labels for every control; video aspect-fit behind overlay; main chrome remnants
  must not leak (modals, control bar, titlebar, playlist, skip indicator, stats overlay, toasts,
  lock UI); consistent icon set/SVG availability (`CtrlMiniPlayerEnter/Exit`,
  `MiniPlayerRewind10/Forward10`, volume icons).
- Hover/idle: controls/scrims show on mouse move/hover and hide when idle with correct timer;
  no stuck scrims after exit; cursor hide in mini matches chrome rules; touch/keyboard-only
  access to controls; reduced-motion respected.
## 4. Input/state rules in mini mode
- `input.rs` Escape priority exactly: mini-player dropdown -> exit mini-player (even when
  `prevent_exit_fullscreen` is set) -> carousel -> dropdown/modal/bgPopover -> playlist -> exit
  fullscreen; verify unit tests + actual wiring for every combination.
- Modal-shortcut suppression in `input.rs`: while `mini_player`, all actions except
  `toggle-mini-player` blocked (verify the exact predicate/exception list including play/pause,
  seek, volume, mute, speed, screenshots — are blocked or allowed intentionally? report
  inconsistencies, e.g., controls in overlay work but shortcut list says blocked or vice versa).
- `media_bridge.rs` action gating: `toggle-stats`, `toggle-subtitles` (opens modal),
  `toggle-equalizer`, `toggle-screenshot-carousel`, `toggle-restore-carousel`, `toggle-lock`,
  `toggle-playlist`, `toggle-bg-settings`, `toggle-settings`, `open-network-stream`,
  `show-shortcuts` blocked in mini; verify every other action behaves sensibly (open-file,
  open-network-stream, quit, unlock-ui, recording, screenshot, etc.) and no dead clicks.
- Renderer target handling: `HitTarget::MiniPlayerToggle`, `MiniPlayerRewind10`,
  `MiniPlayerForward10`, `SubtitlesButton` special-case in mini, progress slider, volume
  slider, mute, minimize/exit/close; `from_mini_player`/`target_fullscreen` state/logging is
  truthful; `set_mini_player(false)` on welcome activation; double-click event path.
- During mini: screenshot/burst/recording, drag-drop media/subtitle, network offline/online,
  file EOF/next/prev, playlist finishing, title/update toasts, theme change, lock/unlock,
  settings changes via shortcuts, close during recording (confirm/cleanup). Check stale
  `ui.dropdown`/hover state after exit.
## 5. Coverage gaps
- No golden PNG, no `--headless-snapshot` mini-player flags/states, no Electron parity row, no
  Playwright test, only minimal Rust tests (one overlay test in `ui_tests.rs`, a few input
  tests, any subclass tests). Enumerate untested behavior and missing docs/README mention.

# SHADERS & GPU CHECKLIST
- Every WGSL file compiles; pipelines/bind groups/layouts match shader declarations; vertex
  buffers/indices; uniforms/storage alignment/padding; texture formats/srgb/premultiplied alpha
  correctness; blend modes; scissor/viewport; MSAA/DPI scaling; resize/zero-size/minimize
  handling; swapchain/offscreen headless path; device/queue error handling; context loss and
  recreate; TDR attempts (10) with backoff/cap.
- Pass 0 video clear/aspect-fit "contain" math for any viewport/video ratio; letterboxing color;
  video RGBA readback/DxBridge D3D11/WGL texture sharing, sync/fences, resize, device reset.
- UI quad pipeline: glyph atlas/rasterization (cosmic-text), image/SVG (resvg) rasterization &
  caching, clipping/rounded rects/borders, SDF glass blur (`sdf_glass.wgsl`), backdrop blur,
  opacity layers, anti-aliasing, pixel snapping, text subpixel positioning.
- Effects: dither_waves (Bayer pattern, speed/freq/amplitude/color/pixel size/bg color,
  recycling), particles (count/size/speed/alpha/spread/color, mouse responsiveness, resize,
  deterministic snapshots), faulty_terminal (scanlines/glitch/curvature/chromatic aberration/
  flicker/brightness/tint/scale, seizure safety, reduced motion), grid_motion (scale/speed/
  auto-move/max-move/gradient color/aspect ratio/custom image, image decode failure, mouse
  follow, previews 400x240@30fps). Verify Rust output vs Electron JS/GLSL implementations.
- Validate golden shader expectations: particles differs from none, `Shader` golden parity,
  aspect fit, no NaN/black frames, FPS/power regressions, no per-frame allocations.

# WIN32 / DWM / WINDOW CHECKLIST
- WndProc/subclass correctness: message routing, re-entrancy, `DefWindowProc` fallbacks, error
  codes, atomics ordering, locks.
- Frameless: `WM_NCCALCSIZE` (`WVR_REDRAW 0x0300`), `WM_NCHITTEST` (8-DIP borders, exclusions
  before borders, corner/edge zones, maximized overhang/insets, DPI scaling, mini mode), snap
  layouts, `WM_GETMINMAXINFO`, `WM_SYSCOMMAND` (SC_MAXIMIZE/SC_RESTORE), `WM_LBUTTONDBLCLK`,
  `WM_SIZE`/`WM_MOVE`/`WM_DPICHANGED`/`WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE`.
- Fullscreen: borderless geometry on current monitor, pre-fullscreen maximized/windowed bounds,
  work-area vs monitor rect, taskbar behavior, Esc/double-click, cursor hide, input focus,
  exit restores exactly, no black frame/flicker, `WS_CLIPCHILDREN|WS_CLIPSIBLINGS`.
- Maximize/restore 3-state icon sync, Aero snap state, DPI per-monitor drag, multi-monitor
  negative coordinates, minimize/restore, hide-to-tray? (if any), shutdown cleanup.
- DWM: dark mode attributes, backdrop/caption color, rounded corners (Win11), theme re-apply,
  class registration, app user model ID, icon/taskbar, single-instance mutex/IPC.
- SMTC metadata/state, clipboard, trash/recycle (`SHFileOperation`/IFileOperation flags), file
  association registration, startup/cleanup temp files.

# AUDIO/MPV ENGINE & FFI CHECKLIST
- libmpv loading (`libloading`, bundled/PATH resolution, error diagnostics), API version,
  option setting (`vo=gpu`/`gpu-api`/`hwdec=auto-safe`/`hr-seek`/volume-max 200/etc.), event
  loop/wakeup callback thread safety/lifetime, observe properties, command formatting/escaping
  (paths with spaces/quotes/Unicode/newlines), IPC fallback if any.
- State machine: idle/loading/paused/playing/eof/error; file switch cancellation; seek
  coalescing; property update ordering; duration/position precision; live stream duration;
  paused-for-cache; volume/mute/speed/delay/equalizer/track/screenshot commands; config
  persistence per-file; dx_bridge surface resize/device reset/TDR; thumbnailer (file, seek,
  timeout, temp cleanup, invalid media).
- Unsafe/FFI: pointer lifetimes, null checks, CString/NUL handling, struct layout/ABI, callback
  unwind safety, integer casts, buffer sizes, Send/Sync, leaks.

# CORE LOGIC CHECKLIST (hybrid-core)
- `db.rs`: paths/custom app-data-dir, load default/backup/corrupt (`.corrupt-*` naming),
  atomic save (temp+rename/fsync/cross-device), schema/missing fields/type mismatch, caps and
  bounds, thread safety, permissions/read-only failures, JSON exact shape vs Electron.
- `playlist.rs`: models, ordering, shuffle algorithm (uniform, no replacement, state),
  repeat semantics, next/prev at boundaries, filter/search, delete active, persistence
  (`SavedPlaylist` wired?), performance 1000 items <500 ms, overflow/duplicate paths.
- `tracks.rs`: subtitle encoding detection/decoding, delay clamp/sign, subs/dubs toggle logic,
  track naming/labels, companion subtitle matching, container ext lists.
- `equalizer.rs`: band frequencies, 9 presets exact gains, lavfi string format/escaping,
  clamp/NaN, preamp, validation.
- `shortcuts.rs`: 52 entries exact ids/labels/categories/defaults vs Electron catalog, parse/
  format combos (modifiers, Key*, Digit*, F-keys, Mouse4/5, Escape, arrows, comma/period),
  conflict handling, reset, lookup, serialization, default `toggle-mini-player` (`Alt+KeyP`).
- `media_scanner.rs`: all 9 folder-resolver scenarios + edge cases (Unicode, illegal chars,
  trailing dots/spaces, empty folder, nested seasons, multi-episode, movie years, specials),
  companion file scan, case-insensitivity, directory errors.
- `network.rs`: URL/protocol detection (http/https/hls/dash/rtsp/rtmp/srt, local path vs URL,
  Windows drive letters `C:\` vs scheme, `file://`?), live detection, offline/online monitor.
- `binary_resolver.rs`: bundled resource locations (dev vs packaged), ffmpeg/yt-dlp/mpv lookup,
  no PATH when disabled, fallback order per spec, missing binary errors, Windows extensions.

# MEDIA SERVICES CHECKLIST
- `ytdlp.rs`: URL validation (YouTube domains, video IDs, shorts, livestreams, playlists?,
  non-YouTube), height→format map 4K/8K/1440/1080/720/..., format builder flags, cache TTL 30m,
  in-flight join race safety, error/timeout/cancel, output parsing, argument injection safety,
  Unicode/quoting, process kill/orphans, progress parsing, age/region errors.
- `youtube_auth.rs`: Chrome/Edge profile locators (paths, stable/beta/dev), Netscape cookies.txt
  format (7 fields, tabs/newlines/escaping, `#HttpOnly_`, expiry ms/s, domain/path/secure/
  httponly), expiry filter, visitor/consent cookie filter, dedicated `yt-profile` dir, headless
  CDP launch/port/args/shutdown, post-exit extraction, graceful errors on missing browsers,
  timeout cleanup, `sign_out_youtube_in_dir` removes cookies.txt + yt-profile, masking status
  in UI, file permissions/secrets not logged, symlink/path traversal.
- `youtube_webview2.rs`: WebView2 detection/availability, fallback UI, lifecycle/cleanup.
- `pot_provider.rs`: provider lifecycle, timeouts, server/port handling, failure fallback,
  security (local bind address, auth).
- `ytdlp_updater.rs`: check/update flow, download validation/hash, atomic replace, error/
  permission handling, toast/pill state transitions, self-update safety.
- `ffmpeg_clip.rs`: argument building (input URL/path, start `-ss`, duration `-t`, copy vs
  re-encode, output container/codec, faststart?), recording folder/filename collisions/
  sanitization, Unicode, process lifecycle/cancel/error, progress, cleanup partial files.

# APP ORCHESTRATION CHECKLIST (hybrid-app)
- `main.rs`: startup order, single-instance primary/secondary forward, CLI file/URL args,
  logging/diagnostics, cleanup of temp files, windows subsystem, panic behavior, shutdown.
- `cli.rs`: all flags (25 confirmed: `--app-data-dir`, `--bg-accordion`, `--burst-count`,
  `--carousel-index`, `--clip-time`, `--dpr`, `--file`, `--focus`, `--focus-only`,
  `--headless-snapshot`, `--height`, `--loading`, `--media`, `--modal`, `--network-loading`,
  `--overlay`, `--playback-sample`, `--playlist-open`, `--preview-time-secs`,
  `--quality-dropdown`, `--screenshot-anim`, `--theme`, `--time-secs`, `--welcome-bg`,
  `--width`), validation/errors/help, values, combos, isolation from normal run, determinism.
- `input.rs`: event normalization (key codes/locations/modifiers/repeat), shortcut matching,
  text-field capture/cursor/selection/clipboard, drag-drop discrimination, mouse buttons
  (left/right/middle/X1/X2), double-click detection/timers, wheel, touch?, focus loss/cancel,
  IME, key-up handling (burst stop, hold-to-record), Escape priority chain (mini-player →
  carousel → dropdown/modal/bgPopover → playlist → exit fullscreen), lock/focus/modal/mini
  gating matrices, gestures (if any).
- `renderer.rs`: frame loop/redraw scheduling, event-loop user events/proxy wakeups, vsync,
  state sync between bridge/subclass/UI, hover/cursor updates, hovered tooltip, sliders
  (progress/volume/EQ/subtitle/scroll), drag state cleanup on focus loss, modal transitions,
  recording indicator, auto-hide timers, OSD/toast timers, shader param updates, snapshot
  rendering path, DPI/scale factor handling, window create/close, DxBridge resize, fullscreen/
  mini-player actions, every `HitTarget` handler no-ops/misroutes, cursor manager.
- `media_bridge.rs`: playback lifecycle (open/play/next/prev/stop/seek/speed/volume/mute/
  tracks/subtitles/equalizer/clip/screenshots), event pump from mpv, thread/channel design,
  screenshot pipeline (dir resolution, format, burst pacing/finalize, trash/restore state,
  carousel state, preview image load/decode/cache, file ops on background threads?),
  recording pipeline, network monitor integration/reconnect rules, YouTube resolve/auth flow,
  DB load/save triggers, welcome vs playback state, playlist sync/resume rules, modal state
  machine, dropdown open/option selection, toast scheduling/actions, shortcut recording,
  auto-hide logic, update check/pill, error handling/toasts, performance (no blocking UI
  thread, no unbounded channels/memory), logging/tracing.
- `media_bridge/picker.rs`: native dialogs (file/multiple/folder/subtitle/save?), filters,
  cancellation, parent HWND, drag-drop parsing (CF_HDROP, Unicode, directories), file type
  classification (media vs subtitle), multiple files ordering, error cases.
- `network_monitor.rs`: connectivity check API/polling interval/timeouts, offline/online edges,
  auto-pause/auto-resume preserving manual pause, live edge, cleanup.
- `perf_probe.rs`: what it measures, overhead, whether active in release/normal runs, output
  exposure (shouldn't leak), determinism.

# CROSS-CUTTING AUDIT DIMENSIONS (apply to every module)
## Performance
- UI thread blocking (I/O, dialogs, sleeps, mpv commands, locks), per-frame allocations,
  redundant layout/measure/rasterization, SVG/font caches, shader recompiles, texture leaks,
  event loop busy-wait, polling timers, DB write frequency, playlist 1000-item target,
  memory growth over long sessions, startup time, CPU/GPU when idle/welcome/playing/paused,
  screenshot burst throughput, rapid-switch resource cleanup, system handle/process leaks.
## Concurrency & safety
- Mutex poisoning (`let _ = lock()` hides bugs), deadlocks (lock order), lock held across
  callbacks/FFI, data races/atomics ordering, channel backpressure/disconnect, thread shutdown
  joins/cancellation, re-entrancy from Win32 callbacks, `unsafe` blocks (soundness, aliasing,
  pointer/lifetime, ABI, uninitialized memory, null, integer casts), `Send`/`Sync` impls.
## Error handling & diagnostics
- Every `unwrap/expect/panic!/unreachable!` reachable from runtime input; silent `.ok()`
  discards of errors; wrong `Result` ignored; missing context in user errors; crash-on-missing-
  asset; invalid DB JSON; permission denied; no disk space; dialog failures; cleanup on partial
  failure; startup diagnostics quality; logs sensitive/large/noisy.
## Resilience matrix (explicitly test/analyze each)
Zero-byte, corrupt, truncated, audio-only, long (>2h/4h), tiny, odd-dimension, high-bitrate
4K/8K video; Unicode/emoji/CJK/RTL filenames; `# % & + [ ] ' "` paths/URLs; >260-char paths;
files on network/removable drives; missing/deleted file mid-playback; file replaced on disk;
rapid 30× switches; rapid seek/play-pause/speed/volume/fullscreen/modal/mini toggles; window
minimize during playback; monitor unplug/DPI change/resolution change; GPU device loss/TDR;
missing `libmpv-2.dll`/ffmpeg/yt-dlp/browser; offline→online→offline; slow/hanging network;
HTTP 4xx/5xx/HLS failures; 1,000-item playlist; 100+ screenshot burst; full disk; read-only
app-data-dir/custom screenshot dir; corrupt DB; time zone/locale changes; midnight rollover;
system sleep/resume; multiple app instances; second launch with file arg.
## Security & privacy
- Command/argument injection via filenames/URLs into yt-dlp/ffmpeg/shell/Explorer; path
  traversal in screenshot organizer/cookies/yt-profile/clip output; arbitrary write; cookie
  file permissions/content/expiry/visitor filtering; secrets in logs/persistence/UI (masking);
  URL scheme handling; local HTTP/IPC servers bind scope/auth; temp files permissions; updater
  download verification (hash/signature/HTTPS/atomic install); dependency risk; no telemetry or
  hidden network calls; update check endpoint privacy; `.github` hooks telemetry/secrets/safety.
## Accessibility
- AccessKit tree: completeness, roles/names/descriptions/values/states (checked/expanded/
  selected/disabled), focus tracking/order, modal focus trap & restore, dropdown/listbox
  patterns, text field editing semantics, window controls, mini-player controls, carousel items,
  sliders (progress/volume/EQ), notifications/announcements (toasts/OSD), keyboard-only path
  for every action, visible focus rings in all themes, color contrast AA, reduced motion,
  hit target sizing, screen reader label wording/duplication/hidden decorative icons, no
  focus traps/stuck focus after modal/playlist/mini exit.
## Internationalization / formatting / copy
- Time formats (h:mm:ss, toggle), number formatting, file sizes, dates, plurals ("1 item"),
  punctuation/quotes/ellipsis consistency, truncated strings/tooltip overflow, missing strings/
  typos, casing consistency, emoji/grapheme handling in truncation/cursor movement, RTL layout,
  keyboard layout independence, DPI text scaling.
## Visual QA — universal checklist (for every screen/modal/overlay/state)
- Layout: alignment grids, spacing scale, padding, radii, borders, dividers, shadows, glow,
  panel widths (playlist 320 px, modals per tokens), max-width/max-height, small-height scroll,
  overflow/ellipsis/line-clamp, baseline alignment, glyph clipping, icon centering, optical
  balance, responsive transitions at 1000/950/860 px, safe areas, window aspect extremes.
- Color: token usage (no stray hex), theme parity (dark/oled/light), context flips, hover/
  active/selected/disabled/focus/error/success/warning states, contrast AA (text 4.5:1, large/
  UI 3:1), accent derivation consistency, opacity stacking on glass/video, dark OSD on light
  theme, scrims, gradient stops, border alpha.
- Typography: font family mapping (Sora/IBM Plex/Consolas), weights, sizes, line-height,
  letter-spacing, text transform, truncation, brand-font-disabled fallback, missing glyphs.
- Motion: correct profile timings/easings/keyframes vs tokens (38 keyframes + companion auth),
  entrance/exit transitions, hover transitions, modal/carousel/accordion/toast/screenshot delete
  animations, recording pulse, progress thumb, scrim fade, reduced motion disables/instant,
  no flicker/jank/layout shift/stuck mid-state.
- Glass/blur: backdrop-filter equivalents (23 blur rules + 7 none overrides), blur radius/tint/
  saturation/brightness, border highlights, fallback when blur unsupported/disabled, perf.
- Stacking: exact z-index ordering (-100..10060): video, titlebar, controls, playlist, scrims,
  modals, dropdowns, toasts, tooltips, carousels, recording bezel, mini-player scrims/controls,
  bg accordion popover, color picker; verify nothing is covered/unclickable.
- Iconography/graphics: every SVG in catalog exists/renders correctly, sizing/viewBox/stroke,
  fill=currentColor inheritance, active/inactive icon swaps, brand mark geometry, app icon,
  companion auth icons, no blank/placeholder boxes.
- Verify rendered output of every golden surface + all 8 modals + 2 extra popovers/dropdowns +
  every overlay + every effect + every theme + every viewport + DPR 1.0/1.25/1.5/2.0. Compare
  side-by-side with golden AND Electron reference; flag stale/wrong goldens themselves.

# "NOT SUPPOSED TO BE THERE" SWEEP
- Grep and manually inspect: `TODO|FIXME|HACK|XXX|TEMP|WIP|DEBUG|dbg!|println!|eprintln!|
  tracing::(debug|info|warn)|console\.log|allow\(dead_code\)|allow\(unused|unimplemented!|todo!|
  unreachable!|panic!|unwrap\(|expect\(|unsafe|localhost|127\.0\.0\.1|C:\\|Users\\|test-sample|
  test-audio|demo|mock|placeholder|lorem|foo|bar|secret|password|api[_-]?key|cookie|token`.
- Inspect every tracked binary/asset/log/script for legitimacy: stray `.exe/.dll/.node/.obj/
  .pdb/.log/.old/.bak/.tmp/.DS_Store/Thumbs.db`, committed build dirs (`hybrid-player/src/
  native/dx_bridge/build/*`), generated configs, cache files, `target/`-like artifacts outside
  ignore rules, sample media in unexpected places, QA evidence vs debris.
- Dead/unreachable code, unused functions/consts/imports/fields/enums/variants/CLI flags/DB
  keys/prefs/SVGs/shaders/fonts/assets, `allow(dead_code)` masking rot, commented-out blocks,
  duplicate/legacy implementations, stale comments/docs contradicting behavior, half-wired
  features (e.g., logging-only paths, unused `SavedPlaylist`, unused CLI params, features
  claimed in docs but stubbed), unreachable match arms, silent fallbacks hiding missing UI.
- Snapshot/test hooks in production paths, unexpected extra UI elements not in spec/reference,
  wrong defaults vs spec/reference, placeholder labels, leftover English strings, debug builds/
  features enabled by default, panic hooks revealing internals, noise on stdout/stderr in normal
  runs, orphan processes/temp files after exit, files written outside app-data-dir/screenshot
  dir without consent.
- Security leftovers: credentials/cookies in repo/logs, hardcoded user paths, permissive IPC,
  disabled TLS verification, unsigned updater downloads, shell invocation with unescaped input.
- Docs/claims: README/parity matrix/verify-plan/tokens doc statements that are false, features
  documented but missing, matrix rows mismatching code, "PASS" claims unsupported by tests,
  mini-player absent from docs/tests/goldens.

# TEST & QA AUDIT CHECKLIST
- Inventory all tests (`phase1_core_tests`, `phase1_media_services_tests`, `ui_tests`,
  `headless_shaders`, `spike_go_no_go`, `win32_integration`, `phase5_app_tests`,
  `live_hardware_resilience_tests`, `live_winit_fullscreen_test`, `qa_harness_tests`, inline
  `#[cfg(test)]`). For each: does it truly assert behavior or mirror implementation? Any
  `#[ignore]`, `#[cfg(windows)]`-only, environment-dependent, flaky/timing, sleep-based,
  global-state serial issues, vacuous `is_ok()`/no-op tests, assertions on stubs, snapshot
  tests with hardcoded expected values? Compare coverage vs the 29-spec parity matrix claims;
  flag matrix rows with no corresponding real test.
- QA harness: `pixel_diff` algorithm (thresholds, alpha, dimensions, anti-aliasing tolerance,
  diff output correctness, false pass on identical blank images, golden path selection),
  `uia_runner` (element lookup, invoke, SendInput reliability, waits/timeouts, cleanup),
  scripts/logs/frames, `verify_screenshot_animation.py` assumptions.
- Missing tests: mini player (visual snapshot, Win32 bounds restore/fullscreen, dropdown,
  hover, gating), visual regression across themes/DPI, a11y tree, concurrency/race, security
  (argument quoting, cookie cleanup), crash/error paths, unknown CLI/DB corruption, determinism.

# DOCS / PACKAGING / CI / ASSETS CHECKLIST
- `tokens-and-metrics.md` claims vs Rust constants (colors, sizes, breakpoints, blur, z-index,
  motion, fonts, SVGs, bg controls, shortcuts, prefs).
- `hybrid-player/README.md` feature claims vs Rust behavior; `qa/PLAYWRIGHT_PARITY_MATRIX.md`
  accuracy; `packaging/{README.md,verify-plan.md,bundle-manifest.json,Packager.toml}` consistency;
  NSIS script correctness (`stage-and-verify.ps1`, `hybrid-player.nsi`).
- `crates/app/build.rs`: icons, manifest, resources, version info, admin/DPI awareness, asset
  paths dev vs packaged, missing files at build time; `Cargo.toml` metadata/deps/features/profile
  hygiene; version consistency across all files.
- Layout/typo in docs, stale file references, dead links, copy-paste errors explaining both apps.
- `.github/` hooks: inspect every script (guard hook, telemetry sender paths, tokens/secrets),
  is anything unsafe/unwanted; root helper scripts and `skills-lock.json` legitimacy.
- Asset audit: every reference resolves; fonts valid/load; SVG catalog matches files/exports;
  icons complete; no orphan assets; no license issues; `mpv/` binaries/resources manifest match
  what runtime/staging expects; tests reference existing assets only.

# GLOBAL COVERAGE MATRIX (report an explicit status row for each)
1. Crate `hybrid-core`: db, playlist, tracks, equalizer, shortcuts, media_scanner, network,
   binary_resolver, lib/tests.
2. Crate `hybrid-mpv-engine`: ffi, client, config, dx_bridge, thumbnailer, input_conf, error,
   build/tests.
3. Crate `hybrid-win32-shell`: subclass (window+mini-player), dwm, smtc, clipboard,
   os_integration, companion_auth, error, tests.
4. Crate `hybrid-shaders`: context, render_graph, scene, blur, glass, ui_quad, types, error,
   every WGSL, every effect, tests.
5. Crate `hybrid-media-services`: ytdlp, youtube_auth, youtube_webview2, pot_provider,
   ytdlp_updater, ffmpeg_clip, lib/tests.
6. Crate `hybrid-ui`: layout, state, tokens, motion, a11y, fonts, icons, svg_catalog,
   primitives, lib/tests.
7. Crate `hybrid-app`: main, cli, input, renderer, media_bridge, picker, network_monitor,
   perf_probe, build/Cargo/tests.
8. Mini player: lifecycle, Win32 window mode, overlay visuals/elements, subtitles dropdown,
   hover/idle scrims, input rules/Escape, action gating, hit targets, state sync, docs/tests.
9. Playback/engine behaviors: every item in Feature Inventory A–C.
10. Screenshots/burst/clip/trash/carousels/animations: every item in Inventory D.
11. Playlist: every item in Inventory E.
12. UI shell/OSDs/lock/auto-hide/toasts: every item in Inventory F.
13. Modals/popovers/dropdowns/pickers/settings/youtube-auth/ytdlp-update/color pickers/text
    fields: every item in Inventory G.
14. Welcome/shaders/27 bg controls/themes/motion/fonts: every item in Inventory H.
15. System integration: single instance, file associations, SMTC, clipboard, trash, shell
    integration, WebView2, startup diagnostics (Inventory J).
16. CLI flags & headless snapshot determinism/isolation (Inventory K).
17. Tests & QA harness accuracy/coverage; docs accuracy.
18. Visual surfaces: 27 golden surfaces + 8 modals + bg accordion + 9 dropdowns + 4 carousel
    modes + 5 recording modes + toasts + color pickers + 3 themes × 3 viewports × 4 DPR +
    3 motion profiles × 2 font modes; report per-surface status.
19. Reference parity: all 29 Playwright spec areas systematically compared.
20. Design tokens: every section of `tokens-and-metrics.md` (1–10) verified against Rust.
21. Packaging, CI, `.github` hooks, root scripts, assets/fonts/SVGs.
22. Hygiene: "not supposed to be there" sweep across entire repo + `git ls-files`.
23. Resilience matrix expanded: every bullet in the resilience list.
24. Security/privacy review + concurrency/unsafe/FFI review + performance review + a11y review.

# AUDIT PROCEDURE (execute in order; document everything)
## Phase 0 — Recon
- `git status`, `git diff --stat`, `git log --oneline -20`; skim ALL uncommitted diffs file by
  file (they are large; do not skip). Note what looks unfinished/suspicious.
- Inventory tree, file sizes, line counts, tracked binaries (`git ls-files`).
- Read all docs/plans/specs listed above end-to-end.

## Phase 1 — Build/static analysis
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets -- -D warnings` (capture all warnings; report denied
  lints as findings with locations, not just as noise)
- `cargo test --workspace` (capture pass/fail/ignored counts; investigate failures)
- `cargo build --release` if feasible; note build.rs warnings.
- Optionally `cargo metadata --no-deps`, `cargo tree -p <crate>` for hygiene checks.

## Phase 2 — Full source read-through
- Read EVERY file in the Coverage Matrix including tests, build scripts, configs, scripts,
  reference JS/CSS/HTML where needed for parity, and all uncommitted diffs.
- Keep running notes per feature/module against the checklists and taxonomy.

## Phase 3 — Runtime tests
- Run targeted test binaries, live/hardware tests (`spike_go_no_go`,
  `live_hardware_resilience_tests`, `live_winit_fullscreen_test`, `win32_integration`, etc.) if
  environment permits; otherwise record exact blocking reason and continue statically.

## Phase 4 — Visual QA (mandatory)
- Learn CLI from `cli.rs` / QA scripts (`cargo run -p hybrid-app -- --help` or code).
- Generate all 27 golden-equivalent snapshots into the session temp dir (never the repo) and
  compare against `.rust-migration/golden/` with both numeric diff harness and human visual
  inspection. Also inspect goldens themselves against Electron reference for correctness.
- Generate extra variants allowed by flags: themes, viewports, DPRs, modals, overlays, welcome
  bgs, accordion, playlist, quality dropdown, loading/network states, carousel indices, clip
  time/burst count, media/playback sample, focus/focus-only, screenshot anim.
- Inspect every image carefully: anything misplaced, clipped, dark-on-dark, missing, jagged,
  misaligned, wrong icon/color/font/spacing/z-order/state. Log every defect, even if diff passed.
- Mini player: find any snapshot/rendering support; if absent, flag missing coverage, analyze
  overlay layout numerically/from code at 300x170 / 480x270 / 960x540 for all themes/DPRs, and
  inspect its unit tests and any runnable live window behavior.

## Phase 5 — Verification, dedup, and confidence tagging
- Re-check each candidate finding in code/tests/snapshots; eliminate false positives
  (intentional snapshot-only code, deliberate platform gates); merge duplicates; tag
  [Confirmed]/[Likely]/[Suspicious].

# SEVERITY & CONFIDENCE SCALES
- Severity: **Critical** (crash/data loss/security/complete feature failure/usability blocker),
  **High** (major feature broken, obvious visual corruption on common path, parity break),
  **Medium** (edge-case bug, noticeable visual defect, robustness gap), **Low** (minor defect,
  rare edge, small polish issue with real impact).
- Confidence: **[Confirmed]** reproduced or logically proven; **[Likely]** strong code
  evidence; **[Suspicious]** plausible, needs runtime confirmation (state why).

# REQUIRED REPORT FORMAT
## 1. Executive Summary
- Health verdict, build/test results table (command → exact outcome/counts), snapshot coverage
  summary, top 10 findings, counts by severity/category/feature, mini-player verdict.
## 2. Coverage Attestation
- One status per row of all 24 Global Coverage Matrix items + per-surface visual table +
  mini-player sub-area table + CLI flags table + 29 specs table.
  Status values: `Audited-clean`, `Findings: n`, `Blocked: <exact reason>`.
## 3. Findings Summary Table
Columns: `ID | Severity | Confidence | Category | Feature | Location (file:line) | Summary`.
Categories: Functional, Visual, Parity, UX, Leftover/Hygiene, Security/Privacy, Robustness,
Concurrency/Unsafe, Performance, A11y, Packaging/CI, Docs/Tests.
## 4. Detailed Findings
For each: ID+Title; Severity/Confidence/Category/Feature; all Locations; Observed; Expected
(with citation: spec line / Electron file / test / Windows rule); Evidence/Repro (command, test
name, snapshot+golden paths, diff stats); Suggested minimal fix (≤5 lines direction);
Related test gap.
## 5. Visual Parity Report
Per surface (all 27 goldens + extra variants + mini player): expected vs actual, diff details,
issues numeric diff hides, stale/wrong goldens, theme/DPI/breakpoint results, generated
temp-path listing.
## 6. Mini Player Report
Subsections: lifecycle/entry-exit/state sync; Win32 behavior (always-on-top, bounds restore,
min sizes, multi-monitor/DPI, hit-testing/double-click, error handling); overlay visuals at
min/default/large sizes × themes × DPRs (clipping, overlap, contrast, hover/scrims, layout,
typography, icons, z-order); subtitles dropdown; input rules/Escape/gating matrix (table of
Action → expected allowed/blocked in mini → actual code behavior → verdict); a11y; coverage
gaps (goldens, CLI, tests, docs).
## 7. "Shouldn't Be There" Cleanup List
Table: Location | Item | Why it shouldn't be there | Recommendation (remove/gate/document).
Include dead code, debug output, mock data, stray files/artifacts, orphan assets, unused
deps/flags/prefs/SVGs/shaders, secrets, stale docs, unrequested behavior.
## 8. Parity & Spec Verification Report
- Per spec area (all 29) status + mismatches.
- Per tokens-and-metrics section (1–10) verified facts + deviations with numbers.
## 9. Test & QA Accuracy Report
Vacuous/ignored/flaky/missing tests, duplicate coverage, matrix claims without tests,
pixel-diff/uia_runner flaws, QA logs/scripts/frames assessment.
## 10. Security, Privacy, Concurrency, Unsafe/FFI, Performance, Accessibility Summaries
Short structured lists: each risk with location/severity/recommendation (only real issues;
confirm reviewed areas in section 11).
## 11. Audited Clean
Explicit list of every module/area/surface/feature verified with no findings.
## 12. Recommended Fix Order
Phased actionable sequence: (1) Critical correctness/security/data loss, (2) High functional/
visual/parity, (3) Medium robustness/a11y/perf, (4) Low polish, (5) Leftovers/hygiene,
(6) Tests/docs/goldens/coverage gaps — each item referencing finding IDs and reasoning.
## 13. Open Questions / Blocked Items
Ambiguities and blocked checks with exact reasons and how to unblock.

# HARD CONSTRAINTS (repeat)
- READ-ONLY repository; no edits/formatting/commits/deletes; screenshots only in temp dir.
- Do not fix as you go; do not skip files because they're large; do not fabricate execution
  results; do not report unverified speculation as confirmed; do not ask questions mid-run.
- Zero filler, exhaustive coverage, rigorous evidence, actionable minimal recommendations.
