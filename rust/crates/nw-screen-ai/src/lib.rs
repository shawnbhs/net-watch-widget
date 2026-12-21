//! nw-screen-ai: AI usage card (App.jsx:1049-1232) + AI picker sheet (App.jsx:1605-1715).
//! Owner: W4-AICARD (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
//! `pub fn` name/params/return type.
//!
//! Layout lives in `ai_card` / `picker_sheet`; every decision that is not layout
//! (texts, tones, which rows show, which Action a click sends, picker draft edits)
//! is a pure helper with `#[test]`s in `tests.rs`.

use std::cell::Cell;
use std::time::Duration;

use gpui::{
    AnyElement, App, BoxShadow, FocusHandle, FontWeight, IntoElement, KeyDownEvent, MouseButton,
    ParentElement,
    Rgba, SharedString, Styled, TimedTransformation, Transformation, Window, div, prelude::*,
    relative, svg,
};
use nw_ui_kit::motion::SPIN;
use nw_ui_kit::theme::{radius, size, space, tabular, white};
use nw_ui_kit::{
    Bar, Card, CardHead, FooterGlyph, ProviderIcon, Row, SectionGlyph, Surface, Theme, glass_text,
    meter_text, sx, tooltip,
};
use nw_ui_state::{Action, Cx, UiState};
use nw_uilogic::format::{ago_label, until_retry, wait_label};
use nw_uilogic::picker::{ai_fault_note, mini_ai_options, mini_ai_reading, mini_ai_target};
use nw_uilogic::reset::{reset_label, usage_tip};
use nw_uilogic::theme::{Tone, pct_tone, provider_accent};
use nw_uilogic::usage::{Pick, Window as UsageWindow, shown_windows, toggle_window};
use nw_uilogic::{js_string, truthy};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

// ---------------------------------------------------------------- shared helpers

/// `rise('130ms', 'pb-2')` on the AI card (App.jsx:1068).
pub const RISE_MS: u64 = 130;

/// Card fill: `.nw-solo` (frost off) wins over `[data-flat]` (index.css:134-226).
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
pub fn rise(s: &UiState, now_ms: f64) -> Option<Duration> {
    s.intro(now_ms).then(|| Duration::from_millis(RISE_MS))
}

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

/// `v[k]` with JS `null`/missing both absent.
fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k).filter(|x| !x.is_null())
}

/// `v[k]` only when truthy.
fn get_t<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k).filter(|x| truthy(Some(x)))
}

/// JS `Number(v)` for a number or a numeric string; NaN otherwise.
fn js_number(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) if s.trim().is_empty() => 0.0,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

// ---------------------------------------------------------------- card head

/// The `↻` spins while a poll runs (App.jsx:1060).
pub fn refresh_spinning(ai: &Value) -> bool {
    ai.get("status").and_then(Value::as_str) == Some("polling")
}

/// `ai?.polled_at ? '◷ <polled_at>' : '…'` (App.jsx:1083).
pub fn polled_text(ai: &Value) -> String {
    get_t(ai, "polled_at").map_or_else(
        || "\u{2026}".into(),
        |p| format!("\u{25F7} {}", js_string(p)),
    )
}

/// `send({ cmd: 'ai_refresh' })` (App.jsx:1076).
pub fn refresh_action() -> Action {
    Action::cmd("ai_refresh", Value::Null)
}

/// `send({ cmd: 'ai_login', which })` (App.jsx:1215).
pub fn login_action(which: &str) -> Action {
    Action::cmd("ai_login", json!({ "which": which }))
}

// ---------------------------------------------------------------- card body

/// What the card body shows (App.jsx:1091-1135).
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// `ai.off`: one `Status` row with the reason, warn tone.
    Off(String),
    /// `Array.isArray(ai.accounts)`: the AiAccounts element the app passes in.
    Accounts,
    /// Legacy fixed rows + AiNote.
    Legacy,
}

/// `ai.off` wins; otherwise the accounts body when the app supplied one (it
/// does exactly when `ai.accounts` is an array), else the legacy rows. A
/// missing body while `accounts` is an array falls back to the legacy rows
/// rather than an empty card.
pub fn body_kind(ai: &Value, has_accounts_body: bool) -> Body {
    if truthy(ai.get("off")) {
        Body::Off(get(ai, "reason").map(js_string).unwrap_or_default())
    } else if has_accounts_body {
        Body::Accounts
    } else {
        Body::Legacy
    }
}

/// `AI_ROWS` (App.jsx:1049-1055): label, provider block, pct key, reset key.
const AI_ROWS: [(&str, &str, &str, &str); 5] = [
    ("Claude · 5h", "claude", "session_pct", "session_reset"),
    ("Claude · week", "claude", "week_pct", "week_reset"),
    ("Claude · model", "claude", "model_pct", "model_reset"),
    ("GPT · 5h", "codex", "sess_pct", "sess_reset_ts"),
    ("GPT · week", "codex", "week_pct", "week_reset_ts"),
];

/// One `UsageRow` (App.jsx:1097-1116, 1141-1162).
#[derive(Clone, Debug, PartialEq)]
pub struct UsageLine {
    pub label: String,
    pub pct: Option<f64>,
    /// Raw reset text, shown as `resets <reset>` (React prints the raw value).
    pub reset: String,
    /// Last real reading kept through a failed poll: dimmed, number muted.
    pub held: bool,
    /// `usageTip(label, pct, resetLabel(reset))`.
    pub tip: String,
}

/// The legacy rows that are drawn, in order. A window the provider no longer
/// reports (block present, no err, pct null) is skipped (App.jsx:1100).
pub fn legacy_rows(ai: &Value, now_ms: f64) -> Vec<UsageLine> {
    let cl = get_t(ai, "claude");
    AI_ROWS
        .iter()
        .filter_map(|&(name, who, pct_key, reset_key)| {
            let d = get_t(ai, who);
            let err = d.is_some_and(|d| truthy(d.get("err")));
            if let Some(d) = d
                && !err
                && get(d, pct_key).is_none()
            {
                return None;
            }
            let label = match cl.and_then(|c| get_t(c, "model_name")) {
                Some(m) if pct_key == "model_pct" => format!("Claude · {}", js_string(m)),
                _ => name.to_string(),
            };
            let held = err && d.is_some_and(|d| truthy(d.get("held")));
            let pct = d
                .filter(|_| !err || held)
                .and_then(|d| d.get(pct_key))
                .and_then(Value::as_f64)
                .filter(|p| p.is_finite());
            let raw_reset = d.filter(|_| !err).and_then(|d| get_t(d, reset_key));
            let tip = usage_tip(&label, pct, &reset_label(raw_reset, now_ms));
            Some(UsageLine {
                reset: raw_reset.map(js_string).unwrap_or_default(),
                label,
                pct,
                held,
                tip,
            })
        })
        .collect()
}

/// `reset ? 'resets <reset>' : ''` (App.jsx:1158).
pub fn reset_text(reset: &str) -> String {
    if reset.is_empty() {
        String::new()
    } else {
        format!("resets {reset}")
    }
}

/// Number tone: muted while held, else `pctTone` (amber >=70, red >=90).
pub fn usage_tone(line: &UsageLine) -> Tone {
    if line.held {
        Tone::Muted
    } else {
        pct_tone(line.pct)
    }
}

/// The note line under the rows (`AiNote`, App.jsx:1186-1232).
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    pub tone: Tone,
    /// `LOGIN_EXPIRED:<which>`: the line is clickable and sends `ai_login`.
    pub login: Option<String>,
}

/// `/LOGIN_EXPIRED:(\w+)/.exec(err)?.[1]`.
pub fn login_expired_which(err: &str) -> Option<String> {
    err.match_indices("LOGIN_EXPIRED:").find_map(|(i, m)| {
        let w: String = err[i + m.len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        (!w.is_empty()).then_some(w)
    })
}

/// `AiNote`: failures/wait when any, else the muted plan line, else nothing.
pub fn ai_note_line(ai: &Value) -> Option<Note> {
    let cl = get_t(ai, "claude");
    let gt = get_t(ai, "codex");
    let mut notes = Vec::new();
    if ai.get("status").and_then(Value::as_str) == Some("wait") {
        let left = wait_label(Some(js_number(ai.get("seconds"))));
        notes.push(match get_t(ai, "reason") {
            Some(r) => format!("{} \u{2014} {left} left", js_string(r)),
            None => format!("next poll in {left}"),
        });
    }
    let retry = Some(js_number(ai.get("retry"))).filter(|r| !r.is_nan());
    let mut expired: Option<String> = None;
    for (who, d) in [("Claude", cl), ("GPT", gt)] {
        let Some(err) = d.and_then(|d| get_t(d, "err")) else {
            continue;
        };
        let err = js_string(err);
        match login_expired_which(&err) {
            Some(which) => {
                expired.get_or_insert(which);
                notes.push(format!("{who}: login expired \u{2014} click to sign in"));
            }
            None => notes.push(format!("{who}: {err}{}", until_retry(retry))),
        }
    }
    if gt.is_some_and(|g| truthy(g.get("limit_reached"))) {
        notes.push("GPT limit reached!".into());
    }
    if !notes.is_empty() {
        let setup_only =
            |d: Option<&Value>| d.is_none_or(|d| truthy(d.get("setup")) || !truthy(d.get("err")));
        return Some(Note {
            text: notes.join("  |  "),
            tone: if setup_only(cl) && setup_only(gt) {
                Tone::Faint
            } else {
                Tone::Warn
            },
            login: expired,
        });
    }
    let mut plans = Vec::new();
    if let Some(age) = get_t(ai, "age") {
        plans.push(format!("as of {} ago", ago_label(js_number(Some(age)))));
    }
    for (who, d, plan) in [("Claude", cl, "MAX"), ("GPT", gt, "PLUS")] {
        if let Some(d) = d.filter(|d| !truthy(d.get("err"))) {
            let p = get_t(d, "plan").map_or_else(|| plan.to_string(), js_string);
            plans.push(format!("{who} {p}"));
        }
    }
    (!plans.is_empty()).then(|| Note {
        text: plans.join(" · "),
        tone: Tone::Muted,
        login: None,
    })
}

// ---------------------------------------------------------------- picker helpers

/// The draft the sheet edits (the saved picks until the first edit).
pub fn draft_of(s: &UiState) -> Vec<Pick> {
    s.picks_draft.clone().unwrap_or_else(|| s.picks.clone())
}

/// `dirty` (App.jsx:1634): the draft differs from what is saved.
pub fn is_dirty(s: &UiState) -> bool {
    draft_of(s) != s.picks
}

/// One picker line (App.jsx:1649-1687).
#[derive(Clone, Debug, PartialEq)]
pub struct PickerRow {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub on: bool,
    /// Brand colour, `0xRRGGBBAA`.
    pub color: u32,
    /// `windowsOf(id)`: every usage window this account reports.
    pub wins: Vec<UsageWindow>,
    /// Keys of the windows the draft shows (empty while not ticked).
    pub shown: Vec<String>,
}

/// `miniAiOptions(ai, chosen)` rows with the draft's ticks applied.
pub fn picker_rows(s: &UiState, now_ms: f64) -> Vec<PickerRow> {
    let ai = Some(&s.sc.ai);
    let draft = draft_of(s);
    mini_ai_options(ai, &s.picks)
        .into_iter()
        .map(|o| {
            let wins = mini_ai_reading(ai, &mini_ai_target(ai, &o.id), now_ms).windows;
            let pick = draft.iter().find(|c| c.id == o.id);
            let shown = pick
                .map(|p| {
                    shown_windows(p, &wins)
                        .iter()
                        .map(|w| w.key.clone())
                        .collect()
                })
                .unwrap_or_default();
            PickerRow {
                color: provider_accent(Some(&o.provider)),
                on: pick.is_some(),
                id: o.id,
                provider: o.provider,
                name: o.name,
                wins,
                shown,
            }
        })
        .collect()
}

/// `toggle(id)` (App.jsx:1635-1637): untick, or add `{id, week: false}`.
pub fn toggle_pick(draft: &[Pick], id: &str) -> Vec<Pick> {
    if draft.iter().any(|c| c.id == id) {
        draft.iter().filter(|c| c.id != id).cloned().collect()
    } else {
        let mut out = draft.to_vec();
        out.push(Pick {
            id: id.into(),
            week: false,
            keys: None,
        });
        out
    }
}

/// `toggleWin(id, wins, key)` (App.jsx:1638).
pub fn toggle_pick_window(draft: &[Pick], id: &str, wins: &[UsageWindow], key: &str) -> Vec<Pick> {
    draft
        .iter()
        .map(|c| {
            if c.id == id {
                toggle_window(c, wins, key)
            } else {
                c.clone()
            }
        })
        .collect()
}

/// Toggle tooltip (App.jsx:1660).
pub fn pick_title(name: &str, on: bool) -> String {
    if on {
        format!("Hide {name} from the tab")
    } else {
        format!("Show {name} on the tab")
    }
}

/// Save tooltip (App.jsx:1700).
pub fn save_title(dirty: bool) -> &'static str {
    if dirty {
        "Save and show these on the tab"
    } else {
        "Nothing changed"
    }
}

pub const PICKER_EMPTY: &str = "No AI accounts yet \u{2014} add one in the full view";

/// Escape closes the picker without saving (App.jsx:1729-1734).
pub fn picker_key_action(key: &str) -> Option<Action> {
    (key == "escape").then_some(Action::CloseSheet)
}

// ---------------------------------------------------------------- render: card

fn eid(s: String) -> SharedString {
    SharedString::from(s)
}

fn refresh_button(ai: &Value, cx: &Cx, t: &Theme) -> impl IntoElement {
    let accent = t.accent;
    let icon = svg()
        .data(FooterGlyph::Refresh.svg())
        .size(sx(11.))
        .text_color(t.muted)
        .group_hover("ai-refresh", move |s| s.text_color(accent))
        .when(refresh_spinning(ai), |s| {
            s.with_timed_transformation(TimedTransformation::rotation(
                SPIN,
                Transformation::default(),
            ))
        });
    div()
        .id("ai-refresh")
        .group("ai-refresh")
        .flex()
        .items_center()
        .cursor_pointer()
        .tooltip(tooltip("Poll AI usage now"))
        .on_click(cx.on(refresh_action()))
        .child(icon)
}

fn usage_row(i: usize, line: &UsageLine, t: &Theme) -> impl IntoElement {
    div()
        .id(("ai-row", i))
        .flex()
        .items_center()
        .gap(sx(space::GAP))
        .px(sx(space::CARD_X))
        .py(sx(1.5))
        .when(line.held, |d| d.opacity(0.55))
        .tooltip(tooltip(line.tip.clone()))
        .child(
            div()
                .w(sx(84.))
                .flex_shrink_0()
                .truncate()
                .text_size(sx(10.))
                .text_color(t.ink_2)
                .child(glass_text(line.label.clone(), t)),
        )
        .child(
            div()
                .w(sx(28.))
                .flex_shrink_0()
                .text_right()
                .text_size(sx(size::ROW_LABEL))
                .font_weight(FontWeight::MEDIUM)
                .font_features(tabular())
                .text_color(tone_rgba(t, usage_tone(line)))
                .child(glass_text(meter_text(line.pct, None), t)),
        )
        .child(
            div()
                .w(sx(76.))
                .flex_shrink_0()
                .child(Bar::new(("ai-bar", i), line.pct)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(sx(size::HEAD))
                .text_color(t.faint)
                .child(glass_text(reset_text(&line.reset), t)),
        )
}

fn note_div(id: &'static str, text: String, tone: Rgba, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .mt(sx(4.))
        .px(sx(space::CARD_X))
        .text_size(sx(10.))
        .text_color(tone)
        .child(glass_text(text, t))
}

/// The AI usage card. When `s.sc.ai.accounts` is an array React renders
/// `<AiAccounts/>` as the body: the app passes that element in `accounts_body`
/// (built by nw-screen-accounts); otherwise the legacy rows + AiNote render.
pub fn ai_card(
    s: &UiState,
    accounts_body: Option<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = window;
    let t = Theme::of(app);
    let ai = &s.sc.ai;
    let right = div()
        .flex()
        .items_center()
        .gap(sx(space::GAP))
        .child(refresh_button(ai, cx, &t))
        .child(
            div()
                .text_size(sx(size::HEAD))
                .font_features(tabular())
                .text_color(t.faint)
                .child(glass_text(polled_text(ai), &t)),
        );
    let mut card = Card::new("ai").surface(surface(s)).pb(sx(8.)).child(
        CardHead::new("AI usage")
            .icon(SectionGlyph::Spark)
            .right(right),
    );
    if let Some(d) = rise(s, cx.now_ms) {
        card = card.rise(d);
    }
    let kind = body_kind(ai, accounts_body.is_some());
    match kind {
        Body::Off(reason) => {
            card = card.child(Row::new("ai-status", "Status", reason).tone(t.warn));
        }
        Body::Accounts | Body::Legacy => {
            if let Some(body) = accounts_body {
                card = card.child(body);
            } else {
                for (i, line) in legacy_rows(ai, cx.now_ms).iter().enumerate() {
                    card = card.child(usage_row(i, line, &t));
                }
            }
            if let Some(fault) = ai_fault_note(Some(ai)) {
                card = card.child(note_div("ai-fault", fault, t.warn, &t));
            }
            if kind == Body::Legacy
                && let Some(n) = ai_note_line(ai)
            {
                let el = note_div("ai-note", n.text, tone_rgba(&t, n.tone), &t);
                card = card.child(match n.login {
                    Some(which) => el
                        .cursor_pointer()
                        // ponytail: CSS `decoration-dotted`; GPUI 0.3 has only solid/wavy.
                        .underline()
                        .on_click(cx.on(login_action(&which))),
                    None => el,
                });
            }
        }
    }
    card.into_any_element()
}

// ---------------------------------------------------------------- render: picker

/// `M2.5 6.3l2.3 2.2 4.7-5` on a 12-box, stroke 2 (App.jsx:1616-1618, 1707-1709).
const TICK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" width="12" height="12"><path d="M2.5 6.3l2.3 2.2 4.7-5" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

/// `MiniCheck` (App.jsx:1605-1622).
fn mini_check(on: bool, color: Rgba, disabled: bool) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(sx(13.))
        .rounded(sx(4.))
        .border_1()
        .border_color(if on { color } else { white(0.4) })
        .when(on, |d| d.bg(color))
        .when(disabled, |d| d.opacity(0.35))
        .when(on, |d| {
            d.child(
                svg()
                    .data(TICK_SVG.as_bytes())
                    .size(sx(9.))
                    .text_color(gpui::white()),
            )
        })
}

fn picker_line(row: &PickerRow, draft: &[Pick], cx: &Cx, t: &Theme) -> impl IntoElement {
    let color = gpui::rgba(row.color);
    let toggle = div()
        .id(eid(format!("pick-{}", row.id)))
        .flex()
        .items_center()
        .gap(sx(6.))
        .rounded(sx(radius::MD))
        .px(sx(4.))
        .py(sx(2.))
        .cursor_pointer()
        .hover(|s| s.bg(white(0.10)))
        .tooltip(tooltip(pick_title(&row.name, row.on)))
        .on_click(cx.on(Action::SetPicksDraft(Some(toggle_pick(draft, &row.id)))))
        .child(mini_check(row.on, color, false))
        .child(ProviderIcon::from_id(&row.provider).size(14.))
        .child(
            div()
                .text_color(t.ink_2)
                .child(glass_text(row.name.clone(), t)),
        );
    let ticks = row.wins.iter().map(|w| {
        let sel = row.shown.contains(&w.key);
        div()
            .id(eid(format!("pick-{}-{}", row.id, w.key)))
            .flex()
            .items_center()
            .gap(sx(4.))
            .rounded(sx(radius::MD))
            .px(sx(4.))
            .py(sx(2.))
            .when(row.on, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(white(0.10)))
                    .on_click(cx.on(Action::SetPicksDraft(Some(toggle_pick_window(
                        draft, &row.id, &row.wins, &w.key,
                    )))))
            })
            .when(!row.on, |d| d.cursor_default())
            .child(mini_check(sel, color, !row.on))
            .child(
                div()
                    .text_color(if row.on { t.muted } else { t.faint })
                    .child(glass_text(w.label.clone(), t)),
            )
    });
    div()
        .flex()
        .items_center()
        .gap(sx(4.))
        .whitespace_nowrap()
        .text_size(sx(11.))
        .child(toggle)
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap(sx(2.))
                .children(ticks),
        )
}

fn save_button(draft: Vec<Pick>, dirty: bool, cx: &Cx, t: &Theme) -> impl IntoElement {
    let hover_bg = t.primary_fill(1.1);
    let mut shadows = vec![BoxShadow::new(sx(0.), sx(1.), white(0.35).into()).inset()];
    if dirty {
        // `ring-2 ring-[#3d95ff]/45`
        shadows.push(
            BoxShadow::new(sx(0.), sx(0.), gpui::rgba(0x3d95ff73).into()).spread_radius(sx(2.)),
        );
    }
    div()
        .id("pick-save")
        .ml_auto()
        .flex()
        .items_center()
        .gap(sx(4.))
        .rounded(sx(radius::PILL))
        .border_1()
        .border_color(white(0.35))
        .bg(t.primary_fill(1.0))
        .shadow(shadows)
        .px(sx(12.))
        .py(sx(4.))
        .text_size(sx(11.))
        .line_height(relative(1.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .cursor_pointer()
        .when(!dirty, |d| d.opacity(0.7))
        .hover(move |s| s.bg(hover_bg))
        .tooltip(tooltip(save_title(dirty)))
        .on_click(cx.on(Action::SavePicks(draft)))
        .child(
            svg()
                .data(TICK_SVG.as_bytes())
                .size(sx(9.))
                .text_color(gpui::white()),
        )
        .child("Save")
}

/// Keyed focus so Escape reaches the sheet without a click first.
struct PickerFocus {
    handle: FocusHandle,
    asked: Cell<bool>,
}

/// The `+` picker (tab and compact). Rendered by the app while
/// `s.sheet == Sheet::Picker`; edits go through `Action::SetPicksDraft`,
/// Save = `Action::SavePicks`, Cancel/Escape = `Action::CloseSheet`.
pub fn picker_sheet(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let t = Theme::of(app);
    let st = window.use_keyed_state("ai-picker-focus", app, |_, c| PickerFocus {
        handle: c.focus_handle(),
        asked: Cell::new(false),
    });
    let (handle, asked) = {
        let pf = st.read(app);
        (pf.handle.clone(), pf.asked.replace(true))
    };
    if !asked {
        // Focus once per open (the keyed state dies when the sheet closes).
        let h = handle.clone();
        window.defer(app, move |w, a| h.focus(w, a));
    }
    let draft = draft_of(s);
    let dirty = is_dirty(s);
    let rows = picker_rows(s, cx.now_ms);
    let d = cx.dispatch.clone();
    let cancel_ink = t.ink;
    div()
        .id("ai-picker")
        .track_focus(&handle)
        // The mini picker sits inside the tab row: a press here must not reach
        // the row, which would start a window drag and, on release, swap the
        // view (closing the sheet and dropping the draft before Save).
        .on_mouse_down(MouseButton::Left, |_, _, a| a.stop_propagation())
        .on_key_down(move |e: &KeyDownEvent, w, a| {
            if let Some(act) = picker_key_action(&e.keystroke.key) {
                a.stop_propagation();
                d(act, w, a);
            }
        })
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(sx(4.))
        .cursor_default()
        .rounded(sx(radius::SHELL))
        .border_1()
        .border_color(white(0.15))
        .bg(gpui::rgba(0x0000004d))
        .p(sx(6.))
        .when(rows.is_empty(), |el| {
            el.child(
                div()
                    .whitespace_nowrap()
                    .px(sx(4.))
                    .text_size(sx(11.))
                    .text_color(t.faint)
                    .child(glass_text(PICKER_EMPTY, &t)),
            )
        })
        .children(rows.iter().map(|r| picker_line(r, &draft, cx, &t)))
        .child(
            div()
                .mt(sx(2.))
                .flex()
                .items_center()
                .gap(sx(6.))
                .border_t_1()
                .border_color(white(0.10))
                .pt(sx(6.))
                .child(
                    div()
                        .id("pick-cancel")
                        .rounded(sx(radius::PILL))
                        .px(sx(8.))
                        .py(sx(4.))
                        .text_size(sx(11.))
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover(move |s| s.bg(white(0.10)).text_color(cancel_ink))
                        .on_click(cx.on(Action::CloseSheet))
                        .child(glass_text("Cancel", &t)),
                )
                .child(save_button(draft.clone(), dirty, cx, &t)),
        )
        .into_any_element()
}
