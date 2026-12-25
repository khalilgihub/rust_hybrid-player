//! Windows 11 System Media Transport Controls (SMTC) integration.
//!
//! Attaches WinRT `SystemMediaTransportControls` to the main `HWND` via
//! `ISystemMediaTransportControlsInterop::GetForWindow`, publishes playback status,
//! metadata, thumbnail, and timeline position, and forwards media key / flyout
//! button presses (`Play`, `Pause`, `Stop`, `Next`, `Previous`) to the player.

use std::path::Path;
use std::sync::mpsc;

use windows::core::{Ref, HSTRING};
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows::Win32::System::WinRT::{
    ISystemMediaTransportControlsInterop, RoGetActivationFactory, RoInitialize, RoUninitialize,
    RO_INIT_MULTITHREADED,
};

use crate::error::{Result, Win32ShellError};

/// Playback state mirrored to Windows SMTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcPlaybackStatus {
    Closed,
    Stopped,
    Playing,
    Paused,
}

impl From<SmtcPlaybackStatus> for MediaPlaybackStatus {
    fn from(value: SmtcPlaybackStatus) -> Self {
        match value {
            SmtcPlaybackStatus::Closed => MediaPlaybackStatus::Closed,
            SmtcPlaybackStatus::Stopped => MediaPlaybackStatus::Stopped,
            SmtcPlaybackStatus::Playing => MediaPlaybackStatus::Playing,
            SmtcPlaybackStatus::Paused => MediaPlaybackStatus::Paused,
        }
    }
}

/// Commands triggered from Windows SMTC flyout or hardware media keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcCommand {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    FastForward,
    Rewind,
}

/// Media metadata displayed in the Windows 11 Quick Settings media flyout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmtcMetadata {
    pub title: String,
    pub subtitle_or_artist: String,
    pub thumbnail_path: Option<String>,
    pub is_audio_only: bool,
}

/// Timeline properties (milliseconds) displayed in the Windows 11 media flyout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SmtcTimeline {
    pub start_ms: i64,
    pub end_ms: i64,
    pub position_ms: i64,
    pub min_seek_ms: i64,
    pub max_seek_ms: i64,
}

fn ms_to_timespan(ms: i64) -> TimeSpan {
    TimeSpan {
        Duration: ms.saturating_mul(10_000),
    }
}

/// RAII guard balancing a successful `RoInitialize` with `RoUninitialize` on drop.
struct RoApartmentGuard {
    initialized: bool,
}

impl RoApartmentGuard {
    fn init_mta() -> Result<Self> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self { initialized: true }),
            // The thread is already in a different apartment; WinRT is still usable and
            // no matching RoUninitialize must be called for this failed initialization.
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self { initialized: false }),
            Err(e) => Err(Win32ShellError::HResult {
                api: "RoInitialize",
                hr: e.code().0,
                message: e.message(),
            }),
        }
    }
}

impl Drop for RoApartmentGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                RoUninitialize();
            }
            self.initialized = false;
        }
    }
}

/// Windows 11 SMTC controller bound to a specific top-level `HWND`.
pub struct SmtcController {
    controls: SystemMediaTransportControls,
    button_token: i64,
    _ro_guard: RoApartmentGuard,
}

impl SmtcController {
    /// Attach SMTC to `hwnd` and return `(controller, command_receiver)`.
    pub fn attach(hwnd: HWND) -> Result<(Self, mpsc::Receiver<SmtcCommand>)> {
        if hwnd.0.is_null() {
            return Err(Win32ShellError::InvalidHwnd);
        }

        // Initialize WinRT if not already initialized on this thread; the guard balances
        // RoUninitialize when attach/drop happens on a transient thread.
        let ro_guard = RoApartmentGuard::init_mta()?;

        let class_id = HSTRING::from("Windows.Media.SystemMediaTransportControls");
        let interop: ISystemMediaTransportControlsInterop =
            unsafe { RoGetActivationFactory(&class_id) }.map_err(|e| Win32ShellError::HResult {
                api: "RoGetActivationFactory(SystemMediaTransportControls)",
                hr: e.code().0,
                message: e.message(),
            })?;

        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }
            .map_err(|e| Win32ShellError::HResult {
                api: "ISystemMediaTransportControlsInterop::GetForWindow",
                hr: e.code().0,
                message: e.message(),
            })?;

        let map_hr = |api: &'static str, e: windows::core::Error| Win32ShellError::HResult {
            api,
            hr: e.code().0,
            message: e.message(),
        };

        controls
            .SetIsEnabled(true)
            .map_err(|e| map_hr("SetIsEnabled", e))?;
        controls
            .SetIsPlayEnabled(true)
            .map_err(|e| map_hr("SetIsPlayEnabled", e))?;
        controls
            .SetIsPauseEnabled(true)
            .map_err(|e| map_hr("SetIsPauseEnabled", e))?;
        controls
            .SetIsStopEnabled(true)
            .map_err(|e| map_hr("SetIsStopEnabled", e))?;
        controls
            .SetIsNextEnabled(true)
            .map_err(|e| map_hr("SetIsNextEnabled", e))?;
        controls
            .SetIsPreviousEnabled(true)
            .map_err(|e| map_hr("SetIsPreviousEnabled", e))?;

        let (tx, rx) = mpsc::channel();
        let handler = TypedEventHandler::new(
            move |_sender: Ref<SystemMediaTransportControls>,
                  args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    if let Ok(btn) = args.Button() {
                        let cmd = match btn {
                            SystemMediaTransportControlsButton::Play => Some(SmtcCommand::Play),
                            SystemMediaTransportControlsButton::Pause => Some(SmtcCommand::Pause),
                            SystemMediaTransportControlsButton::Stop => Some(SmtcCommand::Stop),
                            SystemMediaTransportControlsButton::Next => Some(SmtcCommand::Next),
                            SystemMediaTransportControlsButton::Previous => {
                                Some(SmtcCommand::Previous)
                            }
                            SystemMediaTransportControlsButton::FastForward => {
                                Some(SmtcCommand::FastForward)
                            }
                            SystemMediaTransportControlsButton::Rewind => Some(SmtcCommand::Rewind),
                            _ => None,
                        };
                        if let Some(cmd) = cmd {
                            let _ = tx.send(cmd);
                        }
                    }
                }
                Ok(())
            },
        );

        let button_token = controls
            .ButtonPressed(&handler)
            .map_err(|e| map_hr("ButtonPressed", e))?;

        Ok((
            Self {
                controls,
                button_token,
                _ro_guard: ro_guard,
            },
            rx,
        ))
    }

    pub fn set_playback_status(&self, status: SmtcPlaybackStatus) -> Result<()> {
        self.controls
            .SetPlaybackStatus(status.into())
            .map_err(|e| Win32ShellError::HResult {
                api: "SetPlaybackStatus",
                hr: e.code().0,
                message: e.message(),
            })
    }

    pub fn set_metadata(&self, meta: &SmtcMetadata) -> Result<()> {
        let updater = self
            .controls
            .DisplayUpdater()
            .map_err(|e| Win32ShellError::HResult {
                api: "DisplayUpdater",
                hr: e.code().0,
                message: e.message(),
            })?;

        // Clear previous metadata & thumbnail first so tracks with `thumbnail_path: None`
        // never retain stale artwork from the prior media item.
        let _ = updater.ClearAll();

        if meta.is_audio_only {
            let _ = updater.SetType(MediaPlaybackType::Music);
            if let Ok(music) = updater.MusicProperties() {
                let _ = music.SetTitle(&HSTRING::from(meta.title.as_str()));
                let _ = music.SetArtist(&HSTRING::from(meta.subtitle_or_artist.as_str()));
            }
        } else {
            let _ = updater.SetType(MediaPlaybackType::Video);
            if let Ok(video) = updater.VideoProperties() {
                let _ = video.SetTitle(&HSTRING::from(meta.title.as_str()));
                let _ = video.SetSubtitle(&HSTRING::from(meta.subtitle_or_artist.as_str()));
            }
        }

        if let Some(thumb) = &meta.thumbnail_path {
            let p = Path::new(thumb);
            if p.exists() {
                let uri_str = local_path_to_file_uri(p);
                if let Ok(uri) = Uri::CreateUri(&HSTRING::from(uri_str)) {
                    if let Ok(stream_ref) = RandomAccessStreamReference::CreateFromUri(&uri) {
                        let _ = updater.SetThumbnail(&stream_ref);
                    }
                }
            }
        }

        updater.Update().map_err(|e| Win32ShellError::HResult {
            api: "DisplayUpdater::Update",
            hr: e.code().0,
            message: e.message(),
        })
    }

    pub fn set_timeline(&self, timeline: SmtcTimeline) -> Result<()> {
        let props = SystemMediaTransportControlsTimelineProperties::new().map_err(|e| {
            Win32ShellError::HResult {
                api: "SystemMediaTransportControlsTimelineProperties::new",
                hr: e.code().0,
                message: e.message(),
            }
        })?;

        let _ = props.SetStartTime(ms_to_timespan(timeline.start_ms.max(0)));
        let _ = props.SetEndTime(ms_to_timespan(timeline.end_ms.max(timeline.start_ms)));
        let _ = props.SetPosition(ms_to_timespan(timeline.position_ms.max(0)));
        let _ = props.SetMinSeekTime(ms_to_timespan(timeline.min_seek_ms.max(0)));
        let _ = props.SetMaxSeekTime(ms_to_timespan(
            timeline.max_seek_ms.max(timeline.min_seek_ms),
        ));

        self.controls
            .UpdateTimelineProperties(&props)
            .map_err(|e| Win32ShellError::HResult {
                api: "UpdateTimelineProperties",
                hr: e.code().0,
                message: e.message(),
            })
    }

    pub fn set_navigation_enabled(&self, can_next: bool, can_previous: bool) -> Result<()> {
        let _ = self.controls.SetIsNextEnabled(can_next);
        let _ = self.controls.SetIsPreviousEnabled(can_previous);
        Ok(())
    }
}

impl Drop for SmtcController {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.button_token);
        let _ = self.controls.SetIsEnabled(false);
    }
}

/// Converts a local filesystem path into a properly percent-encoded `file:///` URI
/// safe for `Windows.Foundation.Uri::CreateUri` (handling `#`, `%`, `?`, spaces, and UTF-8).
/// UNC paths map to `file://server/share/...`; verbatim `\\?\UNC\server\share` paths
/// are normalized to the same form before encoding.
pub fn local_path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if raw.starts_with("file:///") {
        return raw;
    }
    let mut normalized = raw.as_str();
    let unc_verbatim;
    let lower = normalized.to_ascii_lowercase();
    if lower.starts_with("//?/unc/") {
        unc_verbatim = format!("//{}", &normalized[8..]);
        normalized = unc_verbatim.as_str();
    } else if let Some(stripped) = normalized.strip_prefix("//?/") {
        normalized = stripped;
    }

    let is_unc = normalized.starts_with("//");
    let mut out = String::with_capacity(normalized.len() + 16);
    out.push_str(if is_unc { "file:" } else { "file:///" });
    let bytes = normalized.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Preserve Windows drive colon (e.g. `C:`) and unreserved/path characters
        let is_drive_colon = !is_unc && i == 1 && b == b':' && bytes[0].is_ascii_alphabetic();
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
            || is_drive_colon
        {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::local_path_to_file_uri;
    use std::path::Path;

    #[test]
    fn percent_encodes_special_chars_in_file_uri() {
        let uri = local_path_to_file_uri(Path::new(r"C:\My Videos\100% #1?clip.jpg"));
        assert_eq!(uri, "file:///C:/My%20Videos/100%25%20%231%3Fclip.jpg");
    }

    #[test]
    fn maps_unc_and_verbatim_unc_paths_to_file_uris() {
        assert_eq!(
            local_path_to_file_uri(Path::new(r"\\server\share\thumb one.jpg")),
            "file://server/share/thumb%20one.jpg"
        );
        assert_eq!(
            local_path_to_file_uri(Path::new(r"\\?\UNC\server\share\thumb.jpg")),
            "file://server/share/thumb.jpg"
        );
        assert_eq!(
            local_path_to_file_uri(Path::new(r"\\?\C:\Music\a b.jpg")),
            "file:///C:/Music/a%20b.jpg"
        );
    }
}
