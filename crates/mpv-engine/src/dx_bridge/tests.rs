use super::{clamp_dx_dimensions, has_non_pinned_in_use_indices, target_time_to_us};

#[test]
fn clamp_dx_dimensions_enforces_limit_and_aspect_ratio() {
    assert_eq!(clamp_dx_dimensions(0, 1080, 16384), None);
    assert_eq!(clamp_dx_dimensions(3840, 2160, 16384), Some((3840, 2160)));
    assert_eq!(
        clamp_dx_dimensions(32768, 16384, 16384),
        Some((16384, 8192))
    );
    assert_eq!(clamp_dx_dimensions(16384, 8192, 8192), Some((8192, 4096)));
}

#[test]
fn target_time_to_us_handles_ns_and_us_timebases() {
    assert_eq!(target_time_to_us(0, 8_869_427), 0);
    assert_eq!(target_time_to_us(-5, 8_869_427), 0);
    // Nanoseconds (libmpv v0.41 observed)
    assert_eq!(target_time_to_us(8_910_997_000, 8_869_427), 8_910_997);
    // Microseconds (if a future libmpv ever changes units)
    assert_eq!(target_time_to_us(8_910_997, 8_869_427), 8_910_997);
    // Small mpv_t0_us with target_time >= 2x in microseconds (would misclassify under |diff|)
    assert_eq!(target_time_to_us(2_000, 1_000), 2_000);
    assert_eq!(target_time_to_us(2_000_000, 1_000), 2_000);
    // Fallback when mpv_t0_us is unavailable
    assert_eq!(target_time_to_us(8_910_997_000, 0), 8_910_997);
}

#[test]
fn has_non_pinned_in_use_indices_excludes_retained_and_latest() {
    assert!(!has_non_pinned_in_use_indices(
        &[false, false, false],
        None,
        None
    ));
    assert!(!has_non_pinned_in_use_indices(
        &[true, false, false],
        Some(0),
        None
    ));
    assert!(!has_non_pinned_in_use_indices(
        &[false, true, false],
        None,
        Some(1)
    ));
    assert!(!has_non_pinned_in_use_indices(
        &[true, true, false],
        Some(0),
        Some(1)
    ));
    assert!(has_non_pinned_in_use_indices(
        &[true, true, true],
        Some(0),
        Some(1)
    ));
    assert!(has_non_pinned_in_use_indices(
        &[true, false, false],
        None,
        Some(1)
    ));
}
