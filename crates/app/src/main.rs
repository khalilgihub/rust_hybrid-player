#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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

fn main() {
    lifecycle("[start] hybrid-app launched");
    // Capture panics + full stack backtrace to a bounded, timestamped file as well as stderr.
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!("[hybrid-app panic] {info}\n{bt}");
        let path = std::env::temp_dir().join("hybrid-app-panic.log");
        append_bounded_log(&path, &msg);
        eprintln!("{}", msg.trim_end());
    }));

    // Build a single shared multi-threaded Tokio runtime for the entire process (avoiding
    // spawning duplicate worker thread pools between main.rs and DesktopApp).
    let tokio_rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            lifecycle(&format!("[exit] tokio runtime error: {err}"));
            eprintln!("tokio runtime error: {err}");
            std::process::exit(1);
        }
    };
    let _tokio_guard = tokio_rt.enter();

    let args = match AppCliArgs::parse_env() {
        Ok(a) => a,
        Err(err) => {
            lifecycle(&format!("[exit] argument error: {err}"));
            eprintln!("hybrid-app argument error: {err}");
            std::process::exit(2);
        }
    };

    if let Some(snapshot_opts) = &args.headless_snapshot {
        if let Err(err) = render_headless_snapshot(snapshot_opts) {
            lifecycle(&format!("[exit] headless snapshot error: {err}"));
            eprintln!("headless snapshot error: {err}");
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
            lifecycle(&format!("[exit] single-instance error: {err}"));
            eprintln!("single-instance error: {err}");
            std::process::exit(1);
        }
    };

    let user_data_dir = resolve_user_data_dir(args.app_data_dir.as_deref());
    if let Err(err) =
        run_desktop_app_with_runtime(args, single, user_data_dir, Arc::clone(&tokio_rt))
    {
        lifecycle(&format!("[exit] runtime error: {err}"));
        eprintln!("hybrid-app runtime error: {err}");
        shutdown_temp_cleanup();
        std::process::exit(1);
    }

    lifecycle("[exit] event loop ended normally");
    shutdown_temp_cleanup();
}
