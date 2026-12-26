# Hybrid Player (Rust)

A native Windows desktop media player built in **Rust**, **wgpu (DirectX 12)**, and **libmpv**, featuring zero-copy GPU video compositing, SDF glassmorphism overlays, animated welcome backdrops, and native Win32 shell integration.

![Rust](https://img.shields.io/badge/Rust-1.87%2B-orange?logo=rust)
![wgpu](https://img.shields.io/badge/wgpu-30-blue)
![libmpv](https://img.shields.io/badge/libmpv-embedded-red)
![Platform](https://img.shields.io/badge/Platform-Windows%20x64-0078D6?logo=windows)
![License](https://img.shields.io/badge/License-MIT-green)

> The original Electron implementation is kept under `hybrid-player/` as the migration reference oracle.

---

## Highlights

- **Embedded `libmpv` + DX12/D3D11/WGL Bridge (`DxBridge`)**: Renders `vo=libmpv` frames into shared D3D11/DX12 textures with GPU fence sync so custom `wgpu` glass/UI overlays composite smoothly over video, with automatic `mpv --wid` (`--vo=gpu`, `d3d11va`) fallback if interop is unavailable.
- **Hardware-Accelerated Decoding**: Defaults to `hwdec=nvdec,auto-copy` with `hwdec-codecs=h264,hevc,vp9,av1` (zero-copy CUDA interop on NVIDIA GPUs, automatic `auto-copy` fallback on AMD/Intel).
- **HDR-Ready Video Compositor**: Automatic SDR/HDR10 PQ/scRGB surface negotiation, 1:1 nearest blit at native size, and separable linear-light Mitchell-Netravali scaling when resized.
- **Glassmorphism UI & Accessibility**: Built with `taffy`, `cosmic-text`, `resvg`, and `accesskit` across Dark, OLED, and Light themes with Dual-Kawase backdrop blur and responsive control bar layouts.
- **Procedural Welcome Shaders**: Dither Waves, Particles, Faulty Terminal, Grid Motion (with custom images), and OLED None.
- **Screenshot Suite & Clip Recording**: Tap `S` for instant capture, hold `S` for burst mode, `Shift+S` for PNG, `D`/`Z` for LIFO delete/restore, `Ctrl+D`/`Ctrl+Z` for visual selector carousels, and `Ctrl+S` for FFmpeg clip recording.
- **Audio, Subtitles & Streaming**: 10-band graphic equalizer with presets, multi-track switching, live subtitle delay & styling, A-B repeat, frame stepping, playlist sidebar with drag-and-drop, and YouTube/network streaming via `yt-dlp` (with PO token & WebView2 auth helpers).
- **Native Windows Integration**: Frameless DWM windowing with snap layouts, Aero-zoom, multi-monitor DPI handling, single-instance mutex/named-pipe forwarding, SMTC media controls, Recycle Bin trash support, and `timeBeginPeriod(1)` timer guard.
- **Local Persistence**: Offline JSON database for resume positions, playback history, playlists, shortcuts, and preferences.

---

## Workspace Architecture

| Crate | Purpose |
|---|---|
| [`crates/core`](crates/core) | Persistent JSON DB (`db.rs`), playlists, media scanner, shortcuts catalog (`53` entries), equalizer presets, network helpers, track models, and binary resolver. |
| [`crates/mpv-engine`](crates/mpv-engine) | Dynamic `libmpv-2.dll` FFI loader (`ffi.rs`), async event/property client (`client.rs`), startup options (`config.rs`), `DxBridge` WGL/D3D11/DX12 interop (`dx_bridge.rs`), input config, and seek thumbnailer. |
| [`crates/win32-shell`](crates/win32-shell) | Window subclassing & fullscreen (`subclass.rs`), DWM styles (`dwm.rs`), SMTC (`smtc.rs`), high-res timer / single-instance / Recycle Bin (`os_integration.rs`), clipboard, and companion auth window. |
| [`crates/shaders`](crates/shaders) | `wgpu` context, render graph, `ScenePass` (1:1 & Mitchell scaling, HDR color transforms), Dual-Kawase blur pyramid, SDF glass renderer, UI quads, and welcome shaders. |
| [`crates/media-services`](crates/media-services) | `yt-dlp` runner & updater, FFmpeg clip recording, PO token provider, and YouTube auth / WebView2 integration. |
| [`crates/ui`](crates/ui) | Layout engine (`taffy`), text shaping (`cosmic-text`), SVG catalog (`resvg`), icons, motion keyframes, theme tokens, state machine, and AccessKit tree. |
| [`crates/app`](crates/app) | Desktop binary (`hybrid-app`): winit event loop, renderer/GPU bridge, CLI parsing, input handling, media bridge, network monitor, and optional `perf_probe` diagnostics. |

---

## Requirements

- **Windows 10/11 (x64)**
- **Rust 1.87+** (`cargo`)
- Native media binaries resolved from packaged `resources/` or `hybrid-player/mpv/` (see `crates/core/src/binary_resolver.rs`):
  - `libmpv-2.dll` (plus `mpv.exe`, `d3dcompiler_43.dll`)
  - `yt-dlp.exe` (optional user-data `bin/yt-dlp.exe` overrides for updates)
  - `ffmpeg.exe` (for clip recording and snapshots)

---

## Build & Run

> **Note on runtime binaries:** `hybrid-app.exe` resolves `libmpv-2.dll`, `mpv.exe`, `yt-dlp.exe`, and `ffmpeg.exe` from a sibling `resources/` directory (or from a dev `hybrid-player/mpv/` checkout / `HYBRID_VENDOR_DIR`). For a self-contained runnable folder, stage first with `packaging/stage-and-verify.ps1 -Stage` and launch `packaging\staging\win-unpacked\Hybrid Player.exe`.

```powershell
# Build release binary
cargo build --release -p hybrid-app

# Stage binary + resources/ into packaging/staging/win-unpacked
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/stage-and-verify.ps1 -Stage

# Run the staged app (opens welcome screen)
.\packaging\staging\win-unpacked\"Hybrid Player.exe"

# Run with a media file (use `--` before filenames that may start with `-`)
.\packaging\staging\win-unpacked\"Hybrid Player.exe" -- "C:\path\to\video.mkv"

# Print CLI options / version directly from the target binary
.\target\release\hybrid-app.exe --help
.\target\release\hybrid-app.exe --version
```

### Windows Installer Packaging

```powershell
# Build release binary, stage assets, and generate NSIS installer
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1

# Stage and verify inputs without building an installer
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/stage-and-verify.ps1 -Stage
```

Outputs are written to `packaging/staging/win-unpacked` and `packaging/dist/Hybrid Player-12.6.0-x64-setup.exe`. See [`packaging/README.md`](packaging/README.md) for details.

---

## Testing

```powershell
# Unit & integration tests per crate
cargo test -p hybrid-core -p hybrid-mpv-engine -p hybrid-win32-shell -p hybrid-shaders -p hybrid-media-services
cargo test -p hybrid-app --lib
cargo test -p hybrid-app --test phase5_app_tests
cargo test -p hybrid-app --test live_hardware_resilience_tests
```

---

## Default Keyboard Shortcuts

| Key | Action |
|---|---|
| `Space` / `K` | Play / Pause |
| `F` | Toggle Fullscreen |
| `Alt+P` | Toggle Picture-in-Picture (Mini Player) |
| `Esc` | Dismiss modal/selector, exit mini player, or exit fullscreen |
| `←` / `→` | Seek backward / forward |
| `↑` / `↓` | Volume up / down |
| `M` | Mute |
| `0` – `9` | Seek to 0% – 90% |
| `[` / `]` | Playback speed down / up |
| `.` / `,` | Frame step forward / backward |
| `S` (tap / hold) | Screenshot / burst capture |
| `Shift+S` | PNG screenshot |
| `D` / `Z` | Delete / restore latest screenshot |
| `Ctrl+D` / `Ctrl+Z` | Open delete / restore screenshot selector |
| `Ctrl+S` | Start / stop clip recording |
| `A` / `C` / `G` / `H` | Audio track / Subtitles / Sub delay −100 ms / +100 ms |
| `E` / `I` / `L` / `R` | Equalizer / Stats overlay / Repeat / A-B loop |
| `N` / `P` | Next / Previous playlist item |
| `Ctrl+O` / `Ctrl+Shift+O` / `Ctrl+F` / `Ctrl+N` | Open file / multiple files / folder / URL |
| `Ctrl+L` / `Ctrl+,` / `B` / `Ctrl+Q` | Playlist / Settings / Welcome backgrounds / Quit |

*(All 53 shortcut actions are customizable in Settings.)*

---

## Notable Windows / mpv Fixes

- **`MPV_HRT=never` default (`crates/mpv-engine/src/ffi.rs`)**: Prevents `libmpv`'s 65 per-wait `NtSetTimerResolution` calls from stalling `core`/`vo` threads on Windows 11 while `HighResTimerGuard` holds a steady `timeBeginPeriod(1)`.
- **Target-time pacing (`MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME = 1`)**: Keeps 24 fps → high-refresh frame pacing smooth inside `DxBridge`.
- **Fullscreen DWM compositing (`crates/win32-shell/src/subclass.rs`)**: Uses a `1 px` shorter borderless fullscreen rect paired with `ITaskbarList2::MarkFullscreenWindow(hwnd, true)` to keep DXGI on `Composed: Flip` (eliminating cross-GPU Optimus corner pulsing on 144 Hz laptops) while hiding the taskbar and preserving `DxBridge` + `nvdec` + glass overlays.
- **Diagnostics (`HYBRID_PERF_PROBE`)**: Set `HYBRID_PERF_PROBE=<log-path>` (non-empty) to enable opt-in low-overhead frame/stall probes (`mpv.sync.slow`, `hb.gap`, and stall thread stacks in `<log-path>.dx` and `%TEMP%\hybrid-mpv-perf.log`). When set, the app also isolates its single-instance mutex/pipe (`Local\com.hybridplayer.app.perf-probe` / `\\.\pipe\hybrid-player-perf-probe`) so a probed diagnostic session can run alongside an active player window.

---

## Language & Localization Scope

Hybrid Player v12.6.0 targets **English (LTR)** UI copy only. Unicode text input (including IME composition for CJK/dead-key input) and Unicode playlist/media filenames are supported, while full multi-language UI translation catalogs and RTL layout mirroring are intentionally out of scope for v12.6.0 and deferred to a future release.

---

## License

MIT
