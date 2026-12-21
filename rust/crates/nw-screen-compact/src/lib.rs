//! nw-screen-compact: TitleCard (App.jsx:788-849) + Compact mode (App.jsx:2023-2086).
//! Owner: W4-COMPACT (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
//! `pub fn` name/params/return type.
//!
//! Layout lives in the render fns; every decision that is not layout (texts,
//! tones, which line shows, which Action a click sends) is a pure helper with
//! `#[test]`s in `tests.rs`.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, BoxShadow, Div, ElementId, FontWeight, IntoElement, MouseButton,
    ParentElement, Rgba, SharedString, Styled, Task, Window, div, prelude::*, relative, svg,
};
use nw_ui_kit::theme::{radius, size, space, tabular, white};
use nw_ui_kit::{
    Card, CardHead, CountryChip, Figure, Meter, SectionGlyph, SectionIcon, Surface, Theme,
    glass_text, pair, sx, tooltip,
};
use nw_ui_state::{Action, Changed, Cx, Sheet, UiState};
use nw_uilogic::format::{clock12, ip_live, pick_ping};
use nw_uilogic::picker::{migrate_mini_ai, mini_ai_reading, mini_ai_target};
use nw_uilogic::reset::usage_tip;
use nw_uilogic::theme::{Tone, provider_accent};
use nw_uilogic::usage::{Pick, shown_windows};
use nw_uilogic::{js_string, truthy};
use serde_json::Value;

#[cfg(test)]
mod tests;

// ---------------------------------------------------------------- pure helpers

/// Rise delays in ms (`rise('40ms')` etc., App.jsx:2030,2046,2059,2073,2081;
/// the title card has no delay, App.jsx:819).
pub mod rise_ms {
    pub const TITLE: u64 = 0;
    pub const IP: u64 = 40;
    pub const RF: u64 = 55;
    pub const LAN: u64 = 55;
    pub const HW: u64 = 70;
    pub const AI: u64 = 100;
}

/// Card fill: `.nw-solo` (frost off) wins over `[data-flat]` by source order
/// (index.css:134-226), else rest.
pub fn surface(s: &UiState) -> Surface {
    if !s.frost() {
        Surface::Solo
    } else if s.flat() {
        Surface::Flat
    } else {
        Surface::Rest
    }
}

/// `useRise` (App.jsx:345-350): the entrance only while the intro runs.
pub fn rise(s: &UiState, now_ms: f64, delay_ms: u64) -> Option<Duration> {
    s.intro(now_ms).then(|| Duration::from_millis(delay_ms))
}

/// `v ?? x` read of a field as display text (`null`/missing = absent).
fn field(v: &Value, key: &str) -> Option<String> {
    v.get(key).filter(|x| !x.is_null()).map(js_string)
}

/// `net?.<key> ?? '…'` (Figure values, Runflare country, gateway).
pub fn net_text(net: &Value, key: &str) -> String {
    field(net, key).unwrap_or_else(|| "\u{2026}".into())
}

/// `copy(net?.<key>)` (App.jsx:635-639): the reducer drops placeholders, so a
/// missing value sends `""`, which `UiState::reduce_action` ignores.
pub fn copy_action(net: &Value, key: &str) -> Action {
    Action::Copy(field(net, key).unwrap_or_default())
}

/// Card alert flag + tooltip (`alertProps`, App.jsx:409-411).
pub fn alert(c: &Changed, what: &str, now_ms: f64) -> (bool, Option<String>) {
    (c.on(now_ms), c.title(what, now_ms))
}

fn epoch_secs(now_ms: f64) -> i64 {
    if now_ms.is_finite() {
        (now_ms / 1000.0).floor() as i64
    } else {
        0
    }
}

/// Local wall clock for `now_ms` at a UTC offset (seconds), via the renderer's
/// `clock12` (App.jsx:860-865): `01:30 pm`, hour zero-padded, no seconds.
pub fn clock_text(now_ms: f64, offset_secs: i64) -> String {
    let day = (epoch_secs(now_ms) + offset_secs).rem_euclid(86_400);
    clock12((day / 3600) as u32, ((day % 3600) / 60) as u32)
}

/// The machine's UTC offset at `now_ms` (DST-correct). Falls back to UTC when
/// the platform cannot tell (React used the JS `Date` local time).
pub fn local_offset_secs(now_ms: f64) -> i64 {
    time::OffsetDateTime::from_unix_timestamp(epoch_secs(now_ms))
        .ok()
        .and_then(|dt| time::UtcOffset::local_offset_at(dt).ok())
        .map_or(0, |o| i64::from(o.whole_seconds()))
}

/// Live dot (App.jsx:817,833-840): green + glow while the exit IP is real.
pub fn live_dot(net: &Value) -> (bool, &'static str) {
    let live = ip_live(net.get("ip").and_then(Value::as_str));
    let tip = if live {
        "Receiving data"
    } else {
        "Waiting for data"
    };
    (live, tip)
}

/// Title row tooltip (App.jsx:827).
pub fn title_tip(locked: bool) -> &'static str {
    if locked {
        "Position locked"
    } else {
        "Drag to move"
    }
}

/// Mouse down on the title row (App.jsx:797-801): a window move unless locked.
/// Only the left button reaches this (the handler is registered for it).
pub fn drag_action(locked: bool) -> Option<Action> {
    (!locked).then_some(Action::StartDrag)
}

/// `{tehran && ...}` (App.jsx:882): the Tehran clock, when the engine sent one.
pub fn tehran_text(tehran: &Value) -> Option<String> {
    truthy(Some(tehran)).then(|| format!("THR {}", js_string(tehran)))
}

/// `VpnChip` state (App.jsx:905-929), non-tab variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vpn {
    Vpn,
    Direct,
}

/// `VpnChip` for the title card: `None` while `vpn == null` (hidden), else the
/// state, the chip text (React `uppercase`) and its tooltip.
pub fn vpn_chip(net: &Value) -> Option<(Vpn, &'static str, &'static str)> {
    let v = net.get("vpn").filter(|v| !v.is_null())?;
    Some(if truthy(Some(v)) {
        (
            Vpn::Vpn,
            "VPN",
            "The two IP lookups disagree: a tunnel is rewriting one of them",
        )
    } else {
        (Vpn::Direct, "DIRECT", "Both IP lookups agree")
    })
}

/// Compact IP card heading (App.jsx:2032): `net?.country ?? 'Net Watch'`.
pub fn ip_head(net: &Value) -> String {
    field(net, "country").unwrap_or_else(|| "Net Watch".into())
}

/// Compact ISP line (App.jsx:2040): `net?.isp || (ready ? 'looking up…' : 'starting…')`.
pub fn isp_text(net: &Value, ready: bool) -> String {
    if truthy(net.get("isp")) {
        field(net, "isp").unwrap_or_default()
    } else if ready {
        "looking up\u{2026}".into()
    } else {
        "starting\u{2026}".into()
    }
}

/// `hw?.<key>` as a meter value (`value != null`, App.jsx:2166).
pub fn hw_value(hw: &Value, key: &str) -> Option<f64> {
    hw.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

/// Compact AI meter fallback text (App.jsx:2108).
pub fn meter_fallback(note: &str) -> &'static str {
    match note {
        "login expired" => "login",
        "no reading yet" => "\u{2014}",
        _ => "err",
    }
}

/// One compact AI meter (App.jsx:2111-2121).
#[derive(Clone, Debug, PartialEq)]
pub struct AiMeter {
    pub label: String,
    pub value: Option<f64>,
    pub fallback: &'static str,
    /// `0xRRGGBBAA`: the brand colour, `aa` alpha after the first meter.
    pub tone: u32,
    pub title: String,
}

/// One account row (its meters stay together, App.jsx:2098-2123).
#[derive(Clone, Debug, PartialEq)]
pub struct AiRow {
    pub id: String,
    pub meters: Vec<AiMeter>,
}

/// `CompactAi` rows (App.jsx:2094-2123) for the saved picks. The picks are
/// migrated first, as `useMiniAi` does before the next render
/// (App.jsx:1458-1461); persisting the migrated list is the shell's job.
pub fn ai_rows(ai: &Value, picks: &[Pick], now_ms: f64) -> Vec<AiRow> {
    let ai = Some(ai).filter(|a| !a.is_null());
    migrate_mini_ai(picks, ai)
        .iter()
        .map(|pick| {
            let target = mini_ai_target(ai, &pick.id);
            let r = mini_ai_reading(ai, &target, now_ms);
            let name = target.name.clone();
            let color = provider_accent(Some(target.provider.as_str()));
            let fallback = meter_fallback(&r.note);
            let shown = shown_windows(pick, &r.windows);
            let meters = if shown.is_empty() {
                vec![AiMeter {
                    label: name.clone(),
                    value: None,
                    fallback,
                    tone: color,
                    title: format!("{name} \u{b7} {}", r.note),
                }]
            } else {
                shown
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        let label = format!("{name} \u{b7} {}", w.label);
                        AiMeter {
                            title: usage_tip(&label, Some(w.value), &w.reset),
                            label,
                            value: Some(w.value),
                            fallback,
                            tone: if i == 0 {
                                color
                            } else {
                                (color & 0xffff_ff00) | 0xaa
                            },
                        }
                    })
                    .collect()
            };
            AiRow {
                id: pick.id.clone(),
                meters,
            }
        })
        .collect()
}

/// Empty compact AI text (App.jsx:2131).
pub const AI_EMPTY: &str = "Press + to choose which AI usage to show";

/// The `+` / `✕` button (App.jsx:2134-2150): open = `picking`. Returns the
/// click action and the tooltip.
pub fn plus_button(picking: bool) -> (Action, &'static str) {
    if picking {
        (Action::CloseSheet, "Close without saving")
    } else {
        (
            Action::OpenSheet(Sheet::Picker),
            "Choose which AI usage to show here",
        )
    }
}

/// `nw-uilogic` tone to a theme colour.
pub fn tone_rgba(t: &Theme, tone: Tone) -> Rgba {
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

// ---------------------------------------------------------------- layout bits

/// The `+` / `✕` glyphs (App.jsx:2145-2149): 12x12 box, stroke 1.6, round caps.
fn plus_svg(picking: bool) -> &'static [u8] {
    if picking {
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" width="12" height="12"><path d="M2.8 2.8l6.4 6.4M9.2 2.8l-6.4 6.4" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/></svg>"##
    } else {
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" width="12" height="12"><path d="M6 1.8v8.4M1.8 6h8.4" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/></svg>"##
    }
}

/// One card in a wrapper that carries the alert tooltip. The kit `Card` has no
/// tooltip slot; the wrapper always exists so the card's keyed animation state
/// stays put whether or not the alert is on.
fn card(
    s: &UiState,
    now_ms: f64,
    id: &'static str,
    delay: u64,
    alert: (bool, Option<String>),
    epoch: u64,
) -> (gpui::Stateful<Div>, Card) {
    let mut c = Card::new(id)
        .surface(surface(s))
        .alert(alert.0)
        .alert_epoch(epoch)
        .flex_1();
    if let Some(d) = rise(s, now_ms, delay) {
        c = c.rise(d);
    }
    let wrap = div()
        .id((id, 0usize))
        .flex()
        .flex_col()
        .min_w_0()
        .when_some(alert.1, |d, t| d.tooltip(tooltip(t)));
    (wrap, c)
}

/// Keyed 1 s ticker state (`useClock`, App.jsx:414-421).
struct Ticker {
    sec: i64,
    /// Clock text, rebuilt once per second (not per frame).
    text: SharedString,
    _task: Option<Task<()>>,
}

/// `ai_rows` result, rebuilt only when the AI data, the picks or the second
/// change (reset countdowns move per second).
struct AiCache {
    key: Option<(Value, Vec<Pick>, i64)>,
    rows: Rc<Vec<AiRow>>,
}

/// The local clock text. Keeps itself current: once per displayed second it
/// arms a timer to the next second boundary that refreshes the window, so the
/// clock moves without waiting on the network cycle.
#[derive(IntoElement)]
struct LocalClock {
    now_ms: f64,
}

impl RenderOnce for LocalClock {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let t = Theme::of(app);
        let now = self.now_ms;
        let sec = epoch_secs(now);
        let st = window.use_keyed_state("title-clock-tick", app, |_, _| Ticker {
            sec: i64::MIN,
            text: SharedString::default(),
            _task: None,
        });
        if st.read(app).sec != sec {
            let wait = (1000.0 - now.rem_euclid(1000.0) + 5.0).clamp(1.0, 1005.0) as u64;
            let ex = app.background_executor().clone();
            let task = window.spawn(app, async move |cx| {
                ex.timer(Duration::from_millis(wait)).await;
                let _ = cx.update(|w, _| w.refresh());
            });
            let text = SharedString::from(clock_text(now, local_offset_secs(now)));
            st.update(app, |tk, _| {
                tk.sec = sec;
                tk.text = text;
                tk._task = Some(task);
            });
        }
        let text = st.read(app).text.clone();
        // A fixed slot (min 62px): the 9→10 and am→pm width changes never
        // move the window (App.jsx:871-881).
        div()
            .min_w(sx(62.))
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_right()
            .text_size(sx(size::ROW_VALUE))
            .font_features(tabular())
            .text_color(t.ink_2)
            .child(glass_text(text, &t))
    }
}

/// `Clocks` (App.jsx:868-892).
fn clocks(s: &UiState, now_ms: f64, t: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(sx(6.))
        .child(LocalClock { now_ms })
        .when_some(tehran_text(&s.sc.tehran), |d, thr| {
            d.child(
                div()
                    .text_size(sx(size::PILL))
                    .text_color(t.faint)
                    .child(glass_text("\u{b7}", t)),
            )
            .child(
                div()
                    .id("title-thr")
                    .whitespace_nowrap()
                    .text_size(sx(size::PILL))
                    .font_features(tabular())
                    .text_color(t.muted)
                    .tooltip(tooltip("Tehran time"))
                    .child(glass_text(thr, t)),
            )
        })
        .into_any_element()
}

/// `VpnChip` non-tab variant (App.jsx:905-929): hidden while unknown.
fn vpn_el(net: &Value, t: &Theme) -> Option<AnyElement> {
    let (state, text, title) = vpn_chip(net)?;
    let base = div()
        .id("title-vpn")
        .flex_shrink_0()
        .ml(sx(4.))
        .px(sx(6.))
        .py(sx(2.))
        .rounded(sx(radius::CHIP))
        .border_1()
        .text_size(sx(9.))
        .line_height(relative(1.25))
        .font_weight(FontWeight::SEMIBOLD)
        .tooltip(tooltip(title));
    let el = match state {
        Vpn::Vpn => base
            .border_color(white(0.30))
            .bg(t.primary_fill(1.0))
            .text_color(gpui::white()),
        Vpn::Direct => base
            .border_color(white(0.0))
            .bg(white(0.12))
            .text_color(t.muted),
    };
    Some(el.child(glass_text(text, t)).into_any_element())
}

/// The compact AI block (`CompactAi`, App.jsx:2094-2163). `picker` is the
/// sheet shown below the row while `s.sheet == Sheet::Picker`.
fn compact_ai(
    s: &UiState,
    now_ms: f64,
    picker: Option<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> Div {
    let picking = s.sheet == Sheet::Picker;
    let sec = epoch_secs(now_ms);
    let cache = window.use_keyed_state("c-ai-rows", app, |_, _| AiCache {
        key: None,
        rows: Rc::new(Vec::new()),
    });
    let fresh = cache
        .read(app)
        .key
        .as_ref()
        .is_some_and(|(a, p, k)| *k == sec && *a == s.sc.ai && *p == s.picks);
    if !fresh {
        let rows = Rc::new(ai_rows(&s.sc.ai, &s.picks, now_ms));
        let key = Some((s.sc.ai.clone(), s.picks.clone(), sec));
        cache.update(app, |c, _| {
            c.key = key;
            c.rows = rows;
        });
    }
    let rows = cache.read(app).rows.clone();
    let body = if rows.is_empty() {
        div()
            .flex_1()
            .min_w_0()
            .text_size(sx(size::ROW_LABEL))
            .text_color(t.faint)
            .child(glass_text(AI_EMPTY, t))
    } else {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(sx(8.))
            .children(rows.iter().enumerate().map(|(ri, row)| {
                let id = row.id.clone();
                div().flex().min_w_0().gap(sx(12.)).children(
                    row.meters.iter().cloned().enumerate().map(move |(mi, m)| {
                        Meter::new(
                            ElementId::from(SharedString::from(format!("c-ai-{ri}-{mi}-{id}"))),
                            m.label,
                            m.value,
                        )
                        .fallback(m.fallback)
                        .tone(gpui::rgba(m.tone))
                        .title(m.title)
                    }),
                )
            }))
    };
    let (action, tip) = plus_button(picking);
    let (border, bg, ink) = if picking {
        (white(0.60), white(0.15), white(1.0))
    } else {
        (white(0.25), white(0.0), white(0.60))
    };
    let button = div()
        .id("c-ai-plus")
        .group("c-ai-plus")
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
        .on_click(cx.on(action))
        .child(
            svg()
                .data(plus_svg(picking))
                .size(sx(10.))
                .text_color(ink)
                .when(!picking, |d| {
                    d.group_hover("c-ai-plus", |st| st.text_color(white(1.0)))
                }),
        );
    div()
        .flex()
        .flex_col()
        .gap(sx(8.))
        .px(sx(space::CARD_X))
        .child(
            div()
                .flex()
                .items_center()
                .gap(sx(12.))
                .child(body)
                .child(button),
        )
        .when_some(picker.filter(|_| picking), |d, p| d.child(p))
}

// ---------------------------------------------------------------- screens

/// Title card shown above Compact AND Full (drag handle, clock, status).
pub fn title_card(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = window;
    let t = Theme::of(app);
    let net = &s.sc.net;
    let (live, live_tip) = live_dot(net);
    let mut c = Card::new("title").surface(surface(s));
    if let Some(d) = rise(s, cx.now_ms, rise_ms::TITLE) {
        c = c.rise(d);
    }
    let locked = s.locked;
    let dispatch = cx.dispatch.clone();
    let row = div()
        .id("title-row")
        .flex()
        .items_center()
        .gap(sx(10.))
        .px(sx(space::CARD_X))
        .py(sx(10.))
        .when(!locked, |d| {
            d.cursor_grab().active(|st| st.cursor_grabbing())
        })
        .tooltip(tooltip(title_tip(locked)))
        .on_mouse_down(MouseButton::Left, move |_, w, a| {
            if let Some(act) = drag_action(locked) {
                dispatch(act, w, a);
            }
        })
        .child(SectionIcon::new(SectionGlyph::Spark))
        .child(
            div()
                .flex_shrink_0()
                .text_size(sx(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(glass_text("Net Watch", &t)),
        )
        .child(
            div()
                .id("title-live")
                .flex_shrink_0()
                .size(sx(5.))
                .rounded_full()
                .bg(if live { t.good } else { t.faint })
                .when(live, |d| {
                    d.shadow(vec![
                        BoxShadow::new(sx(0.), sx(0.), t.good.into()).blur_radius(sx(6.)),
                    ])
                })
                .tooltip(tooltip(live_tip)),
        )
        .child(div().flex_1())
        .child(clocks(s, cx.now_ms, &t))
        .when_some(vpn_el(net, &t), |d, v| d.child(v));
    c.child(row).into_any_element()
}

/// Compact mode body (between TitleCard and Footer).
pub fn compact(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    compact_with(s, None, cx, window, app)
}

/// [`compact`] with the AI picker sheet placed inside the `c-ai` card below
/// the meter row, as React does (App.jsx:2152-2160). The app passes
/// `nw_screen_ai::picker_sheet(..)` while `s.sheet == Sheet::Picker`; it is
/// ignored otherwise.
pub fn compact_with(
    s: &UiState,
    picker: Option<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let t = Theme::of(app);
    let (net, hw) = (&s.sc.net, &s.sc.hw);
    let now = cx.now_ms;
    let (ping, ping_tone) = pick_ping(Some(net).filter(|n| !n.is_null()));

    // 1. Exit IP (App.jsx:2030-2043).
    let (ip_cell, ip_card) = card(
        s,
        now,
        "c-ip",
        rise_ms::IP,
        alert(&s.ip_changed, "IP address", now),
        s.ip_changed.epoch,
    );
    let ip = ip_cell.child(
        ip_card
            .pb(sx(8.))
            .child(
                CardHead::new(ip_head(net))
                    .icon(SectionGlyph::Globe)
                    .tight(true)
                    .right(CountryChip::new("c-ip-cc", field(net, "code").as_deref()).small(true)),
            )
            .child(
                Figure::new("c-ip-fig", net_text(net, "ip")).on_copy(cx.on(copy_action(net, "ip"))),
            )
            .child(
                div()
                    .mt(sx(4.))
                    .flex()
                    .items_baseline()
                    .gap(sx(space::GAP))
                    .px(sx(space::CARD_X))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(sx(size::ROW_LABEL))
                            .font_features(tabular())
                            .text_color(tone_rgba(&t, ping_tone))
                            .child(glass_text(ping, &t)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(sx(size::PILL))
                            .text_color(t.faint)
                            .child(glass_text(isp_text(net, s.sc.ready), &t)),
                    ),
            ),
    );

    // 2. Runflare + Local/gateway (App.jsx:2045-2071).
    let (rf_cell, rf_card) = card(
        s,
        now,
        "c-rf",
        rise_ms::RF,
        alert(&s.rf_changed, "Runflare exit", now),
        s.rf_changed.epoch,
    );
    let rf = rf_cell.child(
        rf_card
            .pb(sx(8.))
            .child(
                CardHead::new("Runflare")
                    .icon(SectionGlyph::Signal)
                    .tight(true)
                    .right(CountryChip::new("c-rf-cc", field(net, "code2").as_deref()).small(true)),
            )
            .child(
                Figure::new("c-rf-fig", net_text(net, "ip2"))
                    .on_copy(cx.on(copy_action(net, "ip2"))),
            )
            // Wrapped, never clipped (App.jsx:2051-2056).
            .child(
                div()
                    .mt(sx(4.))
                    .px(sx(space::CARD_X))
                    .whitespace_normal()
                    .text_size(sx(size::PILL))
                    .line_height(relative(1.375))
                    .text_color(t.ink_2)
                    .child(glass_text(net_text(net, "country2"), &t)),
            ),
    );
    let (lan_cell, lan_card) = card(s, now, "c-lan", rise_ms::LAN, (false, None), 0);
    let lan = lan_cell.child(
        lan_card
            .pb(sx(8.))
            .child(
                CardHead::new("Local / gateway")
                    .icon(SectionGlyph::Route)
                    .tight(true),
            )
            .child(
                Figure::new("c-lan-fig", net_text(net, "local"))
                    .on_copy(cx.on(copy_action(net, "local"))),
            )
            .child(
                div()
                    .mt(sx(4.))
                    .flex()
                    .items_baseline()
                    .gap(sx(space::GAP))
                    .px(sx(space::CARD_X))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(sx(size::HEAD))
                            .text_color(t.faint)
                            .child(glass_text("GW", &t)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(sx(size::PILL))
                            .font_features(tabular())
                            .text_color(t.muted)
                            .child(glass_text(net_text(net, "gw"), &t)),
                    ),
            ),
    );

    // 3. Hardware meters (App.jsx:2073-2079).
    let (hw_cell, hw_card) = card(s, now, "c-hw", rise_ms::HW, (false, None), 0);
    let mut gpu = Meter::new("c-hw-gpu", "GPU", hw_value(hw, "gpu"));
    if let Some(raw) = field(hw, "gpu_raw") {
        gpu = gpu.fallback(raw);
    }
    let hwc = hw_cell.child(
        hw_card.py(sx(8.)).child(
            div()
                .flex()
                .gap(sx(12.))
                .px(sx(space::CARD_X))
                .child(Meter::new("c-hw-cpu", "CPU", hw_value(hw, "cpu")))
                .child(Meter::new("c-hw-ram", "RAM", hw_value(hw, "ram")))
                .child(gpu),
        ),
    );

    // 4. AI meters (App.jsx:2081-2083).
    let (ai_cell, ai_card) = card(s, now, "c-ai", rise_ms::AI, (false, None), 0);
    let aic = ai_cell.child(
        ai_card
            .py(sx(8.))
            .child(compact_ai(s, now, picker, cx, window, app, &t)),
    );

    div()
        .flex()
        .flex_col()
        .gap(sx(space::GAP))
        .child(ip)
        .child(pair().child(rf).child(lan))
        .child(hwc)
        .child(aic)
        .into_any_element()
}
