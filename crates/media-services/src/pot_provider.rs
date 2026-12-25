use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const POT_DEFAULT_PORT: u16 = 4416;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PotProviderStatus {
    pub is_running: bool,
    pub port: u16,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub server_uptime: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct PingResponse {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    server_uptime: Option<f64>,
    #[serde(default)]
    uptime: Option<f64>,
}

/// Pings the local PO Token HTTP server at `http://127.0.0.1:{port}/ping`.
pub async fn ping_pot_provider(port: u16) -> Option<PotProviderStatus> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
        .ok()?;
    let url = format!("http://127.0.0.1:{port}/ping");
    let resp = client.get(&url).send().await.ok()?;
    if resp.status().is_success() {
        let ping_data: PingResponse = resp.json().await.ok()?;
        let server_uptime = ping_data.server_uptime.or(ping_data.uptime);
        if ping_data.version.is_none() && server_uptime.is_none() {
            return None;
        }
        Some(PotProviderStatus {
            is_running: true,
            port,
            version: ping_data.version,
            server_uptime,
        })
    } else {
        None
    }
}

/// Searches standard locations for the compiled bgutil-pot `main.js` server script.
/// Precedence favors bundled read-only install directories (`exe_dir`) over user-writable paths.
pub fn locate_pot_server_script(user_data_dir: &Path) -> Option<PathBuf> {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            for p in [
                exe_dir
                    .join("resources")
                    .join("bgutil-pot")
                    .join("server")
                    .join("build")
                    .join("main.js"),
                exe_dir
                    .join("bgutil-pot")
                    .join("server")
                    .join("build")
                    .join("main.js"),
            ] {
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }

    let candidates = [
        user_data_dir
            .join("bgutil-pot")
            .join("server")
            .join("build")
            .join("main.js"),
        user_data_dir.join("server").join("build").join("main.js"),
    ];
    for c in &candidates {
        if c.is_file() {
            return Some(c.clone());
        }
    }

    // Try %APPDATA%\hybrid-player\bgutil-pot\server\build\main.js
    if let Ok(appdata) = std::env::var("APPDATA") {
        let p = PathBuf::from(appdata)
            .join("hybrid-player")
            .join("bgutil-pot")
            .join("server")
            .join("build")
            .join("main.js");
        if p.is_file() {
            return Some(p);
        }
    }

    // Try %USERPROFILE%\bgutil-ytdlp-pot-provider\server\build\main.js
    if let Ok(userprofile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(userprofile)
            .join("bgutil-ytdlp-pot-provider")
            .join("server")
            .join("build")
            .join("main.js");
        if p.is_file() {
            return Some(p);
        }
    }

    None
}

/// Locates `node.exe` or `deno.exe` on Windows or Unix.
pub fn locate_node_executable() -> Option<PathBuf> {
    // 1. Check PATH for Node.js first
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            #[cfg(windows)]
            let node_candidate = dir.join("node.exe");
            #[cfg(not(windows))]
            let node_candidate = dir.join("node");

            if node_candidate.is_file() {
                return Some(node_candidate);
            }
        }
    }

    // 2. Standard Windows Node.js installation paths
    #[cfg(windows)]
    {
        let standard_candidates = [
            PathBuf::from(r"C:\Program Files\nodejs\node.exe"),
            PathBuf::from(r"C:\Program Files (x86)\nodejs\node.exe"),
        ];
        for c in &standard_candidates {
            if c.is_file() {
                return Some(c.clone());
            }
        }
    }

    // 3. Fallback: check PATH for Deno
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            #[cfg(windows)]
            let deno_candidate = dir.join("deno.exe");
            #[cfg(not(windows))]
            let deno_candidate = dir.join("deno");

            if deno_candidate.is_file() {
                return Some(deno_candidate);
            }
        }
    }

    // 4. Standard Deno installation paths
    #[cfg(windows)]
    {
        let mut deno_candidates = vec![PathBuf::from(r"C:\ProgramData\chocolatey\bin\deno.exe")];
        if let Ok(userprofile) = std::env::var("USERPROFILE") {
            deno_candidates.push(
                PathBuf::from(userprofile)
                    .join(".deno")
                    .join("bin")
                    .join("deno.exe"),
            );
        }
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            deno_candidates.push(
                PathBuf::from(local_app_data)
                    .join("Programs")
                    .join("deno")
                    .join("deno.exe"),
            );
        }
        for c in &deno_candidates {
            if c.is_file() {
                return Some(c.clone());
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let p = PathBuf::from(home).join(".deno").join("bin").join("deno");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

/// RAII Guard that terminates the spawned child process (and its process tree on Windows) on drop.
#[derive(Debug)]
pub struct PotChildGuard {
    child: Option<Child>,
    #[cfg(windows)]
    job: Option<crate::ffmpeg_clip::ProcessTreeJob>,
}

impl PotChildGuard {
    pub fn new(child: Child) -> Self {
        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let j = crate::ffmpeg_clip::ProcessTreeJob::new();
            if let Some(ref job) = j {
                unsafe {
                    let _ = job.assign_process(
                        child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
                    );
                }
            }
            j
        };
        Self {
            child: Some(child),
            #[cfg(windows)]
            job,
        }
    }

    pub fn take_child(&mut self) -> Option<Child> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            // Clear KILL_ON_JOB_CLOSE before dropping the job handle so we do not leak a
            // kernel handle while transferring Child ownership to the caller.
            job.detach_kill_on_close();
            drop(job);
        }
        self.child.take()
    }
}

impl Drop for PotChildGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.terminate_tree();
            drop(job);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Builds least-privilege Deno CLI flags for running the bgutil-pot `main.js` server.
///
/// Scopes network access to localhost + YouTube/Google BotGuard endpoints and filesystem
/// read access to the `bgutil-pot/server` tree, while withholding `--allow-write`,
/// `--allow-run`, `--allow-ffi`, and `--allow-sys`. Unscoped `--allow-env` is required
/// because Express's `debug` package enumerates `Object.keys(process.env)` on startup.
pub fn build_deno_pot_args(script_path: &Path, port: u16) -> Vec<String> {
    let server_root = script_path
        .parent()
        .and_then(|p| p.parent())
        .or_else(|| script_path.parent())
        .unwrap_or_else(|| Path::new("."));
    vec![
        "run".to_string(),
        "--no-prompt".to_string(),
        format!(
            "--allow-net=127.0.0.1:{port},localhost:{port},youtube.com,www.youtube.com,googlevideo.com,jnn-pa.googleapis.com,play.google.com,accounts.google.com,www.google.com,google.com"
        ),
        format!("--allow-read={}", server_root.display()),
        "--allow-env".to_string(),
    ]
}

/// Ensures the YouTube PO Token Provider server is active on `http://127.0.0.1:{port}`.
///
/// If already running (ping returns 200), returns `Ok(None)` without spawning a new process.
/// If not running but the script and Node runtime exist, spawns the server in the background,
/// waits up to 3 seconds for it to become healthy, and returns `Ok(Some(guard))`.
pub async fn ensure_pot_provider(
    user_data_dir: &Path,
    port: u16,
) -> Result<Option<PotChildGuard>, String> {
    // 1. Already running?
    if ping_pot_provider(port).await.is_some() {
        return Ok(None);
    }

    // 2. Locate server script
    let script_path = locate_pot_server_script(user_data_dir)
        .ok_or_else(|| "bgutil-pot server script (main.js) not found".to_string())?;

    // 3. Locate Node.js or Deno executable
    let runtime_bin = locate_node_executable().ok_or_else(|| {
        "Neither Node.js (node.exe) nor Deno (deno.exe) executable found".to_string()
    })?;

    let is_deno = runtime_bin
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("deno"));

    // 4. Spawn server process with least-privilege permissions for Deno
    let mut cmd = Command::new(&runtime_bin);
    if is_deno {
        cmd.args(build_deno_pot_args(&script_path, port));
    }
    cmd.arg(&script_path)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn bgutil-pot server: {e}"))?;

    let guard = PotChildGuard::new(child);

    // 5. Poll for readiness
    for _ in 0..15 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if ping_pot_provider(port).await.is_some() {
            return Ok(Some(guard));
        }
    }

    // If it didn't come up in 3s, drop guard to kill child and report error
    drop(guard);
    Err("bgutil-pot server spawned but failed readiness health check within 3s".to_string())
}
