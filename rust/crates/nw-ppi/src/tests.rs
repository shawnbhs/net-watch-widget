//! Port of `tests/ppi_module_regression.mjs` (28 rows, F7-tests.md:632-659) plus EDID/join
//! unit tests. The spawn seam of the JS harness becomes the injected probe closure.

use super::*;

#[test]
fn win32_hardening_helpers() {
    // B13 #4: -1 (error) and 0 (WM_QUIT) stop the pump.
    assert!(pump_continues(1));
    assert!(!pump_continues(0));
    assert!(!pump_continues(-1));
    // B13 #5: position only trusted with DM_POSITION.
    assert_eq!(dm_position(0x20, -1920, 5), (-1920, 5));
    assert_eq!(dm_position(0, -1920, 5), (0, 0));
    // B13 #6: closure runs once, second caller gets the first result.
    let cell = std::sync::OnceLock::new();
    let n = AtomicUsize::new(0);
    let a = once_result(&cell, || {
        n.fetch_add(1, Ordering::SeqCst);
        Err("boom".into())
    });
    let b = once_result(&cell, || {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert_eq!((a, b), (Err("boom".into()), Err("boom".into())));
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

// ── fixtures: the measured desktop (ppi_module_regression.mjs:98-100) ────────

fn row(x: i32, y: i32, w: i32, h: i32, ppi: Option<f64>, name: &str) -> Row {
    Row {
        x,
        y,
        w,
        h,
        ppi,
        name: Some(name.into()),
        ..Row::default()
    }
}
fn laptop() -> Row {
    Row {
        mm_w: Some(388.0),
        mm_h: Some(242.0),
        ..row(0, 0, 2560, 1600, Some(167.761), "NE180QDM-NZC")
    }
}
fn external() -> Row {
    Row {
        mm_w: Some(477.0),
        mm_h: Some(268.0),
        ..row(-1920, 255, 1920, 1080, Some(102.299), "T22C350")
    }
}
fn desktop() -> Vec<Row> {
    vec![laptop(), external()]
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> DeviceRect {
    DeviceRect { x, y, w, h }
}

const WAIT: Duration = Duration::from_secs(5);

/// A probe the test scripts: swappable answer, call counter, and per-call block flags
/// (the JS harness's hand-driven fake child, ppi_module_regression.mjs:120-192).
#[derive(Clone)]
struct Script {
    rows: Arc<Mutex<ProbeResult>>,
    calls: Arc<AtomicUsize>,
    /// `blocked[i]` = call `i` hangs until unblocked; calls past the end run freely.
    blocked: Arc<(Mutex<Vec<bool>>, Condvar)>,
}

impl Script {
    fn new(rows: Vec<Row>) -> Self {
        Self {
            rows: Arc::new(Mutex::new(Ok(rows))),
            calls: Arc::new(AtomicUsize::new(0)),
            blocked: Arc::new((Mutex::new(Vec::new()), Condvar::new())),
        }
    }
    fn set(&self, r: ProbeResult) {
        *self.rows.lock() = r;
    }
    fn block(&self, n: usize) {
        *self.blocked.0.lock() = vec![true; n];
    }
    fn unblock(&self, i: usize) {
        self.blocked.0.lock()[i] = false;
        self.blocked.1.notify_all();
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn service(&self, timeout: Duration, debounce: Duration) -> Ppi {
        let s = self.clone();
        Ppi::with_probe(
            move || {
                let idx = s.calls.fetch_add(1, Ordering::SeqCst);
                let answer = s.rows.lock().clone();
                let mut b = s.blocked.0.lock();
                while b.get(idx).copied().unwrap_or(false) {
                    s.blocked.1.wait(&mut b);
                }
                answer
            },
            timeout,
            debounce,
        )
    }
    fn ppi(&self) -> Ppi {
        self.service(Duration::from_secs(5), Duration::from_millis(50))
    }
}

fn started(script: &Script) -> Ppi {
    let p = script.ppi();
    p.refresh();
    assert!(p.wait_idle(WAIT));
    p
}

fn fail() -> ProbeResult {
    Err(("exit 1", "WMI is busy".into()))
}

fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + WAIT;
    while std::time::Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

// ── 1. the probe itself ──────────────────────────────────────────────────────

#[test]
fn the_probe_runs_at_start_and_its_results_are_readable() {
    let s = Script::new(desktop());
    let p = s.ppi();
    p.start();
    assert!(p.wait_idle(WAIT));
    assert_eq!(s.calls(), 1, "starting probes exactly once");
    assert_eq!(p.snapshot().len(), 2);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
    assert_eq!(p.ppi_for(rect(-1920, 255, 1920, 1080)), 102.299);
}

/// Replaces "PowerShell is invoked safely" (no child process exists any more): the native
/// probe on the real machine is read-only and returns DPI-unvirtualised rows.
#[cfg(windows)]
#[test]
fn native_probe_smoke_read_only() {
    let rows = native_probe().expect("EnumDisplayDevicesW works on a desktop session");
    for r in &rows {
        assert!(r.pnp.starts_with("DISPLAY\\"), "{r:?}");
        assert!(r.w > 0 && r.h > 0, "{r:?}");
        if let Some(p) = r.ppi {
            assert!(p.is_finite() && p > 0.0, "{r:?}");
        }
    }
    eprintln!("native rows: {rows:#?}");
}

#[test]
fn a_single_monitor_is_one_row() {
    let s = Script::new(vec![laptop()]);
    let p = started(&s);
    assert_eq!(p.snapshot().len(), 1);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
}

#[test]
fn a_platform_with_no_probe_answers_unknown() {
    let s = Script::new(vec![]);
    s.set(Err(("platform", "linux has no EDID probe".into())));
    let p = started(&s);
    p.refresh();
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 0.0);
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[test]
fn nothing_is_probed_on_other_oses() {
    assert!(native_probe().is_err());
}

#[cfg(not(windows))]
#[test]
fn display_changes_are_not_watched_off_windows() {
    // Linux/macOS refresh on demand; no hotplug hook yet (ponytail: add RandR events).
    assert!(!Ppi::native().watch_display_changes());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_probe_never_panics_and_soft_fails_or_answers() {
    match native_probe() {
        Ok(rows) => assert!(rows.iter().all(|r| r.w >= 0 && r.h >= 0)),
        Err((what, _)) => assert!(!what.is_empty()),
    }
}

// ── 2. DEFECT 1: the cache must follow the hardware ──────────────────────────

#[cfg(windows)]
#[test]
fn defect1_the_service_subscribes_to_display_changes() {
    let p = Script::new(desktop()).ppi();
    assert!(
        p.watch_display_changes(),
        "hidden WM_DISPLAYCHANGE window created"
    );
    assert!(p.watch_display_changes(), "idempotent");
}

#[test]
fn defect1_a_display_event_actually_re_reads_the_hardware() {
    let s = Script::new(vec![laptop()]);
    let p = started(&s);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);

    // Docked: the panel at (0,0) is now the 102 PPI monitor.
    s.set(Ok(vec![Row {
        x: 0,
        y: 0,
        ..external()
    }]));
    p.refresh_soon();
    assert!(
        eventually(|| s.calls() >= 2),
        "a display change triggers a fresh probe"
    );
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.ppi_for(rect(0, 0, 1920, 1080)), 102.299);
}

#[test]
fn defect1_an_event_storm_is_debounced_into_one_re_probe() {
    let s = Script::new(desktop());
    let p = s.service(Duration::from_secs(5), Duration::from_millis(200));
    p.refresh();
    assert!(p.wait_idle(WAIT));
    let before = s.calls();
    for _ in 0..20 {
        p.refresh_soon();
    }
    std::thread::sleep(Duration::from_millis(600));
    assert!(p.wait_idle(WAIT));
    assert_eq!(s.calls() - before, 1, "20 events cost exactly one probe");
}

#[test]
fn hotplug_debounce_constant_is_2000_ms() {
    assert_eq!(RESUBSCRIBE_DELAY, Duration::from_millis(2000));
    assert_eq!(PROBE_TIMEOUT, Duration::from_millis(20000));
}

// ── 3. DEFECT 2: a successful "nothing here" is not "do not know" ────────────

#[test]
fn defect2_a_swap_to_an_edid_less_panel_reports_unknown() {
    let s = Script::new(vec![laptop()]);
    let p = started(&s);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);

    s.set(Ok(vec![row(0, 0, 1920, 1080, None, "no-EDID panel")]));
    p.refresh();
    assert!(p.wait_idle(WAIT));
    assert_eq!(
        p.ppi_for(rect(0, 0, 1920, 1080)),
        0.0,
        "an empty answer replaces the cache"
    );
    assert!(p.snapshot().is_empty(), "and the stale entry is gone");
    assert!(
        p.first_warning()
            .unwrap_or_default()
            .contains("no usable EDID")
    );
}

#[test]
fn defect2_a_real_failure_still_keeps_the_cache() {
    let s = Script::new(desktop());
    let p = started(&s);
    s.set(fail());
    p.refresh();
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.snapshot().len(), 2);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
}

#[test]
fn defect2_garbage_is_a_failure_not_an_empty_answer() {
    let s = Script::new(desktop());
    let p = started(&s);
    s.set(Err((
        "parse",
        "At line:1 char:1 <<< not json at all".into(),
    )));
    p.refresh();
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.snapshot().len(), 2);
}

// ── 4. probe lifecycle ───────────────────────────────────────────────────────

#[test]
fn overlapping_refreshes_collapse_into_one_trailing_re_probe() {
    let s = Script::new(desktop());
    s.block(2);
    let p = s.ppi();
    p.refresh();
    assert!(
        eventually(|| s.calls() == 1),
        "the first probe is in flight"
    );
    for _ in 0..8 {
        p.refresh();
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(s.calls(), 1, "no second probe while one is in flight");
    s.unblock(0);
    assert!(
        eventually(|| s.calls() == 2),
        "eight queued calls became one trailing probe"
    );
    s.unblock(1);
    assert!(p.wait_idle(WAIT));
    assert_eq!(s.calls(), 2, "and it does not loop forever");
}

#[test]
fn a_hung_probe_is_abandoned_and_a_later_refresh_recovers() {
    let s = Script::new(desktop());
    s.block(1);
    let p = s.service(Duration::from_millis(400), Duration::from_millis(50));
    p.refresh();
    assert!(p.wait_idle(WAIT), "the watchdog frees the module");
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 0.0);
    assert!(p.first_warning().unwrap_or_default().contains("timeout"));

    p.refresh();
    assert!(p.wait_idle(WAIT), "not wedged: a later probe runs");
    assert_eq!(s.calls(), 2);
    assert_eq!(
        p.ppi_for(rect(0, 0, 2560, 1600)),
        167.761,
        "and it recovers fully"
    );
    s.unblock(0);
}

#[test]
fn late_output_from_an_abandoned_probe_cannot_overwrite_a_good_cache() {
    let s = Script::new(vec![row(0, 0, 9, 9, Some(500.0), "ghost")]);
    s.block(1);
    let p = s.service(Duration::from_millis(400), Duration::from_millis(50));
    p.refresh();
    assert!(p.wait_idle(WAIT));

    // The second probe sees the real desktop and finishes; then the zombie writes.
    s.set(Ok(desktop()));
    p.refresh();
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
    s.unblock(0);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
    assert!(
        !p.snapshot()
            .iter()
            .any(|e| e.name.as_deref() == Some("ghost"))
    );
}

#[test]
fn a_failing_probe_is_survivable_and_warns_once() {
    let s = Script::new(vec![]);
    s.set(Err(("exit 1", "first failure".into())));
    let p = started(&s);
    for _ in 0..5 {
        s.set(Err(("exit 1", "later failure".into())));
        p.refresh();
        assert!(p.wait_idle(WAIT));
    }
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 0.0);
    let w = p.first_warning().unwrap_or_default();
    assert!(
        w.contains("falling back to scaleFactor") && w.contains("first failure"),
        "{w}"
    );
}

#[test]
fn a_panicking_probe_cannot_take_the_service_down() {
    let p = Ppi::with_probe(
        || panic!("EPERM: locked-down box"),
        WAIT,
        Duration::from_millis(50),
    );
    p.start();
    assert!(p.wait_idle(WAIT));
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 0.0);
}

// ── 5. matching a display to a panel ─────────────────────────────────────────

#[test]
fn origins_are_matched_with_a_small_tolerance() {
    let p = started(&Script::new(desktop()));
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
    assert_eq!(p.ppi_for(rect(-1918, 256, 1920, 1080)), 102.299);
    assert_eq!(
        p.ppi_for(rect(-1900, 255, 700, 400)),
        0.0,
        "18 px out is another monitor"
    );
}

#[test]
fn two_identical_monitors_stay_ambiguous() {
    let twins = vec![
        row(0, 0, 1920, 1080, Some(102.3), "left"),
        row(1920, 0, 1920, 1080, Some(157.4), "right"),
    ];
    let p = started(&Script::new(twins));
    assert_eq!(p.ppi_for(rect(0, 0, 1920, 1080)), 102.3);
    assert_eq!(p.ppi_for(rect(1920, 0, 1920, 1080)), 157.4);
    assert_eq!(p.ppi_for(rect(600, 3000, 1920, 1080)), 0.0);
}

#[test]
fn a_unique_size_match_is_accepted_when_the_origin_does_not_resolve() {
    let p = started(&Script::new(desktop()));
    assert_eq!(p.ppi_for(rect(9999, 9999, 2560, 1600)), 167.761);
}

#[test]
fn edid_outside_the_believable_range_is_rejected() {
    let rows = vec![
        row(0, 0, 1920, 1080, Some(2.5), "TV claiming 3 metres"),
        row(1920, 0, 1920, 1080, Some(4000.0), "VM with a 1mm panel"),
        row(3840, 0, 1920, 1080, Some(0.0), "projector reporting 0mm"),
        row(5760, 0, 2560, 1600, Some(167.761), "an honest panel"),
    ];
    let p = started(&Script::new(rows));
    let names: Vec<_> = p.snapshot().into_iter().filter_map(|e| e.name).collect();
    assert_eq!(names, ["an honest panel"]);
    assert_eq!(p.ppi_for(rect(0, 0, 1920, 1080)), 0.0);
    assert_eq!(p.ppi_for(rect(1920, 0, 1920, 1080)), 0.0);
}

#[test]
fn bounds_are_inclusive_at_30_and_800() {
    let rows = vec![
        row(0, 0, 1, 1, Some(30.0), "a"),
        row(9, 0, 1, 1, Some(800.0), "b"),
        row(19, 0, 1, 1, Some(800.001), "c"),
    ];
    assert_eq!(build_cache(&rows).len(), 2);
}

#[test]
fn rows_without_a_usable_ppi_are_dropped_without_the_good_ones() {
    let rows = vec![
        row(0, 0, 10, 10, None, "no ppi"),
        row(0, 0, 2560, 1600, Some(f64::NAN), "ppi not a number"),
        row(0, 0, 2560, 1600, Some(f64::INFINITY), "infinite"),
        laptop(),
    ];
    let p = started(&Script::new(rows));
    assert_eq!(p.snapshot().len(), 1);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
}

#[test]
fn the_exact_device_rect_beats_bounds_times_scale_factor() {
    let p = started(&Script::new(desktop()));
    // DIP (-1746, 154) at sf 1.10 multiplies out to (-1921, 169): the y is 86 px out,
    // so the ORIGIN matches nothing (size zeroed to isolate the origin path).
    let multiplied = DeviceRect::from_dip(-1746.0, 154.0, 1745.0, 981.0, 1.1).unwrap();
    assert_eq!((multiplied.x, multiplied.y), (-1921, 169));
    assert_eq!(
        p.ppi_for(DeviceRect {
            w: 0,
            h: 0,
            ..multiplied
        }),
        0.0
    );
    // Note: with its size (1920x1079) the unique-size fallback still rescues it; the JS
    // harness's version of this test passes for the same reason without dipToScreenRect.
    assert_eq!(p.ppi_for(multiplied), 102.299);
    // The OS's exact rect (dipToScreenRect) resolves it on the origin path.
    assert_eq!(p.ppi_for(rect(-1920, 255, 0, 0)), 102.299);
}

#[test]
fn the_multiply_fallback_matches_when_it_is_good_enough() {
    let p = started(&Script::new(desktop()));
    assert_eq!(p.ppi_for_dip(0.0, 0.0, 2560.0, 1600.0, 1.0), 167.761);
}

// ── 6. the contract: never panic, never block ────────────────────────────────

#[test]
fn ppi_for_returns_a_finite_number_for_anything_malformed() {
    let p = started(&Script::new(desktop()));
    let hostile = [
        (f64::NAN, 0.0, 1.0, 1.0, 1.0),
        (f64::INFINITY, 0.0, 1.0, 1.0, 1.0),
        (0.0, f64::NEG_INFINITY, 1.0, 1.0, 1.0),
        (0.0, 0.0, 1.0, 1.0, 0.0),
        (0.0, 0.0, 1.0, 1.0, -3.0),
        (0.0, 0.0, f64::NAN, f64::NAN, f64::NAN),
        (1e300, -1e300, 1e300, 1e300, 1e300),
    ];
    for (x, y, w, h, sf) in hostile {
        let v = p.ppi_for_dip(x, y, w, h, sf);
        assert!(v.is_finite(), "{x} {y} {w} {h} {sf} -> {v}");
    }
    for r in [
        rect(i32::MIN, i32::MAX, i32::MIN, -1),
        rect(i32::MAX, i32::MIN, i32::MAX, i32::MAX),
    ] {
        assert!(p.ppi_for(r).is_finite());
    }
}

#[test]
fn ppi_for_does_no_io() {
    let s = Script::new(desktop());
    let p = started(&s);
    let before = s.calls();
    for _ in 0..500 {
        p.ppi_for(rect(0, 0, 2560, 1600));
    }
    assert_eq!(s.calls(), before);
    assert_eq!(p.probe_count(), before as u64);
}

#[test]
fn snapshot_hands_out_copies() {
    let p = started(&Script::new(desktop()));
    let mut first = p.snapshot();
    first[0].ppi = 999.0;
    first[0].name = Some("vandalised".into());
    assert_eq!(p.snapshot()[0].ppi, 167.761);
    assert_eq!(p.ppi_for(rect(0, 0, 2560, 1600)), 167.761);
}

#[test]
fn snapshot_serialises_with_js_field_names() {
    let p = started(&Script::new(vec![laptop()]));
    let v = serde_json::to_string(&p.snapshot()[0]).unwrap();
    assert_eq!(
        v,
        r#"{"ppi":167.761,"x":0,"y":0,"w":2560,"h":1600,"name":"NE180QDM-NZC","mmW":388.0,"mmH":242.0}"#
    );
    let r = serde_json::to_value(laptop()).unwrap();
    assert!(r.get("ppiH").is_some() && r.get("mmW").is_some() && r.get("pnp").is_some());
}

// ── EDID parsing (pure) ──────────────────────────────────────────────────────

/// BOE NE180QDM-NZC, 2560x1600, 388x242 mm in the DTD, 39x24 cm basic params.
const EDID_LAPTOP: [u8; 128] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x09, 0xE5, 0xE4, 0x0C, 0x00, 0x00, 0x00,
    0x00, //
    0x01, 0x1E, 0x01, 0x04, 0xA5, 0x27, 0x18, 0x78, 0x0A, 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99,
    0x26, //
    0x0F, 0x50, 0x54, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, //
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3A, 0x00, 0xA0, 0xA0, 0x40, 0x23, 0x60, 0x30,
    0x20, //
    0x35, 0x00, 0x84, 0xF2, 0x10, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0xFC, 0x00, 0x4E, 0x45,
    0x31, //
    0x38, 0x30, 0x51, 0x44, 0x4D, 0x2D, 0x4E, 0x5A, 0x43, 0x0A, 0x00, 0x00, 0x00, 0x10, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xAA, //
];

/// Samsung T22C350, 1920x1080, 477x268 mm in the DTD, 48x27 cm basic params.
const EDID_EXTERNAL: [u8; 128] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x4C, 0x2D, 0x73, 0x71, 0x00, 0x00, 0x00,
    0x00, //
    0x01, 0x1E, 0x01, 0x04, 0x80, 0x30, 0x1B, 0x78, 0x0A, 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99,
    0x26, //
    0x0F, 0x50, 0x54, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, //
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3A, 0x80, 0xA0, 0x70, 0x38, 0x23, 0x40, 0x30,
    0x20, //
    0x35, 0x00, 0xDD, 0x0C, 0x11, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0xFC, 0x00, 0x54, 0x32,
    0x32, //
    0x43, 0x33, 0x35, 0x30, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x9B, //
];

/// A projector whose DTD carries no size (0 mm): only the 52x29 cm field is usable.
const EDID_CM_ONLY: [u8; 128] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x42, 0x4A, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x01, 0x1E, 0x01, 0x04, 0x80, 0x34, 0x1D, 0x78, 0x0A, 0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99,
    0x26, //
    0x0F, 0x50, 0x54, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, //
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3A, 0x00, 0xA0, 0x50, 0x20, 0x23, 0x30, 0x30,
    0x20, //
    0x35, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1A, 0x00, 0x00, 0x00, 0xFC, 0x00, 0x50, 0x52,
    0x4F, //
    0x4A, 0x45, 0x43, 0x54, 0x4F, 0x52, 0x0A, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x42, //
];

#[test]
fn fixtures_are_valid_edid_checksums() {
    for e in [EDID_LAPTOP, EDID_EXTERNAL, EDID_CM_ONLY] {
        assert_eq!(e.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
    }
}

#[test]
fn edid_preferred_mode_millimetres_beat_centimetres() {
    let e = parse_edid(&EDID_LAPTOP).unwrap();
    assert_eq!((e.mm_w, e.mm_h, e.px_w, e.px_h), (388.0, 242.0, 2560, 1600));
    assert_eq!(e.name.as_deref(), Some("NE180QDM-NZC"));
    let e = parse_edid(&EDID_EXTERNAL).unwrap();
    assert_eq!((e.mm_w, e.mm_h, e.px_w, e.px_h), (477.0, 268.0, 1920, 1080));
    assert_eq!(e.name.as_deref(), Some("T22C350"));
}

#[test]
fn edid_falls_back_to_centimetres_times_ten() {
    let e = parse_edid(&EDID_CM_ONLY).unwrap();
    assert_eq!((e.mm_w, e.mm_h, e.px_w, e.px_h), (520.0, 290.0, 0, 0));
    assert_eq!(e.name.as_deref(), Some("PROJECTOR"));
}

#[test]
fn edid_rejects_short_bad_header_and_sizeless() {
    assert_eq!(parse_edid(&EDID_LAPTOP[..127]), None);
    let mut bad = EDID_LAPTOP;
    bad[0] = 1;
    assert_eq!(parse_edid(&bad), None);
    let mut none = EDID_CM_ONLY;
    (none[21], none[22]) = (0, 0);
    assert_eq!(
        parse_edid(&none),
        None,
        "a projector with no size at all is unknown"
    );
    assert_eq!(parse_edid(&[]), None);
}

#[test]
fn ppi_matches_the_measured_desktop() {
    // The real numbers from docs/multi-monitor-sizing.md / the JS harness fixtures.
    assert_eq!(
        compute_ppi(2560, 1600, 388.0, 242.0).map(|t| t.0),
        Some(167.761)
    );
    assert_eq!(
        compute_ppi(1920, 1080, 477.0, 268.0).map(|t| t.0),
        Some(102.299)
    );
    assert_eq!(compute_ppi(0, 1080, 477.0, 268.0), None);
    assert_eq!(compute_ppi(1920, 1080, 0.0, 268.0), None);
}

#[test]
fn pnp_id_from_the_interface_path() {
    assert_eq!(
        pnp_from_interface(
            r"\\?\DISPLAY#BOE0CE4#4&102fce2&0&UID8388688#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
        )
        .as_deref(),
        Some(r"DISPLAY\BOE0CE4\4&102FCE2&0&UID8388688")
    );
    assert_eq!(pnp_from_interface("MONITOR\\Default_Monitor"), None);
    assert_eq!(pnp_from_interface(""), None);
}

#[test]
fn join_uses_native_mode_then_current_mode_and_keeps_edid_less_rows() {
    let adapters = vec![
        Adapter {
            gdi: r"\\.\DISPLAY1".into(),
            primary: true,
            x: 0,
            y: 0,
            w: 2560,
            h: 1600,
            monitors: vec!["L".into()],
        },
        // Running a non-native mode: the EDID's native pixels still win.
        Adapter {
            gdi: r"\\.\DISPLAY2".into(),
            x: -1920,
            y: 255,
            w: 1280,
            h: 720,
            monitors: vec!["E".into()],
            ..Adapter::default()
        },
        Adapter {
            gdi: r"\\.\DISPLAY3".into(),
            x: 2560,
            w: 1280,
            h: 800,
            monitors: vec!["P".into()],
            ..Adapter::default()
        },
        Adapter {
            gdi: r"\\.\DISPLAY4".into(),
            x: 3840,
            w: 1024,
            h: 768,
            monitors: vec!["NOEDID".into()],
            ..Adapter::default()
        },
    ];
    let rows = join(&adapters, |p| match p {
        "L" => parse_edid(&EDID_LAPTOP),
        "E" => parse_edid(&EDID_EXTERNAL),
        "P" => parse_edid(&EDID_CM_ONLY),
        _ => None,
    });
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].ppi, Some(167.761));
    assert!(rows[0].primary && rows[0].name.as_deref() == Some("NE180QDM-NZC"));
    assert_eq!(
        (rows[1].ppi, rows[1].w),
        (Some(102.299), 1280),
        "native mode for ppi, current for w"
    );
    let cm = compute_ppi(1280, 800, 520.0, 290.0).map(|t| t.0);
    assert_eq!(rows[2].ppi, cm, "cm-only uses the current mode");
    assert_eq!(
        (rows[3].ppi, rows[3].mm_w, &rows[3].pnp[..]),
        (None, None, "NOEDID")
    );
    assert_eq!(build_cache(&rows).len(), 3);
}

#[test]
fn same_origin_rows_keep_the_later_one() {
    let rows = vec![
        row(0, 0, 1, 1, Some(100.0), "first"),
        row(0, 0, 1, 1, Some(200.0), "mirror"),
    ];
    let c = build_cache(&rows);
    assert_eq!((c.len(), c[0].ppi), (1, 200.0));
}

#[test]
fn target_scale_physical() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(close(target_scale(168.0, 1.0, 1.0), 2.0));
    assert!(close(target_scale(84.0, 1.0, 1.0), 1.0));
    assert!(close(
        target_scale(202.0, 1.5, 0.85),
        202.0 / 84.0 / 1.5 * 0.85
    ));
    assert_eq!(target_scale(1000.0, 1.0, 1.0), 2.0);
    assert_eq!(target_scale(10.0, 1.0, 1.0), 0.5);
}

#[test]
fn target_scale_bad_inputs() {
    assert_eq!(target_scale(f64::NAN, 1.0, 1.0), 1.0);
    assert_eq!(target_scale(90.0, f64::NAN, 1.0), 1.0);
    assert_eq!(target_scale(90.0, 0.0, 1.0), 1.0);
    assert_eq!(target_scale(90.0, 1.0, f64::NAN), 1.0);
    assert_eq!(target_scale(f64::INFINITY, 1.0, 1.0), 96.0 / 84.0);
    // unknown ppi -> 96*dpi: same as dpi-independent 96/84
    assert!((target_scale(0.0, 1.5, 1.0) - 96.0 / 84.0).abs() < 1e-9);
}

#[test]
fn bias_env_and_primary() {
    assert_eq!(bias_for(true, None, None), 0.85);
    assert_eq!(bias_for(false, None, None), 1.0);
    assert_eq!(bias_for(true, Some(" 0.7 "), Some("2")), 0.7);
    assert_eq!(bias_for(false, Some("0.7"), Some("2")), 2.0);
    assert_eq!(bias_for(true, Some("x"), None), 0.85);
    assert_eq!(bias_for(true, Some("-1"), None), 0.85);
    let r = |x, y| DeviceRect { x, y, w: 10, h: 10 };
    assert!(is_primary(r(1, -2), (0, 0)));
    assert!(!is_primary(r(2560, 0), (0, 0)));
}
