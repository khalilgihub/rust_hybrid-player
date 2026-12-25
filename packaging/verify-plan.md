# Windows Verification Plan (`hybrid-app`)

This document defines the live Windows verification workflow for the native Rust `hybrid-app` (`Hybrid Player.exe`) and its `win-unpacked` / NSIS installer artifacts. It pairs unit/integration tests across the Rust workspace with native Windows UI Automation (`IUIAutomation` over `accesskit_winit`), real `SendInput` keyboard/mouse events, live `HWND`/DWM inspection, installer/registry verification, and headless pixel-diff comparison against `.rust-migration/golden/`.

Intentional Rust deviations from the legacy Phase-0 Electron goldens are cataloged in [`.rust-migration/APPROVED_DEVIATIONS.md`](../.rust-migration/APPROVED_DEVIATIONS.md).

---

## 1. Prerequisites & Build Commands

- **Strict lint & workspace tests**:
  ```powershell
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo test --manifest-path qa/Cargo.toml
  ```
- **Build binary**: `cargo build --release -p hybrid-app`
- **Stage & verify resources**:
  `powershell -ExecutionPolicy Bypass -File packaging/stage-and-verify.ps1 -Stage`
- **Build NSIS installer**:
  - `powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1`
  - Or `cargo packager --release --config packaging/Packager.toml --formats nsis`
- **Sample media** (when testing with local sample files): `hybrid-player/test-sample.mp4` and `hybrid-player/test-audio.mp3`.

---

## 2. Live `HWND`, DWM & Hardware Resilience Suites

Automated Rust live suites already implemented in the workspace:
- `cargo test -p hybrid-win32-shell --test win32_integration`
- `cargo test -p hybrid-app --test live_winit_fullscreen_test`
- `cargo test -p hybrid-app --test live_hardware_resilience_tests`
- Live UIA / snapshot harness in `qa/tests/qa_harness_tests.rs` (launches `hybrid-app.exe` with an isolated `--app-data-dir <DIR>`):

1. **Startup & Zero White Flash**:
   - Main window class background brush (`GCLP_HBRBACKGROUND`) == `NULL_BRUSH`.
   - Initial style bitmask matches `hybrid_win32_shell::FRAMELESS_WINDOW_STYLE_MASK`.
   - `DwmGetWindowAttribute(hwnd, DWMWA_NCRENDERING_ENABLED)` == `TRUE`.
   - Cold-start/welcome clear color matches `#000000` and idle video clear matches `#0c0d12`.
2. **Frameless Resize & Zero `SWP_FRAMECHANGED` Flicker**:
   - Interactive edge resize maintains `WS_CLIPCHILDREN | WS_CLIPSIBLINGS`, `WVR_REDRAW`, and avoids redundant `SWP_FRAMECHANGED` inside `WM_EXITSIZEMOVE`.
3. **Hit-Test (`WM_NCHITTEST`), Win11 Snap Layouts & Drag-From-Maximize**:
   - Maximize button rect -> `HTMAXBUTTON` (`9`).
   - Minimize/Close/Titlebar controls -> `HTCLIENT` (`1`) taking precedence over 8-DIP borders.
   - Titlebar drag strip -> `HTCAPTION` (`2`).
   - Unexcluded 8-DIP corners/edges -> `HTTOPLEFT`..`HTBOTTOMRIGHT`.
   - Double-click caption toggles maximize; drag-from-maximize restores windowed bounds proportionally under cursor X clamped to monitor work area.
4. **Fullscreen <-> Maximized <-> Windowed <-> Mini Player State Machine**:
   - Entering fullscreen (`F`) strips `WS_CAPTION`, sizes to `(monitor.left, monitor.top, monitor.width, monitor.height - 1)` so DXGI stays on DWM `Composed: Flip` (preventing Optimus 144 Hz corner pulsing), and calls `ITaskbarList2::MarkFullscreenWindow(hwnd, true)` to hide the taskbar.
   - Exiting fullscreen (`Escape` / `F`) returns cleanly to prior maximized or windowed state with restored `FRAMELESS_WINDOW_STYLE_MASK`.
   - Toggling Mini Player (`Alt+P`) enters floating always-on-top PiP (`480x270` default, `300x170` min); `Escape` or `Alt+P` exits back to prior state; `F` transitions directly from Mini Player to fullscreen.
5. **Multi-Monitor DPI (`WM_DPICHANGED`) & GPU Recovery**:
   - Verified by `live_mixed_dpi_wm_dpichanged_updates_winit_scale_factor`, `live_dx_bridge_recreate_recovery_and_fast_resize`, and `live_wgpu_warp_software_fallback_initializes_render_graph`.

---

## 3. Windows UI Automation (`IUIAutomation` over `accesskit_winit`)

Using `windows::Win32::UI::Accessibility::IUIAutomation` (`qa/src/uia_runner.rs`):

1. **Root & Tree Discovery**:
   - Locate `Hybrid Player` top-level `IUIAutomationElement` by `PID` (`UIA_ProcessIdPropertyId`).
   - Verify non-empty `ControlType` + `Name` nodes for:
     - Welcome Screen (`Open File`, `Open Link`, and up to 5 recent file entries when history is non-empty).
     - Titlebar (`Minimize`, `Maximize`, `Close`; or `Mini Player Titlebar` with `Minimize`, `Exit Mini Player`, `Close` in PiP mode).
     - Playback Controls (`Seek Progress` slider, `Previous Track`, `Play`/`Pause`, `Next Track`, `Mute`, `Volume` slider, `Welcome Effects`, `Playback Speed`, `Equalizer`, `Audio Track`, `Subtitles`, `Playlist`, `Repeat`, `Shuffle`, `A-B Loop`, `Lock Controls`, `Video Quality`, `Settings`, `Mini Player`, `Fullscreen`; or `Mini Player Controls` in PiP mode).
2. **Keyboard Focus & Modal Inertness (7 Modals + Popovers)**:
   - Verify modal inertness (`root.children == [A11Y_MODAL_ID]`) across all 7 modals: `Equalizer`, `Speed`, `Subtitles`, `Audio`, `Settings`, `NetworkStream`, and `BgSettings` (plus `#bgAccordionPopover`).
3. **Live Regions & OSD Accessibility**:
   - Trigger Volume / Speed / Screenshot -> verify `A11Y_LIVE_OSD_ID` (`Live::Polite`) updates its accessible label.

---

## 4. Real `SendInput` & Interactive Smoke Checks

1. **CLI & Single-Instance Forwarding**:
   - `hybrid-app.exe --help` and `--version` exit `0` immediately; unknown flags or unsupported `--file` inputs exit `2` with an error message.
   - Launching instance #2 with a media file forwards over the single-instance named pipe and exits `0`; setting `HYBRID_PERF_PROBE=<log-path>` isolates mutex/pipe names for side-by-side diagnostics.
2. **Playback, Lock Mode, Idle Cursor (`2000ms`), and Chrome Auto-Hide (`2500ms`)**:
   - `Space`/`K` play/pause, arrows seek/volume, `[`/`]` speed, `M` mute, `Alt+P` Mini Player, `F` fullscreen.
   - Idle playback hides cursor after `2000ms` and chrome after `2500ms` unless hovered or blocked by a modal/dropdown.
   - UI Lock gates shortcuts except allowed lock-safe actions (`Ctrl+U` unlock, screenshot actions).
3. **Screenshots, Burst Hold (`S`), Carousel (`Ctrl+D` / `Ctrl+Z`), and Clip Recording (`Ctrl+S`)**:
   - Tap `S` for single capture, hold `S` (`>= 200ms`) for burst, `Shift+S` for PNG, `D`/`Z` for Recycle Bin trash/restore, `Ctrl+D`/`Ctrl+Z` for carousels.
   - `Ctrl+S` starts/stops FFmpeg lossless clip export; quitting during an in-flight clip save cancels FFmpeg cleanly and removes any temporary `.part` file without leaving partial output.
4. **YouTube Sign-In (External Companion Auth + WebView2 Fallback)**:
   - Prefers external Chrome/Edge CDP sign-in paired with the native Win32 companion status window (`500x405` DIPs), with automatic fallback to embedded WebView2 (`crates/media-services/src/youtube_webview2.rs`) when no external browser is available.

---

## 5. Installer & File Association Smoke (NSIS)

1. Run `powershell -ExecutionPolicy Bypass -File packaging/stage-and-verify.ps1 -Stage`.
2. Install NSIS package silently (`/S /D=C:\Temp\HybridPlayerInstallTest`) and verify:
   - `Hybrid Player.exe` (with embedded `assets/icons/icon.ico` and version info), `resources\mpv\libmpv-2.dll`, `d3dcompiler_43.dll`, `yt-dlp.exe`, `resources\ffmpeg\ffmpeg.exe`, `resources\assets\fonts\*`, `resources\assets\icons\*`.
   - Desktop & Start Menu `.lnk` shortcuts and HKCU `Software\Classes\AppUserModelId\com.hybridplayer.app`.
   - File associations for all 10 extensions (`mp4, mkv, webm, avi, mov, mp3, flac, wav, ogg, m4a`).
3. Launch installed `Hybrid Player.exe`, verify Welcome + DX12 + `libmpv` startup, close cleanly, run `"Uninstall Hybrid Player.exe" /S`, and confirm cleanup.

---

## 6. Headless Visual Regression Against `.rust-migration/golden/`

1. Single capture syntax:
   ```powershell
   .\target\debug\hybrid-app.exe --headless-snapshot out.png --width 1280 --height 720 --theme dark --welcome-bg dither
   ```
2. Full 27-golden comparison suite:
   ```powershell
   cargo build -p hybrid-app
   cargo test --manifest-path qa/Cargo.toml --test qa_harness_tests live_headless_snapshot_golden_suite -- --ignored --nocapture
   ```
3. Evaluates MAE, RMSE, 8x8 luminance SSIM, outlier ratio, and positive pixel checks (`verify_intentional_audit_fixes`) for all approved deviation regions documented in `.rust-migration/APPROVED_DEVIATIONS.md`.
