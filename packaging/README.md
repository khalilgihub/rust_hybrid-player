# Windows packaging (Rust)

## Reproducible installer

From the repository root on Windows:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1
```

This runs `cargo build --release -p hybrid-app`, verifies metadata and native inputs, stages `packaging/staging/win-unpacked`, and creates `packaging/dist/Hybrid Player-12.6.0-x64-setup.exe`. Use `-SkipBuild` only when `target/release/hybrid-app.exe` is already the intended release build. Use `-MakeNsis <path>` to select NSIS explicitly; otherwise PATH and the existing electron-builder NSIS cache are checked.

The build script never executes the installer. Installation and live shell integration should be tested in a disposable Windows VM as described in `verify-plan.md`.

## Included behavior

- Assisted per-user/per-machine NSIS installation with a selectable directory, Add/Remove Programs entry, uninstaller, and Desktop/Start Menu shortcuts.
- The ten Electron associations: `mp4`, `mkv`, `webm`, `avi`, `mov`, `mp3`, `flac`, `wav`, `ogg`, and `m4a`. Associations are advertised through OpenWith and Default Programs without replacing existing default handlers.
- App ID `com.hybridplayer.app`, existing application/file icons, six fonts, and all six icon assets (tracked under `assets/`).
- `resources/mpv/{libmpv-2.dll,d3dcompiler_43.dll,mpv.exe,yt-dlp.exe,...}` and `resources/ffmpeg/ffmpeg.exe`, matching the packaged lookup order in `crates/core/src/binary_resolver.rs`. An optional user-data `bin/yt-dlp.exe` still takes precedence for updates.

`Packager.toml` remains available for cargo-packager; `build-windows.ps1` is the working no-extra-framework fallback using `nsis/hybrid-player.nsi` and the shared hooks in `nsis/installer.nsh`.

To verify inputs/staging without making an installer (pass `-VendorDir <path>` when native binaries are supplied outside `vendor/` or `hybrid-player/`, or `-AllowMissingVendorBinaries` on clean CI clones):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/stage-and-verify.ps1 -Stage
```

Authenticode code signing is supported via `-SignCertSha1 <thumbprint>` or the `SIGN_CERT_SHA1` environment variable (requires Windows SDK `signtool.exe` on `PATH`; override timestamp server with `-TimestampUrl`). Installer output is unsigned on hosts without a signing certificate. Live installation, shortcuts, registry cleanup, and installed-app playback have not been exercised by the build-only verification.
