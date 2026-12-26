#!/usr/bin/env python3
"""Verify Rust screenshot delete/restore animation against Electron CSS keyframes.

Ground truth is read directly from:
  hybrid-player/src/renderer/styles/main.css
    .screenshot-preview.deleting  -> previewDeletePop  (line 1132-1146)
    .screenshot-preview.restoring -> previewRestorePop (line 1138-1153)

The Rust side is sampled by the hybrid-ui unit test
`screenshot_delete_keyframe_samples_and_subtree_rotation_parity`, which prints
`KFSAMPLE ...` lines via --nocapture.

Usage:
  python qa/verify_screenshot_animation.py [--out PATH]
Writes: %TEMP%/hybrid_screenshot_animation_verify.log (or --out PATH)
"""

from __future__ import annotations

import argparse
import math
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QA_DIR = Path(__file__).resolve().parent
DEFAULT_LOG = Path(tempfile.gettempdir()) / "hybrid_screenshot_animation_verify.log"

# CSS cubic-bezier(0.16, 1, 0.3, 1) — Electron's animation-timing-function.
BEZIER = (0.16, 1.0, 0.3, 1.0)
TOL = 0.02  # absolute tolerance for interpolated values


def bezier(t: float, p1x: float, p1y: float, p2x: float, p2y: float) -> float:
    """Solve cubic-bezier(x1,y1,x2,y2) for y given progress t (Newton + bisect)."""
    def sample(a: float, b: float, u: float) -> float:
        return 3 * a * (1 - u) ** 2 * u + 3 * b * (1 - u) * u * u + u ** 3

    # x(u) = 3*x1*(1-u)^2*u + 3*x2*(1-u)*u^2 + u^3
    def cx(u: float) -> float:
        return 3 * p1x * (1 - u) ** 2 * u + 3 * p2x * (1 - u) * u * u + u ** 3

    def dx(u: float) -> float:
        return (3 * p1x * (1 - u) ** 2
                + 6 * (p2x - p1x) * (1 - u) * u
                + 3 * (1 - p2x) * u * u)

    lo, hi, u = 0.0, 1.0, t
    for _ in range(12):
        x = cx(u) - t
        if abs(x) < 1e-6:
            break
        d = dx(u)
        if abs(d) < 1e-6:
            break
        u2 = u - x / d
        if u2 < lo or u2 > hi:
            u = (lo + hi) * 0.5
        else:
            u = u2
        if cx(u) < t:
            lo = u
        else:
            hi = u
    return sample(p1y, p2y, u)


def lerp(a: float, b: float, e: float) -> float:
    return a + (b - a) * e


def css_delete(t: float) -> dict[str, float]:
    """Electron previewDeletePop @ 0.45s, cubic-bezier(0.16,1,0.3,1)."""
    x1, y1, x2, y2 = BEZIER
    if t <= 0.3:
        e = bezier(t / 0.3, x1, y1, x2, y2)
        return dict(scale=lerp(1.0, 1.04, e), rotate=lerp(0.0, -1.0, e),
                    tx=0.0, ty=0.0, opacity=1.0, brightness=lerp(1.0, 1.15, e))
    e = bezier((t - 0.3) / 0.7, x1, y1, x2, y2)
    return dict(scale=lerp(1.04, 0.75, e), rotate=lerp(-1.0, 2.0, e),
                tx=0.0, ty=lerp(0.0, 24.0, e), opacity=lerp(1.0, 0.0, e),
                brightness=lerp(1.15, 0.7, e))


def css_restore(t: float) -> dict[str, float]:
    """Electron previewRestorePop @ 0.4s, cubic-bezier(0.16,1,0.3,1)."""
    x1, y1, x2, y2 = BEZIER
    if t <= 0.7:
        e = bezier(t / 0.7, x1, y1, x2, y2)
        return dict(scale=lerp(0.85, 1.02, e), rotate=0.0, tx=0.0,
                    ty=lerp(10.0, -2.0, e), opacity=lerp(0.0, 1.0, e), brightness=1.0)
    e = bezier((t - 0.7) / 0.3, x1, y1, x2, y2)
    return dict(scale=lerp(1.02, 1.0, e), rotate=0.0, tx=0.0,
                ty=lerp(-2.0, 0.0, e), opacity=1.0, brightness=1.0)


def collect_rust_samples() -> list[dict]:
    cmd = ["cargo", "test", "-p", "hybrid-ui", "--test", "ui_tests",
           "screenshot_delete_keyframe_samples_and_subtree_rotation_parity",
           "--", "--nocapture"]
    proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    pattern = re.compile(
        r"KFSAMPLE (?P<name>\w+) t=(?P<t>[\d.]+) scale=(?P<scale>[\d.-]+) "
        r"rotate=(?P<rotate>[\d.-]+) tx=(?P<tx>[\d.-]+) ty=(?P<ty>[\d.-]+) "
        r"opacity=(?P<opacity>[\d.-]+) brightness=(?P<brightness>[\d.-]+)"
    )
    applied_pattern = re.compile(
        r"APPLIED t=(?P<t>[\d.]+) x=(?P<x>[\d.-]+) y=(?P<y>[\d.-]+) "
        r"w=(?P<w>[\d.-]+) h=(?P<h>[\d.-]+) rotate=(?P<rotate>[\d.-]+) "
        r"brightness=(?P<brightness>[\d.-]+) opacity=(?P<opacity>[\d.-]+)"
    )
    out, applied = [], []
    for line in (proc.stdout + proc.stderr).splitlines():
        m = pattern.search(line)
        if m:
            out.append({k: (v if k == "name" else float(v))
                        for k, v in m.groupdict().items()})
        m = applied_pattern.search(line)
        if m:
            applied.append({k: float(v) for k, v in m.groupdict().items()})
    return out, applied, proc.returncode, (proc.stdout + proc.stderr)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify Rust screenshot delete/restore animation against Electron CSS keyframes."
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_LOG,
        help="Destination log file path (default: system temp directory).",
    )
    args = parser.parse_args()
    log_path: Path = args.out
    log_path.parent.mkdir(parents=True, exist_ok=True)

    lines: list[str] = []
    def log(msg: str = "") -> None:
        lines.append(msg)
        print(msg)

    log("=== Screenshot delete/restore animation parity (Electron CSS vs Rust) ===")
    log(f"Ground truth: hybrid-player/src/renderer/styles/main.css:1132-1153")
    log(f"Timing function: cubic-bezier{BEZIER}   tolerance={TOL}")
    log()

    samples, applied, rc, raw = collect_rust_samples()
    log(f"Rust sample extraction exit code: {rc}  samples={len(samples)}  applied={len(applied)}")
    if rc != 0:
        log(f"ERROR: cargo test exited non-zero (rc={rc}); treating run as failure")
        tail = raw.splitlines()[-40:]
        if tail:
            log("--- cargo test output tail ---")
            for line in tail:
                log(line)
        log_path.write_text("\n".join(lines), encoding="utf-8")
        return rc if rc > 0 else 1
    if not samples:
        log("ERROR: no KFSAMPLE lines found - cannot compare")
        log_path.write_text("\n".join(lines), encoding="utf-8")
        return 2

    truth = {"DELETE": css_delete, "RESTORE": css_restore}
    failures = 0
    comparisons = 0
    log()
    log(f"{'anim':<8} {'t':>5} {'field':<11} {'electron':>10} {'rust':>10} {'diff':>9}  result")
    log("-" * 68)
    for s in samples:
        expect = truth[s["name"]](s["t"])
        for field in ("scale", "rotate", "tx", "ty", "opacity", "brightness"):
            e_val = expect[field]
            r_val = s[field]
            diff = abs(e_val - r_val)
            comparisons += 1
            ok = diff <= TOL
            if not ok:
                failures += 1
            log(f"{s['name']:<8} {s['t']:>5.2f} {field:<11} {e_val:>10.4f} {r_val:>10.4f} {diff:>9.4f}  {'PASS' if ok else 'FAIL'}")

    # ---- Real Electron computed-matrix comparison (empirical, not just CSS math) ----
    elog = QA_DIR / "electron-frames" / "electron-animation-log.txt"
    if elog.exists() and applied:
        log()
        log("=== Applied transform vs REAL Electron computed matrix ===")
        elines = elog.read_text(encoding="utf-8").splitlines()
        matrix_re = re.compile(
            r"t=(?P<t>[\d.]+) transform=matrix\((?P<a>[-\d.]+), (?P<b>[-\d.]+), "
            r"(?P<c>[-\d.]+), (?P<d>[-\d.]+), (?P<e>[-\d.]+), (?P<f>[-\d.]+)\)"
        )
        electron = {}
        for line in elines:
            m = matrix_re.search(line)
            if m:
                g = {k: float(v) for k, v in m.groupdict().items()}
                electron[round(g["t"], 2)] = dict(
                    scale=math.hypot(g["a"], g["b"]),
                    rotate=math.degrees(math.atan2(g["b"], g["a"])),
                    ty=g["f"],
                )
        # Compare the rect CENTRE, not the top-left: CSS scales width/height about
        # the centre, so top-left shifts even when the card has not moved.
        def centre_y(a: dict) -> float:
            return a["y"] + a["h"] / 2.0
        base_rust_y = next((centre_y(a) for a in applied if abs(a["t"]) < 1e-6), None)
        log(f"{'t':>5} {'scale E':>9} {'scale R':>9} {'rot E':>8} {'rot R':>8} {'dY E':>8} {'dY R':>8}  result")
        log("-" * 70)
        for a in applied:
            t = round(a["t"], 2)
            e = electron.get(t)
            if e is None:
                continue
            r_scale = a["w"] / 252.0
            r_rot = a["rotate"]
            r_dy = (centre_y(a) - base_rust_y) if base_rust_y is not None else 0.0
            ok = (abs(e["scale"] - r_scale) <= TOL
                  and abs(e["rotate"] - r_rot) <= 0.5
                  and abs(e["ty"] - r_dy) <= 0.5)
            comparisons += 1
            if not ok:
                failures += 1
            log(f"{t:>5.2f} {e['scale']:>9.4f} {r_scale:>9.4f} {e['rotate']:>8.3f} {r_rot:>8.3f} "
                f"{e['ty']:>8.3f} {r_dy:>8.3f}  {'PASS' if ok else 'FAIL'}")
    else:
        log()
        log("(Real Electron matrix comparison skipped: run capture_delete_animation.js first)")

    log()
    log(f"Compared {comparisons} values: {comparisons - failures} PASS, {failures} FAIL")
    log("RESULT: " + ("1:1 PARITY WITHIN TOLERANCE" if failures == 0 else "MISMATCH — see FAIL rows"))
    log_path.write_text("\n".join(lines), encoding="utf-8")
    print(f"\nLog written to {log_path}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
