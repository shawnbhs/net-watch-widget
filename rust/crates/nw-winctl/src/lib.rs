//! nw-winctl: Win32 control of the GPUI widget window + frost pane pool.
//! Owner: W4-WIN (wave 4). Public signatures are CONTROLLER-FROZEN.
//! Coordinates are PHYSICAL pixels (Win32 native) unless named `_dip`.

use nw_shelllogic::geometry::{Display, Point, Rect};

/// Raw window handle as an integer (`HWND.0 as isize`).
pub type Hwnd = isize;

/// Widget window style: borderless toolwindow (no taskbar button), topmost
/// at the screen-saver band, no activation on show. Idempotent.
pub fn apply_widget_style(hwnd: Hwnd) -> bool {
    let _ = hwnd;
    false
}
/// Re-assert topmost (Electron re-asserted on a timer / after fullscreen).
pub fn reassert_topmost(hwnd: Hwnd) -> bool {
    let _ = hwnd;
    false
}
/// `setIgnoreMouseEvents(on)`: clicks fall through to what is behind.
pub fn set_click_through(hwnd: Hwnd, on: bool) -> bool {
    let _ = (hwnd, on);
    false
}
pub fn show_no_activate(hwnd: Hwnd) {
    let _ = hwnd;
}
pub fn hide(hwnd: Hwnd) {
    let _ = hwnd;
}
pub fn is_visible(hwnd: Hwnd) -> bool {
    let _ = hwnd;
    false
}
/// Move + size in physical px.
pub fn set_rect(hwnd: Hwnd, r: Rect) -> bool {
    let _ = (hwnd, r);
    false
}
pub fn window_rect(hwnd: Hwnd) -> Option<Rect> {
    let _ = hwnd;
    None
}
/// Monitor DPI scale for the window (1.0 = 96 dpi).
pub fn scale_for(hwnd: Hwnd) -> f64 {
    let _ = hwnd;
    1.0
}
pub fn cursor_pos() -> Option<Point> {
    None
}
/// Every monitor: physical bounds + work area, stable id, label, primary.
pub fn displays() -> Vec<Display> {
    Vec::new()
}
/// DPI scale of the monitor containing `p`.
pub fn scale_at(p: Point) -> f64 {
    let _ = p;
    1.0
}

/// Frost panes: one acrylic, rounded, click-through toolwindow per card,
/// z-ordered directly below the widget (main.js pane pool, panes.jsx).
pub struct PanePool {
    _p: (),
}

impl PanePool {
    pub fn new(owner: Hwnd) -> Self {
        let _ = owner;
        Self { _p: () }
    }
    /// Place panes at `rects` (physical px); extra panes hide.
    pub fn sync(&mut self, rects: &[Rect]) {
        let _ = rects;
    }
    pub fn hide_all(&mut self) {}
    /// Frost off (< 92 % scale): hide and keep hidden until un-suspended.
    pub fn set_suspended(&mut self, on: bool) {
        let _ = on;
    }
}

/// Display configuration / DPI change notification (WM_DISPLAYCHANGE,
/// WM_DPICHANGED, WM_SETTINGCHANGE work area). `poll()` returns true once per
/// change; cheap to call every frame.
pub struct DisplayWatch {
    _p: (),
}

impl DisplayWatch {
    pub fn new() -> Self {
        Self { _p: () }
    }
    pub fn poll(&mut self) -> bool {
        false
    }
}

impl Default for DisplayWatch {
    fn default() -> Self {
        Self::new()
    }
}
