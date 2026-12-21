//! macOS backend of `sys` for nw-winctl (AppKit via objc2).
//! `Hwnd` = `NSWindow*` as isize. All AppKit calls need the main thread:
//! off it every call soft-fails (false / None / empty). All `Rect`/`Point`/`Display`
//! values are PHYSICAL px, top-left origin of the primary screen (Cocoa is points,
//! bottom-left origin). `rounded`/`acrylic` are unsupported (return false);
//! `create_pane`/`place_pane` are unsupported; `destroy`/`forget` only drop our retain (pane pool is Windows-only).
use std::cell::RefCell;
use std::collections::HashMap;

use super::Hwnd;
use nw_shelllogic::geometry::{Display, Point, Rect};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSScreen, NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior};
use objc2_foundation::{NSPoint, NSRect, NSSize};

pub type Mon = (String, Rect, Rect, u32);

/// Cocoa rect (points, bottom-left origin) -> physical px, top-left origin.
/// `main_h` = primary screen height in points.
fn to_phys(f: (f64, f64, f64, f64), main_h: f64, scale: f64) -> Rect {
    let (x, y, w, h) = f;
    Rect {
        x: (x * scale).round() as i32,
        y: ((main_h - (y + h)) * scale).round() as i32,
        width: (w * scale).round() as i32,
        height: (h * scale).round() as i32,
    }
}

/// Physical top-left rect -> Cocoa (x, y, w, h) in points.
fn from_phys(r: Rect, main_h: f64, scale: f64) -> (f64, f64, f64, f64) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    let (x, y) = (f64::from(r.x) / s, f64::from(r.y) / s);
    let (w, h) = (f64::from(r.width) / s, f64::from(r.height) / s);
    (x, main_h - (y + h), w, h)
}

fn dpi_of(scale: f64) -> u32 {
    (96.0 * scale).round() as u32
}

thread_local! {
    /// Main-thread-only owner of every NSWindow we were handed: the map keeps a
    /// retain so the pointer behind an isize handle cannot dangle while in use.
    static WINS: RefCell<HashMap<isize, Retained<NSWindow>>> = RefCell::new(HashMap::new());
}

/// Look up (retaining on first sight) the window for `h`. Main thread only.
fn win(h: Hwnd) -> Option<(MainThreadMarker, Retained<NSWindow>)> {
    let Some(mtm) = MainThreadMarker::new() else {
        log::warn!("nw-winctl: macOS window call off the main thread; ignored");
        return None;
    };
    if h == 0 {
        return None;
    }
    WINS.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(w) = m.get(&h) {
            return Some((mtm, w.clone()));
        }
        // SAFETY: caller contract: `h` is a live NSWindow* (from raw-window-handle),
        // we are on the main thread; `retain` takes our own +1 so it stays valid
        // until `forget` drops it.
        let w = unsafe { Retained::retain(h as *mut NSWindow) }?;
        m.insert(h, w.clone());
        Some((mtm, w))
    })
}

/// Drop our retain on `h` (call when the window closes).
pub fn forget(h: Hwnd) {
    if MainThreadMarker::new().is_none() {
        log::warn!("nw-winctl: forget off the main thread; ignored");
        return;
    }
    WINS.with(|m| m.borrow_mut().remove(&h));
}

fn main_h(mtm: MainThreadMarker) -> Option<f64> {
    // Primary screen (menu bar) is screens[0]; its frame height anchors the flip.
    NSScreen::screens(mtm)
        .iter()
        .next()
        .map(|s| s.frame().size.height)
}

fn tuple(r: NSRect) -> (f64, f64, f64, f64) {
    (r.origin.x, r.origin.y, r.size.width, r.size.height)
}

pub fn apply_widget_style(h: Hwnd) -> bool {
    let Some((_, w)) = win(h) else { return false };
    w.setLevel(NSStatusWindowLevel);
    w.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    w.setHasShadow(false);
    w.setOpaque(false);
    true
}

pub fn reassert_topmost(h: Hwnd) -> bool {
    let Some((_, w)) = win(h) else { return false };
    w.setLevel(NSStatusWindowLevel);
    w.orderFrontRegardless();
    true
}

pub fn set_click_through(h: Hwnd, on: bool) -> bool {
    let Some((_, w)) = win(h) else { return false };
    w.setIgnoresMouseEvents(on);
    true
}

pub fn show(h: Hwnd, on: bool) {
    if let Some((_, w)) = win(h) {
        if on {
            w.orderFrontRegardless();
        } else {
            w.orderOut(None);
        }
    }
}

pub fn is_visible(h: Hwnd) -> bool {
    win(h).is_some_and(|(_, w)| w.isVisible())
}

pub fn is_minimized(h: Hwnd) -> bool {
    win(h).is_some_and(|(_, w)| w.isMiniaturized())
}

pub fn set_rect(h: Hwnd, r: Rect) -> bool {
    let Some((mtm, w)) = win(h) else { return false };
    let Some(mh) = main_h(mtm) else { return false };
    let (x, y, cw, ch) = from_phys(r, mh, w.backingScaleFactor());
    w.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(cw, ch)), true);
    true
}

pub fn window_rect(h: Hwnd) -> Option<Rect> {
    let (mtm, w) = win(h)?;
    Some(to_phys(
        tuple(w.frame()),
        main_h(mtm)?,
        w.backingScaleFactor(),
    ))
}

pub fn dpi_for(h: Hwnd) -> u32 {
    win(h).map_or(0, |(_, w)| dpi_of(w.backingScaleFactor()))
}

/// Mouse position, physical px top-left (scaled by the screen under the cursor).
/// The OS move loop is Windows-only here; drag moves by hand.
pub fn begin_os_move(_: Hwnd) -> bool {
    false
}
pub fn left_button_down() -> Option<bool> {
    None
}

pub fn cursor_pos() -> Option<Point> {
    let mtm = MainThreadMarker::new()?;
    let mh = main_h(mtm)?;
    let p = NSEvent::mouseLocation();
    let scale = NSScreen::screens(mtm)
        .iter()
        .find(|s| {
            let f = s.frame();
            p.x >= f.origin.x
                && p.x < f.origin.x + f.size.width
                && p.y >= f.origin.y
                && p.y < f.origin.y + f.size.height
        })
        .map_or(1.0, |s| s.backingScaleFactor());
    Some(Point {
        x: p.x * scale,
        y: (mh - p.y) * scale,
    })
}

/// Foreground window of another app is not exposed by AppKit: always None.
pub fn foreground() -> Option<Hwnd> {
    None
}

/// macOS is always per-point DPI aware; nothing to enable.
pub fn enable_per_monitor_dpi() -> bool {
    false
}

type MonRow = (String, String, bool, Rect, Rect, u32);

fn mons(mtm: MainThreadMarker) -> Vec<MonRow> {
    let Some(mh) = main_h(mtm) else {
        return Vec::new();
    };
    NSScreen::screens(mtm)
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let sc = s.backingScaleFactor();
            let name = s.localizedName().to_string();
            (
                format!("{i}:{name}"),
                name,
                i == 0,
                to_phys(tuple(s.frame()), mh, sc),
                to_phys(tuple(s.visibleFrame()), mh, sc),
                dpi_of(sc),
            )
        })
        .collect()
}

pub fn dpi_at(p: Point) -> u32 {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };
    mons(mtm)
        .into_iter()
        .find(|m| {
            let b = m.3;
            p.x >= f64::from(b.x)
                && p.x < f64::from(b.x) + f64::from(b.width)
                && p.y >= f64::from(b.y)
                && p.y < f64::from(b.y) + f64::from(b.height)
        })
        .map_or(0, |m| m.5)
}

pub fn displays() -> Vec<Display> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    mons(mtm)
        .into_iter()
        .map(|(id, label, primary, bounds, work_area, _)| Display {
            id,
            label,
            primary,
            bounds,
            work_area,
        })
        .collect()
}

pub fn fingerprint() -> Vec<Mon> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    mons(mtm)
        .into_iter()
        .map(|(id, _, _, b, w, d)| (id, b, w, d))
        .collect()
}

/// Unsupported on macOS (no per-window corner API for borderless windows).
pub fn rounded(_: Hwnd, _: bool) -> bool {
    false
}
/// Unsupported on macOS (NSVisualEffectView is a view, not a window attribute).
pub fn acrylic(_: Hwnd, _: bool) -> bool {
    false
}
pub fn create_pane() -> Option<Hwnd> {
    None
}
pub fn place_pane(_: Hwnd, _: Hwnd, _: Rect) -> bool {
    false
}
pub fn destroy(h: Hwnd) {
    forget(h);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_roundtrip() {
        let r = to_phys((10.0, 20.0, 100.0, 50.0), 900.0, 2.0);
        assert_eq!(r, Rect::new(20, 1660, 200, 100));
        assert_eq!(from_phys(r, 900.0, 2.0), (10.0, 20.0, 100.0, 50.0));
    }

    #[test]
    fn dpi_math() {
        assert_eq!(dpi_of(1.0), 96);
        assert_eq!(dpi_of(2.0), 192);
        assert_eq!(from_phys(Rect::new(0, 0, 10, 10), 100.0, 0.0).3, 10.0);
    }
}
