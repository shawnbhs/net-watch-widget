//! Scroll container with fade edges and the 7px glass scrollbar thumb.
//!
//! Port of `.nw-fade-edges` (index.css:454-497) and the scrollbar rules
//! (index.css:343-379). The scroll-edge contract is the CSS one: top fade on
//! while `scrollTop > 0`, bottom fade on while `scrollTop + clientHeight <
//! scrollHeight - 1` (the 1px slack is load-bearing under zoom). Feather 14px,
//! 120ms ease-out.
//!
//! DEVIATION: CSS uses a mask (removes pixels so the frost shows through).
//! GPUI 0.3 has no mask primitive, so the fade is an overlay gradient from the
//! card fill (`fade_to`, default: the resting card colour) to transparent.
//! Over a flat card fill the result is identical; over live acrylic it is a
//! tinted band rather than a hole.

use crate::theme::sx;
use gpui::{
    AnyElement, App, ElementId, IntoElement, ParentElement, Rgba, ScrollHandle, Styled, Window,
    div, linear_color_stop, linear_gradient, prelude::*,
};

use crate::live;
use crate::motion::{self, FADE};
use crate::theme::{Theme, space};
use crate::widgets::child_id;

/// Which edges have hidden content, from scroll offset (negative y = scrolled
/// down, GPUI convention) and max offset.
pub fn fade_edges(offset_y: f32, max_y: f32) -> (bool, bool) {
    let scroll_top = -offset_y;
    let top = scroll_top > 0.0;
    let bottom = max_y > 0.0 && scroll_top < max_y - 1.0;
    (top, bottom)
}

/// Thumb geometry (top, height) inside a track of `view_h`, or `None` when
/// the content does not overflow.
pub fn thumb_geometry(view_h: f32, max_y: f32, offset_y: f32) -> Option<(f32, f32)> {
    if view_h <= 0.0 || max_y <= 0.5 {
        return None;
    }
    let content = view_h + max_y;
    let h = (view_h * view_h / content).max(16.0).min(view_h);
    let frac = (-offset_y / max_y).clamp(0.0, 1.0);
    Some(((view_h - h) * frac, h))
}

/// A vertically scrolling list with fade edges and a glass thumb.
#[derive(IntoElement)]
pub struct FadeScroll {
    id: ElementId,
    children: Vec<AnyElement>,
    max_h: f32,
    fade_to: Option<Rgba>,
}

impl FadeScroll {
    pub fn new(id: impl Into<ElementId>, max_height: f32) -> Self {
        Self {
            id: id.into(),
            children: Vec::new(),
            max_h: max_height,
            fade_to: None,
        }
    }
    /// Colour the fade blends into (the card fill under the list).
    pub fn fade_to(mut self, c: Rgba) -> Self {
        self.fade_to = Some(c);
        self
    }
}

impl ParentElement for FadeScroll {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl RenderOnce for FadeScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let handle = window
            .use_keyed_state(child_id(&self.id, "scroll"), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let off = handle.offset().y;
        let max = handle.max_offset().y;
        let view_h = handle.bounds().size.height;
        let (off, max, view_h) = (f32::from(off), f32::from(max), f32::from(view_h));
        let (top, bottom) = fade_edges(off, max);
        let target = [
            if top { space::FADE } else { 0.0 },
            if bottom { space::FADE } else { 0.0 },
        ];
        let [ft, fb] = live::tween(
            window,
            cx,
            child_id(&self.id, "fade"),
            FADE,
            Some(target),
            motion::ease_out,
        );
        let to = self.fade_to.unwrap_or(t.card_rest);
        let clear = Rgba { a: 0.0, ..to };
        let thumb = thumb_geometry(view_h, max, off);
        let (thumb_rest, thumb_hover) = (t.edge, t.faint);

        div()
            .relative()
            .w_full()
            .child(
                div()
                    .id(child_id(&self.id, "list"))
                    .w_full()
                    .max_h(sx(self.max_h))
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    // scrollbar-gutter: stable (index.css:410-418)
                    .pr(sx(space::SCROLLBAR))
                    .children(self.children),
            )
            .when(ft > 0.01, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(sx(ft))
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(to, 0.0),
                            linear_color_stop(clear, 1.0),
                        )),
                )
            })
            .when(fb > 0.01, |d| {
                d.child(div().absolute().bottom_0().left_0().right_0().h(sx(fb)).bg(
                    linear_gradient(
                        0.0,
                        linear_color_stop(to, 0.0),
                        linear_color_stop(clear, 1.0),
                    ),
                ))
            })
            .when_some(thumb, |d, (y, h)| {
                d.child(
                    div()
                        .id(child_id(&self.id, "thumb"))
                        .absolute()
                        .right_0()
                        .top(sx(y))
                        .w(sx(space::SCROLLBAR))
                        .h(sx(h))
                        .rounded_full()
                        .bg(thumb_rest)
                        .hover(move |s| s.bg(thumb_hover)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_contract() {
        assert_eq!(fade_edges(0.0, 0.0), (false, false)); // no overflow
        assert_eq!(fade_edges(0.0, 100.0), (false, true)); // at top
        assert_eq!(fade_edges(-50.0, 100.0), (true, true)); // middle
        assert_eq!(fade_edges(-100.0, 100.0), (true, false)); // at bottom
        assert_eq!(fade_edges(-99.5, 100.0), (true, false)); // 1px slack
        assert_eq!(fade_edges(-98.9, 100.0), (true, true));
    }

    #[test]
    fn thumb_math() {
        assert_eq!(thumb_geometry(100.0, 0.0, 0.0), None);
        let (y0, h) = thumb_geometry(100.0, 100.0, 0.0).unwrap();
        assert_eq!((y0, h), (0.0, 50.0));
        let (y1, _) = thumb_geometry(100.0, 100.0, -100.0).unwrap();
        assert_eq!(y1, 50.0);
        // min thumb 16px
        assert_eq!(thumb_geometry(100.0, 10_000.0, 0.0).unwrap().1, 16.0);
    }
}
