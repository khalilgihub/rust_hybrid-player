#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::sync::Arc;

use hybrid_app::cli::{
    acquire_single_instance, append_bounded_log, resolve_user_data_dir, shutdown_temp_cleanup,
    startup_shell_bootstrap, AppCliArgs, SingleInstanceBootstrap,
};
use hybrid_app::renderer::{render_headless_snapshot, run_desktop_app_with_runtime};

/// Append a bounded, timestamped lifecycle line to a file. On Windows GUI builds
/// (`windows_subsystem="windows"`) stderr is invisible, so a silent exit looks like a crash.
fn lifecycle(msg: &str) {
    let path = std::env::temp_dir().join("hybrid-app-lifecycle.log");
    append_bounded_log(&path, msg);
}

/// Attaches to the parent console in Windows GUI (`windows_subsystem = "windows"`) builds
/// so `--help`, `--version`, and CLI error messages remain visible when launched from an
/// interactive terminal, while preserving any redirected stdout/stderr file or pipe handles.
#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console_for_cli() {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const FILE_TYPE_UNKNOWN: u32 = 0;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
        fn GetStdHandle(nStdHandle: u32) -> *mut c_void;
        fn SetStdHandle(nStdHandle: u32, hHandle: *mut c_void) -> i32;
        fn GetFileType(hFile: *mut c_void) -> u32;
    }

    unsafe {
        let is_valid = |h: *mut c_void| {
            !h.is_null() && h != INVALID_HANDLE_VALUE && GetFileType(h) != FILE_TYPE_UNKNOWN
        };
        let orig_out = GetStdHandle(STD_OUTPUT_HANDLE);
        let orig_err = GetStdHandle(STD_ERROR_HANDLE);
        let has_out = is_valid(orig_out);
        let has_err = is_valid(orig_err);
        if has_out && has_err {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            if has_out {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, orig_out);
            }
            if has_err {
                let _ = SetStdHandle(STD_ERROR_HANDLE, orig_err);
            }
        }
    }
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_parent_console_for_cli() {}

fn main() {
    lifecycle("[start] hybrid-app launched");
    // Capture panics + full stack backtrace to a bounded, timestamped file as well as stderr.
    std::panic::set_hook(Box::new(|info| {
        attach_parent_console_for_cli();
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!("[hybrid-app panic] {info}\n{bt}");
        let path = std::env::temp_dir().join("hybrid-app-panic.log");
        append_bounded_log(&path, &msg);
        eprintln!("{}", msg.trim_end());
        let _ = std::io::stderr().flush();
    }));

    let args = match AppCliArgs::parse_env() {
        Ok(a) => a,
        Err(err) => {
            attach_parent_console_for_cli();
            lifecycle(&format!("[exit] argument error: {err}"));
            eprintln!("hybrid-app argument error: {err}");
            let _ = std::io::stderr().flush();
            std::process::exit(2);
        }
    };

    if args.show_help {
        attach_parent_console_for_cli();
        println!("{}", AppCliArgs::usage_text());
        let _ = std::io::stdout().flush();
        lifecycle("[exit] help printed");
        return;
    }
    if args.show_version {
        attach_parent_console_for_cli();
        println!("{}", AppCliArgs::version_text());
        let _ = std::io::stdout().flush();
        lifecycle("[exit] version printed");
        return;
    }

    // Build a single shared multi-threaded Tokio runtime for the entire process (avoiding
    // spawning duplicate worker thread pools between main.rs and DesktopApp).
    let tokio_rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            attach_parent_console_for_cli();
            lifecycle(&format!("[exit] tokio runtime error: {err}"));
            eprintln!("tokio runtime error: {err}");
            let _ = std::io::stderr().flush();
            std::process::exit(1);
        }
    };
    let _tokio_guard = tokio_rt.enter();

    if let Some(snapshot_opts) = &args.headless_snapshot {
        if let Err(err) = render_headless_snapshot(snapshot_opts) {
            attach_parent_console_for_cli();
            lifecycle(&format!("[exit] headless snapshot error: {err}"));
            eprintln!("headless snapshot error: {err}");
            let _ = std::io::stderr().flush();
            std::process::exit(1);
        }
        lifecycle("[exit] headless snapshot ok");
        return;
    }

    let is_installed_launch = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("resources").join("mpv").is_dir()))
        .unwrap_or(false)
        && std::env::var("NODE_ENV").ok().as_deref() != Some("test")
        && std::env::var("HYBRID_NO_SHORTCUT").ok().as_deref() != Some("1");
    let _guards = startup_shell_bootstrap(is_installed_launch);
    let single = match acquire_single_instance(&args) {
        Ok(SingleInstanceBootstrap::Primary(server)) => server,
        Ok(SingleInstanceBootstrap::SecondaryForwarded) => {
            lifecycle("[exit] secondary instance forwarded args to existing instance");
            shutdown_temp_cleanup();
            return;
        }
        Err(err) => {
            attach_parent_console_for_cli();
            lifecycle(&format!("[exit] single-instance error: {err}"));
            eprintln!("single-instance error: {err}");
            let _ = std::io::stderr().flush();
            std::process::exit(1);
        }
    };

    let user_data_dir = resolve_user_data_dir(args.app_data_dir.as_deref());
    if let Err(err) =
        run_desktop_app_with_runtime(args, single, user_data_dir, Arc::clone(&tokio_rt))
    {
        attach_parent_console_for_cli();
        lifecycle(&format!("[exit] runtime error: {err}"));
        eprintln!("hybrid-app runtime error: {err}");
        let _ = std::io::stderr().flush();
        shutdown_temp_cleanup();
        std::process::exit(1);
    }

    lifecycle("[exit] event loop ended normally");
    shutdown_temp_cleanup();
}
