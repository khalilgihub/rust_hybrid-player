//! Per-client mpv input bindings relayed to Rust as `client-message` events.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngExt;

use crate::error::Result;

/// Native-surface bindings from `mpv-process.js:176-206`.
pub const INPUT_CONF_CONTENT: &str = concat!(
    "# Hybrid Player – mpv input bindings\n",
    "# Relays input from mpv VO back to Rust\n",
    "\n",
    "# Keyboard (active when mpv native surface has OS focus)\n",
    "f    script-message hybrid-toggle-fullscreen\n",
    "F    script-message hybrid-toggle-fullscreen\n",
    "ESC  script-message hybrid-exit-fullscreen\n",
    "Escape script-message hybrid-exit-fullscreen\n",
    "SPACE script-message hybrid-toggle-play\n",
    "LEFT  script-message hybrid-seek-back-5\n",
    "RIGHT script-message hybrid-seek-forward-5\n",
    "UP    script-message hybrid-volume-up\n",
    "DOWN  script-message hybrid-volume-down\n",
    "m    script-message hybrid-toggle-mute\n",
    "a    script-message hybrid-cycle-audio\n",
    "A    script-message hybrid-cycle-audio\n",
    "s    script-message hybrid-screenshot\n",
    "S    script-message hybrid-screenshot-png\n",
    "Ctrl+u script-message hybrid-unlock-ui\n",
    "Ctrl+U script-message hybrid-unlock-ui\n",
    "\n",
    "# Mouse\n",
    "MBTN_LEFT     script-message hybrid-mouse-click\n",
    "MBTN_LEFT_DBL script-message hybrid-mouse-dblclick\n",
    "MOUSE_BTN0    script-message hybrid-mouse-click\n",
    "MOUSE_BTN0_DBL script-message hybrid-mouse-dblclick\n",
    "MBTN_MID      script-message hybrid-mouse-mid\n",
    "MBTN_BACK     script-message hybrid-mouse-back\n",
    "MBTN_FORWARD  script-message hybrid-mouse-forward\n",
);

/// Owns a private, randomized temporary directory containing `input.conf`.
///
/// Atomic directory/file creation avoids following a pre-existing path. The
/// directory remains alive for the whole mpv client and is removed on drop.
#[derive(Debug)]
pub struct TempInputConf {
    dir: PathBuf,
    path: PathBuf,
}

impl TempInputConf {
    pub fn create() -> Result<Self> {
        Self::create_in(&std::env::temp_dir(), std::process::id())
    }

    fn create_in(temp_root: &Path, pid: u32) -> Result<Self> {
        for _ in 0..128 {
            let nonce: u64 = rand::rng().random();
            let dir = temp_root.join(format!("hybrid-player-input-{pid}-{nonce:016x}"));
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }

            let path = dir.join("input.conf");
            let result = (|| -> std::io::Result<()> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                file.write_all(INPUT_CONF_CONTENT.as_bytes())?;
                Ok(())
            })();
            if let Err(err) = result {
                let _ = fs::remove_dir_all(&dir);
                return Err(err.into());
            }

            return Ok(Self { dir, path });
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to allocate a unique mpv input.conf directory",
        )
        .into())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempInputConf {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_unique_configs_and_cleans_them_up_on_drop() {
        let root_nonce: u64 = rand::rng().random();
        let root = std::env::temp_dir().join(format!(
            "hybrid-player-input-test-{}-{root_nonce:016x}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();

        let first = TempInputConf::create_in(&root, 1234).unwrap();
        let second = TempInputConf::create_in(&root, 1234).unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(first.path().file_name().unwrap(), "input.conf");
        assert!(first
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("hybrid-player-input-1234-"));
        assert_eq!(
            fs::read_to_string(first.path()).unwrap(),
            INPUT_CONF_CONTENT
        );
        assert!(INPUT_CONF_CONTENT.contains("SPACE script-message hybrid-toggle-play\n"));
        assert!(INPUT_CONF_CONTENT.contains("MBTN_LEFT_DBL script-message hybrid-mouse-dblclick\n"));

        let first_dir = first.dir.clone();
        drop(first);
        assert!(!first_dir.exists());
        assert!(second.path().is_file());

        drop(second);
        fs::remove_dir(&root).unwrap();
    }
}
