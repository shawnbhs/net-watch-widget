//! Foreground full-screen probe. Port of sidecar.py:2502-2632.
//!
//! "Fills the monitor" is judged by rectangle, not by asking the app: a
//! borderless game or a browser in F11 announce nothing. A maximised window
//! with a title bar is excluded (an auto-hiding taskbar lets it cover the
//! monitor too). Exclusive D3D full screen / presentation mode is caught by
//! `SHQueryUserNotificationState` as a second opinion.
//!
//! The probe order is pure over [`FgSource`], so it is unit tested with a fake;
//! [`Win32Fg`] is the real source.

use std::time::{Duration, Instant};

/// sidecar.py:2518 — the desktop and taskbars are never "full screen".
pub const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// sidecar.py:2523-2526 — alt+tab, Task View, Start/Search, input switcher.
/// Reported as `transient` so the shell neither hides nor shows nor re-raises.
pub const TRANSIENT_CLASSES: [&str; 6] = [
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "TaskSwitcherWnd",
    "ForegroundStaging",
    "Windows.UI.Core.CoreWindow",
    "Shell_InputSwitchTopLevelWindow",
];

/// sidecar.py:2527 — QUNS_RUNNING_D3D_FULL_SCREEN, QUNS_PRESENTATION_MODE.
pub const QUNS_FULLSCREEN: [i32; 2] = [3, 4];

/// sidecar.py:2632 — `_STOP.wait(0.5)` between probes.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// sidecar.py:2628 — re-emit at least every 2 s even when nothing changed.
pub const HEARTBEAT: Duration = Duration::from_secs(2);
/// sidecar.py:2581 — class-name buffer length.
#[cfg_attr(not(windows), allow(dead_code))]
const CLASS_BUF: usize = 128;

pub fn is_shell_class(cls: &str) -> bool {
    SHELL_CLASSES.contains(&cls)
}

pub fn is_transient_class(cls: &str) -> bool {
    TRANSIENT_CLASSES.contains(&cls)
}

/// A Win32 RECT in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// sidecar.py:2530-2543. Whether a window is full screen on its monitor:
/// it must cover the whole monitor; a zoomed window that still has a caption
/// is not (but a window maximised before F11 stays zoomed while losing its
/// caption — that one is full screen).
pub fn fullscreen_covers(win: Rect, mon: Rect, zoomed: bool, caption: bool) -> bool {
    if zoomed && caption {
        return false;
    }
    (i64::from(win.right) - i64::from(win.left)) > 0
        && win.left <= mon.left
        && win.top <= mon.top
        && win.right >= mon.right
        && win.bottom >= mon.bottom
}

/// One `fg` message (sidecar.py:2629-2630): `{full, hwnd, cls, why, transient}`.
/// `why` is `"rect"`, `"quns3"`, `"quns4"` or `""`.
#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize)]
pub struct FgReport {
    pub full: bool,
    pub hwnd: isize,
    pub cls: String,
    pub why: String,
    pub transient: bool,
}

/// Everything the probe reads from the OS. Handles are `isize`; 0 = none.
pub trait FgSource {
    /// Called once before a probe; returns a token handed to [`FgSource::leave`].
    fn enter(&self) -> isize {
        0
    }
    fn leave(&self, _token: isize) {}
    fn foreground(&self) -> isize;
    fn class_name(&self, hwnd: isize) -> String;
    fn window_pid(&self, hwnd: isize) -> u32;
    fn is_visible(&self, hwnd: isize) -> bool;
    /// MONITOR_DEFAULTTONEAREST.
    fn monitor_of(&self, hwnd: isize) -> isize;
    fn monitor_rect(&self, mon: isize) -> Option<Rect>;
    fn window_rect(&self, hwnd: isize) -> Option<Rect>;
    fn is_zoomed(&self, hwnd: isize) -> bool;
    /// `GetWindowLongW(GWL_STYLE) & WS_CAPTION`.
    fn has_caption(&self, hwnd: isize) -> bool;
    /// `SHQueryUserNotificationState`, `None` on failure.
    fn quns(&self) -> Option<i32>;
}

/// sidecar.py:2576-2608, same order:
/// no fg → not full; own pid / shell class / invisible → not full;
/// widget on another monitor → not full; monitor or window rect unreadable →
/// not full; rect covers → `rect`; QUNS 3/4 → `quns<N>`; else not full.
pub fn probe<S: FgSource + ?Sized>(src: &S, own_pid: u32, widget: isize) -> FgReport {
    let token = src.enter();
    let (full, hwnd, cls, why) = probe_inner(src, own_pid, widget);
    src.leave(token);
    let transient = is_transient_class(&cls);
    FgReport {
        full,
        hwnd,
        cls,
        why,
        transient,
    }
}

fn probe_inner<S: FgSource + ?Sized>(
    src: &S,
    own_pid: u32,
    widget: isize,
) -> (bool, isize, String, String) {
    let fg = src.foreground();
    if fg == 0 {
        return (false, 0, String::new(), String::new());
    }
    let cls = src.class_name(fg);
    if src.window_pid(fg) == own_pid || is_shell_class(&cls) || !src.is_visible(fg) {
        return (false, fg, cls, String::new());
    }
    let mon = src.monitor_of(fg);
    if widget != 0 && src.monitor_of(widget) != mon {
        return (false, fg, cls, String::new()); // full screen elsewhere is fine
    }
    let (Some(m), Some(r)) = (src.monitor_rect(mon), src.window_rect(fg)) else {
        return (false, fg, cls, String::new());
    };
    if fullscreen_covers(r, m, src.is_zoomed(fg), src.has_caption(fg)) {
        return (true, fg, cls, "rect".to_string());
    }
    if let Some(q) = src.quns().filter(|q| QUNS_FULLSCREEN.contains(q)) {
        return (true, fg, cls, format!("quns{q}"));
    }
    (false, fg, cls, String::new())
}

/// Polling driver for `fg_loop` (sidecar.py:2611-2632). Call [`FgProbe::poll`]
/// every [`POLL_INTERVAL`]; it returns a report when `(full, hwnd)` changed or
/// [`HEARTBEAT`] elapsed since the last one.
pub struct FgProbe<S> {
    src: S,
    own_pid: u32,
    widget: isize,
    last: Option<(bool, isize)>,
    sent: Option<Instant>,
}

impl<S: FgSource> FgProbe<S> {
    /// `own_pid`: windows of this process are never "full screen" (Python used
    /// the Electron parent pid, sidecar.py:2620; in-process it is our own pid).
    pub fn new(src: S, own_pid: u32) -> Self {
        Self {
            src,
            own_pid,
            widget: 0,
            last: None,
            sent: None,
        }
    }
    /// The widget window whose monitor is measured (`fg_widget` verb,
    /// sidecar.py:2417-2421). 0 = unknown: any monitor counts.
    pub fn set_widget(&mut self, hwnd: isize) {
        self.widget = hwnd;
    }
    pub fn widget(&self) -> isize {
        self.widget
    }
    pub fn source(&self) -> &S {
        &self.src
    }
    /// One probe, no change tracking.
    pub fn probe(&self) -> FgReport {
        probe(&self.src, self.own_pid, self.widget)
    }
    /// sidecar.py:2624-2631.
    pub fn poll(&mut self, at: Instant) -> Option<FgReport> {
        let rep = self.probe();
        let key = (rep.full, rep.hwnd);
        let due = self
            .sent
            .is_none_or(|s| at.saturating_duration_since(s) >= HEARTBEAT);
        if self.last != Some(key) || due {
            self.last = Some(key);
            self.sent = Some(at);
            return Some(rep);
        }
        None
    }
}

/// The real foreground source (user32 / shell32). Zero-sized; stale handles
/// simply make the calls fail, which the probe reads as "not full screen".
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32Fg;

#[cfg(windows)]
mod sys {
    use super::{CLASS_BUF, FgSource, Rect, Win32Fg};
    use core::ffi::c_void;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::Shell::SHQueryUserNotificationState;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
        GetWindowThreadProcessId, IsWindowVisible, IsZoomed, WS_CAPTION,
    };

    fn hwnd(h: isize) -> HWND {
        HWND(h as *mut c_void)
    }
    fn rect(r: RECT) -> Rect {
        Rect::new(r.left, r.top, r.right, r.bottom)
    }

    impl FgSource for Win32Fg {
        /// sidecar.py:2565-2572: rectangles in real pixels for this thread,
        /// the same space for the window and its monitor. Restored in `leave`
        /// so the caller's thread is left as it was.
        fn enter(&self) -> isize {
            // SAFETY: thread-scoped setting; any value is accepted, failure returns null.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).0 as isize
            }
        }
        fn leave(&self, token: isize) {
            if token != 0 {
                // SAFETY: restoring the context value the OS returned in `enter`.
                unsafe {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT(token as *mut c_void));
                }
            }
        }
        fn foreground(&self) -> isize {
            // SAFETY: no arguments; returns null when there is no foreground window.
            unsafe { GetForegroundWindow().0 as isize }
        }
        fn class_name(&self, h: isize) -> String {
            let mut buf = [0u16; CLASS_BUF];
            // SAFETY: buffer is valid for its length; an invalid hwnd returns 0.
            let n = unsafe { GetClassNameW(hwnd(h), &mut buf) };
            let n = usize::try_from(n).unwrap_or(0).min(CLASS_BUF);
            String::from_utf16_lossy(&buf[..n])
        }
        fn window_pid(&self, h: isize) -> u32 {
            let mut pid = 0u32;
            // SAFETY: `pid` outlives the call; invalid hwnd leaves it 0.
            unsafe { GetWindowThreadProcessId(hwnd(h), Some(&mut pid as *mut u32)) };
            pid
        }
        fn is_visible(&self, h: isize) -> bool {
            // SAFETY: read-only query on a handle value.
            unsafe { IsWindowVisible(hwnd(h)).as_bool() }
        }
        fn monitor_of(&self, h: isize) -> isize {
            // SAFETY: read-only query; nearest monitor is always returned.
            unsafe { MonitorFromWindow(hwnd(h), MONITOR_DEFAULTTONEAREST).0 as isize }
        }
        fn monitor_rect(&self, mon: isize) -> Option<Rect> {
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: `mi` is a properly sized MONITORINFO living across the call.
            let ok = unsafe { GetMonitorInfoW(HMONITOR(mon as *mut c_void), &mut mi) }.as_bool();
            ok.then(|| rect(mi.rcMonitor))
        }
        fn window_rect(&self, h: isize) -> Option<Rect> {
            let mut r = RECT::default();
            // SAFETY: `r` lives across the call.
            unsafe { GetWindowRect(hwnd(h), &mut r) }
                .ok()
                .map(|_| rect(r))
        }
        fn is_zoomed(&self, h: isize) -> bool {
            // SAFETY: read-only query.
            unsafe { IsZoomed(hwnd(h)).as_bool() }
        }
        fn has_caption(&self, h: isize) -> bool {
            // SAFETY: read-only query.
            let style = unsafe { GetWindowLongW(hwnd(h), GWL_STYLE) } as u32;
            style & WS_CAPTION.0 == WS_CAPTION.0
        }
        fn quns(&self) -> Option<i32> {
            // SAFETY: out-param handled by the wrapper.
            unsafe { SHQueryUserNotificationState() }.ok().map(|q| q.0)
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
impl FgSource for Win32Fg {
    fn foreground(&self) -> isize {
        0
    }
    fn class_name(&self, _: isize) -> String {
        String::new()
    }
    fn window_pid(&self, _: isize) -> u32 {
        0
    }
    fn is_visible(&self, _: isize) -> bool {
        false
    }
    fn monitor_of(&self, _: isize) -> isize {
        0
    }
    fn monitor_rect(&self, _: isize) -> Option<Rect> {
        None
    }
    fn window_rect(&self, _: isize) -> Option<Rect> {
        None
    }
    fn is_zoomed(&self, _: isize) -> bool {
        false
    }
    fn has_caption(&self, _: isize) -> bool {
        false
    }
    fn quns(&self) -> Option<i32> {
        None
    }
}

/// Linux: X11 `_NET_ACTIVE_WINDOW` + `_NET_WM_STATE_FULLSCREEN` via x11rb
/// (see `fg_x11`). No X server (Wayland-only, headless) → every call
/// soft-fails to "not full screen". macOS: inert stub above (a cheap
/// CGWindowList probe is deferred; the stub always reports "not full").
#[cfg(target_os = "linux")]
impl FgSource for Win32Fg {
    fn foreground(&self) -> isize {
        crate::fg_x11::foreground()
    }
    fn class_name(&self, h: isize) -> String {
        crate::fg_x11::class_name(h)
    }
    fn window_pid(&self, h: isize) -> u32 {
        crate::fg_x11::window_pid(h)
    }
    fn is_visible(&self, h: isize) -> bool {
        crate::fg_x11::is_visible(h)
    }
    fn monitor_of(&self, h: isize) -> isize {
        crate::fg_x11::monitor_of(h)
    }
    fn monitor_rect(&self, mon: isize) -> Option<Rect> {
        crate::fg_x11::monitor_rect(mon)
    }
    fn window_rect(&self, h: isize) -> Option<Rect> {
        crate::fg_x11::window_rect(h)
    }
    fn is_zoomed(&self, h: isize) -> bool {
        crate::fg_x11::is_maximized(h)
    }
    fn has_caption(&self, h: isize) -> bool {
        // Decorated unless the WM was told to make it full screen.
        !crate::fg_x11::is_fullscreen(h)
    }
    fn quns(&self) -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::HashMap;

    const MON: Rect = Rect::new(0, 0, 1920, 1080);

    #[test]
    fn covers_exact_and_overhang() {
        assert!(fullscreen_covers(MON, MON, false, false));
        assert!(fullscreen_covers(
            Rect::new(-8, -8, 1928, 1088),
            MON,
            false,
            false
        ));
        assert!(fullscreen_covers(MON, MON, false, true)); // caption alone does not exclude
    }

    #[test]
    fn covers_rejects_partial() {
        assert!(!fullscreen_covers(
            Rect::new(1, 0, 1920, 1080),
            MON,
            false,
            false
        ));
        assert!(!fullscreen_covers(
            Rect::new(0, 1, 1920, 1080),
            MON,
            false,
            false
        ));
        assert!(!fullscreen_covers(
            Rect::new(0, 0, 1919, 1080),
            MON,
            false,
            false
        ));
        assert!(!fullscreen_covers(
            Rect::new(0, 0, 1920, 1079),
            MON,
            false,
            false
        ));
    }

    #[test]
    fn zoomed_with_caption_is_not_full_but_zoomed_f11_is() {
        let big = Rect::new(-8, -8, 1928, 1088);
        assert!(!fullscreen_covers(big, MON, true, true));
        assert!(fullscreen_covers(big, MON, true, false));
    }

    #[test]
    fn zero_or_negative_width_never_covers() {
        let m = Rect::new(0, 0, 0, 0);
        assert!(!fullscreen_covers(Rect::new(0, 0, 0, 0), m, false, false));
        assert!(!fullscreen_covers(Rect::new(5, 0, 0, 0), m, false, false));
        assert!(!fullscreen_covers(
            Rect::new(i32::MAX, 0, i32::MIN, 10),
            m,
            false,
            false
        ));
    }

    #[test]
    fn second_monitor_coordinates() {
        let m2 = Rect::new(1920, 0, 4480, 1440);
        assert!(fullscreen_covers(m2, m2, false, false));
        assert!(!fullscreen_covers(MON, m2, false, false));
    }

    #[test]
    fn class_tables_match_source() {
        assert_eq!(SHELL_CLASSES.len(), 4);
        for c in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
        ] {
            assert!(is_shell_class(c));
            assert!(!is_transient_class(c));
        }
        for c in [
            "XamlExplorerHostIslandWindow",
            "MultitaskingViewFrame",
            "TaskSwitcherWnd",
            "ForegroundStaging",
            "Windows.UI.Core.CoreWindow",
            "Shell_InputSwitchTopLevelWindow",
        ] {
            assert!(is_transient_class(c));
            assert!(!is_shell_class(c));
        }
        assert!(!is_shell_class("progman")); // case-sensitive like Python sets
        assert!(!is_transient_class("Chrome_WidgetWin_1"));
        assert_eq!(QUNS_FULLSCREEN, [3, 4]);
        assert_eq!(HEARTBEAT, Duration::from_secs(2));
        assert_eq!(POLL_INTERVAL, Duration::from_millis(500));
    }

    /// Fake OS: windows keyed by hwnd.
    #[derive(Default)]
    struct Fake {
        fg: Cell<isize>,
        wins: HashMap<isize, FakeWin>,
        mons: HashMap<isize, Rect>,
        quns: Option<i32>,
        quns_calls: Cell<u32>,
    }
    #[derive(Clone, Default)]
    struct FakeWin {
        cls: &'static str,
        pid: u32,
        visible: bool,
        mon: isize,
        rect: Option<Rect>,
        zoomed: bool,
        caption: bool,
    }
    impl FgSource for Fake {
        fn foreground(&self) -> isize {
            self.fg.get()
        }
        fn class_name(&self, h: isize) -> String {
            self.wins
                .get(&h)
                .map(|w| w.cls.to_string())
                .unwrap_or_default()
        }
        fn window_pid(&self, h: isize) -> u32 {
            self.wins.get(&h).map_or(0, |w| w.pid)
        }
        fn is_visible(&self, h: isize) -> bool {
            self.wins.get(&h).is_some_and(|w| w.visible)
        }
        fn monitor_of(&self, h: isize) -> isize {
            self.wins.get(&h).map_or(1, |w| w.mon)
        }
        fn monitor_rect(&self, m: isize) -> Option<Rect> {
            self.mons.get(&m).copied()
        }
        fn window_rect(&self, h: isize) -> Option<Rect> {
            self.wins.get(&h).and_then(|w| w.rect)
        }
        fn is_zoomed(&self, h: isize) -> bool {
            self.wins.get(&h).is_some_and(|w| w.zoomed)
        }
        fn has_caption(&self, h: isize) -> bool {
            self.wins.get(&h).is_some_and(|w| w.caption)
        }
        fn quns(&self) -> Option<i32> {
            self.quns_calls.set(self.quns_calls.get() + 1);
            self.quns
        }
    }

    const OWN: u32 = 100;
    const WIDGET: isize = 50;

    fn world() -> Fake {
        let mut f = Fake::default();
        f.mons.insert(1, MON);
        f.mons.insert(2, Rect::new(1920, 0, 3840, 1080));
        let game = FakeWin {
            cls: "UnityWndClass",
            pid: 7,
            visible: true,
            mon: 1,
            rect: Some(MON),
            ..Default::default()
        };
        f.wins.insert(10, game);
        f.wins.insert(
            WIDGET,
            FakeWin {
                cls: "Zed::Window",
                pid: OWN,
                visible: true,
                mon: 1,
                ..Default::default()
            },
        );
        f.fg.set(10);
        f
    }

    #[test]
    fn probe_rect_full() {
        let f = world();
        let r = probe(&f, OWN, WIDGET);
        assert_eq!(
            r,
            FgReport {
                full: true,
                hwnd: 10,
                cls: "UnityWndClass".into(),
                why: "rect".into(),
                transient: false
            }
        );
        assert_eq!(f.quns_calls.get(), 0, "rect hit must not consult QUNS");
    }

    #[test]
    fn probe_no_foreground() {
        let f = world();
        f.fg.set(0);
        assert_eq!(probe(&f, OWN, WIDGET), FgReport::default());
    }

    #[test]
    fn probe_own_pid_shell_invisible_are_never_full() {
        let mut f = world();
        f.quns = Some(3);
        f.wins.get_mut(&10).unwrap().pid = OWN;
        let r = probe(&f, OWN, WIDGET);
        assert!(!r.full && r.hwnd == 10 && r.why.is_empty());

        let mut f = world();
        f.quns = Some(3);
        f.wins.get_mut(&10).unwrap().cls = "WorkerW";
        let r = probe(&f, OWN, WIDGET);
        assert!(!r.full);
        assert_eq!(r.cls, "WorkerW");

        let mut f = world();
        f.quns = Some(3);
        f.wins.get_mut(&10).unwrap().visible = false;
        assert!(!probe(&f, OWN, WIDGET).full);
        assert_eq!(f.quns_calls.get(), 0);
    }

    #[test]
    fn probe_other_monitor_is_fine() {
        let mut f = world();
        f.quns = Some(3);
        let w = f.wins.get_mut(&10).unwrap();
        w.mon = 2;
        w.rect = Some(Rect::new(1920, 0, 3840, 1080));
        let r = probe(&f, OWN, WIDGET);
        assert!(!r.full && r.hwnd == 10);
        // Unknown widget (0): any monitor counts.
        assert!(probe(&f, OWN, 0).full);
    }

    #[test]
    fn probe_unreadable_rects_not_full() {
        let mut f = world();
        f.quns = Some(4);
        f.wins.get_mut(&10).unwrap().rect = None;
        assert!(!probe(&f, OWN, WIDGET).full);
        let mut f = world();
        f.mons.clear();
        f.quns = Some(4);
        assert!(!probe(&f, OWN, WIDGET).full);
    }

    #[test]
    fn probe_quns_second_opinion() {
        for (q, want) in [
            (3, Some("quns3")),
            (4, Some("quns4")),
            (2, None),
            (5, None),
            (1, None),
        ] {
            let mut f = world();
            f.wins.get_mut(&10).unwrap().rect = Some(Rect::new(0, 0, 800, 600));
            f.quns = Some(q);
            let r = probe(&f, OWN, WIDGET);
            assert_eq!(r.full, want.is_some(), "quns {q}");
            assert_eq!(r.why, want.unwrap_or(""));
        }
        let mut f = world();
        f.wins.get_mut(&10).unwrap().rect = Some(Rect::new(0, 0, 800, 600));
        f.quns = None; // API failure
        assert!(!probe(&f, OWN, WIDGET).full);
    }

    #[test]
    fn probe_maximised_editor_not_full_f11_full() {
        let mut f = world();
        let w = f.wins.get_mut(&10).unwrap();
        w.rect = Some(Rect::new(-8, -8, 1928, 1088));
        w.zoomed = true;
        w.caption = true;
        assert!(!probe(&f, OWN, WIDGET).full);
        f.wins.get_mut(&10).unwrap().caption = false;
        assert_eq!(probe(&f, OWN, WIDGET).why, "rect");
    }

    #[test]
    fn probe_transient_flag() {
        let mut f = world();
        f.wins.get_mut(&10).unwrap().cls = "MultitaskingViewFrame";
        let r = probe(&f, OWN, WIDGET);
        assert!(r.transient);
        assert!(
            r.full,
            "Task View covers the monitor; transient tells the gate to ignore it"
        );
    }

    #[test]
    fn poll_change_and_heartbeat() {
        let f = world();
        let mut p = FgProbe::new(f, OWN);
        p.set_widget(WIDGET);
        let t0 = Instant::now();
        assert!(p.poll(t0).is_some(), "first poll always reports");
        assert!(p.poll(t0 + Duration::from_millis(500)).is_none());
        assert!(p.poll(t0 + Duration::from_millis(1999)).is_none());
        assert!(
            p.poll(t0 + Duration::from_millis(2000)).is_some(),
            "heartbeat at 2 s"
        );
        // change of hwnd reports immediately
        p.src.wins.insert(
            11,
            FakeWin {
                cls: "Notepad",
                pid: 9,
                visible: true,
                mon: 1,
                ..Default::default()
            },
        );
        p.src.fg.set(11);
        let r = p.poll(t0 + Duration::from_millis(2100)).unwrap();
        assert_eq!((r.full, r.hwnd), (false, 11));
        assert!(p.poll(t0 + Duration::from_millis(2600)).is_none());
        // change of `full` only also reports
        p.src.wins.get_mut(&11).unwrap().rect = Some(MON);
        assert!(p.poll(t0 + Duration::from_millis(3000)).unwrap().full);
    }

    #[test]
    fn report_serializes_like_the_fg_message() {
        let r = FgReport {
            full: true,
            hwnd: 42,
            cls: "X".into(),
            why: "quns3".into(),
            transient: false,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"full": true, "hwnd": 42, "cls": "X", "why": "quns3", "transient": false})
        );
    }

    /// Read-only smoke test of the real source: must not panic, must never
    /// report one of our own windows as full screen.
    #[cfg(windows)]
    #[test]
    fn win32_probe_smoke() {
        let mut p = FgProbe::new(Win32Fg, std::process::id());
        let r = p.poll(Instant::now()).unwrap();
        if is_shell_class(&r.cls) {
            assert!(!r.full);
        }
        // DPI context restored: second probe works the same way.
        let _ = p.probe();
        // A dead handle as widget must not panic either.
        p.set_widget(0x7fff_fff0);
        let _ = p.probe();
    }
}
