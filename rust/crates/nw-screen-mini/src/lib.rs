//! nw-screen-mini: MiniBar docked tab (App.jsx:1717-2006).
//! Owner: W4-MINI (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
//! `pub fn` name/params/return type.
//!
//! Every decision that is not layout (padding, direction, ring list, IP lines,
//! chip state, which Action a click sends) is a pure helper with tests in
//! `tests.rs`; the render fns only lay those out.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, DispatchPhase, Div, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Rgba, SharedString, Styled,
    Window, canvas, div, prelude::*, relative, svg,
};
use nw_screen_chrome::{ScaleDrag, card_surface, grip_title, max_scale, net_state};
use nw_ui_kit::theme::{size, tabular, white};
use nw_ui_kit::{
    Card, CountryChip, NetDot, Ring, SectionGlyph, SectionIcon, Theme, glass_text, sx, tooltip,
};
use nw_ui_state::{Action, Cx, Edge, Sheet, UiState};
use nw_uilogic::format::{ip_live, pick_ping};
use nw_uilogic::picker::{migrate_mini_ai, mini_ai_reading, mini_ai_target};
use nw_uilogic::tabip::tab_ip_parts;
use nw_uilogic::theme::{Tone, provider_accent};
use nw_uilogic::truthy;
use nw_uilogic::usage::shown_windows;
use serde_json::Value;

#[cfg(test)]
mod tests;

// ---------------------------------------------------------------- pure helpers

/// `useRise` delay of the tab card (`rise('40ms', ..)`, App.jsx:1807).
pub const RISE_MS: u64 = 40;

/// Rows on top/bottom, a column on left/right (`HORIZONTAL_EDGES`,
/// App.jsx:1414).
pub fn is_column(edge: Edge) -> bool {
    !matches!(edge, Edge::Top | Edge::Bottom)
}

/// Inner padding in design px `(top, right, bottom, left)`: `TAB_PAD`
/// (App.jsx:1400-1405) -- the 20 px bleed sits on the docked side.
pub fn tab_pad(edge: Edge) -> (f32, f32, f32, f32) {
    match edge {
        Edge::Top => (20.0, 10.0, 10.0, 10.0),
        Edge::Bottom => (10.0, 10.0, 20.0, 10.0),
        Edge::Left => (10.0, 10.0, 10.0, 20.0),
        Edge::Right => (10.0, 20.0, 10.0, 10.0),
    }
}

/// One ring of the strip (App.jsx:1815-1846).
#[derive(Clone, Debug, PartialEq)]
pub struct RingSpec {
    pub id: String,
    pub label: String,
    pub value: Option<f64>,
    /// Brand colour packed `0xRRGGBBAA`; `None` = the usage-based colour.
    pub color: Option<u32>,
    pub thin: bool,
    pub stale: bool,
    pub note: Option<String>,
    pub reset: Option<String>,
}

fn hw_value(hw: &Value, key: &str) -> Option<f64> {
    hw.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

/// CPU, RAM, GPU, then one ring per shown window of every saved pick; a pick
/// with no readable window is one empty ring labelled with its name.
pub fn ring_specs(s: &UiState, now_ms: f64) -> Vec<RingSpec> {
    let hw = &s.sc.hw;
    let sys = |id: &str, label: &str, key: &str, note: Option<String>| RingSpec {
        id: id.into(),
        label: label.into(),
        value: hw_value(hw, key),
        color: None,
        thin: false,
        stale: false,
        note,
        reset: None,
    };
    let mut out = vec![
        sys("tab-cpu", "CPU", "cpu", None),
        sys("tab-ram", "RAM", "ram", None),
        sys(
            "tab-gpu",
            "GPU",
            "gpu",
            hw.get("gpu_raw")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
                .map(str::to_string),
        ),
    ];
    let ai = Some(&s.sc.ai).filter(|a| !a.is_null());
    for pick in migrate_mini_ai(&s.picks, ai) {
        let target = mini_ai_target(ai, &pick.id);
        let r = mini_ai_reading(ai, &target, now_ms);
        let color = Some(provider_accent(Some(target.provider.as_str())));
        let note = Some(r.note.clone()).filter(|n| !n.is_empty());
        let shown = shown_windows(&pick, &r.windows);
        if shown.is_empty() {
            out.push(RingSpec {
                id: format!("tab-ai-{}", pick.id),
                label: target.name.clone(),
                value: None,
                color,
                thin: false,
                stale: false,
                note,
                reset: None,
            });
            continue;
        }
        for (i, w) in shown.iter().enumerate() {
            out.push(RingSpec {
                id: format!("tab-ai-{}-{}", pick.id, w.key),
                label: format!("{} \u{b7} {}", target.name, w.label),
                value: Some(w.value),
                color,
                thin: i > 0,
                stale: r.held,
                note: note.clone(),
                reset: Some(w.reset.clone()).filter(|x| !x.is_empty()),
            });
        }
    }
    out
}

/// `TabAddress` text (App.jsx:1928-1935): `(live, lines, separator)`. A dead
/// address is the single line `...`.
pub fn ip_lines(ip: Option<&str>) -> (bool, Vec<String>, &'static str) {
    if ip_live(ip) {
        let p = tab_ip_parts(ip);
        (true, p.parts, p.sep)
    } else {
        (false, vec!["\u{2026}".into()], "")
    }
}

/// `TabAddress` tooltip (App.jsx:1933).
pub fn ip_tip(ip: Option<&str>, copied: bool) -> String {
    match (copied, ip_live(ip)) {
        (true, _) => "Copied".into(),
        (false, true) => format!("{} \u{b7} click to copy", ip.unwrap_or_default()),
        (false, false) => "Exit address".into(),
    }
}

/// The 900 ms "Copied" tint (App.jsx:1796-1799).
pub fn copied(s: &UiState, now_ms: f64) -> bool {
    now_ms < s.copy_flash_until_ms
}

/// What a click sends: a click on a live address copies it, anything else on
/// the tab expands the widget (App.jsx:1788-1802).
pub fn tab_click_action(ip: Option<&str>, on_ip: bool) -> Action {
    match ip {
        Some(ip) if on_ip && ip_live(Some(ip)) => Action::CopyTabIp(ip.to_string()),
        _ => Action::SwapMode,
    }
}

/// Mouse down on the tab: a window move unless locked (App.jsx:1744-1756).
pub fn drag_action(locked: bool) -> Option<Action> {
    (!locked).then_some(Action::StartDrag)
}

/// Max pointer travel (px) between mouse down and up for a real click.
pub const CLICK_SLOP_PX: f32 = 4.0;
/// Max press duration for a real click.
pub const CLICK_MAX: Duration = Duration::from_millis(400);

/// Click-vs-drag gesture of the tab body. A real click is mouse up within
/// [`CLICK_SLOP_PX`] and [`CLICK_MAX`] of mouse down with the window not moved
/// (window origin unchanged). Anything else is a drag and must not open.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClickGesture {
    down: Option<(f32, f32, f32, f32, Instant)>,
}

impl ClickGesture {
    /// Mouse down at pointer `(x, y)` with window origin `(ox, oy)`.
    pub fn down(&mut self, x: f32, y: f32, ox: f32, oy: f32, at: Instant) {
        self.down = Some((x, y, ox, oy, at));
    }

    /// Mouse up: consumes the press, true only for a real click.
    pub fn up(&mut self, x: f32, y: f32, ox: f32, oy: f32, at: Instant) -> bool {
        let Some((dx, dy, dox, doy, t)) = self.down.take() else {
            return false;
        };
        at.saturating_duration_since(t) < CLICK_MAX
            && (x - dx).hypot(y - dy) <= CLICK_SLOP_PX
            && (ox - dox).abs() < 0.5
            && (oy - doy).abs() < 0.5
    }
}

/// `+` button: action and tooltip (App.jsx:1858-1861).
pub fn plus_action(picking: bool) -> (Action, &'static str) {
    if picking {
        (Action::CloseSheet, "Close without saving")
    } else {
        (
            Action::OpenSheet(Sheet::Picker),
            "Choose which AI usage to show here",
        )
    }
}

/// `VpnChip tab` state (App.jsx:905-929).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vpn {
    Unknown,
    Vpn,
    Direct,
}

/// `(state, text, tooltip)`; React `uppercase` makes `Direct` read `DIRECT`.
pub fn vpn_chip(net: &Value) -> (Vpn, &'static str, &'static str) {
    match net.get("vpn").filter(|v| !v.is_null()) {
        None => (
            Vpn::Unknown,
            "\u{2014}",
            "Waiting for the first pair of IP lookups",
        ),
        Some(v) if truthy(Some(v)) => (
            Vpn::Vpn,
            "VPN",
            "The two IP lookups disagree: a tunnel is rewriting one of them",
        ),
        Some(_) => (Vpn::Direct, "DIRECT", "Both IP lookups agree"),
    }
}

/// Ping text + tone (`...`/faint before the first reading).
///
/// BETTER than Electron: a failed probe reads `?` for one 500 ms tick, which
/// flashed during a drag. An unreadable ping falls to `...`, never `?`.
pub fn ping(net: &Value) -> (String, Tone) {
    let (t, tone) = pick_ping(Some(net).filter(|n| !n.is_null()));
    if t.trim() == "?" {
        let p2 = net.get("ping2").and_then(Value::as_str).map(str::trim);
        return match p2 {
            Some(p) if p != "?" && !p.is_empty() => {
                (p.to_string(), nw_uilogic::format::ping_tone(Some(p)))
            }
            _ => ("\u{2026}".into(), Tone::Faint),
        };
    }
    (t, tone)
}

fn tone_rgba(t: &Theme, tone: Tone) -> Rgba {
    match tone {
        Tone::Ink => t.ink,
        Tone::Ink2 => t.ink_2,
        Tone::Muted => t.muted,
        Tone::Faint => t.faint,
        Tone::Good => t.good,
        Tone::Warn => t.warn,
        Tone::Bad => t.bad,
    }
}

// ---------------------------------------------------------------- render bits

fn plus_svg(picking: bool) -> &'static [u8] {
    if picking {
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" width="12" height="12"><path d="M2.8 2.8l6.4 6.4M9.2 2.8l-6.4 6.4" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/></svg>"##
    } else {
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" width="12" height="12"><path d="M6 1.8v8.4M1.8 6h8.4" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/></svg>"##
    }
}

const GRIP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path d="M15 9 9 15M15 13l-2 2" fill="none" stroke="#fff" stroke-width="1.4" stroke-linecap="round"/></svg>"##;

/// A control inside the tab handles its own click and never reaches the card
/// (`data-tab-ui`, App.jsx:1741,1790).
fn own_click(cx: &Cx, a: Action) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let d = cx.dispatch.clone();
    move |_, w, app| {
        app.stop_propagation();
        d(a.clone(), w, app);
    }
}

fn swallow_down(_: &MouseDownEvent, _: &mut Window, app: &mut App) {
    app.stop_propagation();
}

/// Hover tooltip of a strip ring, exactly what `ring_el` hands to `Ring`
/// (Ring.jsx:43-46 `title`; App.jsx:1815-1846 supplies label/note/reset/stale).
pub fn ring_tip(r: &RingSpec) -> String {
    nw_ui_kit::ring_title(
        &r.label,
        r.value,
        r.note.as_deref(),
        r.stale,
        r.reset.as_deref(),
    )
}

fn ring_el(r: RingSpec) -> Ring {
    let mut ring = Ring::new(SharedString::from(r.id), r.label, r.value)
        .thin(r.thin)
        .stale(r.stale);
    if let Some(c) = r.color {
        ring = ring.color(gpui::rgba(c));
    }
    if let Some(n) = r.note {
        ring = ring.note(n);
    }
    if let Some(x) = r.reset {
        ring = ring.reset(x);
    }
    ring
}

fn plus_button(picking: bool, cx: &Cx) -> AnyElement {
    let (action, tip) = plus_action(picking);
    let (border, bg, ink) = if picking {
        (white(0.60), white(0.15), white(1.0))
    } else {
        (white(0.25), white(0.0), white(0.60))
    };
    div()
        .id("tab-plus")
        .group("tab-plus")
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(sx(22.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .when(!picking, |d| d.hover(|st| st.border_color(white(0.55))))
        .tooltip(tooltip(tip))
        .on_mouse_down(MouseButton::Left, swallow_down)
        .on_click(own_click(cx, action))
        .child(
            svg()
                .data(plus_svg(picking))
                .size(sx(10.))
                .text_color(ink)
                .when(!picking, |d| {
                    d.group_hover("tab-plus", |st| st.text_color(white(1.0)))
                }),
        )
        .into_any_element()
}

fn divider(column: bool) -> Div {
    let d = div().flex_shrink_0().bg(white(0.15));
    if column {
        d.h(sx(1.)).w(sx(20.))
    } else {
        d.w(sx(1.)).h(sx(20.))
    }
}

fn address(s: &UiState, cx: &Cx, t: &Theme, column: bool) -> AnyElement {
    let ip = s.net_str("ip");
    let flash = copied(s, cx.now_ms);
    let (_, lines, sep) = ip_lines(ip);
    let accent_2 = t.accent_2;
    let base = div()
        .id("tab-ip")
        .flex_shrink_0()
        .text_size(sx(size::TAB))
        .font_features(tabular())
        .text_color(if flash { accent_2 } else { t.ink_2 })
        .when(!flash, |d| d.hover(move |st| st.text_color(accent_2)))
        .tooltip(tooltip(ip_tip(ip, flash)))
        .on_mouse_down(MouseButton::Left, swallow_down)
        .on_click(own_click(cx, tab_click_action(ip, true)));
    if !column {
        return base
            .whitespace_nowrap()
            .child(glass_text(lines.join(sep), t))
            .into_any_element();
    }
    let mut col = base
        .flex()
        .flex_col()
        .items_center()
        .line_height(relative(1.05));
    for (i, part) in lines.into_iter().enumerate() {
        if i > 0 {
            col = col.child(div().text_color(t.faint).child(glass_text(sep, t)));
        }
        col = col.child(div().child(glass_text(part, t)));
    }
    col.into_any_element()
}

fn vpn_el(net: &Value, t: &Theme) -> AnyElement {
    let (state, text, title) = vpn_chip(net);
    let base = div()
        .id("tab-vpn")
        .flex()
        .justify_center()
        .flex_shrink_0()
        .w(sx(50.))
        .py(sx(3.))
        .rounded(sx(5.))
        .border_1()
        .text_size(sx(size::ROW_LABEL))
        .line_height(relative(1.25))
        .font_weight(FontWeight::SEMIBOLD)
        .tooltip(tooltip(title));
    let el = match state {
        Vpn::Unknown => base
            .border_color(white(0.0))
            .bg(white(0.08))
            .text_color(t.faint),
        Vpn::Vpn => base
            .border_color(white(0.30))
            .bg(t.primary_fill(1.0))
            .text_color(gpui::white()),
        Vpn::Direct => base
            .border_color(white(0.0))
            .bg(white(0.12))
            .text_color(t.muted),
    };
    el.child(glass_text(text, t)).into_any_element()
}

/// The diagonal resize handle (App.jsx:1983-2006): `ScaleDrag` in keyed state,
/// window-level move/up listeners only while dragging (pointer capture),
/// double click resets. Same wiring as the footer grip in nw-screen-chrome
/// (its `ScaleHandle` is private, so this mirrors it).
fn grip(
    s: &UiState,
    cx: &Cx,
    t: &Theme,
    column: bool,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let state = window.use_keyed_state(
        gpui::ElementId::Name("scale-drag-tab".into()),
        app,
        |_, _| ScaleDrag::default(),
    );
    let dragging = state.read(app).active();
    let (scale, max) = (s.scale, max_scale(s));
    let down = {
        let state = state.clone();
        let d = cx.dispatch.clone();
        move |e: &MouseDownEvent, w: &mut Window, app: &mut App| {
            app.stop_propagation();
            if e.click_count >= 2 {
                state.update(app, |s, c| {
                    s.up();
                    c.notify();
                });
                d(Action::ResetScale, w, app);
                return;
            }
            let p = w.bounds().origin + e.position;
            state.update(app, |s, c| {
                s.down(f64::from(p.x.as_f32()), f64::from(p.y.as_f32()), scale);
                c.notify();
            });
            d(Action::PreviewScale(scale), w, app);
        }
    };
    let capture = {
        let state = state.clone();
        let d = cx.dispatch.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let (sm, dm) = (state.clone(), d.clone());
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, app| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let p = w.bounds().origin + e.position;
                    let (x, y) = (f64::from(p.x.as_f32()), f64::from(p.y.as_f32()));
                    if let Some(v) = sm.update(app, |s, _| s.moved(x, y, max)) {
                        dm(Action::PreviewScale(v), w, app);
                    }
                });
                let (su, du) = (state.clone(), d.clone());
                window.on_mouse_event(move |e: &MouseUpEvent, phase, w, app| {
                    if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                        return;
                    }
                    let done = su.update(app, |s, c| {
                        c.notify();
                        s.up()
                    });
                    if let Some(v) = done {
                        du(Action::CommitScale(v), w, app);
                    }
                });
            },
        )
        .absolute()
        .size(sx(0.))
    };
    let (faint, ink2) = (t.faint, t.ink_2);
    let (w, h) = if column { (20., 16.) } else { (16., 20.) };
    div()
        .id("tab-grip")
        .group("tab-grip")
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(sx(w))
        .h(sx(h))
        .rounded(sx(5.))
        .cursor_nwse_resize()
        .hover(|st| st.bg(white(0.15)))
        .tooltip(tooltip(grip_title(scale, max)))
        .on_mouse_down(MouseButton::Left, down)
        .child(
            svg()
                .data(GRIP_SVG)
                .size(sx(11.))
                .text_color(faint)
                .group_hover("tab-grip", move |st| st.text_color(ink2)),
        )
        .child(capture)
        .into_any_element()
}

// ---------------------------------------------------------------- screen

/// The whole docked tab for `s.edge` (row on top/bottom, column on left/right).
pub fn mini_bar(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    mini_bar_with(s, None, cx, window, app)
}

/// [`mini_bar`] with the AI picker sheet placed after the `+` button while
/// `s.sheet == Sheet::Picker` (React renders `MiniAiPicker` inline,
/// App.jsx:1873-1881). The shell passes the nw-screen-ai picker element.
pub fn mini_bar_with(
    s: &UiState,
    picker: Option<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let t = Theme::of(app);
    let now = cx.now_ms;
    let column = is_column(s.edge);
    let picking = s.sheet == Sheet::Picker;
    let net = &s.sc.net;
    let (up, busy) = net_state(s);
    let (ping_text, ping_tone) = ping(net);
    let (pt, pr, pb, pl) = tab_pad(s.edge);
    let locked = s.locked;
    let alert_title = s.ip_changed.title("Exit address", now);

    let mut card = Card::new("tab")
        .surface(card_surface(s))
        .alert(s.ip_changed.on(now))
        .alert_epoch(s.ip_changed.epoch);
    if s.intro(now) {
        card = card.rise(Duration::from_millis(RISE_MS));
    }

    let dispatch = cx.dispatch.clone();
    let gesture = window.use_keyed_state(
        gpui::ElementId::Name("tab-click-gesture".into()),
        app,
        |_, _| ClickGesture::default(),
    );
    let (g_down, g_up) = (gesture.clone(), gesture);
    let swap = cx.on(tab_click_action(s.net_str("ip"), false));
    let mut row = div()
        .id("tab-row")
        .flex()
        .items_center()
        .gap(sx(6.))
        .pt(sx(pt))
        .pr(sx(pr))
        .pb(sx(pb))
        .pl(sx(pl))
        .cursor_pointer()
        .when(column, |d| d.flex_col())
        .when_some(alert_title, |d, title| d.tooltip(tooltip(title)))
        .on_mouse_down(MouseButton::Left, move |e, w, a| {
            let o = w.bounds().origin;
            let p = o + e.position;
            g_down.update(a, |g, _| {
                g.down(
                    p.x.as_f32(),
                    p.y.as_f32(),
                    o.x.as_f32(),
                    o.y.as_f32(),
                    Instant::now(),
                )
            });
            if let Some(act) = drag_action(locked) {
                dispatch(act, w, a);
            }
        })
        .on_click(move |ev, w, a| {
            let gpui::ClickEvent::Mouse(m) = ev else {
                return swap(ev, w, a);
            };
            let o = w.bounds().origin;
            let p = o + m.up.position;
            let ok = g_up.update(a, |g, _| {
                g.up(
                    p.x.as_f32(),
                    p.y.as_f32(),
                    o.x.as_f32(),
                    o.y.as_f32(),
                    Instant::now(),
                )
            });
            if ok {
                swap(ev, w, a);
            }
        })
        .child(SectionIcon::new(SectionGlyph::Spark).size(24.));

    for r in ring_specs(s, now) {
        row = row.child(ring_el(r));
    }
    row = row
        .child(plus_button(picking, cx))
        .when_some(picker.filter(|_| picking), |d, p| d.child(p))
        .child(divider(column))
        .child(
            div()
                .flex_shrink_0()
                .w(sx(46.))
                .flex()
                .justify_center()
                .text_size(sx(size::TAB))
                .font_features(tabular())
                .text_color(tone_rgba(&t, ping_tone))
                .child(glass_text(ping_text, &t)),
        )
        .child(address(s, cx, &t, column))
        .child(
            div()
                .id("tab-cc")
                .flex_shrink_0()
                .when_some(s.net_str("country").filter(|c| !c.is_empty()), |d, c| {
                    d.tooltip(tooltip(c.to_string()))
                })
                .child(CountryChip::new("tab-cc-chip", s.net_str("code")).small(true)),
        )
        .child(NetDot::new(up, busy))
        .child(vpn_el(net, &t))
        .child(grip(s, cx, &t, column, window, app));
    card.child(row).into_any_element()
}
