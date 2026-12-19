//! Linux foreground probe over X11 (x11rb). Every function soft-fails:
//! no X server / stale window → `0` / `false` / `None`.
//! The connection is cached per thread and dropped on any error.

use crate::fg::Rect;
use std::cell::RefCell;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState};
use x11rb::rust_connection::RustConnection;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

thread_local! {
    static CONN: RefCell<Option<(RustConnection, u32)>> = const { RefCell::new(None) };
}

fn with_conn<T>(f: impl FnOnce(&RustConnection, u32) -> Res<T>) -> Option<T> {
    CONN.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let (c, screen) = RustConnection::connect(None).ok()?;
            let root = c.setup().roots.get(screen)?.root;
            *slot = Some((c, root));
        }
        let (c, root) = slot.as_ref()?;
        match f(c, *root) {
            Ok(v) => Some(v),
            Err(e) => {
                log::debug!("x11 probe error: {e}");
                *slot = None;
                None
            }
        }
    })
}

fn win(h: isize) -> Option<u32> {
    u32::try_from(h).ok().filter(|&w| w != 0)
}

fn atom(c: &RustConnection, name: &str) -> Res<u32> {
    Ok(c.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn prop32(c: &RustConnection, w: u32, name: &str) -> Res<Vec<u32>> {
    let a = atom(c, name)?;
    let r = c
        .get_property(false, w, a, AtomEnum::ANY, 0, 1024)?
        .reply()?;
    Ok(r.value32().map(Iterator::collect).unwrap_or_default())
}

pub fn foreground() -> isize {
    with_conn(|c, root| Ok(prop32(c, root, "_NET_ACTIVE_WINDOW")?.first().copied()))
        .flatten()
        .map_or(0, |w| w as isize)
}

/// `WM_CLASS` = `instance\0class\0`; the class (second) is reported.
pub fn class_name(h: isize) -> String {
    let Some(w) = win(h) else {
        return String::new();
    };
    with_conn(|c, _| {
        let r = c
            .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?
            .reply()?;
        let parts: Vec<String> = r
            .value
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
        Ok(parts.get(1).or(parts.first()).cloned().unwrap_or_default())
    })
    .unwrap_or_default()
}

pub fn window_pid(h: isize) -> u32 {
    let Some(w) = win(h) else { return 0 };
    with_conn(|c, _| Ok(prop32(c, w, "_NET_WM_PID")?.first().copied()))
        .flatten()
        .unwrap_or(0)
}

pub fn is_visible(h: isize) -> bool {
    let Some(w) = win(h) else { return false };
    with_conn(|c, _| Ok(c.get_window_attributes(w)?.reply()?.map_state == MapState::VIEWABLE))
        .unwrap_or(false)
}

fn has_state(h: isize, names: &[&str]) -> bool {
    let Some(w) = win(h) else { return false };
    with_conn(|c, _| {
        let state = prop32(c, w, "_NET_WM_STATE")?;
        for n in names {
            if !state.contains(&atom(c, n)?) {
                return Ok(false);
            }
        }
        Ok(true)
    })
    .unwrap_or(false)
}

pub fn is_fullscreen(h: isize) -> bool {
    has_state(h, &["_NET_WM_STATE_FULLSCREEN"])
}

pub fn is_maximized(h: isize) -> bool {
    has_state(
        h,
        &[
            "_NET_WM_STATE_MAXIMIZED_VERT",
            "_NET_WM_STATE_MAXIMIZED_HORZ",
        ],
    )
}

pub fn window_rect(h: isize) -> Option<Rect> {
    let w = win(h)?;
    with_conn(|c, root| {
        let g = c.get_geometry(w)?.reply()?;
        let t = c.translate_coordinates(w, root, 0, 0)?.reply()?;
        let (x, y) = (i32::from(t.dst_x), i32::from(t.dst_y));
        Ok(Rect::new(
            x,
            y,
            x + i32::from(g.width),
            y + i32::from(g.height),
        ))
    })
}

fn monitors(c: &RustConnection, root: u32) -> Res<Vec<Rect>> {
    let m = c.randr_get_monitors(root, true)?.reply()?;
    Ok(m.monitors
        .iter()
        .map(|m| {
            let (x, y) = (i32::from(m.x), i32::from(m.y));
            Rect::new(x, y, x + i32::from(m.width), y + i32::from(m.height))
        })
        .collect())
}

/// Monitor handle = 1-based RandR monitor index containing the window
/// centre (first monitor when none does); 1 = whole root when RandR is empty.
pub fn monitor_of(h: isize) -> isize {
    let Some(r) = window_rect(h) else { return 0 };
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    with_conn(|c, root| {
        let ms = monitors(c, root).unwrap_or_default();
        let i = ms
            .iter()
            .position(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom)
            .unwrap_or(0);
        Ok(i as isize + 1)
    })
    .unwrap_or(0)
}

pub fn monitor_rect(mon: isize) -> Option<Rect> {
    let i = usize::try_from(mon).ok()?.checked_sub(1)?;
    with_conn(|c, root| {
        if let Some(m) = monitors(c, root).ok().and_then(|ms| ms.get(i).copied()) {
            return Ok(m);
        }
        let g = c.get_geometry(root)?.reply()?;
        Ok(Rect::new(0, 0, i32::from(g.width), i32::from(g.height)))
    })
}
