//! Pets overlay window (app/src/pets/overlay.js + electron/pets.js overlay part).
//!
//! One transparent, always-on-top, click-through window spanning every display,
//! where screen-mode pets roam. `Overlay::sync` only OPENS it; the window's own
//! root view then runs a 33 ms loop that follows `wants_overlay()` /
//! `overlay_bounds()` (closes, moves), redraws, and toggles click-through from
//! the cursor (`overlay_hit`), so a closed or externally killed window can
//! never leave the app in a bad state.
//!
//! Units: overlay design px == physical px. The view renders at zoom
//! `1 / scale_factor` so one design px is one physical px, and the window rect
//! is forced with `nw_winctl::set_rect` (physical). The app must therefore feed
//! `PetsRuntime::set_displays` physical-px displays (`nw_winctl::displays()`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowKind, WindowOptions, div, point, px, size,
};
use nw_screen_pets::PetsRuntime;
use nw_shelllogic::geometry::Rect;
use nw_ui_kit::{set_zoom, zoom};
use nw_ui_state::{Action, Cx};
use raw_window_handle::HasWindowHandle;
use serde_json::Value;

/// Window title (`nw_ui_kit::shot::capture` finds the window by it).
pub const OVERLAY_TITLE: &str = "net-watch-rs overlay";
/// Redraw + click-through poll period (JS overlay ran on rAF; 30 fps is enough).
const TICK_MS: u64 = 33;

// ── pure logic ──────────────────────────────────────────────────────────────

/// What `Overlay::sync` does.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Act {
    Open,
    Nothing,
}

/// Open only when pets want it and no window is alive. Closing and moving are
/// the window's own job (see [`view_step`]).
pub(crate) fn decide(wants: bool, open: bool) -> Act {
    if wants && !open {
        Act::Open
    } else {
        Act::Nothing
    }
}

/// What the live overlay view does each tick.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Step {
    Close,
    Keep,
    Move,
}

/// `actual` = the window's current physical rect (None: unknown).
pub(crate) fn view_step(wants: bool, actual: Option<Rect>, target: Rect) -> Step {
    if !wants {
        Step::Close
    } else if actual != Some(target) {
        Step::Move
    } else {
        Step::Keep
    }
}

/// `overlay_bounds()` (x, y, w, h) -> integer physical rect, at least 1x1.
pub(crate) fn rect_target(b: (f64, f64, f64, f64)) -> Rect {
    let r = |v: f64| if v.is_finite() { v.round() as i32 } else { 0 };
    Rect::new(r(b.0), r(b.1), r(b.2).max(1), r(b.3).max(1))
}

/// Cursor (virtual-desktop physical px) -> overlay-local design px.
pub(crate) fn local_point(cursor: (f64, f64), win: Rect) -> (f64, f64) {
    (cursor.0 - f64::from(win.x), cursor.1 - f64::from(win.y))
}

/// A pointer op's x/y were divided by the zoom live at EVENT time
/// (`view::design`). Rescale them to the overlay's own zoom.
pub(crate) fn rescale_pointer(op: &mut Value, zoom_event: f64, zoom_overlay: f64) {
    if op.get("op").and_then(Value::as_str) != Some("pointer")
        || !(zoom_event > 0.0 && zoom_overlay > 0.0)
    {
        return;
    }
    let k = zoom_event / zoom_overlay;
    for key in ["x", "y"] {
        let Some(v) = op.get(key).and_then(Value::as_f64) else {
            continue;
        };
        if let Some(o) = op.as_object_mut() {
            o.insert(key.into(), Value::from(v * k));
        }
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

// ── window ──────────────────────────────────────────────────────────────────

/// Id of the live overlay window; ids stop an old window's Drop from clearing
/// a newer window's slot.
#[derive(Default)]
struct Shared {
    open: Cell<Option<u64>>,
}

impl Shared {
    fn release(&self, id: u64) {
        if self.open.get() == Some(id) {
            self.open.set(None);
        }
    }
}

struct OverlayView {
    pets: Rc<RefCell<PetsRuntime>>,
    shared: Rc<Shared>,
    id: u64,
    hwnd: Option<isize>,
    /// Last click-through value pushed to Win32.
    click_through: Option<bool>,
    dead: bool,
}

impl Drop for OverlayView {
    fn drop(&mut self) {
        self.shared.release(self.id);
    }
}

/// Map a raw window handle to an `nw_winctl::Hwnd` (Win32 HWND, X11 window
/// id, macOS `NSWindow*`).
pub fn hwnd_from_raw(raw: raw_window_handle::RawWindowHandle) -> Option<isize> {
    use raw_window_handle::RawWindowHandle as R;
    match raw {
        R::Win32(h) => Some(h.hwnd.get()),
        R::Xlib(h) => Some(h.window as isize),
        R::Xcb(h) => Some(h.window.get() as isize),
        #[cfg(target_os = "macos")]
        R::AppKit(h) => ns_window_of_view(h.ns_view.as_ptr()),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn ns_window_of_view(view: *mut std::ffi::c_void) -> Option<isize> {
    use std::ffi::{c_char, c_void};
    unsafe extern "C" {
        fn sel_registerName(n: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    if view.is_null() {
        return None;
    }
    // SAFETY: `view` is a live NSView* from the window handle; `-[NSView
    // window]` takes no args and returns an object pointer.
    let w = unsafe {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f(view, sel_registerName(c"window".as_ptr()))
    };
    (!w.is_null()).then_some(w as isize)
}

fn hwnd_of(window: &Window) -> Option<isize> {
    hwnd_from_raw(HasWindowHandle::window_handle(window).ok()?.as_raw())
}

impl OverlayView {
    /// One 33 ms step. `false` = stop the loop.
    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.dead {
            return false;
        }
        let (wants, bounds) = {
            let Ok(p) = self.pets.try_borrow() else {
                return true;
            };
            (p.wants_overlay(), p.overlay_bounds())
        };
        let target = rect_target(bounds);
        if self.hwnd.is_none() {
            self.hwnd = hwnd_of(window);
            if let Some(h) = self.hwnd {
                // Topmost, no taskbar button, no activation; then let clicks fall through.
                nw_winctl::apply_widget_style(h);
                nw_winctl::set_click_through(h, true);
                self.click_through = Some(true);
            }
        }
        let actual = self.hwnd.and_then(nw_winctl::window_rect);
        match view_step(wants, actual, target) {
            Step::Close => {
                self.dead = true;
                self.shared.release(self.id);
                window.remove_window();
                return false;
            }
            Step::Move => {
                if let Some(h) = self.hwnd {
                    nw_winctl::set_rect(h, target);
                }
            }
            Step::Keep => {}
        }
        if let (Some(h), Some(win)) = (self.hwnd, actual)
            && let Some(c) = nw_winctl::cursor_pos()
        {
            let (x, y) = local_point((c.x, c.y), win);
            let hit = self
                .pets
                .try_borrow()
                .map(|p| p.overlay_hit(x, y))
                .unwrap_or(false);
            let want = !hit;
            if self.click_through != Some(want) && nw_winctl::set_click_through(h, want) {
                self.click_through = Some(want);
            }
        }
        cx.notify();
        true
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z_overlay = 1.0 / f64::from(window.scale_factor()).max(0.01);
        let prev = zoom();
        set_zoom(z_overlay as f32);
        let pets = self.pets.clone();
        let dispatch: nw_ui_kit::Dispatch<Action> = Rc::new(move |a, w, _app| {
            if let Action::Pets(mut op) = a {
                // Event handlers run synchronously; `zoom()` is whatever the
                // last render anywhere left behind.
                rescale_pointer(&mut op, f64::from(zoom()), z_overlay);
                if let Ok(mut p) = pets.try_borrow_mut() {
                    p.apply(&op);
                }
                w.refresh();
            }
        });
        let cxs = Cx {
            dispatch,
            now_ms: now_ms(),
        };
        let el = match self.pets.try_borrow() {
            Ok(p) => nw_screen_pets::overlay_view(&p, &cxs, window, cx),
            Err(_) => div().into_any_element(),
        };
        set_zoom(prev);
        div().size_full().child(el)
    }
}

/// The transparent, click-through desktop window screen-mode pets roam in.
#[derive(Default)]
pub struct Overlay {
    shared: Rc<Shared>,
    next_id: u64,
}

impl Overlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Call after every pets tick/apply and on display change: opens the
    /// overlay window when `wants_overlay()` and none is alive. The window
    /// follows `overlay_bounds()` and closes itself on its own 33 ms loop.
    /// Pointer ops in the overlay are applied straight to `pets` (shared with
    /// AppView, which must hold pets as `Rc<RefCell<PetsRuntime>>`).
    pub fn sync(&mut self, pets: &Rc<RefCell<PetsRuntime>>, cx: &mut App) {
        let (wants, b) = {
            let Ok(p) = pets.try_borrow() else { return };
            (p.wants_overlay(), p.overlay_bounds())
        };
        if decide(wants, self.shared.open.get().is_some()) == Act::Nothing {
            return;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.shared.open.set(Some(id));
        let t = rect_target(b);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(t.x as f32), px(t.y as f32)),
                size(px(t.width as f32), px(t.height as f32)),
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(OVERLAY_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::PopUp,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            show: true,
            focus: false,
            is_movable: false,
            ..Default::default()
        };
        let (pets2, shared2) = (pets.clone(), self.shared.clone());
        let task = cx.open_window(opts, move |window, cx| {
            cx.new(|cx: &mut Context<OverlayView>| {
                cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(TICK_MS))
                            .await;
                        match this.update_in(cx, |v, w, cx| v.step(w, cx)) {
                            Ok(true) => {}
                            _ => break,
                        }
                    }
                })
                .detach();
                OverlayView {
                    pets: pets2,
                    shared: shared2,
                    id,
                    hwnd: None,
                    click_through: None,
                    dead: false,
                }
            })
        });
        let shared3 = self.shared.clone();
        cx.spawn(async move |_cx| {
            if let Err(e) = task.await {
                log::warn!("pets overlay: open_window failed: {e}");
                shared3.release(id);
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decide_opens_only_when_wanted_and_absent() {
        assert_eq!(decide(true, false), Act::Open);
        assert_eq!(decide(true, true), Act::Nothing);
        assert_eq!(decide(false, false), Act::Nothing);
        assert_eq!(decide(false, true), Act::Nothing);
    }

    #[test]
    fn view_step_close_move_keep() {
        let t = Rect::new(-1920, 0, 3840, 1080);
        assert_eq!(view_step(false, Some(t), t), Step::Close);
        assert_eq!(view_step(true, Some(t), t), Step::Keep);
        assert_eq!(
            view_step(true, Some(Rect::new(0, 0, 1555, 929)), t),
            Step::Move
        );
        assert_eq!(view_step(true, None, t), Step::Move);
    }

    #[test]
    fn rect_target_rounds_and_floors() {
        assert_eq!(
            rect_target((-1920.4, 0.6, 3840.0, 1080.0)),
            Rect::new(-1920, 1, 3840, 1080)
        );
        assert_eq!(
            rect_target((0.0, 0.0, 0.0, f64::NAN)),
            Rect::new(0, 0, 1, 1)
        );
    }

    #[test]
    fn local_point_subtracts_window_origin() {
        let w = Rect::new(-1920, 100, 3840, 1080);
        assert_eq!(local_point((-1900.0, 150.0), w), (20.0, 50.0));
        assert_eq!(
            local_point((10.0, 10.0), Rect::new(0, 0, 5, 5)),
            (10.0, 10.0)
        );
    }

    #[test]
    fn rescale_pointer_fixes_event_time_zoom() {
        let mut op = json!({"op": "pointer", "x": 100.0, "y": 40.0, "ev": "move"});
        rescale_pointer(&mut op, 1.5, 1.0);
        assert_eq!(op["x"], 150.0);
        assert_eq!(op["y"], 60.0);
        let mut same = json!({"op": "pointer", "x": 7.0, "y": 8.0});
        rescale_pointer(&mut same, 0.5, 0.5);
        assert_eq!(same["x"], 7.0);
        let mut other = json!({"op": "ui", "x": 1.0});
        rescale_pointer(&mut other, 2.0, 1.0);
        assert_eq!(other["x"], 1.0);
    }

    #[test]
    fn shared_release_ignores_stale_id() {
        let s = Shared::default();
        s.open.set(Some(2));
        s.release(1);
        assert_eq!(s.open.get(), Some(2));
        s.release(2);
        assert_eq!(s.open.get(), None);
    }
}
