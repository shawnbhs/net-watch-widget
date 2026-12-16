//! nw-screen-accounts: AiAccounts two-pane panel (components/AiAccounts.jsx, 1596 lines).
//! Owner: W4-ACCTUI (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Stateless render of `&UiState`: every click goes out as an `Action`. The
//! only retained bits live in `AccountsUi`: focus handles and typing buffers
//! of the three single-line inputs (search, rename, provider filter).
//! Data rules: `nw_uilogic::accounts`; screen-only rules: `logic`.

pub mod logic;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Rgba, SharedString, StatefulInteractiveElement, Styled, Window,
    div, rgb,
};
use nw_ui_kit::{Bar, Dispatch, ProviderIcon, Theme, sx};
use nw_ui_state::{Action, Cx, Sheet, UiState};
use nw_uilogic::accounts as ac;
use nw_uilogic::commands::ADD_KEY;
use nw_uilogic::countdown::{Kind, Local, sub_countdown};
use serde_json::Value;

use logic::{Body, Edit, FaultLine, str_at};

/// Retained pieces the panel needs across frames (text inputs for search and
/// rename, their focus handles). Created once by the app.
pub struct AccountsUi {
    pub dispatch: Dispatch<Action>,
    search: Input,
    rename: Input,
    prov: Input,
}

/// One single-line input: focus + a typing buffer that runs ahead of the
/// state between frames (so fast typing never drops a key).
struct Input {
    focus: FocusHandle,
    buf: Rc<RefCell<String>>,
}

impl Input {
    fn new(app: &mut App) -> Self {
        Self {
            focus: app.focus_handle(),
            buf: Rc::default(),
        }
    }
    /// Follow the state value when it changed from outside.
    fn sync(&self, v: &str) {
        let mut b = self.buf.borrow_mut();
        if *b != v {
            *b = v.to_string();
        }
    }
}

impl AccountsUi {
    pub fn new(window: &mut Window, app: &mut App, dispatch: Dispatch<Action>) -> Self {
        let _ = window;
        Self {
            dispatch,
            search: Input::new(app),
            rename: Input::new(app),
            prov: Input::new(app),
        }
    }
}

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

fn white(a: f32) -> Rgba {
    Rgba {
        r: 1.,
        g: 1.,
        b: 1.,
        a,
    }
}

fn black(a: f32) -> Rgba {
    Rgba {
        r: 0.,
        g: 0.,
        b: 0.,
        a,
    }
}

fn alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}

fn eid(s: impl Into<String>) -> SharedString {
    SharedString::from(s.into())
}

fn on(cx: &Cx, a: Action) -> Click {
    Box::new(cx.on(a))
}

/// Click handler sending several actions in order.
fn on_all(cx: &Cx, acts: Vec<Action>) -> Click {
    let d = cx.dispatch.clone();
    Box::new(move |_, w, app| {
        for a in &acts {
            d(a.clone(), w, app);
        }
    })
}

/// Small text button (9px).
fn link(key: &str, label: &str, tone: Rgba, enabled: bool, f: Click) -> AnyElement {
    let b = div()
        .id(eid(key))
        .flex_shrink_0()
        .px(sx(4.))
        .py(sx(1.))
        .rounded(sx(4.))
        .text_size(sx(9.))
        .text_color(tone)
        .child(label.to_string());
    if enabled {
        b.cursor_pointer()
            .hover(|s| s.bg(white(0.1)))
            .on_click(f)
            .into_any_element()
    } else {
        b.opacity(0.5).into_any_element()
    }
}

/// Filled sheet button.
fn button(key: &str, label: &str, fg: Rgba, bg: Rgba, f: Click) -> AnyElement {
    div()
        .id(eid(key))
        .px(sx(7.))
        .py(sx(3.))
        .rounded(sx(5.))
        .bg(bg)
        .text_size(sx(9.5))
        .text_color(fg)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .on_click(f)
        .child(label.to_string())
        .into_any_element()
}

/// `<Busy/>`. ponytail: a static ellipsis, not the pulsing dots; swap for a
/// kit spinner when one lands.
fn busy(t: &Theme) -> AnyElement {
    div()
        .flex_shrink_0()
        .text_size(sx(9.))
        .text_color(t.muted)
        .child("…")
        .into_any_element()
}

/// Minimal single-line text field (focus, typing, backspace, Escape, Enter).
/// Adapted in spirit from gpui 0.3 `examples/input.rs` (Apache-2.0, Zed
/// Industries) but without an input handler: keys come from `on_key_down`.
/// ponytail: no IME, selection, caret moves or paste; add an
/// `EntityInputHandler` when non-Latin labels must be typed.
fn text_field(
    key: &str,
    input: &Input,
    placeholder: &str,
    t: &Theme,
    window: &Window,
    f: impl Fn(Edit, &str, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let focused = input.focus.is_focused(window);
    let value = input.buf.borrow().clone();
    let buf = input.buf.clone();
    let focus = input.focus.clone();
    let text = if value.is_empty() {
        div()
            .min_w_0()
            .text_color(t.faint)
            .truncate()
            .child(placeholder.to_string())
    } else {
        div()
            .min_w_0()
            .text_color(t.ink)
            .truncate()
            .child(value.clone())
    };
    let caret = div().flex_shrink_0().w(sx(1.)).h(sx(11.)).bg(t.accent);
    let field = div()
        .id(eid(key))
        .track_focus(&input.focus)
        .on_click(move |_, w, app| focus.focus(w, app))
        .on_key_down(move |e: &KeyDownEvent, w, app| {
            let k = &e.keystroke;
            let m = k.modifiers;
            let command = (m.control && !m.alt) || m.platform;
            let cur = buf.borrow().clone();
            let ed = logic::edit(&cur, &k.key, k.key_char.as_deref(), command);
            if ed == Edit::Ignored {
                return;
            }
            if let Edit::Set(s) = &ed {
                *buf.borrow_mut() = s.clone();
            }
            app.stop_propagation();
            let now = buf.borrow().clone();
            f(ed, &now, w, app);
            w.refresh();
        })
        .flex()
        .items_center()
        .min_w_0()
        .h(sx(18.))
        .px(sx(5.))
        .rounded(sx(5.))
        .bg(white(0.08))
        .border_1()
        .border_color(if focused {
            alpha(t.accent, 0.7)
        } else {
            t.edge_soft
        })
        .text_size(sx(10.))
        .overflow_hidden()
        .cursor_text();
    match (focused, value.is_empty()) {
        // Caret before the placeholder, after typed text.
        (true, true) => field.child(caret).child(text),
        (true, false) => field.child(text).child(caret),
        _ => field.child(text),
    }
}

// ------------------------------------------------------------------ roster

struct View<'a> {
    s: &'a UiState,
    ui: &'a AccountsUi,
    cx: &'a Cx,
    t: Theme,
    all: &'a [Value],
    providers: &'a [Value],
}

fn roster(v: &View, window: &Window, shown: &[&Value], sel: Option<&str>) -> AnyElement {
    let (s, t, cx) = (v.s, &v.t, v.cx);
    v.ui.search.sync(&s.account_query);
    let d = cx.dispatch.clone();
    let search = text_field(
        "acct-search",
        &v.ui.search,
        "Search…",
        t,
        window,
        move |ed, now, w, app| match ed {
            Edit::Set(_) => d(Action::SetAccountQuery(now.to_string()), w, app),
            // Escape clears the query first (:1460).
            Edit::Escape if !now.is_empty() => d(Action::SetAccountQuery(String::new()), w, app),
            _ => {}
        },
    )
    .flex_1();
    let add_busy = s.cmds.is_busy(ADD_KEY);
    let plus = div()
        .id("acct-add")
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .size(sx(18.))
        .rounded(sx(5.))
        .border_1()
        .border_color(t.edge_soft)
        .bg(white(0.08))
        .text_size(sx(12.))
        .text_color(t.ink)
        .child("+");
    let plus = if add_busy {
        plus.opacity(0.5).into_any_element()
    } else {
        plus.cursor_pointer()
            .hover(|x| x.bg(white(0.2)))
            .on_click(cx.on(Action::OpenSheet(Sheet::AddProvider)))
            .into_any_element()
    };
    let head = div()
        .flex()
        .gap(sx(4.))
        .items_center()
        .child(search)
        .child(plus);

    let list: AnyElement = if v.all.is_empty() {
        div()
            .text_size(sx(9.5))
            .text_color(t.faint)
            .child("No accounts yet — add one with +")
            .into_any_element()
    } else if shown.is_empty() {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(sx(2.))
            .text_size(sx(9.5))
            .text_color(t.faint)
            .child(
                div()
                    .truncate()
                    .child(format!("Nothing matches “{}”", s.account_query.trim())),
            )
            .child(link(
                "acct-clear",
                "clear",
                t.accent,
                true,
                on(cx, Action::SetAccountQuery(String::new())),
            ))
            .into_any_element()
    } else {
        let rows = shown.iter().map(|a| row(v, a, sel)).collect::<Vec<_>>();
        div()
            .id("acct-list")
            .flex()
            .flex_col()
            .gap(sx(1.))
            // ponytail: max 4 rows then a plain scroll, no FadeScroll edges.
            .max_h(sx(ac::VISIBLE_ACCOUNT_ROWS as f32 * 27.))
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .gap(sx(4.))
        .w(sx(118.))
        .flex_shrink_0()
        .child(head)
        .child(list)
        .into_any_element()
}

fn row(v: &View, a: &Value, sel: Option<&str>) -> AnyElement {
    let t = &v.t;
    let aid = str_at(a, "id");
    let planned = ac::is_planned(Some(a), v.providers);
    let fault = ac::classify(Some(a), planned);
    let chip = ac::status_chip(Some(a), planned, fault.as_ref());
    let right = if v.s.cmds.is_busy(aid) {
        busy(t)
    } else {
        div()
            .flex_shrink_0()
            .max_w(sx(52.))
            .truncate()
            .text_size(sx(9.))
            .text_color(rgb(chip.tone.color()))
            .child(chip.text)
            .into_any_element()
    };
    let r = div()
        .id(eid(format!("acct-row-{aid}")))
        .flex()
        .items_center()
        .gap(sx(4.))
        .px(sx(4.))
        .py(sx(2.))
        .rounded(sx(5.));
    let r = if sel == Some(aid) {
        r.bg(white(0.14))
    } else {
        r
    };
    r.cursor_pointer()
        .hover(|x| x.bg(white(0.08)))
        .on_click(v.cx.on(Action::SelectAccount(Some(aid.to_string()))))
        .child(
            ProviderIcon::from_id(str_at(a, "provider"))
                .size(12.)
                .muted(planned),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(sx(10.))
                        .text_color(t.ink_2)
                        .child(logic::display_name(a, v.providers)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(sx(9.))
                        .text_color(t.faint)
                        .child(logic::prov_name(a, v.providers)),
                ),
        )
        .child(right)
        .into_any_element()
}

// ------------------------------------------------------------------ detail

fn detail(v: &View, window: &mut Window, app: &mut App, a: Option<&Value>) -> AnyElement {
    let (s, t, cx) = (v.s, &v.t, v.cx);
    let col = div().flex().flex_col().gap(sx(4.)).flex_1().min_w_0();
    let Some(a) = a else {
        return col
            .child(div().text_size(sx(10.)).text_color(t.faint).child(
                "No accounts in the vault yet. Use the + button above the roster to add one, then sign in — each account keeps its own credential, so adding a second does not evict the first.",
            ))
            .into_any_element();
    };
    let aid = str_at(a, "id").to_string();
    let planned = ac::is_planned(Some(a), v.providers);
    let fault = ac::classify(Some(a), planned);
    let busy_now = s.cmds.is_busy(&aid);
    let name = logic::prov_name(a, v.providers);
    let shown_name = logic::display_name(a, v.providers);
    let open_rename = Action::OpenSheet(Sheet::Rename {
        id: aid.clone(),
        draft: shown_name.clone(),
    });

    // Header: icon, name (or the rename field), busy, refresh, Rename, Remove.
    let title: AnyElement = match &s.sheet {
        Sheet::Rename { id, draft } if *id == aid => {
            v.ui.rename.sync(draft);
            if !v.ui.rename.focus.is_focused(window) {
                v.ui.rename.focus.focus(window, app);
            }
            let d = cx.dispatch.clone();
            let (rid, orig) = (aid.clone(), str_at(a, "label").to_string());
            text_field(
                "acct-rename",
                &v.ui.rename,
                "Account name",
                t,
                window,
                move |ed, now, w, app| match ed {
                    Edit::Set(_) => d(
                        Action::OpenSheet(Sheet::Rename {
                            id: rid.clone(),
                            draft: now.to_string(),
                        }),
                        w,
                        app,
                    ),
                    Edit::Enter => {
                        for act in logic::rename_actions(&rid, &orig, now) {
                            d(act, w, app);
                        }
                    }
                    Edit::Escape => d(Action::CloseSheet, w, app),
                    Edit::Ignored => {}
                },
            )
            .flex_1()
            .into_any_element()
        }
        _ => {
            let n = div()
                .id("acct-name")
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(sx(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.ink)
                .cursor_pointer()
                .on_click(cx.on(open_rename.clone()))
                .child(shown_name.clone());
            if busy_now {
                n.opacity(0.6).into_any_element()
            } else {
                n.into_any_element()
            }
        }
    };
    let mut head = div()
        .flex()
        .items_center()
        .gap(sx(3.))
        .child(
            ProviderIcon::from_id(str_at(a, "provider"))
                .size(13.)
                .muted(planned),
        )
        .child(title);
    if busy_now {
        head = head.child(busy(t));
    }
    head = head
        .child(link(
            "acct-refresh",
            "↻",
            t.muted,
            !busy_now,
            on(cx, logic::refresh_action(&aid)),
        ))
        .child(link(
            "acct-rename-btn",
            "Rename",
            t.muted,
            !busy_now,
            on(cx, open_rename),
        ))
        .child(link(
            "acct-remove-btn",
            "Remove",
            t.muted,
            !busy_now,
            on(
                cx,
                Action::OpenSheet(Sheet::RemoveConfirm { id: aid.clone() }),
            ),
        ));

    let mut col = col.child(head);

    if matches!(&s.sheet, Sheet::RemoveConfirm { id } if *id == aid) {
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(sx(4.))
                .p(sx(6.))
                .rounded(sx(6.))
                .bg(alpha(t.bad, 0.08))
                .border_1()
                .border_color(alpha(t.bad, 0.3))
                .child(
                    div()
                        .text_size(sx(9.5))
                        .text_color(t.ink_2)
                        .child(logic::remove_prompt(&shown_name)),
                )
                .child(
                    div()
                        .flex()
                        .gap(sx(4.))
                        .child(button(
                            "acct-rm-yes",
                            "Remove permanently",
                            t.bad,
                            alpha(t.bad, 0.2),
                            on_all(cx, vec![logic::remove_action(&aid), Action::CloseSheet]),
                        ))
                        .child(button(
                            "acct-rm-no",
                            "Cancel",
                            t.ink_2,
                            white(0.1),
                            on(cx, Action::CloseSheet),
                        )),
                ),
        );
    }

    // Sub line: provider · expiry, then the plan countdown.
    let expiry = ac::expiry_label(a.get("expires_at"), cx.now_ms);
    let sub = if expiry.is_empty() {
        name
    } else {
        format!("{name} · {expiry}")
    };
    col = col.child(
        div()
            .truncate()
            .text_size(sx(9.))
            .text_color(t.faint)
            .child(sub),
    );
    // ponytail: countdown in UTC; pass the OS offset once UiState carries it.
    let cd = sub_countdown(a.get("subscription"), cx.now_ms, Local::UTC);
    if cd.kind != Kind::Unknown {
        let tone = logic::tier_rgb(cd.tier).map(rgb).unwrap_or(t.ink_2);
        col = col.child(
            div()
                .truncate()
                .text_size(sx(9.))
                .text_color(tone)
                .child(logic::countdown_text(&cd)),
        );
    }

    col = match logic::body(a, planned, fault.as_ref(), cx.now_ms) {
        Body::Planned => col.child(
            div()
                .text_size(sx(10.))
                .text_color(t.muted)
                .child(logic::PLANNED_TEXT),
        ),
        Body::Empty(text) => col.child(div().text_size(sx(9.5)).text_color(t.faint).child(text)),
        Body::Rows(rows) => {
            let dim = ac::quota_dim(Some(a));
            let list = div()
                .flex()
                .flex_col()
                .gap(sx(3.))
                .children(rows.into_iter().map(|r| quota_row(t, &aid, r, dim)));
            col.child(if dim { list.opacity(0.55) } else { list })
        }
    };

    if let Some(f) = logic::fault_line(fault.as_ref()) {
        col = col.child(match f {
            FaultLine::SignIn(text) => div()
                .id("acct-signin")
                .text_size(sx(9.5))
                .text_color(t.warn)
                .cursor_pointer()
                .hover(|x| x.opacity(0.8))
                .on_click(cx.on(logic::sign_in_again(a)))
                .child(text)
                .into_any_element(),
            FaultLine::Muted(text) => div()
                .text_size(sx(9.5))
                .text_color(t.muted)
                .child(text)
                .into_any_element(),
            FaultLine::Bad(text) => div()
                .text_size(sx(9.5))
                .text_color(t.bad)
                .child(text)
                .into_any_element(),
        });
    }
    col.into_any_element()
}

fn quota_row(t: &Theme, aid: &str, r: ac::QuotaRow, dim: bool) -> AnyElement {
    let tone = if dim { t.muted } else { t.pct_tone(r.pct) };
    div()
        .flex()
        .items_center()
        .gap(sx(5.))
        .child(
            div()
                .w(sx(44.))
                .flex_shrink_0()
                .truncate()
                .text_size(sx(10.))
                .text_color(t.ink_2)
                .child(r.label.clone()),
        )
        .child(
            div()
                .w(sx(28.))
                .flex_shrink_0()
                .text_size(sx(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tone)
                .child(logic::pct_text(r.pct)),
        )
        .child(div().w(sx(44.)).flex_shrink_0().child(
            Bar::new(eid(format!("acct-bar-{aid}-{}", r.key)), r.pct).tone(t.bar_fill_for(r.pct)),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(sx(9.5))
                .text_color(t.faint)
                .child(logic::reset_text(&r.reset)),
        )
        .into_any_element()
}

// ------------------------------------------------------------------ sheets

fn sheet_box(t: &Theme, bg: Rgba) -> Div {
    div()
        .absolute()
        .top(sx(0.))
        .left(sx(8.))
        .right(sx(8.))
        .flex()
        .flex_col()
        .gap(sx(4.))
        .p(sx(6.))
        .rounded(sx(8.))
        .bg(bg)
        .border_1()
        .border_color(t.edge_soft)
}

fn add_sheet(v: &View, window: &mut Window, app: &mut App) -> AnyElement {
    let (s, t, cx) = (v.s, &v.t, v.cx);
    let prov = &v.ui.prov;
    if !prov.focus.is_focused(window) {
        prov.focus.focus(window, app);
    }
    let q = prov.buf.clone();
    let d = cx.dispatch.clone();
    let field = text_field(
        "acct-prov-search",
        prov,
        "Find a provider…",
        t,
        window,
        move |ed, now, w, app| {
            // Escape clears first, then closes.
            if ed == Edit::Escape {
                if now.is_empty() {
                    d(Action::CloseSheet, w, app);
                } else {
                    q.borrow_mut().clear();
                }
            }
        },
    )
    .flex_1();
    let head = div()
        .flex()
        .items_center()
        .gap(sx(4.))
        .child(field)
        .child(link(
            "acct-prov-close",
            "✕",
            t.muted,
            true,
            on(cx, Action::CloseSheet),
        ));
    let mut b = sheet_box(t, black(0.85)).child(head);
    if s.sc.ai_providers.is_null() {
        b = b.child(
            div()
                .text_size(sx(9.))
                .text_color(t.faint)
                .child("Loading providers… showing the built-in list meanwhile."),
        );
    }
    let query = prov.buf.borrow().clone();
    let shown = logic::filter_providers(v.providers, &query);
    if shown.is_empty() {
        let q = prov.buf.clone();
        b = b.child(
            div()
                .flex()
                .items_center()
                .gap(sx(4.))
                .text_size(sx(9.5))
                .text_color(t.faint)
                .child(format!("No provider matches “{}”", query.trim()))
                .child(link(
                    "acct-prov-clear",
                    "clear",
                    t.accent,
                    true,
                    Box::new(move |_, w, _| {
                        q.borrow_mut().clear();
                        w.refresh();
                    }),
                )),
        );
    }
    let add_busy = s.cmds.is_busy(ADD_KEY);
    let rows = shown
        .into_iter()
        .map(|p| {
            let pid = str_at(p, "id");
            let pr = logic::provider_row(p);
            let r = div()
                .id(eid(format!("acct-prov-{pid}")))
                .flex()
                .items_center()
                .gap(sx(5.))
                .px(sx(4.))
                .py(sx(2.))
                .rounded(sx(5.))
                .child(ProviderIcon::from_id(pid).size(12.).muted(!pr.live))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(sx(10.))
                        .text_color(if pr.live { t.ink } else { t.muted })
                        .child(str_at(p, "name").to_string()),
                )
                .children(pr.chip.map(|c| {
                    div()
                        .flex_shrink_0()
                        .text_size(sx(8.5))
                        .text_color(t.faint)
                        .child(c)
                }));
            if pr.live && !add_busy {
                r.cursor_pointer()
                    .hover(|x| x.bg(white(0.1)))
                    .on_click(cx.on(Action::OpenSheet(Sheet::SignInWarning {
                        provider: pid.to_string(),
                        account_id: None,
                    })))
                    .into_any_element()
            } else {
                r.opacity(0.7).into_any_element()
            }
        })
        .collect::<Vec<_>>();
    b.child(
        div()
            .id("acct-prov-list")
            .flex()
            .flex_col()
            .max_h(sx(5. * 20.))
            .overflow_y_scroll()
            .children(rows),
    )
    .into_any_element()
}

fn signin_sheet(v: &View, provider: &str, account_id: Option<&str>) -> AnyElement {
    let (t, cx) = (&v.t, v.cx);
    let name = ac::provider_name(v.providers, Some(provider));
    sheet_box(t, black(0.88))
        .child(
            div()
                .text_size(sx(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.ink)
                .child("Your web browser decides which account you sign in as here, not this app."),
        )
        .child(
            div()
                .text_size(sx(9.5))
                .text_color(t.ink_2)
                .child(logic::signin_detail(&name)),
        )
        .child(
            div()
                .flex()
                .gap(sx(4.))
                .child(button(
                    "acct-signin-go",
                    "My browser is ready — continue",
                    rgb(0xffffff),
                    t.primary_bottom,
                    on_all(
                        cx,
                        vec![
                            logic::signin_confirm(provider, &name, account_id),
                            Action::CloseSheet,
                        ],
                    ),
                ))
                .child(button(
                    "acct-signin-no",
                    "Cancel",
                    t.ink_2,
                    white(0.1),
                    on(cx, Action::CloseSheet),
                )),
        )
        .into_any_element()
}

// ------------------------------------------------------------------ panel

/// The whole AiAccounts body (list + search, detail, sheets inline).
pub fn accounts(
    s: &UiState,
    ui: &AccountsUi,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let all = ac::accounts_of(Some(&s.sc.ai));
    let providers = ac::providers_of(Some(&s.sc.ai_providers));
    let v = View {
        s,
        ui,
        cx,
        t: Theme::of(app),
        all: &all,
        providers: &providers,
    };
    let t = &v.t;
    let shown = logic::filter_accounts(&all, &providers, &s.account_query);
    // Rename / remove sheets pin the detail to their account.
    let pinned = match &s.sheet {
        Sheet::Rename { id, .. } | Sheet::RemoveConfirm { id } => Some(id.as_str()),
        _ => None,
    };
    let sel = logic::pick_selected(&all, &shown, pinned.or(s.selected_account.as_deref()));
    let sel_row = sel.map(|a| str_at(a, "id"));
    if !matches!(s.sheet, Sheet::AddProvider) {
        ui.prov.buf.borrow_mut().clear();
    }

    let panes = div()
        .flex()
        .gap(sx(8.))
        .child(roster(&v, window, &shown, sel_row))
        .child(div().w(sx(1.)).flex_shrink_0().bg(white(0.15)))
        .child(detail(&v, window, app, sel));

    let mut root = div()
        .relative()
        .flex()
        .flex_col()
        .gap(sx(4.))
        .px(sx(12.))
        .child(panes);

    if s.cmds.is_busy(ADD_KEY) {
        root = root.child(
            div()
                .flex()
                .items_center()
                .gap(sx(4.))
                .text_size(sx(9.5))
                .text_color(t.faint)
                .child(busy(t))
                .child(logic::add_pending_text(s.cmds.stage.as_deref())),
        );
    }
    if let Some(n) = &s.cmds.notice {
        root = root.child(
            div()
                .text_size(sx(9.5))
                .text_color(if n.bad { t.bad } else { t.muted })
                .opacity(if n.fading { 0.4 } else { 1. })
                .child(n.text.clone()),
        );
    }
    let sheet = match &s.sheet {
        Sheet::AddProvider => Some(add_sheet(&v, window, app)),
        Sheet::SignInWarning {
            provider,
            account_id,
        } => Some(signin_sheet(&v, provider, account_id.as_deref())),
        _ => None,
    };
    root.children(sheet).into_any_element()
}
