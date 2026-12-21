//! nw-screen-full: Full mode network cards (App.jsx:933-1010) + Quick checks (App.jsx:1236-1329).
//! Owner: W4-FULL (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Layout lives in the two render fns; every decision that is not layout
//! (texts, tones, which line shows, which Action a click sends) is a pure
//! helper with `#[test]`s at the bottom.

use std::time::Duration;

use gpui::{
    AnyElement, App, FontWeight, IntoElement, ParentElement, Rgba, SharedString, Styled, Window,
    div, prelude::*,
};
use nw_ui_kit::theme::{size, space, tabular, white};
use nw_ui_kit::{
    Card, CardHead, Cell, CountryChip, Figure, Pill, PrimaryButton, SectionGlyph, Surface, Theme,
    glass_text, pair, sx, tooltip,
};
use nw_ui_state::{Action, Changed, Cx, UiState};
use nw_uilogic::format::{ping_tone, score_tone, tz_match};
use nw_uilogic::js_string;
use nw_uilogic::theme::Tone;
use serde_json::Value;

// ---------------------------------------------------------------- pure helpers

/// `UiState.flags` key for ChecksCard's local `cleared` (App.jsx:1248). React
/// kept it in component state; here it lives in `UiState.flags`.
pub const CHECKS_CLEARED: &str = "full.checks_cleared";

/// Rise delays in ms (App.jsx:941,952,965,976,984,991; ChecksCard :1256).
pub mod rise_ms {
    pub const IP: u64 = 40;
    pub const RF: u64 = 55;
    pub const LAN: u64 = 70;
    pub const PING: u64 = 85;
    pub const HW: u64 = 100;
    pub const TZ: u64 = 115;
    pub const CHECKS: u64 = 160;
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

/// JS truthiness of a field.
fn truthy(v: &Value, key: &str) -> bool {
    nw_uilogic::truthy(v.get(key))
}

/// `net?.<key> ?? '…'` (Figure values, country names, gateway).
pub fn net_text(net: &Value, key: &str) -> String {
    field(net, key).unwrap_or_else(|| "\u{2026}".into())
}

/// `copy(net?.<key>)` (App.jsx:635-639): the click always fires; the reducer
/// drops placeholders (`""`, `?`, `Error`, `…`), so a missing value sends `""`.
pub fn copy_action(net: &Value, key: &str) -> Action {
    Action::Copy(field(net, key).unwrap_or_default())
}

/// `PingTarget` props (App.jsx:977-979, :1012-1033).
#[derive(Clone, Debug, PartialEq)]
pub struct PingView {
    /// `hostN || '1.1.1.1'/'8.8.8.8'`
    pub host: String,
    /// `ms ?? '—'`
    pub ms: String,
    /// `pingTone(ms)`
    pub ms_tone: Tone,
    /// `—` or `<loss>% loss`
    pub loss: String,
    /// bad when `loss > 0`, else muted
    pub loss_tone: Tone,
}

pub fn ping_view(net: &Value, n: u8) -> PingView {
    let host_key = format!("host{n}");
    let default = if n == 1 { "1.1.1.1" } else { "8.8.8.8" };
    let host = if truthy(net, &host_key) {
        field(net, &host_key).unwrap_or_default()
    } else {
        default.into()
    };
    let ms = field(net, &format!("ping{n}"));
    let loss = net.get(format!("loss{n}")).filter(|x| !x.is_null());
    // JS `loss > 0`: numbers compare; a numeric string coerces.
    let loss_pos = loss
        .and_then(|l| l.as_f64().or_else(|| l.as_str()?.trim().parse().ok()))
        .is_some_and(|l| l > 0.0);
    PingView {
        host,
        ms_tone: ping_tone(ms.as_deref()),
        ms: ms.unwrap_or_else(|| "\u{2014}".into()),
        loss: loss.map_or_else(|| "\u{2014}".into(), |l| format!("{}% loss", js_string(l))),
        loss_tone: if loss_pos { Tone::Bad } else { Tone::Muted },
    }
}

/// `HwRow` value (App.jsx:1035-1045): `round(v)%`, else fallback, else `—`.
/// Returns the text and the number fed to `pctTone` (None = faint, even when
/// the fallback text shows, as in React).
pub fn hw_value(hw: &Value, key: &str, fallback: Option<&str>) -> (String, Option<f64>) {
    match hw.get(key).filter(|x| !x.is_null()) {
        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => (
                format!("{}%", nw_uilogic::js_num(nw_uilogic::js_round(n))),
                Some(n),
            ),
            None => ("NaN%".into(), None),
        },
        None => (
            fallback
                .and_then(|f| field(hw, f))
                .unwrap_or_else(|| "\u{2014}".into()),
            None,
        ),
    }
}

/// Timezone line 1 (App.jsx:993-995): `⚠ ` prefix when suspect, else `checking…`.
pub fn tz_line(tz: &Value) -> String {
    if truthy(tz, "tz") {
        format!(
            "{}{}",
            if truthy(tz, "suspect") {
                "\u{26a0} "
            } else {
                ""
            },
            field(tz, "tz").unwrap_or_default()
        )
    } else {
        "checking\u{2026}".into()
    }
}

/// Timezone line 2: `tzMatch(tz, net)` (App.jsx:996-998, :2422-2428).
pub fn tz_match_line(tz: &Value, net: &Value) -> (String, Tone) {
    tz_match(Some(tz), Some(net))
}

/// One Quick-checks cell: label, value, tone (`None` = Cell default ink).
pub type CheckCell = (&'static str, String, Option<Tone>);

/// Everything ChecksCard shows (App.jsx:1244-1314), cleared state applied.
#[derive(Clone, Debug, PartialEq)]
pub struct ChecksView {
    /// ASN, ISP, Proxy / VPN, Datacenter.
    pub left: Vec<CheckCell>,
    /// Hostname, DNS, Score.
    pub right: Vec<CheckCell>,
    /// `checking…` line (`c?.loading && !has`).
    pub loading: bool,
    /// `lookup failed` line (`c?.failed`).
    pub failed: bool,
}

pub fn checks_view(checks: &Value, cleared: bool) -> ChecksView {
    let c = (!cleared && !checks.is_null()).then_some(checks);
    let has = c.is_some_and(|c| !truthy(c, "failed") && !truthy(c, "loading"));
    let shown = c.filter(|_| has);
    let dash = || "\u{2014}".to_string();
    // `has ? (c.k || '—') : '—'`
    let or_dash = |k: &str| {
        shown
            .filter(|c| truthy(c, k))
            .and_then(|c| field(c, k))
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(dash)
    };
    let pick = |k: &str, yes: (&str, Tone), no: (&str, Tone)| match shown {
        Some(c) => {
            let (t, tone) = if truthy(c, k) { yes } else { no };
            (t.to_string(), Some(tone))
        }
        None => (dash(), Some(Tone::Faint)),
    };
    let proxy = pick("proxy", ("Proxy", Tone::Bad), ("Clean", Tone::Good));
    let dc = pick(
        "hosting",
        ("Datacenter", Tone::Warn),
        ("Residential", Tone::Good),
    );
    let dns = match shown {
        Some(c) => {
            // `(c.dns ?? []).join(' | ')`; a non-array reads as empty.
            let joined = c
                .get("dns")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|x| {
                            if x.is_null() {
                                String::new()
                            } else {
                                js_string(x)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .unwrap_or_default();
            if truthy(c, "dns_leak") {
                (format!("LEAK: {joined}"), Some(Tone::Bad))
            } else if joined.is_empty() {
                (dash(), Some(Tone::Good))
            } else {
                (joined, Some(Tone::Good))
            }
        }
        None => (dash(), Some(Tone::Faint)),
    };
    let score = match shown {
        Some(c) => {
            let sc = c.get("score").filter(|x| !x.is_null());
            (
                sc.map_or_else(dash, |v| format!("{}/100", js_string(v))),
                Some(score_tone(sc.and_then(Value::as_f64))),
            )
        }
        None => (dash(), Some(Tone::Faint)),
    };
    ChecksView {
        left: vec![
            ("ASN", or_dash("asn"), None),
            ("ISP", or_dash("isp"), None),
            ("Proxy / VPN", proxy.0, proxy.1),
            ("Datacenter", dc.0, dc.1),
        ],
        right: vec![
            ("Hostname", or_dash("host"), None),
            ("DNS", dns.0, dns.1),
            ("Score", score.0, score.1),
        ],
        loading: c.is_some_and(|c| truthy(c, "loading")) && !has,
        failed: c.is_some_and(|c| truthy(c, "failed")),
    }
}

/// `LOOKUPS` pill names in order (App.jsx:1236-1242).
pub const LOOKUPS: [&str; 5] = ["BGP", "IPQS", "Scam", "bgp.he", "Ping"];

/// `LOOKUPS` URL builder (App.jsx:1236-1242).
pub fn lookup_url(name: &str, ip: &str) -> Option<String> {
    Some(match name {
        "BGP" => format!("https://bgpview.io/ip/{ip}"),
        "IPQS" => {
            format!("https://ipqualityscore.com/free-ip-lookup-proxy-vpn-test/lookup/{ip}")
        }
        "Scam" => format!("https://scamalytics.com/ip/{ip}"),
        "bgp.he" => format!("https://bgp.he.net/ip/{ip}#_bgpmap"),
        "Ping" => format!("https://ping.pe/{ip}"),
        _ => return None,
    })
}

/// ChecksCard `live` IP (App.jsx:1250): `ip && ip !== '?' && ip !== 'Error'`.
/// Unlike `NOT_AN_ADDRESS`, `…` counts as live here (source behaviour, kept).
pub fn checks_ip(net: &Value) -> Option<String> {
    let ip = net.get("ip").filter(|v| nw_uilogic::truthy(Some(v)))?;
    let ip = js_string(ip);
    (ip != "?" && ip != "Error").then_some(ip)
}

/// A lookup pill: (tooltip, click action). No action while the IP is not live.
pub fn lookup_pill(name: &str, ip: Option<&str>) -> (String, Option<Action>) {
    match ip {
        Some(ip) => (
            format!("Open {name} for {ip}"),
            lookup_url(name, ip).map(Action::OpenUrl),
        ),
        None => ("Waiting for a public IP".into(), None),
    }
}

/// Run (App.jsx:1252): un-clear, then `send({cmd: 'checks'})`.
pub fn run_actions() -> Vec<Action> {
    vec![
        Action::SetFlag(CHECKS_CLEARED.into(), false),
        Action::cmd("checks", Value::Null),
    ]
}

/// Clear (App.jsx:1263): view-only, never sent to the engine.
pub fn clear_action() -> Action {
    Action::SetFlag(CHECKS_CLEARED.into(), true)
}

/// Theme colour of a `text-*` tone class.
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

/// Card alert flag + tooltip (`alertProps`, App.jsx:409-411).
pub fn alert(c: &Changed, what: &str, now_ms: f64) -> (bool, Option<String>) {
    (c.on(now_ms), c.title(what, now_ms))
}

// ---------------------------------------------------------------- layout

/// One grid cell holding a card. The kit `Card` has no tooltip slot, so the
/// alert tooltip sits on a wrapper that always exists (the card's keyed
/// animation state stays stable whether or not the alert is on).
fn card(
    s: &UiState,
    cx: &Cx,
    id: &'static str,
    delay: u64,
    alert: (bool, Option<String>),
    epoch: u64,
) -> (gpui::Stateful<gpui::Div>, Card) {
    let mut c = Card::new(id)
        .surface(surface(s))
        .alert(alert.0)
        .alert_epoch(epoch)
        .flex_1();
    if let Some(d) = rise(s, cx.now_ms, delay) {
        c = c.rise(d);
    }
    let wrap = div()
        .id(SharedString::from(format!("{id}-cell")))
        .flex()
        .flex_col()
        .min_w_0()
        .when_some(alert.1, |d, t| d.tooltip(tooltip(t)));
    (wrap, c)
}

/// Exit-country row under an IP figure (App.jsx:944-949, :955-960).
fn country_row(id: &'static str, code: Option<String>, name: String, t: &Theme) -> AnyElement {
    div()
        .mt(sx(4.))
        .flex()
        .items_center()
        .gap(sx(6.))
        .px(sx(space::CARD_X))
        .child(CountryChip::new(id, code.as_deref()).small(true))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(sx(size::ROW_LABEL))
                .text_color(t.ink_2)
                .child(glass_text(name, t)),
        )
        .into_any_element()
}

/// `PingTarget` (App.jsx:1012-1033).
fn ping_target(n: u8, net: &Value, cx: &Cx, t: &Theme) -> AnyElement {
    let v = ping_view(net, n);
    let accent2 = t.accent_2;
    div()
        .px(sx(space::CARD_X))
        .child(
            div()
                .text_size(sx(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tabular())
                .truncate()
                .child(glass_text(v.host, t)),
        )
        .child(
            div()
                .mt(sx(2.))
                .flex()
                .items_center()
                .gap(sx(space::GAP))
                .text_size(sx(size::ROW_LABEL))
                .font_features(tabular())
                .child(
                    div()
                        .id(("ping-ms", n as usize))
                        .min_w_0()
                        .truncate()
                        .text_color(tone_rgba(t, v.ms_tone))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(accent2))
                        .tooltip(tooltip("Click to copy"))
                        .on_click(cx.on(copy_action(net, &format!("ping{n}"))))
                        .child(glass_text(v.ms, t)),
                )
                .child(div().flex_shrink_0().h(sx(9.)).w(sx(1.)).bg(white(0.20)))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(tone_rgba(t, v.loss_tone))
                        .child(glass_text(v.loss, t)),
                ),
        )
        .into_any_element()
}

/// `HwRow` (App.jsx:1035-1045).
fn hw_row(
    label: &'static str,
    hw: &Value,
    key: &str,
    fallback: Option<&str>,
    t: &Theme,
) -> AnyElement {
    let (text, pct) = hw_value(hw, key, fallback);
    div()
        .flex()
        .items_baseline()
        .gap(sx(space::GAP))
        .px(sx(space::CARD_X))
        .py(sx(1.5))
        .child(
            div()
                .w(sx(30.))
                .flex_shrink_0()
                .text_size(sx(size::ROW_LABEL))
                .text_color(t.muted)
                .child(glass_text(label, t)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(sx(size::ROW_VALUE))
                .font_weight(FontWeight::MEDIUM)
                .font_features(tabular())
                .text_color(t.pct_tone(pct))
                .child(glass_text(text, t)),
        )
        .into_any_element()
}

/// The three `Pair`s: IP+Runflare, Local/gateway+Ping, Hardware+Timezone.
pub fn net_cards(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = window;
    let t = Theme::of(app);
    let (net, hw, tz) = (&s.sc.net, &s.sc.hw, &s.sc.tz);
    let now = cx.now_ms;

    // 1. IP address + Runflare (App.jsx:940-962).
    let (ip_cell, ip_card) = card(
        s,
        cx,
        "ip",
        rise_ms::IP,
        alert(&s.ip_changed, "IP address", now),
        s.ip_changed.epoch,
    );
    let ip = ip_cell.child(
        ip_card
            .pb(sx(8.))
            .child(CardHead::new("IP address").icon(SectionGlyph::Globe))
            .child(
                Figure::new("ip-fig", net_text(net, "ip")).on_copy(cx.on(copy_action(net, "ip"))),
            )
            .child(country_row(
                "ip-cc",
                field(net, "code"),
                net_text(net, "country"),
                &t,
            )),
    );
    let (rf_cell, rf_card) = card(
        s,
        cx,
        "rf",
        rise_ms::RF,
        alert(&s.rf_changed, "Runflare exit", now),
        s.rf_changed.epoch,
    );
    let rf = rf_cell.child(
        rf_card
            .pb(sx(8.))
            .child(CardHead::new("Runflare").icon(SectionGlyph::Signal))
            .child(
                Figure::new("rf-fig", net_text(net, "ip2")).on_copy(cx.on(copy_action(net, "ip2"))),
            )
            .child(country_row(
                "rf-cc",
                field(net, "code2"),
                net_text(net, "country2"),
                &t,
            )),
    );

    // 2. Local / gateway + Ping (App.jsx:964-981).
    let (lan_cell, lan_card) = card(s, cx, "lan", rise_ms::LAN, (false, None), 0);
    let lan = lan_cell.child(
        lan_card
            .pb(sx(8.))
            .child(CardHead::new("Local / gateway").icon(SectionGlyph::Route))
            .child(
                Figure::new("lan-fig", net_text(net, "local"))
                    .on_copy(cx.on(copy_action(net, "local"))),
            )
            .child(
                div()
                    .mt(sx(6.))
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
                            .truncate()
                            .text_size(sx(size::ROW_LABEL))
                            .font_features(tabular())
                            .text_color(t.muted)
                            .child(glass_text(net_text(net, "gw"), &t)),
                    ),
            ),
    );
    let (ping_cell, ping_card) = card(s, cx, "ping", rise_ms::PING, (false, None), 0);
    let ping = ping_cell.child(
        ping_card
            .py(sx(10.))
            .child(CardHead::new("Ping").icon(SectionGlyph::Signal))
            .child(ping_target(1, net, cx, &t))
            .child(div().mt(sx(6.)))
            .child(ping_target(2, net, cx, &t)),
    );

    // 3. Hardware + Timezone (App.jsx:983-1000).
    let (hw_cell, hw_card) = card(s, cx, "hw", rise_ms::HW, (false, None), 0);
    let hwc = hw_cell.child(
        hw_card
            .pb(sx(8.))
            .child(CardHead::new("Hardware").icon(SectionGlyph::Chip))
            .child(hw_row("CPU", hw, "cpu", None, &t))
            .child(hw_row("RAM", hw, "ram", None, &t))
            .child(hw_row("GPU", hw, "gpu", Some("gpu_raw"), &t)),
    );
    let (tz_text, tz_tone) = tz_match_line(tz, net);
    let (tz_cell, tz_card) = card(s, cx, "tz", rise_ms::TZ, (false, None), 0);
    let tzc = tz_cell.child(
        tz_card
            .pb(sx(8.))
            .child(CardHead::new("Timezone").icon(SectionGlyph::Clock))
            .child(
                div()
                    .px(sx(space::CARD_X))
                    .truncate()
                    .text_size(sx(size::ROW_VALUE))
                    .text_color(t.ink_2)
                    .child(glass_text(tz_line(tz), &t)),
            )
            .child(
                div()
                    .mt(sx(4.))
                    .px(sx(space::CARD_X))
                    .truncate()
                    .text_size(sx(size::PILL))
                    .text_color(tone_rgba(&t, tz_tone))
                    .child(glass_text(tz_text, &t)),
            ),
    );

    div()
        .flex()
        .flex_col()
        .gap(sx(space::GAP))
        .child(pair().child(ip).child(rf))
        .child(pair().child(lan).child(ping))
        .child(pair().child(hwc).child(tzc))
        .into_any_element()
}

/// Quick checks card with the 5 lookup pills and Run.
pub fn checks_card(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = window;
    let t = Theme::of(app);
    let view = checks_view(&s.sc.checks, s.flag(CHECKS_CLEARED));
    let ip = checks_ip(&s.sc.net);
    let accent = t.accent;

    let run_cx = cx.clone();
    let right = div()
        .flex()
        .items_center()
        .gap(sx(space::GAP))
        .child(
            div()
                .id("chk-clear")
                .text_size(sx(size::HEAD))
                .text_color(t.faint)
                .cursor_pointer()
                .hover(move |st| st.text_color(accent))
                .on_click(cx.on(clear_action()))
                .child("Clear"),
        )
        .child(
            PrimaryButton::new("chk-run", "Run")
                .title("Run the quick checks now")
                .on_click(move |_, w, a| {
                    for act in run_actions() {
                        run_cx.act(act, w, a);
                    }
                }),
        );

    let col = |cells: Vec<CheckCell>| {
        let mut d = div().min_w_0();
        for (label, value, tone) in cells {
            let mut c = Cell::new(label, value);
            if let Some(tone) = tone {
                c = c.tone(tone_rgba(&t, tone));
            }
            d = d.child(c);
        }
        d
    };
    let note = |text: &'static str, c: Rgba| {
        div()
            .mt(sx(4.))
            .px(sx(space::CARD_X))
            .text_size(sx(size::PILL))
            .text_color(c)
            .child(glass_text(text, &t))
    };

    let mut pills = div()
        .mt(sx(8.))
        .flex()
        .flex_wrap()
        .gap(sx(6.))
        .px(sx(space::CARD_X));
    for name in LOOKUPS {
        let (title, act) = lookup_pill(name, ip.as_deref());
        let mut p = Pill::new(SharedString::from(format!("chk-{name}")), name).title(title);
        if let Some(a) = act {
            p = p.on_click(cx.on(a));
        }
        pills = pills.child(p);
    }

    let mut c = Card::new("chk").surface(surface(s)).pb(sx(10.));
    if let Some(d) = rise(s, cx.now_ms, rise_ms::CHECKS) {
        c = c.rise(d);
    }
    c.child(
        CardHead::new("Quick checks")
            .icon(SectionGlyph::Shield)
            .right(right),
    )
    .child(
        div()
            .grid()
            .grid_cols(2)
            .gap_x(sx(4.))
            .child(col(view.left))
            .child(col(view.right)),
    )
    .when(view.loading, |d| d.child(note("checking\u{2026}", t.faint)))
    .when(view.failed, |d| d.child(note("lookup failed", t.bad)))
    .child(pills)
    .into_any_element()
}

#[cfg(test)]
mod tests;
