//! linux backend of `sys` for nw-winctl. Owner: W5-WINCTL-LINUX.
//! X11 via x11rb (EWMH `_NET_WM_STATE`, XShape input region, RandR 1.5 monitors,
//! `_NET_WORKAREA`). Same items/signatures as the Windows `sys` module in lib.rs.
//!
//! Wayland: a session with no X display (no XWayland) has no client-side window
//! control, so every call soft-fails (false / None / empty) and one warning is
//! logged. `rounded`/`acrylic` always return false: X11 has no compositor-neutral
//! API for them. `Hwnd` = X11 window id.
use std::sync::{Mutex, OnceLock};

use nw_shelllogic::geometry::{Display, Point, Rect};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, MapState, PropMode, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::Hwnd;

pub type Mon = (String, Rect, Rect, u32);

const DEFAULT_DPI: u32 = 96;
const STATE_REMOVE: u32 = 0;
const STATE_ADD: u32 = 1;

// ---- pure helpers (unit-tested without an X server) ----

/// True when there is no X display to talk to (pure Wayland session).
fn no_x_display(display: Option<&str>) -> bool {
    display.is_none_or(str::is_empty)
}

/// `Xft.dpi` from an X RESOURCE_MANAGER blob, rounded; None if absent/invalid.
fn parse_xft_dpi(res: &str) -> Option<u32> {
    let line = res.lines().find_map(|l| l.strip_prefix("Xft.dpi:"))?;
    let v: f64 = line.trim().parse().ok()?;
    (v >= 1.0 && v.is_finite()).then(|| v.round() as u32)
}

/// New `_NET_WM_STATE` list after adding/removing atoms (no duplicates).
fn merge_state(cur: &[u32], atoms: &[u32], add: bool) -> Vec<u32> {
    let mut out: Vec<u32> = cur
        .iter()
        .copied()
        .filter(|a| add || !atoms.contains(a))
        .collect();
    if add {
        for a in atoms {
            if !out.contains(a) {
                out.push(*a);
            }
        }
    }
    out
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (l, t) = (a.x.max(b.x), a.y.max(b.y));
    let r = (a.x + a.width).min(b.x + b.width);
    let bt = (a.y + a.height).min(b.y + b.height);
    (r > l && bt > t).then(|| Rect::new(l, t, r - l, bt - t))
}

/// Work area of monitor `bounds`: desktop-`desk` entry of `_NET_WORKAREA`
/// (x,y,w,h per desktop) clipped to the monitor; the bounds when unknown.
fn work_for(bounds: Rect, workarea: &[u32], desk: usize) -> Rect {
    let at = |i: usize| workarea.get(desk * 4 + i).copied();
    let wa = match (at(0), at(1), at(2), at(3)) {
        (Some(x), Some(y), Some(w), Some(h)) => Rect::new(x as i32, y as i32, w as i32, h as i32),
        _ => return bounds,
    };
    intersect(bounds, wa).unwrap_or(bounds)
}

fn size_u32(v: i32) -> u32 {
    u32::try_from(v.max(1)).unwrap_or(1)
}

// ---- connection ----

struct Conn {
    c: RustConnection,
    root: u32,
}

fn open() -> Option<Mutex<Conn>> {
    if no_x_display(std::env::var("DISPLAY").ok().as_deref()) {
        log::warn!("nw-winctl: no X11 display (Wayland-only session); window control disabled");
        return None;
    }
    match x11rb::connect(None) {
        Ok((c, n)) => {
            let root = c.setup().roots.get(n)?.root;
            Some(Mutex::new(Conn { c, root }))
        }
        Err(e) => {
            log::warn!("nw-winctl: X11 connect failed ({e}); window control disabled");
            None
        }
    }
}

/// Run `f` on the lazily-opened shared connection; None when unavailable.
fn with<T>(f: impl FnOnce(&Conn) -> Option<T>) -> Option<T> {
    static CONN: OnceLock<Option<Mutex<Conn>>> = OnceLock::new();
    let g = CONN.get_or_init(open).as_ref()?.lock().ok()?;
    let out = f(&g);
    let _ = g.c.flush();
    out
}

fn win(h: Hwnd) -> Option<u32> {
    u32::try_from(h).ok().filter(|w| *w != 0)
}

fn atom(c: &Conn, name: &str) -> Option<u32> {
    Some(
        c.c.intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom,
    )
}

fn prop32(c: &Conn, w: u32, prop: &str) -> Option<Vec<u32>> {
    let p = atom(c, prop)?;
    let r =
        c.c.get_property(false, w, p, AtomEnum::ANY, 0, 4096)
            .ok()?
            .reply()
            .ok()?;
    Some(r.value32()?.collect())
}

fn root_msg(c: &Conn, w: u32, msg: &str, data: [u32; 5]) -> Option<()> {
    let ev = ClientMessageEvent::new(32, w, atom(c, msg)?, data);
    let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT;
    c.c.send_event(false, c.root, mask, ev).ok()?.check().ok()
}

fn viewable(c: &Conn, w: u32) -> bool {
    let r =
        c.c.get_window_attributes(w)
            .ok()
            .and_then(|r| r.reply().ok());
    r.is_some_and(|a| a.map_state == MapState::VIEWABLE)
}

/// EWMH state change: client message when mapped, direct property when not.
fn set_state(c: &Conn, w: u32, names: &[&str], add: bool) -> Option<()> {
    let atoms: Vec<u32> = names.iter().map(|n| atom(c, n)).collect::<Option<_>>()?;
    let a2 = atoms.get(1).copied().unwrap_or(0);
    let act = if add { STATE_ADD } else { STATE_REMOVE };
    if viewable(c, w) {
        return root_msg(c, w, "_NET_WM_STATE", [act, atoms[0], a2, 1, 0]);
    }
    let st = atom(c, "_NET_WM_STATE")?;
    let cur = prop32(c, w, "_NET_WM_STATE").unwrap_or_default();
    let new = merge_state(&cur, &atoms, add);
    c.c.change_property32(PropMode::REPLACE, w, st, AtomEnum::ATOM, &new)
        .ok()?
        .check()
        .ok()
}

fn xft_dpi(c: &Conn) -> u32 {
    let r = c.c.get_property(
        false,
        c.root,
        AtomEnum::RESOURCE_MANAGER,
        AtomEnum::STRING,
        0,
        65536,
    );
    let blob = r
        .ok()
        .and_then(|r| r.reply().ok())
        .map(|r| String::from_utf8_lossy(&r.value).into_owned());
    blob.and_then(|s| parse_xft_dpi(&s)).unwrap_or(DEFAULT_DPI)
}

fn empty_input_region(c: &Conn, w: u32) -> Option<()> {
    let (o, k) = (shape::SO::SET, shape::SK::INPUT);
    c.c.shape_rectangles(o, k, ClipOrdering::UNSORTED, w, 0, 0, &[])
        .ok()?
        .check()
        .ok()
}

fn reset_input_region(c: &Conn, w: u32) -> Option<()> {
    let (o, k) = (shape::SO::SET, shape::SK::INPUT);
    c.c.shape_mask(o, k, w, 0, 0, x11rb::NONE)
        .ok()?
        .check()
        .ok()
}

// ---- public contract ----

/// Tool window: skip taskbar/pager + above.
pub fn apply_widget_style(h: Hwnd) -> bool {
    let Some(w) = win(h) else { return false };
    let names = ["_NET_WM_STATE_SKIP_TASKBAR", "_NET_WM_STATE_SKIP_PAGER"];
    with(|c| {
        set_state(c, w, &names, true)?;
        set_state(c, w, &["_NET_WM_STATE_ABOVE"], true)
    })
    .is_some()
}

pub fn reassert_topmost(h: Hwnd) -> bool {
    let Some(w) = win(h) else { return false };
    with(|c| {
        set_state(c, w, &["_NET_WM_STATE_ABOVE"], true)?;
        let aux = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        c.c.configure_window(w, &aux).ok()?.check().ok()
    })
    .is_some()
}

/// XShape input region: empty = clicks fall through; reset = normal.
pub fn set_click_through(h: Hwnd, on: bool) -> bool {
    let Some(w) = win(h) else { return false };
    with(|c| {
        if on {
            empty_input_region(c, w)
        } else {
            reset_input_region(c, w)
        }
    })
    .is_some()
}

pub fn show(h: Hwnd, on: bool) {
    let Some(w) = win(h) else { return };
    with(|c| {
        let ck = if on {
            c.c.map_window(w)
        } else {
            c.c.unmap_window(w)
        };
        ck.ok()?.check().ok()
    });
}

pub fn is_visible(h: Hwnd) -> bool {
    win(h)
        .and_then(|w| with(|c| Some(viewable(c, w))))
        .unwrap_or(false)
}

pub fn is_minimized(h: Hwnd) -> bool {
    let Some(w) = win(h) else { return false };
    with(|c| {
        let hidden = atom(c, "_NET_WM_STATE_HIDDEN")?;
        Some(prop32(c, w, "_NET_WM_STATE")?.contains(&hidden))
    })
    .unwrap_or(false)
}

pub fn set_rect(h: Hwnd, r: Rect) -> bool {
    let Some(w) = win(h) else { return false };
    let aux = ConfigureWindowAux::new()
        .x(r.x)
        .y(r.y)
        .width(size_u32(r.width))
        .height(size_u32(r.height));
    with(|c| c.c.configure_window(w, &aux).ok()?.check().ok()).is_some()
}

/// Outer rect in root (screen) coordinates, physical px.
pub fn window_rect(h: Hwnd) -> Option<Rect> {
    let w = win(h)?;
    with(|c| {
        let g = c.c.get_geometry(w).ok()?.reply().ok()?;
        let t =
            c.c.translate_coordinates(w, c.root, 0, 0)
                .ok()?
                .reply()
                .ok()?;
        Some(Rect::new(
            i32::from(t.dst_x),
            i32::from(t.dst_y),
            i32::from(g.width),
            i32::from(g.height),
        ))
    })
}

/// Xft.dpi (or 96); 0 when the handle is invalid or X is unavailable.
pub fn dpi_for(h: Hwnd) -> u32 {
    if win(h).is_none() {
        return 0;
    }
    with(|c| Some(xft_dpi(c))).unwrap_or(0)
}

pub fn dpi_at(_: Point) -> u32 {
    with(|c| Some(xft_dpi(c))).unwrap_or(0)
}

/// The OS move loop is Windows-only here; drag moves by hand.
pub fn begin_os_move(_: Hwnd) -> bool {
    false
}
pub fn left_button_down() -> Option<bool> {
    None
}

pub fn cursor_pos() -> Option<Point> {
    with(|c| {
        let q = c.c.query_pointer(c.root).ok()?.reply().ok()?;
        Some(Point {
            x: f64::from(q.root_x),
            y: f64::from(q.root_y),
        })
    })
}

pub fn foreground() -> Option<Hwnd> {
    with(|c| {
        let v = prop32(c, c.root, "_NET_ACTIVE_WINDOW")?;
        v.first()
            .copied()
            .filter(|w| *w != 0)
            .and_then(|w| Hwnd::try_from(w).ok())
    })
}

/// X11 has no per-process DPI-awareness switch.
pub fn enable_per_monitor_dpi() -> bool {
    false
}

fn monitors(c: &Conn) -> Vec<(String, bool, Rect)> {
    let reply =
        c.c.randr_get_monitors(c.root, true)
            .ok()
            .and_then(|r| r.reply().ok());
    let Some(reply) = reply else {
        return Vec::new();
    };
    let name_of = |a| {
        let n = c.c.get_atom_name(a).ok().and_then(|r| r.reply().ok());
        n.map(|n| String::from_utf8_lossy(&n.name).into_owned())
            .unwrap_or_default()
    };
    reply
        .monitors
        .iter()
        .map(|m| {
            let (x, y) = (i32::from(m.x), i32::from(m.y));
            let b = Rect::new(x, y, i32::from(m.width), i32::from(m.height));
            (name_of(m.name), m.primary, b)
        })
        .collect()
}

fn current_desktop(c: &Conn) -> usize {
    let v = prop32(c, c.root, "_NET_CURRENT_DESKTOP");
    v.and_then(|v| v.first().copied()).map_or(0, |d| d as usize)
}

pub fn displays() -> Vec<Display> {
    with(|c| {
        let wa = prop32(c, c.root, "_NET_WORKAREA").unwrap_or_default();
        let desk = current_desktop(c);
        let list = monitors(c)
            .into_iter()
            .map(|(id, primary, bounds)| Display {
                label: id.clone(),
                id,
                primary,
                bounds,
                work_area: work_for(bounds, &wa, desk),
            })
            .collect();
        Some(list)
    })
    .unwrap_or_default()
}

pub fn fingerprint() -> Vec<Mon> {
    let dpi = dpi_at(Point { x: 0.0, y: 0.0 });
    displays()
        .into_iter()
        .map(|d| (d.id, d.bounds, d.work_area, dpi))
        .collect()
}

/// X11 has no portable rounded-corner API: always false.
pub fn rounded(_: Hwnd, _: bool) -> bool {
    false
}

/// Blur/acrylic is compositor-specific on X11: always false.
pub fn acrylic(_: Hwnd, _: bool) -> bool {
    false
}

/// Override-redirect, click-through child of the root window.
pub fn create_pane() -> Option<Hwnd> {
    with(|c| {
        let id = c.c.generate_id().ok()?;
        let aux = CreateWindowAux::new().override_redirect(1);
        let (cls, vis) = (WindowClass::INPUT_OUTPUT, x11rb::COPY_FROM_PARENT);
        c.c.create_window(0, id, c.root, 0, 0, 10, 10, 0, cls, vis, &aux)
            .ok()?
            .check()
            .ok()?;
        if empty_input_region(c, id).is_none() {
            let _ = c.c.destroy_window(id);
            return None;
        }
        Hwnd::try_from(id).ok()
    })
}

/// Move/size + map `pane`, stacked directly below `owner` when both are root
/// siblings, else on top. Never takes focus (override-redirect).
pub fn place_pane(pane: Hwnd, owner: Hwnd, r: Rect) -> bool {
    let Some(p) = win(pane) else { return false };
    let geom = ConfigureWindowAux::new()
        .x(r.x)
        .y(r.y)
        .width(size_u32(r.width))
        .height(size_u32(r.height));
    with(|c| {
        c.c.configure_window(p, &geom).ok()?.check().ok()?;
        c.c.map_window(p).ok()?.check().ok()?;
        let below = |sib: u32| {
            let aux = ConfigureWindowAux::new()
                .sibling(sib)
                .stack_mode(StackMode::BELOW);
            c.c.configure_window(p, &aux)
                .ok()
                .and_then(|k| k.check().ok())
        };
        // Owner may be a reparented client (not a root sibling): fall back to raising.
        if win(owner).and_then(below).is_none() {
            let aux = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            c.c.configure_window(p, &aux).ok()?.check().ok()?;
        }
        Some(())
    })
    .is_some()
}

pub fn destroy(h: Hwnd) {
    let Some(w) = win(h) else { return };
    with(|c| c.c.destroy_window(w).ok()?.check().ok());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_detection() {
        assert!(no_x_display(None));
        assert!(no_x_display(Some("")));
        assert!(!no_x_display(Some(":0")));
    }

    #[test]
    fn xft_dpi_parse() {
        assert_eq!(
            parse_xft_dpi("Xft.antialias:\t1\nXft.dpi:\t144\n"),
            Some(144)
        );
        assert_eq!(parse_xft_dpi("Xft.dpi: 110.4"), Some(110));
        assert_eq!(parse_xft_dpi("Xft.dpi: abc"), None);
        assert_eq!(parse_xft_dpi("Xft.dpi: 0"), None);
        assert_eq!(parse_xft_dpi(""), None);
    }

    #[test]
    fn state_merge() {
        assert_eq!(merge_state(&[1, 2], &[2, 3], true), vec![1, 2, 3]);
        assert_eq!(merge_state(&[1, 2, 3], &[2], false), vec![1, 3]);
        assert_eq!(merge_state(&[], &[5], false), Vec::<u32>::new());
    }

    #[test]
    fn work_area_clip() {
        let b = Rect::new(0, 0, 1920, 1080);
        let wa = [0, 0, 1920, 1050, 0, 30, 100, 100];
        assert_eq!(work_for(b, &wa, 0), Rect::new(0, 0, 1920, 1050));
        assert_eq!(work_for(b, &wa, 1), Rect::new(0, 30, 100, 100));
        assert_eq!(work_for(b, &wa, 2), b);
        assert_eq!(work_for(b, &[], 0), b);
        let far = Rect::new(2000, 0, 800, 600);
        assert_eq!(work_for(far, &wa, 0), far);
    }

    #[test]
    fn invalid_handles_soft_fail() {
        assert!(win(0).is_none() && win(-1).is_none());
        assert!(!set_rect(0, Rect::new(0, 0, 1, 1)));
        assert!(!set_click_through(-5, true));
        assert_eq!(dpi_for(0), 0);
        assert!(window_rect(0).is_none());
        assert!(!rounded(1, true) && !acrylic(1, true) && !enable_per_monitor_dpi());
        assert_eq!(size_u32(-3), 1);
    }

    /// Needs an X server (WSLg DISPLAY=:0): `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_pane_roundtrip() {
        let p = create_pane().expect("pane");
        assert!(place_pane(p, 0, Rect::new(10, 20, 100, 50)));
        assert!(is_visible(p));
        assert!(set_click_through(p, false));
        destroy(p);
        assert!(!displays().is_empty());
        assert!(cursor_pos().is_some());
    }
}
