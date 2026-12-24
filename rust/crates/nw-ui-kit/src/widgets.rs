//! Glass components: Card (+states), CardHead, Row, Pair, Cell, Figure, Pill,
//! PrimaryButton, IconButton, NetDot, CountryChip, ProviderIcon, SectionIcon,
//! tooltip. Ports of components/Glass.jsx, Footer.jsx, Icons.jsx, Country.jsx,
//! ProviderIcons.jsx (cites per item).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::theme::{sx, zoom};
use gpui::{
    AnyElement, AnyView, App, BoxShadow, ClickEvent, Div, ElementId, EntityId, FontWeight, Global,
    IntoElement, ParentElement, Pixels, Rgba, SharedString, Size, StyleRefinement, Styled,
    TimedTransformation, Transformation, Window, div, prelude::*, relative, svg,
};

use crate::glyphs::{FooterGlyph, MarkKind, Provider, SectionGlyph};
use crate::live;
use crate::motion::{self, ALERT_PULSE, ALERT_PULSES, CARD_BG};
use crate::theme::{Surface, Theme, radius, saturate, size, space, tabular, white};

/// Click handler shared by the clickable components.
pub type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Child id under a component id, for keyed state / inner elements.
pub fn child_id(id: &ElementId, name: &'static str) -> ElementId {
    ElementId::NamedChild(Arc::new(id.clone()), name.into())
}

/// Text with the `.glass-text` shadow (index.css:88-90) approximated as a hard
/// 1px-down copy underneath (GPUI has no text-shadow; F5 §10 note 11). Styles
/// (size, weight, colour, truncation) cascade from the parent.
pub fn glass_text(text: impl Into<SharedString>, t: &Theme) -> AnyElement {
    let text: SharedString = text.into();
    match t.text_shadow {
        None => div().child(text).into_any_element(),
        Some(sh) => div()
            .relative()
            .child(
                div()
                    .absolute()
                    .top(sx(1.))
                    .left_0()
                    .right_0()
                    .text_color(sh)
                    .child(text.clone()),
            )
            .child(div().relative().child(text))
            .into_any_element(),
    }
}

// ------------------------------------------------------------------ tooltip

/// A tooltip that wants to be shown, already measured.
#[derive(Clone)]
pub struct TipReq {
    /// The [`Tip`] entity; the same id is passed to [`TipHost::hide`].
    pub owner: EntityId,
    pub text: SharedString,
    /// Logical size in the window it was measured in, at `zoom`.
    pub size: Size<Pixels>,
    pub zoom: f32,
}

type ShowTip = Rc<dyn Fn(TipReq, &mut Window, &mut App)>;
type HideTip = Rc<dyn Fn(EntityId, &mut App)>;

/// Shows tooltips outside the window that owns them (gpui clips them to it).
/// Not installed: tooltips are painted inside the window.
#[derive(Clone)]
pub struct TipHost {
    pub show: ShowTip,
    pub hide: HideTip,
}

impl Global for TipHost {}

/// The tooltip box.
pub fn tip_bubble(text: SharedString, t: &Theme) -> Div {
    div()
        .font(t.font())
        .text_size(sx(size::ROW_LABEL))
        .line_height(relative(1.4))
        .text_color(t.ink)
        .bg(t.tooltip_bg)
        .border_1()
        .border_color(t.edge)
        .rounded(sx(radius::MD))
        .px(sx(8.))
        .py(sx(4.))
        .max_w(sx(280.))
        .child(text)
}

/// Tooltip view. Every React `title=` becomes one of these (F5 §10 note 7).
pub struct Tip {
    text: SharedString,
}

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let bubble = tip_bubble(self.text.clone(), &Theme::of(cx));
        let Some(host) = cx.try_global::<TipHost>().cloned() else {
            return bubble
                .shadow(vec![
                    BoxShadow::new(sx(0.), sx(4.), gpui::black().opacity(0.35))
                        .blur_radius(sx(12.)),
                ])
                .into_any_element();
        };
        // Laid out here only to be measured; the host paints it.
        let (owner, text, zoom) = (cx.entity_id(), self.text.clone(), zoom());
        div()
            .invisible()
            .on_children_prepainted(move |b, window, cx| {
                if let Some(b) = b.first() {
                    let req = TipReq {
                        owner,
                        text: text.clone(),
                        size: b.size,
                        zoom,
                    };
                    (host.show)(req, window, cx);
                }
            })
            .child(bubble)
            .into_any_element()
    }
}

/// Builder for `.tooltip(..)`: `el.tooltip(tooltip("Click to copy"))`.
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| {
        cx.new(|cx| {
            let id = cx.entity_id();
            cx.on_release(move |_: &mut Tip, cx| {
                if let Some(host) = cx.try_global::<TipHost>().cloned() {
                    (host.hide)(id, cx);
                }
            })
            .detach();
            Tip { text: text.clone() }
        })
        .into()
    }
}

// ------------------------------------------------------------------ card

/// One glass card (Glass.jsx:15-31 + `.nw-card` states index.css:134-226).
///
/// Fill follows the [`Surface`] x alert table with the 160ms ease-out swap;
/// `alert` draws the amber border + `nw-alert` pulse x6 (1.15s ease-out) then
/// steady amber; bump `alert_epoch` to restart the pulse for a new change.
/// `rise(delay)` plays the 280ms `nw-rise` fade after `delay`.
#[derive(IntoElement)]
pub struct Card {
    id: ElementId,
    base: Div,
    surface: Surface,
    alert: bool,
    alert_epoch: u64,
    rise: Option<Duration>,
}

impl Card {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            base: div(),
            surface: Surface::Rest,
            alert: false,
            alert_epoch: 0,
            rise: None,
        }
    }
    pub fn surface(mut self, s: Surface) -> Self {
        self.surface = s;
        self
    }
    pub fn alert(mut self, on: bool) -> Self {
        self.alert = on;
        self
    }
    pub fn alert_epoch(mut self, epoch: u64) -> Self {
        self.alert_epoch = epoch;
        self
    }
    pub fn rise(mut self, delay: Duration) -> Self {
        self.rise = Some(delay);
        self
    }
}

impl Styled for Card {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let target = t.card_bg(self.surface, self.alert);
        let bg = live::tween(
            window,
            cx,
            child_id(&self.id, "bg"),
            CARD_BG,
            Some([target.r, target.g, target.b, target.a]),
            motion::ease_out,
        );
        let bg = Rgba {
            r: bg[0],
            g: bg[1],
            b: bg[2],
            a: bg[3],
        };
        let sheen = BoxShadow::new(sx(0.), sx(1.), t.sheen.into()).inset();
        let mut shadows = vec![sheen.clone()];

        if self.alert {
            let key = ElementId::NamedChild(
                Arc::new(self.id.clone()),
                format!("alert-{}", self.alert_epoch).into(),
            );
            let elapsed = live::since_first(window, cx, key);
            let total = ALERT_PULSE * ALERT_PULSES as u32;
            if elapsed < total && !cx.reduce_motion() {
                let frac = (elapsed.as_secs_f32() / ALERT_PULSE.as_secs_f32()).fract();
                let (flood, spread, ring) = motion::alert_frame(motion::ease_out(frac));
                shadows = vec![
                    BoxShadow::new(sx(0.), sx(0.), t.warn.opacity(flood).into())
                        .spread_radius(sx(400.))
                        .inset(),
                    sheen,
                    BoxShadow::new(sx(0.), sx(0.), t.warn.opacity(ring).into())
                        .spread_radius(sx(spread)),
                ];
                // alert_frame alphas are absolute; warn is opaque so opacity(a) == a.
                window.request_animation_frame();
            }
        }

        let mut opacity = 1.0;
        if let Some(delay) = self.rise
            && !cx.reduce_motion()
        {
            let elapsed = live::since_first(window, cx, child_id(&self.id, "rise"));
            opacity = motion::rise_opacity(elapsed, delay);
            if elapsed < delay + motion::RISE {
                window.request_animation_frame();
            }
        }

        let rect_id = self.id.clone();
        self.base
            .child(
                // Publishes this card's window-space bounds for frost panes,
                // click-through and pet walkways (App.jsx getBoundingClientRect).
                gpui::canvas(
                    move |bounds, _window, cx| card_rects::record(cx, rect_id, bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .id(self.id)
            .relative()
            .rounded(sx(radius::CARD))
            .border_1()
            .border_color(if self.alert { t.warn } else { t.edge })
            .bg(bg)
            .shadow(shadows)
            .opacity(opacity)
    }
}

/// Card rects of the frame being painted, keyed by card id. The app takes the
/// map after each paint (`take`) and feeds panes / click-through / pets.
pub mod card_rects {
    use gpui::{App, Bounds, ElementId, Global, Pixels};

    #[derive(Default)]
    pub struct CardRects(pub Vec<(ElementId, Bounds<Pixels>)>);
    impl Global for CardRects {}

    pub fn record(cx: &mut App, id: ElementId, b: Bounds<Pixels>) {
        let r = cx.default_global::<CardRects>();
        r.0.retain(|(i, _)| *i != id);
        r.0.push((id, b));
    }

    /// Drain everything recorded since the last call.
    pub fn take(cx: &mut App) -> Vec<(ElementId, Bounds<Pixels>)> {
        std::mem::take(&mut cx.default_global::<CardRects>().0)
    }
}

/// Two cards side by side (Glass.jsx:34-36): `grid grid-cols-2 gap-2`.
pub fn pair() -> Div {
    div().grid().grid_cols(2).gap(sx(space::GAP))
}

// ------------------------------------------------------------------ card head

/// Card heading (Glass.jsx:39-49): badge + 9.5px semibold uppercase muted
/// label + right slot. Letter-spacing 0.13em is not expressible in GPUI 0.3.
#[derive(IntoElement)]
pub struct CardHead {
    icon: Option<SectionGlyph>,
    label: SharedString,
    right: Option<AnyElement>,
    tight: bool,
}

impl CardHead {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            icon: None,
            label: label.into(),
            right: None,
            tight: false,
        }
    }
    pub fn icon(mut self, g: SectionGlyph) -> Self {
        self.icon = Some(g);
        self
    }
    pub fn right(mut self, el: impl IntoElement) -> Self {
        self.right = Some(el.into_any_element());
        self
    }
    pub fn tight(mut self, on: bool) -> Self {
        self.tight = on;
        self
    }
}

impl RenderOnce for CardHead {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let (pt, pb) = if self.tight { (8., 4.) } else { (10., 6.) };
        div()
            .flex()
            .items_center()
            .gap(sx(space::GAP))
            .px(sx(space::CARD_X))
            .pt(sx(pt))
            .pb(sx(pb))
            .when_some(self.icon, |d, g| d.child(SectionIcon::new(g)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(sx(size::HEAD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.muted)
                    .child(glass_text(self.label.to_uppercase(), &t)),
            )
            .when_some(self.right, |d, r| d.child(r))
    }
}

// ------------------------------------------------------------------ figure

/// The big copyable figure (Glass.jsx:52-65): 15px semibold tabular truncate;
/// copyable = pointer, hover accent-2, tooltip `Click to copy`.
#[derive(IntoElement)]
pub struct Figure {
    id: ElementId,
    value: SharedString,
    on_copy: Option<Handler>,
    title: Option<SharedString>,
}

impl Figure {
    pub fn new(id: impl Into<ElementId>, value: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            value: value.into(),
            on_copy: None,
            title: None,
        }
    }
    pub fn on_copy(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_copy = Some(Rc::new(f));
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
}

impl RenderOnce for Figure {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let title = self
            .title
            .or_else(|| self.on_copy.as_ref().map(|_| "Click to copy".into()));
        let accent2 = t.accent_2;
        div()
            .id(self.id)
            .px(sx(space::CARD_X))
            .text_size(sx(size::FIGURE))
            .font_weight(FontWeight::SEMIBOLD)
            .font_features(tabular())
            .truncate()
            .when_some(self.on_copy, move |d, f| {
                d.cursor_pointer()
                    .rounded(sx(radius::MD))
                    .hover(move |s| s.text_color(accent2))
                    .on_click(move |e, w, cx| f(e, w, cx))
            })
            .when_some(title, |d, tt| d.tooltip(tooltip(tt)))
            .child(glass_text(self.value, &t))
    }
}

// ------------------------------------------------------------------ row

/// Value of a [`Row`]: plain text (gets the glass text shadow) or any element.
enum RowValue {
    Text(SharedString),
    Element(AnyElement),
}

/// Label/value row (Glass.jsx:75-98). `items-baseline` is rendered as
/// top-aligned with a 0.5px label nudge: GPUI baseline-aligns a wrapped value
/// on its last line, which put the label beside the wrong line.
#[derive(IntoElement)]
pub struct Row {
    id: ElementId,
    label: SharedString,
    value: RowValue,
    tone: Option<Rgba>,
    mono: bool,
    wrap: bool,
    title: Option<SharedString>,
    on_copy: Option<Handler>,
    label_w: f32,
}

impl Row {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        let v: SharedString = value.into();
        Self {
            id: id.into(),
            label: label.into(),
            value: RowValue::Text(v),
            tone: None,
            mono: false,
            wrap: false,
            title: None,
            on_copy: None,
            label_w: space::ROW_LABEL_W,
        }
    }
    /// Arbitrary value node (React passes JSX here sometimes).
    pub fn value_element(mut self, el: impl IntoElement) -> Self {
        self.value = RowValue::Element(el.into_any_element());
        self
    }
    pub fn tone(mut self, c: Rgba) -> Self {
        self.tone = Some(c);
        self
    }
    pub fn mono(mut self, on: bool) -> Self {
        self.mono = on;
        self
    }
    pub fn wrap(mut self, on: bool) -> Self {
        self.wrap = on;
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn label_width(mut self, w: f32) -> Self {
        self.label_w = w;
        self
    }
    pub fn on_copy(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_copy = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Row {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let title = self
            .title
            .or_else(|| self.on_copy.as_ref().map(|_| "Click to copy".into()));
        let value = div()
            .flex_1()
            .min_w_0()
            .text_size(sx(size::ROW_VALUE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.tone.unwrap_or(t.ink))
            .when(self.mono, |d| d.font_features(tabular()))
            .map(|d| {
                if self.wrap {
                    d.whitespace_normal()
                } else {
                    d.truncate()
                }
            })
            .child(match self.value {
                RowValue::Text(s) => glass_text(s, &t),
                RowValue::Element(e) => e,
            });
        div()
            .id(self.id)
            .flex()
            .items_start()
            .gap(sx(space::GAP))
            .px(sx(space::CARD_X))
            .py(sx(2.))
            .when_some(self.on_copy, |d, f| {
                d.cursor_pointer()
                    .rounded(sx(radius::MD))
                    .hover(|s| s.bg(white(0.10)))
                    .on_click(move |e, w, cx| f(e, w, cx))
            })
            .when_some(title, |d, tt| d.tooltip(tooltip(tt)))
            .child(
                div()
                    .flex_shrink_0()
                    .w(sx(self.label_w))
                    .pt(sx(0.5))
                    .text_size(sx(size::ROW_LABEL))
                    .text_color(t.muted)
                    .truncate()
                    .child(glass_text(self.label, &t)),
            )
            .child(value)
    }
}

// ------------------------------------------------------------------ cell

/// Quick-check cell (Glass.jsx:143-155): small-caps label above, value wraps,
/// never truncated.
#[derive(IntoElement)]
pub struct Cell {
    label: SharedString,
    value: SharedString,
    tone: Option<Rgba>,
}

impl Cell {
    pub fn new(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: None,
        }
    }
    pub fn tone(mut self, c: Rgba) -> Self {
        self.tone = Some(c);
        self
    }
}

impl RenderOnce for Cell {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        div()
            .px(sx(space::CARD_X))
            .py(sx(3.))
            .child(
                div()
                    .text_size(sx(size::CELL_LABEL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.faint)
                    .child(glass_text(self.label.to_uppercase(), &t)),
            )
            .child(
                div()
                    .text_size(sx(size::ROW_LABEL))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(relative(1.375))
                    .whitespace_normal()
                    .text_color(self.tone.unwrap_or(t.ink))
                    .child(glass_text(self.value, &t)),
            )
    }
}

// ------------------------------------------------------------------ buttons

/// Small wash pill button (Glass.jsx:101-115).
#[derive(IntoElement)]
pub struct Pill {
    id: ElementId,
    label: SharedString,
    on_click: Option<Handler>,
    title: Option<SharedString>,
}

impl Pill {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            on_click: None,
            title: None,
        }
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
}

impl RenderOnce for Pill {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let ink = t.ink;
        div()
            .id(self.id)
            .flex_shrink_0()
            .rounded(sx(radius::PILL))
            .border_1()
            .border_color(t.edge_soft)
            .bg(white(0.08))
            .px(sx(10.))
            .py(sx(4.))
            .text_size(sx(size::PILL))
            .line_height(relative(1.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.ink_2)
            .cursor_pointer()
            .hover(move |s| s.border_color(white(0.35)).bg(white(0.20)).text_color(ink))
            .when_some(self.on_click, |d, f| {
                d.on_click(move |e, w, cx| f(e, w, cx))
            })
            .when_some(self.title, |d, tt| d.tooltip(tooltip(tt)))
            .child(self.label)
    }
}

/// The one filled control (Glass.jsx:118-132): blue gradient, inset sheen,
/// hover brightness 110%.
#[derive(IntoElement)]
pub struct PrimaryButton {
    id: ElementId,
    label: SharedString,
    on_click: Option<Handler>,
    title: Option<SharedString>,
}

impl PrimaryButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            on_click: None,
            title: None,
        }
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
}

impl RenderOnce for PrimaryButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let hover_bg = t.primary_fill(1.1);
        div()
            .id(self.id)
            .flex_shrink_0()
            .rounded(sx(radius::PILL))
            .border_1()
            .border_color(white(0.35))
            .bg(t.primary_fill(1.0))
            .shadow(vec![
                BoxShadow::new(sx(0.), sx(1.), white(0.35).into()).inset(),
            ])
            .px(sx(12.))
            .py(sx(4.))
            .text_size(sx(size::PILL))
            .line_height(relative(1.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(gpui::white())
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when_some(self.on_click, |d, f| {
                d.on_click(move |e, w, cx| f(e, w, cx))
            })
            .when_some(self.title, |d, tt| d.tooltip(tooltip(tt)))
            .child(self.label)
    }
}

/// Round glass icon button (Footer.jsx:23-56): 26x26, 13px glyph, stroke 2.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    glyph: FooterGlyph,
    label: SharedString,
    on_click: Option<Handler>,
    tone: Option<Rgba>,
    spinning: bool,
    active: bool,
    dot: bool,
}

impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        glyph: FooterGlyph,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            glyph,
            label: label.into(),
            on_click: None,
            tone: None,
            spinning: false,
            active: false,
            dot: false,
        }
    }
    /// Small accent dot on the corner (an update is ready).
    pub fn dot(mut self, on: bool) -> Self {
        self.dot = on;
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
    /// Overrides the icon colour (the power dot).
    pub fn tone(mut self, c: Rgba) -> Self {
        self.tone = Some(c);
        self
    }
    /// `nw-spin` 900ms linear (refresh / power busy).
    pub fn spinning(mut self, on: bool) -> Self {
        self.spinning = on;
        self
    }
    /// Held in the hover look.
    pub fn active(mut self, on: bool) -> Self {
        self.active = on;
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        // Active = accent blue ring + glyph (the lock reads "on" at a glance).
        let (border, bg) = if self.active {
            (t.accent, white(0.14))
        } else {
            (t.edge_soft, white(0.08))
        };
        let ink = if self.active { t.accent } else { t.ink };
        let icon = svg()
            .data(self.glyph.svg())
            .size(sx(13.))
            .text_color(self.tone.unwrap_or(ink))
            .when(self.spinning, |s| {
                s.with_timed_transformation(TimedTransformation::rotation(
                    motion::SPIN,
                    Transformation::default(),
                ))
            });
        div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(sx(26.))
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg)
            .cursor_pointer()
            .hover(|s| s.border_color(white(0.35)).bg(white(0.22)))
            .when_some(self.on_click, |d, f| {
                d.on_click(move |e, w, cx| f(e, w, cx))
            })
            .tooltip(tooltip(self.label))
            .child(icon)
            .when(self.dot, |d| {
                d.relative().child(
                    div()
                        .absolute()
                        .top(sx(2.))
                        .right(sx(2.))
                        .size(sx(6.))
                        .rounded_full()
                        .bg(t.accent),
                )
            })
    }
}

/// Network status dot (Footer.jsx:59-66): busy amber, up green, else red.
#[derive(IntoElement)]
pub struct NetDot {
    up: bool,
    busy: bool,
}

impl NetDot {
    pub fn new(up: bool, busy: bool) -> Self {
        Self { up, busy }
    }
}

/// `NetDot` colour rule.
pub fn net_dot_colour(t: &Theme, up: bool, busy: bool) -> Rgba {
    if busy {
        t.warn
    } else if up {
        t.good
    } else {
        t.bad
    }
}

impl RenderOnce for NetDot {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let c = net_dot_colour(&t, self.up, self.busy);
        div()
            .flex_shrink_0()
            .size(sx(6.))
            .rounded_full()
            .bg(c)
            .shadow(vec![
                BoxShadow::new(sx(0.), sx(0.), c.into()).blur_radius(sx(6.)),
            ])
    }
}

// ------------------------------------------------------------------ country

/// `CountryChip` normalisation (Country.jsx:11-13): uppercase, valid iff two
/// ASCII A-Z letters. Returns the chip text and validity.
pub fn country_text(code: Option<&str>) -> (String, bool) {
    let cc = code.unwrap_or("").to_uppercase();
    let valid = cc.len() == 2 && cc.bytes().all(|b| b.is_ascii_uppercase());
    if valid {
        (cc, true)
    } else {
        ("··".into(), false)
    }
}

/// Exit-country chip (Country.jsx:11-27). Not a flag emoji on purpose.
#[derive(IntoElement)]
pub struct CountryChip {
    id: ElementId,
    code: Option<String>,
    small: bool,
}

impl CountryChip {
    pub fn new(id: impl Into<ElementId>, code: Option<&str>) -> Self {
        Self {
            id: id.into(),
            code: code.map(str::to_string),
            small: false,
        }
    }
    pub fn small(mut self, on: bool) -> Self {
        self.small = on;
        self
    }
}

impl RenderOnce for CountryChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let (text, valid) = country_text(self.code.as_deref());
        let (w, h, fs) = if self.small {
            (20., 15., size::CELL_LABEL)
        } else {
            (26., 22., size::PILL)
        };
        let title: SharedString = if valid {
            format!("Exit country: {text}").into()
        } else {
            "Country unknown".into()
        };
        div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .w(sx(w))
            .h(sx(h))
            .rounded(sx(radius::CHIP))
            .border_1()
            .border_color(t.edge_soft)
            .bg(if valid { t.badge } else { white(0.10) })
            .text_color(if valid { t.ink } else { t.faint })
            .text_size(sx(fs))
            .line_height(relative(1.0))
            .font_weight(FontWeight::BOLD)
            .tooltip(tooltip(title))
            .child(glass_text(text, &t))
    }
}

// ------------------------------------------------------------------ icons

/// Section icon in its round badge (Icons.jsx:31-46): badge `size` (default
/// 19, tab 24), glyph `round(size*0.58)`.
#[derive(IntoElement)]
pub struct SectionIcon {
    glyph: SectionGlyph,
    size: f32,
}

impl SectionIcon {
    pub fn new(glyph: SectionGlyph) -> Self {
        Self { glyph, size: 19.0 }
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
}

impl RenderOnce for SectionIcon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::of(cx);
        let g = (self.size * 0.58).round();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(sx(self.size))
            .rounded_full()
            .border_1()
            .border_color(t.edge_soft)
            .bg(t.badge)
            .child(svg().data(self.glyph.svg()).size(sx(g)).text_color(t.ink))
    }
}

/// Provider mark (ProviderIcons.jsx:151-214): stroke / fill glyph or the
/// tinted letter tile; `muted` = opacity 0.45 + saturate(0.6).
#[derive(IntoElement)]
pub struct ProviderIcon {
    provider: Provider,
    size: f32,
    muted: bool,
    id: Option<ElementId>,
}

impl ProviderIcon {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            size: 16.0,
            muted: false,
            id: None,
        }
    }
    /// By id string; unknown ids get the fallback mark.
    pub fn from_id(id: &str) -> Self {
        Self::new(Provider::from_id(id))
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    pub fn muted(mut self, on: bool) -> Self {
        self.muted = on;
        self
    }
    /// Give it an id to get the `<title>` tooltip (the provider label).
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }
}

impl RenderOnce for ProviderIcon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let s = self.size;
        let k = s / 24.0;
        let accent = if self.muted {
            saturate(self.provider.accent(), 0.6)
        } else {
            self.provider.accent()
        };
        let mark: AnyElement = match self.provider.kind() {
            MarkKind::Letter(text) => div()
                .absolute()
                .left(sx(2.5 * k))
                .top(sx(2.5 * k))
                .size(sx(19.0 * k))
                .rounded(sx(5.0 * k))
                .bg(accent.opacity(0.16))
                .border(sx(1.5 * k))
                .border_color(accent.opacity(0.55))
                .flex()
                .items_center()
                .justify_center()
                .text_color(accent)
                .font_weight(FontWeight::BOLD)
                .text_size(sx(if text.len() > 1 { 9.0 } else { 12.0 } * k))
                .line_height(relative(1.0))
                .child(text)
                .into_any_element(),
            _ => svg()
                .data(self.provider.svg().unwrap_or_default())
                .size(sx(s))
                .text_color(accent)
                .into_any_element(),
        };
        let base = div()
            .relative()
            .flex_shrink_0()
            .size(sx(s))
            .when(self.muted, |d| d.opacity(0.45))
            .child(mark);
        match self.id {
            Some(id) => base
                .id(id)
                .tooltip(tooltip(self.provider.label()))
                .into_any_element(),
            None => base.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_chip_rules() {
        assert_eq!(country_text(Some("gb")), ("GB".into(), true));
        assert_eq!(country_text(Some("IR")), ("IR".into(), true));
        assert_eq!(country_text(None), ("··".into(), false));
        assert_eq!(country_text(Some("")), ("··".into(), false));
        assert_eq!(country_text(Some("USA")), ("··".into(), false));
        assert_eq!(country_text(Some("g1")), ("··".into(), false));
        assert_eq!(country_text(Some("🇬🇧")), ("··".into(), false));
    }

    #[test]
    fn net_dot_rule() {
        let t = Theme::default();
        assert_eq!(net_dot_colour(&t, true, true), t.warn);
        assert_eq!(net_dot_colour(&t, true, false), t.good);
        assert_eq!(net_dot_colour(&t, false, false), t.bad);
    }

    #[test]
    fn section_glyph_size_rule() {
        assert_eq!((19.0f32 * 0.58).round(), 11.0);
        assert_eq!((24.0f32 * 0.58).round(), 14.0);
    }
}
