//! Bar (Bar.jsx:44-56), Ring (Ring.jsx:36-91) and Meter (App.jsx:2165-2178),
//! all animating 500ms `cubic-bezier(0.22,1,0.36,1)` with the first value
//! seeded instantly (`useSeededValue`, Bar.jsx:17-41).

use crate::theme::sx;
use gpui::{
    App, Background, ElementId, FontWeight, IntoElement, LineCap, LineJoin, PathBuilder, PathStyle,
    Pixels, Point, Rgba, SharedString, StrokeOptions, Window, canvas, div, point, prelude::*,
    relative,
};

use crate::live;
use crate::motion::{self, METER, clamp_pct};
use crate::theme::{Hue, Theme, js_round, reset_phrase, size, tabular, white};
use crate::widgets::{child_id, glass_text, tooltip};

/// Ring geometry (Ring.jsx:8-12).
pub mod ring_geom {
    pub const SIZE: f32 = 32.0;
    pub const MID: f32 = SIZE / 2.0;
    pub const R: f32 = 12.25;
    pub const STROKE: f32 = 3.5;
    pub const THIN: f32 = 2.0;
    pub const CIRCUMFERENCE: f32 = 2.0 * std::f32::consts::PI * R;
}

fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

// ------------------------------------------------------------------ bar

/// Usage bar: 6px track white/12, fill width = clamp(0..100) %.
#[derive(IntoElement)]
pub struct Bar {
    id: ElementId,
    value: Option<f64>,
    tone: Option<Background>,
}

impl Bar {
    pub fn new(id: impl Into<ElementId>, value: Option<f64>) -> Self {
        Self {
            id: id.into(),
            value,
            tone: None,
        }
    }
    /// Fill override (React `tone` is any CSS background, e.g. brand colour).
    pub fn tone(mut self, bg: impl Into<Background>) -> Self {
        self.tone = Some(bg.into());
        self
    }
}

impl RenderOnce for Bar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let target = finite(self.value).map(|v| [clamp_pct(Some(v)) as f32]);
        let [w] = live::tween(
            window,
            cx,
            child_id(&self.id, "w"),
            METER,
            target,
            motion::ease_meter,
        );
        let fill = self.tone.unwrap_or_else(|| t.bar_fill_default());
        div()
            .id(self.id)
            .h(sx(6.))
            .w_full()
            .overflow_hidden()
            .rounded_full()
            .bg(t.bar_track)
            .child(
                div()
                    .h_full()
                    .w(relative(w / 100.0))
                    .rounded_full()
                    .bg(fill),
            )
    }
}

// ------------------------------------------------------------------ ring

/// Ring tooltip text (Ring.jsx:43-46). `pct` is the clamped target.
pub fn ring_title(
    label: &str,
    value: Option<f64>,
    note: Option<&str>,
    stale: bool,
    reset: Option<&str>,
) -> String {
    match finite(value) {
        Some(v) => {
            let pct = js_round(clamp_pct(Some(v)));
            let mut s = format!("{label} · {pct}%");
            let r = reset_phrase(reset);
            if !r.is_empty() {
                s.push_str(" · ");
                s.push_str(&r);
            }
            if stale {
                s.push_str(" · last known");
                if let Some(n) = note.filter(|n| !n.is_empty() && *n != "no reading yet") {
                    s.push_str(&format!(" ({n})"));
                }
            }
            s
        }
        None => format!("{label} · {}", note.unwrap_or("no reading yet")),
    }
}

/// Small dial: track + arc + number, nothing else.
#[derive(IntoElement)]
pub struct Ring {
    id: ElementId,
    value: Option<f64>,
    label: SharedString,
    hue: Hue,
    note: Option<SharedString>,
    stale: bool,
    color: Option<Rgba>,
    thin: bool,
    reset: Option<SharedString>,
}

impl Ring {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: Option<f64>,
    ) -> Self {
        Self {
            id: id.into(),
            value,
            label: label.into(),
            hue: Hue::Sys,
            note: None,
            stale: false,
            color: None,
            thin: false,
            reset: None,
        }
    }
    pub fn hue(mut self, h: Hue) -> Self {
        self.hue = h;
        self
    }
    pub fn note(mut self, n: impl Into<SharedString>) -> Self {
        self.note = Some(n.into());
        self
    }
    pub fn stale(mut self, on: bool) -> Self {
        self.stale = on;
        self
    }
    /// Brand colour; kept at every level (Ring.jsx:21-23).
    pub fn color(mut self, c: Rgba) -> Self {
        self.color = Some(c);
        self
    }
    /// Secondary window: stroke 2, opacity 0.8.
    pub fn thin(mut self, on: bool) -> Self {
        self.thin = on;
        self
    }
    pub fn reset(mut self, r: impl Into<SharedString>) -> Self {
        self.reset = Some(r.into());
        self
    }
}

/// Stroke path for the ring arc from 12 o'clock clockwise over `frac` of the circle.
fn arc_path(origin: Point<Pixels>, frac: f32, width: f32, round: bool) -> Option<gpui::Path> {
    use ring_geom::{MID, R};
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.0 {
        return None;
    }
    let at = |a: f32| {
        // angle 0 = top, clockwise (y-down)
        let th = a * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        point(
            origin.x + sx(MID + R * th.cos()),
            origin.y + sx(MID + R * th.sin()),
        )
    };
    let mut b = PathBuilder::stroke(sx(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: if round { LineCap::Round } else { LineCap::Butt },
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    }));
    b.move_to(at(0.0));
    let radii = point(sx(R), sx(R));
    // split into <=180deg pieces so arc_to never sees a degenerate full turn
    let steps = if frac > 0.5 { 2 } else { 1 };
    for i in 1..=steps {
        let a = frac * i as f32 / steps as f32;
        b.arc_to(radii, sx(0.), false, true, at(a.min(0.99999)));
    }
    b.build().ok()
}

impl RenderOnce for Ring {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use ring_geom::*;
        let t = Theme::of(cx);
        let has = finite(self.value).is_some();
        let pct = clamp_pct(finite(self.value));
        let target = finite(self.value).map(|v| [clamp_pct(Some(v)) as f32]);
        let [shown] = live::tween(
            window,
            cx,
            child_id(&self.id, "arc"),
            METER,
            target,
            motion::ease_meter,
        );
        let width = if self.thin { THIN } else { STROKE };
        let colour = t
            .ring_colour(pct, self.hue, self.color)
            .opacity(if self.thin { 0.8 } else { 1.0 });
        let track = t.ring_track;
        let draw_frac = if has { shown / 100.0 } else { 0.0 };
        let title = ring_title(
            &self.label,
            self.value,
            self.note.as_deref(),
            self.stale,
            self.reset.as_deref(),
        );
        let number: SharedString = if has {
            js_round(pct).to_string().into()
        } else {
            "—".into()
        };
        div()
            .id(self.id)
            .relative()
            .flex_shrink_0()
            .size(sx(SIZE))
            .flex()
            .items_center()
            .justify_center()
            .tooltip(tooltip(title))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let o = bounds.origin;
                        // track: full circle as two half arcs
                        let mut tb = PathBuilder::stroke(sx(width));
                        let top = point(o.x + sx(MID), o.y + sx(MID - R));
                        let bot = point(o.x + sx(MID), o.y + sx(MID + R));
                        let radii = point(sx(R), sx(R));
                        tb.move_to(top);
                        tb.arc_to(radii, sx(0.), false, true, bot);
                        tb.arc_to(radii, sx(0.), false, true, top);
                        tb.close();
                        if let Ok(p) = tb.build() {
                            window.paint_path(p, track);
                        }
                        if let Some(p) = arc_path(o, draw_frac, width, true) {
                            window.paint_path(p, colour);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size(sx(SIZE)),
            )
            .child(
                div()
                    .relative()
                    .text_size(sx(size::ROW_VALUE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.0))
                    .font_features(tabular())
                    .text_color(t.pct_tone(if has { Some(pct) } else { None }))
                    .when(self.stale, |d| d.opacity(0.6))
                    .child(glass_text(number, &t)),
            )
    }
}

// ------------------------------------------------------------------ meter

/// Meter value text (App.jsx:2172): `has ? round(v)% : fallback ?? '—'`.
pub fn meter_text(value: Option<f64>, fallback: Option<&str>) -> String {
    match value {
        Some(v) => format!("{}%", js_round(v)),
        None => fallback.unwrap_or("—").to_string(),
    }
}

/// Labelled bar used by compact mode (App.jsx:2165-2178).
#[derive(IntoElement)]
pub struct Meter {
    id: ElementId,
    label: SharedString,
    value: Option<f64>,
    fallback: Option<SharedString>,
    tone: Option<Background>,
    title: Option<SharedString>,
}

impl Meter {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: Option<f64>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value,
            fallback: None,
            tone: None,
            title: None,
        }
    }
    pub fn fallback(mut self, f: impl Into<SharedString>) -> Self {
        self.fallback = Some(f.into());
        self
    }
    pub fn tone(mut self, bg: impl Into<Background>) -> Self {
        self.tone = Some(bg.into());
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
}

impl RenderOnce for Meter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let mut bar = Bar::new(child_id(&self.id, "bar"), self.value);
        if let Some(tone) = self.tone {
            bar = bar.tone(tone);
        }
        let value = finite(self.value);
        div()
            .id(self.id)
            .min_w(sx(72.))
            .flex_1()
            .when_some(self.title, |d, tt| d.tooltip(tooltip(tt)))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(sx(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(sx(size::HEAD))
                            .text_color(t.muted)
                            .child(glass_text(self.label.to_uppercase(), &t)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(sx(size::ROW_LABEL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_features(tabular())
                            .text_color(t.pct_tone(value))
                            .child(glass_text(meter_text(value, self.fallback.as_deref()), &t)),
                    ),
            )
            .child(div().mt(sx(4.)).child(bar))
    }
}

/// Unused helper kept for parity with `pctFill`: bar background by level.
pub fn level_fill(t: &Theme, pct: Option<f64>) -> Background {
    t.bar_fill_for(pct)
}

/// Track colour helper (white/12).
pub const BAR_TRACK: Rgba = white(0.12);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_title_port() {
        assert_eq!(
            ring_title("CPU", Some(42.4), None, false, None),
            "CPU · 42%"
        );
        assert_eq!(
            ring_title("CPU", Some(150.0), None, false, None),
            "CPU · 100%"
        );
        assert_eq!(
            ring_title("5h", Some(12.5), None, false, Some("2h 3m")),
            "5h · 13% · resets in 2h 3m"
        );
        assert_eq!(
            ring_title("5h", Some(1.0), None, false, Some("now")),
            "5h · 1% · resetting now"
        );
        assert_eq!(
            ring_title("5h", Some(1.0), Some("timeout"), true, None),
            "5h · 1% · last known (timeout)"
        );
        assert_eq!(
            ring_title("5h", Some(1.0), Some("no reading yet"), true, None),
            "5h · 1% · last known"
        );
        assert_eq!(
            ring_title("5h", None, None, false, None),
            "5h · no reading yet"
        );
        assert_eq!(
            ring_title("5h", Some(f64::NAN), Some("signed out"), false, None),
            "5h · signed out"
        );
    }

    #[test]
    fn meter_text_port() {
        assert_eq!(meter_text(Some(69.5), None), "70%");
        assert_eq!(meter_text(None, None), "—");
        assert_eq!(meter_text(None, Some("n/a")), "n/a");
    }

    #[test]
    fn ring_geometry() {
        assert!((ring_geom::CIRCUMFERENCE - 76.969).abs() < 0.01);
        assert!(arc_path(point(sx(0.), sx(0.)), 0.0, 3.5, true).is_none());
        assert!(arc_path(point(sx(0.), sx(0.)), 0.3, 3.5, true).is_some());
        assert!(arc_path(point(sx(0.), sx(0.)), 1.0, 3.5, true).is_some());
    }
}
