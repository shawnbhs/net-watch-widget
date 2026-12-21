//! Pure-logic tests run everywhere; Win32 smoke tests create a throwaway
//! window of our own class (`NwWinctlTestWindow`), act on it, read back and
//! destroy it. No other window is ever touched.

use super::*;

fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w, h)
}

#[test]
fn dpi_scale_conversion() {
    assert_eq!(dpi_to_scale(96), 1.0);
    assert_eq!(dpi_to_scale(144), 1.5);
    assert_eq!(dpi_to_scale(192), 2.0);
    assert_eq!(dpi_to_scale(120), 1.25);
    assert_eq!(dpi_to_scale(0), 1.0, "failed query falls back to 1.0");
}

#[test]
fn ltrb_to_rect() {
    assert_eq!(rect_from_ltrb(-1920, 0, 0, 1080), r(-1920, 0, 1920, 1080));
    assert_eq!(rect_from_ltrb(10, 20, 30, 60), r(10, 20, 20, 40));
}

#[test]
fn plan_creates_and_places_new_panes() {
    let (create, ops) = plan_panes(&[], &[r(0, 0, 10, 10), r(20, 0, 10, 10)]);
    assert_eq!(create, 2);
    assert_eq!(
        ops,
        vec![
            PaneOp::Place(0, r(0, 0, 10, 10)),
            PaneOp::Place(1, r(20, 0, 10, 10))
        ]
    );
}

#[test]
fn plan_skips_unchanged_moves_changed_hides_surplus() {
    let prev = [
        Some(r(0, 0, 10, 10)),
        Some(r(20, 0, 10, 10)),
        Some(r(40, 0, 5, 5)),
        None,
    ];
    let (create, ops) = plan_panes(&prev, &[r(0, 0, 10, 10), r(25, 0, 10, 10)]);
    assert_eq!(create, 0);
    // pane 0 untouched, pane 1 moved, pane 2 hidden, pane 3 already hidden.
    assert_eq!(
        ops,
        vec![PaneOp::Place(1, r(25, 0, 10, 10)), PaneOp::Hide(2)]
    );
}

#[test]
fn plan_drops_empty_rects_and_reshows_hidden_panes() {
    let prev = [None];
    let (create, ops) = plan_panes(&prev, &[r(0, 0, 0, 10), r(5, 5, 10, 10), r(1, 1, 3, 0)]);
    assert_eq!(create, 0);
    assert_eq!(ops, vec![PaneOp::Place(0, r(5, 5, 10, 10))]);
    let (create, ops) = plan_panes(&[Some(r(0, 0, 1, 1))], &[]);
    assert_eq!((create, ops), (0, vec![PaneOp::Hide(0)]));
}

#[test]
fn change_detector_fires_once_per_change() {
    let mut c = Changed { last: None };
    assert!(!c.feed(1), "baseline is not a change");
    assert!(!c.feed(1));
    assert!(c.feed(2));
    assert!(!c.feed(2));
    assert!(c.feed(1));
}

#[test]
fn display_watch_is_quiet_without_changes() {
    let mut w = DisplayWatch::new();
    assert!(!w.poll(), "inside the 250 ms window");
    std::thread::sleep(WATCH_EVERY + Duration::from_millis(20));
    assert!(!w.poll(), "monitor set unchanged while the test runs");
}

#[test]
fn dead_handles_fail_soft() {
    for h in [0isize, 0x7fff_fff0] {
        assert!(!apply_widget_style(h));
        assert!(!reassert_topmost(h));
        assert!(!set_click_through(h, true));
        assert!(!is_visible(h));
        assert!(!is_minimized(h));
        assert!(!set_rect(h, r(0, 0, 10, 10)));
        assert_eq!(window_rect(h), None);
        assert_eq!(scale_for(h), 1.0);
        assert!(!rounded_corners(h, true));
        assert!(!set_acrylic(h, true));
        show_no_activate(h);
        hide(h);
    }
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use crate::sys::{alive, create, register, styles};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GW_HWNDNEXT, GetWindow, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW,
        WS_POPUP, WS_THICKFRAME,
    };
    use windows::core::w;

    unsafe extern "system" fn proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: forwarding the exact arguments the system gave us.
        unsafe { DefWindowProcW(w, msg, wp, lp) }
    }

    /// Ordinary hidden app window (caption, frame, taskbar style) of our class.
    struct TestWin(Hwnd);

    impl TestWin {
        fn new(rect: Rect) -> Self {
            assert!(register(w!("NwWinctlTestWindow"), Some(proc)));
            // Windows ignores HWND_TOPMOST for a thread's first top-level
            // window (owner of the default IME window). In the app gpui's
            // hidden platform window is that window; here a sentinel is.
            thread_local! {
                static SENTINEL: Option<HWND> =
                    create(w!("NwWinctlTestWindow"), WS_EX_TOOLWINDOW, WS_POPUP, r(0, 0, 1, 1));
            }
            SENTINEL.with(|s| assert!(s.is_some()));
            let h = create(
                w!("NwWinctlTestWindow"),
                WS_EX_APPWINDOW,
                WS_OVERLAPPEDWINDOW,
                rect,
            )
            .expect("CreateWindowExW");
            Self(h.0 as Hwnd)
        }
        fn ex(&self) -> u32 {
            styles(alive(self.0).unwrap()).1.0
        }
        fn style(&self) -> u32 {
            styles(alive(self.0).unwrap()).0.0
        }
    }

    impl Drop for TestWin {
        fn drop(&mut self) {
            crate::sys::destroy(self.0);
        }
    }

    /// Is `below` somewhere under `above` in the z-order?
    fn is_below(above: Hwnd, below: Hwnd) -> bool {
        let mut cur = crate::sys::hw(above);
        // SAFETY: z-order walk over live handles; ends with Err at the bottom.
        while let Ok(next) = unsafe { GetWindow(cur, GW_HWNDNEXT) } {
            if next.0 as Hwnd == below {
                return true;
            }
            cur = next;
        }
        false
    }

    #[test]
    fn widget_style_rect_visibility_roundtrip() {
        let t = TestWin::new(r(100, 100, 300, 200));
        assert!(t.style() & WS_CAPTION.0 != 0 && t.ex() & WS_EX_APPWINDOW.0 != 0);

        assert!(apply_widget_style(t.0));
        assert!(apply_widget_style(t.0), "idempotent");
        let (s, e) = (t.style(), t.ex());
        assert_eq!(s & (WS_CAPTION.0 | WS_THICKFRAME.0), 0, "frame stripped");
        assert_ne!(s & WS_POPUP.0, 0);
        assert_eq!(e & WS_EX_APPWINDOW.0, 0, "no taskbar button");
        assert_ne!(e & WS_EX_TOOLWINDOW.0, 0);
        assert_ne!(e & WS_EX_TOPMOST.0, 0, "HWND_TOPMOST applied");
        assert_eq!(e & WS_EX_NOACTIVATE.0, 0, "widget stays focusable");
        assert!(reassert_topmost(t.0));

        assert!(set_rect(t.0, r(120, 140, 380, 560)));
        assert_eq!(window_rect(t.0), Some(r(120, 140, 380, 560)));

        assert!(!is_visible(t.0));
        let fg = foreground_hwnd();
        show_no_activate(t.0);
        assert!(is_visible(t.0));
        assert!(!is_minimized(t.0));
        assert_eq!(foreground_hwnd(), fg, "show did not steal focus");
        hide(t.0);
        assert!(!is_visible(t.0));

        let s = scale_for(t.0);
        assert!((1.0..=4.0).contains(&s), "scale {s}");
    }

    #[test]
    fn first_window_of_thread_reports_topmost_failure() {
        std::thread::spawn(|| {
            assert!(register(w!("NwWinctlTestWindow"), Some(proc)));
            let h = create(
                w!("NwWinctlTestWindow"),
                WS_EX_APPWINDOW,
                WS_OVERLAPPEDWINDOW,
                r(0, 0, 50, 50),
            )
            .expect("CreateWindowExW");
            let h = h.0 as Hwnd;
            // Whether Windows honours HWND_TOPMOST on a thread's first, never-shown
            // window varies by build/session, so the contract under test is only
            // that the return value matches the real WS_EX_TOPMOST bit.
            let ok = reassert_topmost(h);
            let real = styles(alive(h).expect("alive")).1.contains(WS_EX_TOPMOST);
            assert_eq!(ok, real, "result mirrors the real topmost bit");
            crate::sys::destroy(h);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn click_through_toggles() {
        let t = TestWin::new(r(0, 0, 50, 50));
        let bits = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        assert!(set_click_through(t.0, true));
        assert_eq!(t.ex() & bits, bits);
        assert!(set_click_through(t.0, true), "idempotent");
        assert!(set_click_through(t.0, false));
        assert_eq!(t.ex() & bits, 0);
    }

    #[test]
    fn dwm_helpers_on_own_window() {
        let t = TestWin::new(r(0, 0, 50, 50));
        // Win11 accepts the corner preference; earlier builds return false.
        let _ = rounded_corners(t.0, true);
        assert!(set_acrylic(t.0, true));
        assert!(set_acrylic(t.0, false));
    }

    #[test]
    fn displays_and_dpi() {
        let ds = displays();
        assert!(!ds.is_empty(), "at least one monitor");
        assert_eq!(ds.iter().filter(|d| d.primary).count(), 1, "{ds:?}");
        for d in &ds {
            assert!(d.id.starts_with(r"\\.\DISPLAY"), "{d:?}");
            assert!(!d.label.is_empty());
            assert!(d.bounds.width > 0 && d.bounds.height > 0);
            // Work area lies inside the bounds.
            assert!(d.work_area.x >= d.bounds.x && d.work_area.right() <= d.bounds.right());
            assert!(d.work_area.y >= d.bounds.y && d.work_area.bottom() <= d.bounds.bottom());
            let c = Point {
                x: f64::from(d.bounds.x + d.bounds.width / 2),
                y: f64::from(d.bounds.y + d.bounds.height / 2),
            };
            let s = scale_at(c);
            assert!((1.0..=4.0).contains(&s), "scale {s}");
        }
        let p = cursor_pos().expect("cursor");
        assert!(ds.iter().any(|d| {
            let b = d.bounds;
            p.x >= f64::from(b.x)
                && p.x <= f64::from(b.right())
                && p.y >= f64::from(b.y)
                && p.y <= f64::from(b.bottom())
        }));
        eprintln!("displays: {ds:#?}");
    }

    #[test]
    fn pane_pool_lifecycle() {
        let owner = TestWin::new(r(200, 200, 300, 300));
        assert!(apply_widget_style(owner.0));
        show_no_activate(owner.0);

        let mut pool = PanePool::new(owner.0);
        pool.sync(&[r(210, 210, 100, 50), r(210, 270, 100, 50)]);
        assert_eq!(pool.panes.len(), 2);
        for (h, at) in &pool.panes {
            assert!(is_visible(*h));
            assert_eq!(window_rect(*h), *at);
            let e = styles(alive(*h).unwrap()).1.0;
            let want =
                WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0;
            assert_eq!(e & want, want, "pane click-through toolwindow");
            assert!(is_below(owner.0, *h), "pane sits below the widget");
        }

        // Shrink to one card: pane 1 hides but survives for reuse.
        pool.sync(&[r(210, 210, 100, 50)]);
        assert_eq!(pool.panes.len(), 2);
        assert!(is_visible(pool.panes[0].0) && !is_visible(pool.panes[1].0));

        pool.set_suspended(true);
        assert!(pool.panes.iter().all(|p| !is_visible(p.0)));
        pool.sync(&[r(210, 210, 100, 50)]);
        assert!(
            pool.panes.iter().all(|p| !is_visible(p.0)),
            "suspended ignores sync"
        );
        pool.set_suspended(false);
        pool.sync(&[r(210, 210, 100, 50)]);
        assert!(is_visible(pool.panes[0].0));

        pool.hide_all();
        assert!(pool.panes.iter().all(|p| !is_visible(p.0)));

        let handles: Vec<Hwnd> = pool.panes.iter().map(|p| p.0).collect();
        drop(pool);
        assert!(
            handles.iter().all(|h| alive(*h).is_none()),
            "panes destroyed"
        );
        hide(owner.0);
    }
}

#[cfg(windows)]
mod foreign_window {
    use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;

    /// Explorer's shell window is live but not ours: every call must refuse it.
    #[test]
    fn alive_rejects_other_process_window() {
        // SAFETY: no arguments.
        let sh = unsafe { GetShellWindow() };
        if sh.0.is_null() {
            return; // no shell (service session): nothing to assert
        }
        let h = sh.0 as isize;
        assert!(crate::sys::alive(h).is_none());
        assert!(!crate::apply_widget_style(h));
    }
}

mod deferred_tests {
    use crate::deferred::{Op, Queue, Sink, Worker};
    use nw_shelllogic::geometry::Rect;
    use std::sync::{Arc, Mutex};

    struct Rec(Arc<Mutex<Vec<Op>>>);
    impl Sink for Rec {
        fn apply(&mut self, op: Op) {
            self.0.lock().unwrap().push(op);
        }
    }

    #[test]
    fn coalesces_same_kind_keeps_order() {
        let mut q = Queue::default();
        q.push(Op::Rect(1, Rect::new(0, 0, 1, 1)));
        q.push(Op::Show(1, true));
        q.push(Op::Rect(1, Rect::new(5, 5, 2, 2)));
        q.push(Op::Rect(2, Rect::new(9, 9, 3, 3)));
        q.push(Op::Show(1, false));
        assert_eq!(
            q.drain(),
            vec![
                Op::Rect(1, Rect::new(5, 5, 2, 2)),
                Op::Rect(2, Rect::new(9, 9, 3, 3)),
                Op::Show(1, false)
            ]
        );
    }

    #[test]
    fn style_stays_before_rect() {
        let mut q = Queue::default();
        q.push(Op::Style(1));
        q.push(Op::Rect(1, Rect::new(0, 0, 4, 4)));
        q.push(Op::Style(1));
        assert_eq!(
            q.drain(),
            vec![Op::Rect(1, Rect::new(0, 0, 4, 4)), Op::Style(1)]
        );
    }

    #[test]
    fn worker_delivers_in_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let w = Worker::spawn(Rec(log.clone())).unwrap();
        w.post(Op::Topmost(7));
        w.post(Op::ClickThrough(7, true));
        for _ in 0..200 {
            if log.lock().unwrap().len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec![Op::Topmost(7), Op::ClickThrough(7, true)]
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "creates a real hidden window"]
    fn live_post_rect_lands() {
        let h = crate::sys::create_pane().unwrap();
        crate::post_rect(h, Rect::new(10, 20, 123, 77));
        let mut ok = false;
        for _ in 0..200 {
            if crate::window_rect(h) == Some(Rect::new(10, 20, 123, 77)) {
                ok = true;
                break;
            }
            // The worker's cross-thread SetWindowPos completes only while this
            // (owning) thread pumps messages.
            // SAFETY: plain message pump on the thread that owns the window.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::*;
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&m);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        crate::sys::destroy(h);
        assert!(ok);
    }
}
