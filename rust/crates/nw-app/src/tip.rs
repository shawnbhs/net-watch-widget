//! Tooltip popup. gpui paints tooltips inside the window that owns them, so on
//! a widget this small they were cut at its edge. Here each one gets its own
//! click-through, never-activated window, kept whole on the widget's monitor.
//!
//! `nw_ui_kit::Tip` measures itself in the widget and calls the [`TipHost`]
//! installed here. Without a native handle (Wayland) no host is installed and
//! tooltips stay inside the widget.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Bounds, Context, EntityId, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px,
    size,
};
use nw_shelllogic::geometry::{Display, Point, Pos, Rect, Size, keep_on_screen};
use nw_ui_kit::{Theme, TipHost, TipReq, set_zoom, tip_bubble, zoom};
use nw_winctl::Hwnd;
use raw_window_handle::HasWindowHandle;

const TIP_TITLE: &str = "net-watch-rs tip";
/// Space between the tooltip and the mini strip / the cursor, logical px.
const GAP: f64 = 6.0;
/// Height of the arrow cursor the tooltip must clear, logical px.
const CURSOR: f64 = 18.0;

fn inside(r: Rect, p: Point) -> bool {
    p.x >= f64::from(r.x)
        && p.x < f64::from(r.right())
        && p.y >= f64::from(r.y)
        && p.y < f64::from(r.bottom())
}

/// Physical rect of a tooltip of `sz`. The mini strip gets it beside itself, so
/// no gauge is covered; larger modes get it under the cursor.
fn place(ds: &[Display], widget: Rect, cur: Point, sz: Size, strip: bool, scale: f64) -> Rect {
    let gap = (GAP * scale).round() as i32;
    let (cx, cy) = (cur.x.round() as i32, cur.y.round() as i32);
    let work = nw_shelllogic::geometry::work_area_at(ds, Some(cur));
    let pos = if strip && widget.height > widget.width {
        let right_half = widget.centre().x > work.centre().x;
        Pos {
            x: if right_half {
                widget.x - gap - sz.width
            } else {
                widget.right() + gap
            },
            y: cy - sz.height / 2,
        }
    } else if strip {
        let low_half = widget.centre().y > work.centre().y;
        Pos {
            x: cx - sz.width / 2,
            y: if low_half {
                widget.y - gap - sz.height
            } else {
                widget.bottom() + gap
            },
        }
    } else {
        let below = cy + (CURSOR * scale).round() as i32;
        Pos {
            x: cx,
            y: if below + sz.height <= work.bottom() {
                below
            } else {
                cy - gap - sz.height
            },
        }
    };
    keep_on_screen(ds, Rect::at(pos, sz), cur)
}

struct Live {
    owner: EntityId,
    /// Window the tooltip belongs to.
    anchor: Hwnd,
    target: Rect,
    hwnd: Option<Hwnd>,
    win: Option<WindowHandle<TipView>>,
}

#[derive(Default)]
struct State {
    live: RefCell<Option<Live>>,
    strip: Cell<bool>,
}

struct TipView {
    req: TipReq,
    /// Scale factor of the window the tooltip was measured in.
    scale: f32,
}

impl Render for TipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(cx);
        // Same physical size as measured, whatever this window's own scale is.
        let prev = zoom();
        set_zoom(self.req.zoom * self.scale / window.scale_factor().max(0.01));
        let bubble = tip_bubble(self.req.text.clone(), &t);
        set_zoom(prev);
        div()
            .flex()
            .items_start()
            .child(div().flex_none().child(bubble))
    }
}

fn hwnd_of(window: &Window) -> Option<Hwnd> {
    crate::overlay::hwnd_from_raw(HasWindowHandle::window_handle(window).ok()?.as_raw())
}

#[derive(Clone, Default)]
pub struct TipWindow(Rc<State>);

impl TipWindow {
    /// Route every tooltip of the app here.
    pub fn install(&self, cx: &mut App) {
        let (show, hide) = (self.clone(), self.clone());
        cx.set_global(TipHost {
            show: Rc::new(move |req, window, cx| show.show(req, window, cx)),
            hide: Rc::new(move |owner, cx| {
                if show_owner(&hide.0) == Some(owner) {
                    hide.close(cx);
                }
            }),
        });
    }

    pub fn set_strip(&self, on: bool) {
        self.0.strip.set(on);
    }

    pub fn is_open(&self) -> bool {
        self.0.live.borrow().is_some()
    }

    /// Called from the widget's prepaint, so opening is deferred.
    fn show(&self, req: TipReq, window: &mut Window, cx: &mut App) {
        if show_owner(&self.0) == Some(req.owner) {
            return;
        }
        let Some(anchor) = hwnd_of(window) else {
            return;
        };
        let (Some(widget), Some(cur)) = (nw_winctl::window_rect(anchor), nw_winctl::cursor_pos())
        else {
            return;
        };
        // gpui keeps a tooltip alive after the cursor left the window.
        if !inside(widget, cur) {
            return;
        }
        let scale = window.scale_factor();
        let phys = |v: gpui::Pixels| (f32::from(v) * scale).ceil().max(1.0) as i32;
        let sz = Size {
            width: phys(req.size.width),
            height: phys(req.size.height),
        };
        let target = place(
            &nw_winctl::displays(),
            widget,
            cur,
            sz,
            self.0.strip.get(),
            f64::from(scale),
        );
        self.close(cx);
        *self.0.live.borrow_mut() = Some(Live {
            owner: req.owner,
            anchor,
            target,
            hwnd: None,
            win: None,
        });
        let me = self.clone();
        cx.defer(move |cx| me.open(req, target, scale, cx));
    }

    fn open(&self, req: TipReq, target: Rect, scale: f32, cx: &mut App) {
        let owner = req.owner;
        let l = |v: i32| px(v as f32 / scale);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(l(target.x), l(target.y)),
                size(l(target.width), l(target.height)),
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(TIP_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::PopUp,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            // Shown once it has drawn, so it never flashes empty.
            show: false,
            focus: false,
            is_movable: false,
            is_resizable: false,
            ..Default::default()
        };
        let st = self.0.clone();
        let task = cx.open_window(opts, move |window, cx| {
            if let Some(h) = hwnd_of(window) {
                nw_winctl::post_widget_style(h);
                nw_winctl::post_click_through(h, true);
                nw_winctl::post_rect(h, target);
                if let Some(live) = st.live.borrow_mut().as_mut()
                    && live.owner == owner
                {
                    live.hwnd = Some(h);
                }
            }
            cx.new(|_| TipView { req, scale })
        });
        let st = self.0.clone();
        cx.spawn(async move |cx| match task.await {
            Ok(win) => {
                let current = match st.live.borrow_mut().as_mut() {
                    Some(live) if live.owner == owner => {
                        live.win = Some(win);
                        if let Some(h) = live.hwnd {
                            nw_winctl::post_show_no_activate(h);
                            nw_winctl::post_topmost(h);
                        }
                        true
                    }
                    _ => false,
                };
                // Closed while it was opening.
                if !current {
                    let _ = win.update(cx, |_, w, _| w.remove_window());
                }
            }
            Err(e) => {
                log::warn!("tooltip: open_window failed: {e}");
                if show_owner(&st) == Some(owner) {
                    st.live.borrow_mut().take();
                }
            }
        })
        .detach();
    }

    pub fn close(&self, cx: &mut App) {
        let win = self.0.live.borrow_mut().take().and_then(|l| l.win);
        if let Some(win) = win {
            cx.defer(move |cx| {
                let _ = win.update(cx, |_, w, _| w.remove_window());
            });
        }
    }

    /// App pump: close when the cursor left the widget, or on `force`.
    pub fn tick(&self, force: bool, cx: &mut App) {
        let Some((anchor, hwnd, target)) = self
            .0
            .live
            .borrow()
            .as_ref()
            .map(|l| (l.anchor, l.hwnd, l.target))
        else {
            return;
        };
        let over = match (nw_winctl::window_rect(anchor), nw_winctl::cursor_pos()) {
            (Some(r), Some(c)) => inside(r, c),
            _ => false,
        };
        if force || !over {
            self.close(cx);
        } else if let Some(h) = hwnd
            && nw_winctl::window_rect(h).is_some_and(|r| r != target)
        {
            // A DPI change while moving to another monitor resizes the window.
            nw_winctl::post_rect(h, target);
        }
    }
}

fn show_owner(st: &State) -> Option<EntityId> {
    st.live.borrow().as_ref().map(|l| l.owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disp(id: &str, x: i32, w: i32, h: i32) -> Display {
        Display {
            id: id.into(),
            label: id.into(),
            primary: x == 0,
            bounds: Rect::new(x, 0, w, h),
            work_area: Rect::new(x, 0, w, h - 40),
        }
    }

    const TIP: Size = Size {
        width: 260,
        height: 44,
    };

    fn at(x: i32, y: i32) -> Point {
        Pos { x, y }.point()
    }

    fn whole(d: &Display, r: Rect) -> bool {
        r.x >= d.work_area.x
            && r.y >= d.work_area.y
            && r.right() <= d.work_area.right()
            && r.bottom() <= d.work_area.bottom()
    }

    #[test]
    fn mini_strip_puts_it_outside_the_widget() {
        let ds = [disp("1", 0, 1920, 1080)];
        for (w, c) in [
            (Rect::new(1850, 300, 66, 400), at(1880, 690)), // right edge
            (Rect::new(4, 300, 66, 400), at(30, 305)),      // left edge
            (Rect::new(800, 0, 330, 62), at(810, 30)),      // top edge
            (Rect::new(800, 970, 330, 62), at(1100, 1000)), // bottom edge
        ] {
            let r = place(&ds, w, c, TIP, true, 1.0);
            assert!(!r.overlaps(&w), "{r:?} covers {w:?}");
            assert!(whole(&ds[0], r), "{r:?} is off screen");
            assert_eq!(r.size(), TIP);
        }
    }

    #[test]
    fn full_and_compact_stay_whole_in_every_corner() {
        let ds = [disp("1", 0, 1920, 1080), disp("2", 1920, 2560, 1440)];
        for (d, w) in [(0, 1920), (1, 2560)] {
            let x0 = ds[d].bounds.x;
            for (x, y) in [
                (x0, 0),
                (x0 + w - 1, 0),
                (x0, 1035),
                (x0 + w - 1, 1035),
                (x0 + 500, 500),
            ] {
                let widget = Rect::new(x - 180, y - 300, 372, 600);
                let r = place(&ds, widget, at(x, y), TIP, false, 1.5);
                assert!(whole(&ds[d], r), "{r:?} cut at {x},{y}");
                assert!(!inside(r, at(x, y)), "covers the cursor at {x},{y}");
            }
        }
        // It may leave the widget: that is the point.
        let widget = Rect::new(400, 100, 372, 300);
        let r = place(&ds, widget, at(760, 390), TIP, false, 1.0);
        assert!(r.right() > widget.right() && r.bottom() > widget.bottom());
    }
}
