//! Opt-in low-overhead playback stall and frame-timing diagnostics.
//!
//! Enabled only when `HYBRID_PERF_PROBE` is set to a non-empty log file path.
//! All probes check that `OnceLock` before doing any work, so normal runs incur
//! only a single atomic read. When enabled, `cli::acquire_single_instance` also
//! isolates the single-instance mutex/pipe so a diagnostic run can execute
//! alongside an active player window.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn enabled() -> bool {
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(|| {
        let en = std::env::var_os("HYBRID_PERF_PROBE")
            .is_some_and(|v| !v.to_string_lossy().trim().is_empty());
        if en {
            start_heartbeat();
        }
        en
    })
}

/// Lightweight process-wide scheduling-pause detector (active only when `HYBRID_PERF_PROBE` is set).
fn start_heartbeat() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("perf-heartbeat".to_owned())
            .spawn(|| {
                let mut last = Instant::now();
                let mut last_wall = now_us();
                let mut ticks: u64 = 0;
                let mut max_gap_us: u64 = 0;
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let now = Instant::now();
                    let gap_us = now
                        .duration_since(last)
                        .as_micros()
                        .min(u128::from(u64::MAX)) as u64;
                    ticks += 1;
                    max_gap_us = max_gap_us.max(gap_us);
                    if gap_us >= 60_000 {
                        log(
                            "hb.gap",
                            &format!(
                                "elapsed_us={gap_us} start_us={last_wall} end_us={} ticks={ticks}",
                                now_us()
                            ),
                        );
                    }
                    last = now;
                    last_wall = now_us();
                    if ticks.is_multiple_of(6000) {
                        log(
                            "hb.summary",
                            &format!("ticks={ticks} max_gap_us={max_gap_us}"),
                        );
                        max_gap_us = 0;
                    }
                }
            });
    });
}

fn file() -> Option<&'static Mutex<File>> {
    static F: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    F.get_or_init(|| {
        let raw = std::env::var_os("HYBRID_PERF_PROBE")?;
        let path = PathBuf::from(raw);
        if path.as_os_str().is_empty() {
            return None;
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// Wall-clock microseconds since the Unix epoch.
pub fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
        .min(u128::from(u64::MAX)) as u64
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn log(tag: &str, detail: &str) {
    let Some(f) = file() else {
        return;
    };
    let ms = now_ms();
    if let Ok(mut f) = f.lock() {
        let _ = writeln!(f, "{ms} {tag} {detail}");
    }
}

pub fn micros_since(start: Instant) -> u64 {
    start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

static UI_LAST_MS: AtomicU64 = AtomicU64::new(0);

/// Records a UI frame boundary and logs unusually long gaps.
pub fn note_ui_frame() {
    if !enabled() {
        return;
    }
    let now = now_ms();
    let prev = UI_LAST_MS.swap(now, Ordering::Relaxed);
    if prev != 0 && now > prev {
        let gap = now - prev;
        if gap >= 28 {
            log("ui.frame.gap", &format!("{gap}ms"));
        }
    }
}

static LAST_STATS_MS: AtomicU64 = AtomicU64::new(0);

/// True at most once per second while probing.
pub fn stats_due() -> bool {
    if !enabled() {
        return false;
    }
    let now = now_ms();
    let prev = LAST_STATS_MS.load(Ordering::Relaxed);
    now.saturating_sub(prev) >= 1000
        && LAST_STATS_MS
            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

static TIMELINE_N: AtomicU64 = AtomicU64::new(0);
static TIMELINE_MAX_US: AtomicU64 = AtomicU64::new(0);

pub fn phase(tag: &str, started: Instant, threshold_us: u64) {
    if !enabled() {
        return;
    }
    let us = micros_since(started);
    if us >= threshold_us {
        log(tag, &format!("{us}us"));
    }
}

pub fn timeline_sample(us: u64) {
    if !enabled() {
        return;
    }
    let n = TIMELINE_N.fetch_add(1, Ordering::Relaxed) + 1;
    TIMELINE_MAX_US.fetch_max(us, Ordering::Relaxed);
    if us >= 8_000 {
        log("smtc.timeline.slow", &format!("{us}us"));
    }
    if n.is_multiple_of(1000) {
        log(
            "smtc.timeline.summary",
            &format!(
                "calls={n} max_us={}",
                TIMELINE_MAX_US.load(Ordering::Relaxed)
            ),
        );
    }
}

static SAVE_N: AtomicU64 = AtomicU64::new(0);
static SAVE_MAX_US: AtomicU64 = AtomicU64::new(0);

pub fn save_db_sample(us: u64) {
    if !enabled() {
        return;
    }
    let n = SAVE_N.fetch_add(1, Ordering::Relaxed) + 1;
    SAVE_MAX_US.fetch_max(us, Ordering::Relaxed);
    if us >= 5_000 {
        log("db.save.slow", &format!("{us}us n={n}"));
    }
    if n.is_multiple_of(20) {
        log(
            "db.save.summary",
            &format!("calls={n} max_us={}", SAVE_MAX_US.load(Ordering::Relaxed)),
        );
    }
}

pub fn poll_sample(
    total_us: u64,
    mpv_us: u64,
    async_us: u64,
    deadline_us: u64,
    n_mpv: usize,
    n_async: usize,
) {
    if !enabled() {
        return;
    }
    if total_us >= 15_000 || mpv_us >= 8_000 || async_us >= 8_000 || deadline_us >= 8_000 {
        log(
            "poll.events.slow",
            &format!(
                "total={total_us}us mpv={mpv_us}us async={async_us}us deadlines={deadline_us}us n_mpv={n_mpv} n_async={n_async}"
            ),
        );
    }
}
