# Phase 0 Golden Reference Captures

Captured from the live Electron `hybrid-player` application (`v12.6.0`, Electron `^40.10.2`, Playwright `_electron.launch`) on `2026-11-12` into `.rust-migration/golden/`. Full machine-readable metadata is in [capture-manifest.json](capture-manifest.json). Intentional Rust divergences from these frozen Phase-0 Electron goldens are documented in [APPROVED_DEVIATIONS.md](../APPROVED_DEVIATIONS.md).

## Captured Screenshots (27 PNGs)

### 1. Responsive Breakpoints x Themes (Welcome Screen, `bg=dither`)
| File | Viewport (`innerWidth x innerHeight`) | Theme | Bytes |
| --- | --- | --- | --- |
| `welcome-1280x720-dark.png` | `1280x720` | `dark` | `37408` |
| `welcome-1280x720-oled.png` | `1280x720` | `oled` | `36395` |
| `welcome-1280x720-light.png` | `1280x720` | `light` | `35300` |
| `welcome-900x600-dark.png` | `900x600` | `dark` | `28200` |
| `welcome-900x600-oled.png` | `900x600` | `oled` | `27761` |
| `welcome-900x600-light.png` | `900x600` | `light` | `28162` |
| `welcome-640x360-dark.png` | `640x360` | `dark` | `21766` |
| `welcome-640x360-oled.png` | `640x360` | `oled` | `21170` |
| `welcome-640x360-light.png` | `640x360` | `light` | `21297` |

### 2. Welcome Background Shaders (`1280x720`, `dark`)
| File | Background | Bytes | Notes |
| --- | --- | --- | --- |
| `shader-dither-1280x720.png` | `dither` | `39036` | Full 8x8 Bayer Perlin wave render verified visually |
| `shader-particles-1280x720.png` | `particles` | `26339` | Recaptured after fixing the `particles.js` TDZ bootstrap bug; `nonZeroPixels: 420` |
| `shader-faulty-1280x720.png` | `faulty` | `610785` | CRT dot-matrix + scanlines + curvature render verified visually |
| `shader-gridmotion-1280x720.png` | `gridmotion` | `817146` | `-12deg` tilted gradient/text lattice render verified visually |
| `shader-none-1280x720.png` | `none` | `21502` | Pure `#000000` welcome background |

### 3. Modals & Background Accordion Popover (`1280x720`, `dark`, `bg=dither`)
| File | Element | Bytes |
| --- | --- | --- |
| `modal-equalizerModal-1280x720.png` | `#equalizerModal` | `44028` |
| `modal-speedModal-1280x720.png` | `#speedModal` | `65385` |
| `modal-subtitleModal-1280x720.png` | `#subtitleModal` | `68634` |
| `modal-audioModal-1280x720.png` | `#audioModal` | `60977` |
| `modal-settingsModal-1280x720.png` | `#settingsModal` | `74720` |
| `modal-networkStreamModal-1280x720.png` | `#networkStreamModal` | `46510` |
| `modal-bgSettingsModal-1280x720.png` | `#bgSettingsModal` | `86514` |
| `modal-bgAccordionPopover-1280x720.png` | `#bgSettingsModal` + `#bgAccordionPopover` | `132888` |

### 4. Drawer, Overlays & Sample Playback (`1280x720`, `dark`, `bg=dither`)
| File | State / Overlay | Bytes |
| --- | --- | --- |
| `playlist-open-1280x720.png` | Open `#playlistPanel` (`320px` right drawer) | `56598` |
| `overlay-clip-bezel-tab-1280x720.png` | Top bezel clip tab (`#recordingIndicator.active.clip-active`, `00:00.0` + stop button) | `42755` |
| `overlay-burst-pill-1280x720.png` | Burst screenshot recording pill (`#recordingIndicator.active`, count `12`) | `48301` |
| `overlay-screenshot-carousel-1280x720.png` | `#screenshotPreview.carousel-mode` (`2 / 2` synthetic SMPTE-style test PNG; captured at `1920x1020` physical = `1536x816` logical @ `1.25x` DPR) | `63045` |
| `playback-sample-1280x720.png` | Active `libmpv` video playback (`hybrid-player/test-sample.mp4`) + full player control bar | `292064` |

## Particles Golden Recapture (`shader-particles-1280x720.png`)

The original Phase-0 particles capture was blank (`nonZeroPixels: 0`, byte-identical to `shader-none-1280x720.png`) because `hybrid-player/src/renderer/modules/particles.js` declared `const resumeLoop` after the initial `resize(true)` call and threw a temporal-dead-zone `ReferenceError` before scheduling its render loop. The oracle declaration order was fixed (moving `resize(true)` below `resumeLoop`), and the golden was recaptured on `2026-12-16` at `1280x720` logical (`1600x900` physical @ `1.25x` DPR) with `welcomeBackground = particles` and `welcomeQuality = medium`. The recaptured canvas renders non-zero RGB pixels (`nonZeroPixels: 420`; `canvasInfo` in `capture-manifest.json`), and the QA suite now compares both the particles golden and the shader-none background baseline (asserting the particles frame actually differs from `none`).
