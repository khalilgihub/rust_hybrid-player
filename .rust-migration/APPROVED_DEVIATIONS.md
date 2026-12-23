# Approved Rust Deviations from Phase-0 Electron Goldens

The 27 PNG baselines in `.rust-migration/golden/` are frozen captures from the legacy Electron oracle (`v12.6.0`). Because the native Rust implementation intentionally improves visual legibility, Win32 hardware behavior, and PiP capabilities beyond the frozen Electron captures, every approved deviation is cataloged here and paired with automated guard assertions.

## 1. Visual Parity Masks (`qa/tests/qa_harness_tests.rs`)

`intentional_fix_ignore_rects` masks only the specific regions below during Phase-0 cross-engine comparison (`PixelDiffConfig::electron_phase0_parity()`). Every masked UI fix has a positive assertion in `verify_intentional_audit_fixes` or `crates/ui/tests/ui_tests.rs` so masking cannot hide regressions.

| ID | Affected Goldens | Intentional Change in Rust | Guard Assertion |
|---|---|---|---|
| **A-01 (Light Titlebar)** | `welcome-*-light.png` | Renders a bright frosted light strip (`rgba(245, 247, 252, 0.94)`) under the light-theme titlebar so dark ink stays `>13:1` legible over dark welcome shaders. | `verify_intentional_audit_fixes` asserts mean titlebar luma `> 200.0`; `ui_tests::audit_ui_regressions_a00_through_a14` checks `titlebar-light-strip`. |
| **A-01 (Playback Scrim)** | `playback-sample-1280x720.png` | Renders a subtle dark top gradient scrim (`titlebar-top-scrim`) over active video so white titlebar buttons stay legible over bright scenes; also masks the transient `"Loaded 1 file(s)"` toast caught in the legacy Electron capture. | `verify_intentional_audit_fixes` asserts top-right luma `< 235.0` over bright video bars. |
| **A-09 (Accordion Cards)** | `modal-bgAccordionPopover-1280x720.png` | Unselected background accordion cards display colored preview gradients and compact labels for instant visual identification. | `verify_intentional_audit_fixes` checks non-flat preview pixels; `ui_tests::parity_fixes_1_to_7_ui_animations_previews_toasts_notices`. |
| **A-13 (Welcome Actions)** | `welcome-*`, `shader-*`, `overlay-*`, `playlist-*`, `modal-{speed,audio,networkStream}Modal-*` | Omits the empty blank recent-files pill when history is empty, shifting `Open File` / `Open Link` vertically. | `ui_tests::golden_parity_welcome_controls_modals_playlist_and_overlays`. |
| **A-14 (Compact Controls)** | `welcome-640x360-*.png` | Adds `>= 8px` breathing room between the volume slider thumb and time readout at narrow widths. | `ui_tests::audit_ui_regressions_a00_through_a14`. |
| **Settings Save Path Label** | `modal-settingsModal-1280x720.png` | Displays `"Default (App Data/Screenshots)"` instead of the ephemeral capture machine temp path recorded in the Phase-0 Electron capture. | `ui_tests::taffy_layouts_across_three_viewports_osds_bezel_carousel_and_7_modals`. |

## 2. Behavioral & Feature Additions Beyond Electron Reference

| Area | Change in Rust | Rationale | Verification |
|---|---|---|---|
| **Fullscreen Height (`-1px` inset)** | `WindowSubclass::set_fullscreen` and `exit_mini_player_to_fullscreen` size fullscreen windows to `monitor.height - 1` and invoke `ITaskbarList2::MarkFullscreenWindow`. | Keeps DXGI on DWM `Composed: Flip` and prevents cross-GPU Optimus corner pulsing on 144 Hz laptops while still hiding the taskbar. | `crates/app/tests/live_winit_fullscreen_test.rs` + `crates/win32-shell/tests/win32_integration.rs`. |
| **Shortcut Catalog (`53` entries)** | Adds `toggle-mini-player` (`Alt+KeyP`) under `View & Interface` (53 total vs 52 in Electron). | Exposes customizable keyboard control for Picture-in-Picture mode. | `crates/ui/tests/ui_tests.rs` (`SHORTCUT_CATALOG.len() == 53`) + `crates/core/tests/phase1_core_tests.rs`. |
| **Picture-in-Picture (Mini Player)** | Floating always-on-top compact window (`480x270` default, `300x170` min) with top/bottom dark gradient scrims (`pip-top-scrim`, `pip-bottom-scrim`), dynamic seek-step skip controls, screenshot actions, and mini-aware AccessKit tree. | Native Rust enhancement not present in Electron `v12.6.0`. | `crates/ui/tests/ui_tests.rs` (`mini_player_overlay_renders_pip_controls_and_hides_when_idle`), `crates/app/src/input.rs`, `crates/app/tests/phase5_app_tests.rs`. |
| **Embedded WebView2 Sign-In Fallback** | `crates/media-services/src/youtube_webview2.rs` provides an embedded WebView2 fallback when external Chrome/Edge CDP sign-in is unavailable. | Ensures YouTube sign-in works on Windows systems without external Chromium browsers. | `crates/media-services/src/youtube_webview2.rs` unit tests + `crates/app/src/media_bridge.rs` routing test. |
