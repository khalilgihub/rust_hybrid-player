use super::*;

#[test]
fn clamp_bounds_to_work_area_keeps_window_within_monitor() {
    let work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    let offscreen = WindowBounds {
        x: -400,
        y: -200,
        width: 1280,
        height: 720,
    };
    let clamped = clamp_bounds_to_work_area(offscreen, work);
    assert!(clamped.x >= work.left);
    assert!(clamped.y >= work.top);
    assert_eq!(clamped.width, 1280);
    assert_eq!(clamped.height, 720);

    let oversized = WindowBounds {
        x: 1500,
        y: 800,
        width: 2400,
        height: 1400,
    };
    let clamped_big = clamp_bounds_to_work_area(oversized, work);
    assert_eq!(clamped_big.width, 1920);
    assert_eq!(clamped_big.height, 1040);
    assert_eq!(clamped_big.x, 0);
    assert_eq!(clamped_big.y, 0);
}
