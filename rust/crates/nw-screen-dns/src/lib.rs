//! nw-screen-dns: the DNS sheet and its one-row summary. Owner: T5.
//!
//! Layout only. Words and enabled/disabled decisions live in [`logic`].
//! Expanders are `UiState.flags` (`dns.*`), so the shell keeps them.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, ParentElement, Rgba, SharedString, Styled,
    Window, div, prelude::*,
};
use nw_ui_kit::theme::{radius, size, space, tabular, white};
use nw_ui_kit::{
    Card, CardHead, FadeScroll, FooterGlyph, IconButton, Pill, PrimaryButton, SectionGlyph,
    Surface, Theme, sx, tooltip,
};
use nw_ui_state::{Action, Cx, Sheet, UiState};
use serde_json::{Value, json};

mod field;
#[doc(hidden)]
pub mod fixtures;
pub mod logic;

use field::{Input, Run, text_field};
use logic::{Resolver, Tone, View};

/// Set after the first system change is asked for, to drop the admin note.
const ASKED: &str = "dns.asked";

/// Text inputs of the DNS sheet (custom DNS, site check, site rule).
pub struct DnsUi {
    site: Input,
    name: Input,
    servers: Input,
    domain: Input,
    /// Resolver picked for the next site rule.
    rule_id: Rc<RefCell<String>>,
}

impl DnsUi {
    pub fn new(
        _window: &mut Window,
        app: &mut App,
        _dispatch: nw_ui_kit::Dispatch<Action>,
    ) -> Self {
        Self {
            site: Input::new(app),
            name: Input::new(app),
            servers: Input::new(app),
            domain: Input::new(app),
            rule_id: Rc::default(),
        }
    }
}

/// Same fill as every other card: solid when frost is off or while moving.
fn card(s: &UiState, id: &'static str) -> Card {
    Card::new(id).surface(if !s.frost() {
        Surface::Solo
    } else if s.flat() {
        Surface::Flat
    } else {
        Surface::Rest
    })
}

fn run(cx: &Cx, actions: Vec<Action>) -> Run {
    let cx = cx.clone();
    Rc::new(move |w, app| {
        for a in &actions {
            cx.act(a.clone(), w, app);
        }
    })
}

fn cmd(name: &str, fields: Value) -> Vec<Action> {
    vec![Action::cmd(name, fields)]
}

/// A command that makes the system ask for admin permission.
fn change(name: &str, fields: Value) -> Vec<Action> {
    vec![
        Action::SetFlag(ASKED.into(), true),
        Action::cmd(name, fields),
    ]
}

fn id(s: impl Into<String>) -> SharedString {
    s.into().into()
}

fn tone(t: &Theme, v: Tone) -> Rgba {
    match v {
        Tone::Good => t.good,
        Tone::Warn => t.warn,
        Tone::Bad => t.bad,
        Tone::Plain => t.ink_2,
    }
}

/// A kit pill, or its dimmed twin that says why on hover.
/// ponytail: the kit `Pill` has no disabled state; drop this when it does.
fn pill(
    key: impl Into<String>,
    label: impl Into<SharedString>,
    blocked: Option<&'static str>,
    t: &Theme,
    on: Run,
) -> AnyElement {
    let (key, label) = (id(key), label.into());
    match blocked {
        None => Pill::new(key, label)
            .on_click(move |_, w, app| on(w, app))
            .into_any_element(),
        Some(why) => div()
            .id(key)
            .flex_shrink_0()
            .rounded(sx(radius::PILL))
            .border_1()
            .border_color(t.edge_soft)
            .px(sx(10.))
            .py(sx(4.))
            .text_size(sx(size::PILL))
            .line_height(gpui::relative(1.5))
            .text_color(t.faint)
            .tooltip(tooltip(why))
            .child(label)
            .into_any_element(),
    }
}

fn line(text: impl Into<SharedString>, colour: Rgba) -> Div {
    div()
        .px(sx(space::CARD_X))
        .pb(sx(4.))
        .text_size(sx(size::ROW_LABEL))
        .text_color(colour)
        .child(text.into())
}

fn bar() -> Div {
    div()
        .flex()
        .items_center()
        .gap(sx(6.))
        .px(sx(space::CARD_X))
        .pb(sx(6.))
}

/// Label left (truncates), value or control right.
fn pair_line(label: impl Into<SharedString>, t: &Theme, right: impl IntoElement) -> Div {
    bar()
        .pb(sx(4.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.ink_2)
                .child(label.into()),
        )
        .child(right)
}

/// Collapsible section header. `default` applies until the user clicks.
fn section(
    s: &UiState,
    cx: &Cx,
    key: &'static str,
    label: &'static str,
    default: bool,
    t: &Theme,
) -> (bool, AnyElement) {
    let open = s.flags.get(key).copied().unwrap_or(default);
    let head = div()
        .id(key)
        .flex()
        .items_center()
        .justify_between()
        .px(sx(space::CARD_X))
        .py(sx(6.))
        .cursor_pointer()
        .hover(|d| d.bg(white(0.08)))
        .on_click(cx.on(Action::SetFlag(key.into(), !open)))
        .child(div().font_weight(FontWeight::MEDIUM).child(label))
        .child(
            div()
                .text_size(sx(size::PILL))
                .text_color(t.muted)
                .child(if open { "Hide" } else { "Show" }),
        )
        .into_any_element();
    (open, head)
}

fn close(cx: &Cx) -> IconButton {
    IconButton::new("dns-close", FooterGlyph::Close, "Close").on_click(cx.on(Action::CloseSheet))
}

/// Current DNS, the two ways back, and anything the user must read now.
fn header(v: &View, s: &UiState, cx: &Cx, t: &Theme) -> Card {
    let mut c = card(s, "dns-now")
        .pb(sx(4.))
        .child(
            CardHead::new("DNS")
                .icon(SectionGlyph::Globe)
                .right(close(cx)),
        )
        .child(
            div()
                .px(sx(space::CARD_X))
                .pb(sx(6.))
                .child(
                    div()
                        .truncate()
                        .text_size(sx(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(v.current_name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .font_features(tabular())
                        .text_size(sx(size::ROW_LABEL))
                        .text_color(t.muted)
                        .child(v.current_servers.clone()),
                ),
        )
        .child(
            bar()
                .child(pill(
                    "dns-auto",
                    "Automatic",
                    v.auto_blocked(),
                    t,
                    run(cx, change("dns_auto", Value::Null)),
                ))
                .child(pill(
                    "dns-previous",
                    "Previous",
                    v.previous_blocked(),
                    t,
                    run(cx, change("dns_previous", Value::Null)),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(sx(size::PILL))
                        .text_color(t.muted)
                        .child(match &v.previous {
                            Some(p) => format!("Previous is {p}"),
                            None => "No earlier DNS saved yet".into(),
                        }),
                ),
        );
    if let Some(busy) = v.busy {
        c = c.child(line(busy, t.accent));
    }
    if let Some((kind, text)) = &v.notice {
        c = c.child(line(text.clone(), tone(t, *kind)));
    }
    if v.vpn {
        c = c.child(line("A VPN is on. It may use its own DNS.", t.warn));
    }
    if let Some((rid, name)) = v.suggest.clone().filter(|(rid, _)| *rid != v.current_id) {
        let button = pill(
            "dns-suggest",
            "Use it",
            v.busy,
            t,
            run(cx, change("dns_apply", json!({ "id": rid }))),
        );
        c = c.child(pair_line(format!("Use {name} on this network?"), t, button));
    }
    if !s.flag(ASKED) {
        c = c.child(line("Changing DNS asks for admin permission.", t.muted));
    }
    c
}

fn resolver_row(v: &View, r: &Resolver, cx: &Cx, t: &Theme) -> Div {
    let active = r.id == v.current_id;
    let can_apply = !active && v.busy.is_none();
    let detail = if r.unblock {
        format!("Unblock · {}", r.servers)
    } else {
        r.servers.clone()
    };
    let go = run(cx, change("dns_apply", json!({ "id": r.id })));
    // The row truncates; hovering gives the full values.
    let full = format!("{}: {}", r.name, r.servers);
    let speed_tone = match r.loss {
        Some(l) if l >= 100 => t.bad,
        Some(l) if l > 0 => t.warn,
        _ => t.ink_2,
    };
    let status = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_end()
        .text_size(sx(size::PILL))
        .font_features(tabular())
        .when(active, |d| {
            d.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.accent)
                    .child("Active"),
            )
        })
        .child(div().text_color(speed_tone).child(r.speed()));
    let main = div()
        .id(id(format!("dns-r-{}", r.id)))
        .tooltip(tooltip(full))
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(sx(space::GAP))
        .px(sx(6.))
        .py(sx(2.))
        .rounded(sx(radius::MD))
        .border_1()
        .border_color(if active { t.accent } else { white(0.0) })
        .when(can_apply, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(white(0.12)))
                .on_click(move |_, w, app| go(w, app))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(r.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .font_features(tabular())
                        .text_size(sx(size::PILL))
                        .text_color(t.ink_2)
                        .child(detail),
                ),
        )
        .child(status);
    let mut row = div().flex().items_center().gap(sx(4.)).child(main);
    if r.custom {
        row = row.child(pill(
            format!("dns-rm-{}", r.id),
            "Remove",
            v.busy,
            t,
            run(cx, cmd("dns_remove", json!({ "id": r.id }))),
        ));
    }
    row
}

/// The main action: one click on a row applies it.
fn resolvers(v: &View, s: &UiState, ui: &DnsUi, cx: &Cx, window: &Window, t: &Theme) -> Card {
    let test = pill(
        "dns-bench",
        "Test speed",
        v.busy,
        t,
        run(cx, cmd("dns_bench", Value::Null)),
    );
    // An open section takes room from the list, so the sheet stays one height.
    let tall = ["dns.add", "dns.site", "dns.rules", "dns.net"]
        .iter()
        .all(|f| !s.flag(f))
        && v.site.is_none()
        && v.diagnosis.is_none();
    let mut list = FadeScroll::new("dns-list", if tall { 246. } else { 166. });
    list.extend(
        v.resolvers
            .iter()
            .map(|r| resolver_row(v, r, cx, t).into_any_element()),
    );
    let (open, head) = section(s, cx, "dns.add", "Add custom DNS", false, t);
    let mut c = card(s, "dns-resolvers")
        .pb(sx(4.))
        .child(CardHead::new("Resolvers").right(test))
        // The list keeps its own scrollbar gutter on the right.
        .child(div().pl(sx(6.)).pr(sx(2.)).child(list))
        .child(head);
    if open {
        c = c.children(add_form(v, ui, cx, window, t));
    }
    c
}

fn add_form(v: &View, ui: &DnsUi, cx: &Cx, window: &Window, t: &Theme) -> Vec<AnyElement> {
    let (name, servers) = (ui.name.value(), ui.servers.value());
    let parsed = logic::server_list(&servers);
    let blocked = v.busy.or((name.trim().is_empty() || parsed.is_none())
        .then_some("Enter a name and one or two IP addresses"));
    let (n, sv, c2) = (ui.name.clone(), ui.servers.clone(), cx.clone());
    let busy = v.busy.is_some();
    // Reads the inputs at submit time, so keys typed since the frame count.
    let submit: Run = Rc::new(move |w, app| {
        let name = n.value().trim().to_string();
        let Some(servers) = logic::server_list(&sv.value()) else {
            return;
        };
        if busy || name.is_empty() {
            return;
        }
        let fields = json!({"name": name, "servers": servers.join(",")});
        c2.act(Action::cmd("dns_add", fields), w, app);
        n.set("");
        sv.set("");
    });
    let mut out = vec![
        bar()
            .child(text_field(
                "dns-name",
                &ui.name,
                "Name",
                t,
                window,
                submit.clone(),
            ))
            .into_any_element(),
        bar()
            .child(text_field(
                "dns-servers",
                &ui.servers,
                "Servers, e.g. 9.9.9.9",
                t,
                window,
                submit.clone(),
            ))
            .child(pill("dns-add", "Add", blocked, t, submit))
            .into_any_element(),
    ];
    if !servers.is_empty() && parsed.is_none() {
        out.push(line("Enter one or two IP addresses.", t.warn).into_any_element());
    }
    out
}

fn site_check(v: &View, ui: &DnsUi, cx: &Cx, window: &Window, t: &Theme) -> Vec<AnyElement> {
    let typed = ui.site.value();
    let valid = logic::host(&typed);
    let (input, c2, busy) = (ui.site.clone(), cx.clone(), v.busy.is_some());
    let check: Run = Rc::new(move |w, app| {
        if let Some(host) = logic::host(&input.value()).filter(|_| !busy) {
            c2.act(Action::cmd("dns_site", json!({ "host": host })), w, app);
        }
    });
    let (input, c2) = (ui.site.clone(), cx.clone());
    let diagnose: Run = Rc::new(move |w, app| {
        let fields = logic::host(&input.value()).map_or(json!({}), |h| json!({ "host": h }));
        c2.act(Action::cmd("dns_diagnose", fields), w, app);
    });
    let blocked = v.busy.or(valid
        .is_none()
        .then_some("Enter a site, for example github.com"));
    let mut out = vec![
        bar()
            .child(text_field(
                "dns-site",
                &ui.site,
                "e.g. github.com",
                t,
                window,
                check.clone(),
            ))
            .child(pill("dns-check", "Check", blocked, t, check))
            .child(pill("dns-diagnose", "Diagnose", v.busy, t, diagnose))
            .into_any_element(),
    ];
    if !typed.is_empty() && valid.is_none() {
        out.push(line("That is not a site name.", t.warn).into_any_element());
    }
    if let Some(d) = &v.diagnosis {
        out.push(
            line(d.title.clone(), if d.healthy { t.good } else { t.warn })
                .font_weight(FontWeight::SEMIBOLD)
                .into_any_element(),
        );
        for (i, (name, ok)) in d.steps.iter().enumerate() {
            let right = div()
                .flex_shrink_0()
                .text_color(if *ok { t.good } else { t.bad })
                .child(if *ok { "OK" } else { "Failed" });
            out.push(pair_line(format!("{}. {name}", i + 1), t, right).into_any_element());
        }
    }
    if let Some(site) = &v.site {
        out.push(line(format!("{}: {}", site.host, site.progress), t.muted).into_any_element());
        for (name, result, kind) in &site.rows {
            let right = div()
                .flex_shrink_0()
                .text_color(tone(t, *kind))
                .child(result.clone());
            out.push(pair_line(name.clone(), t, right).into_any_element());
        }
    }
    out
}

fn site_rules(v: &View, ui: &DnsUi, cx: &Cx, window: &Window, t: &Theme) -> Vec<AnyElement> {
    if !v.can_rules {
        let words = "Site rules are not available on this system.";
        return vec![line(words, t.muted).into_any_element()];
    }
    let mut out = Vec::new();
    for (domain, name) in &v.rules {
        let remove = pill(
            format!("dns-unrule-{domain}"),
            "Remove",
            v.busy,
            t,
            run(cx, change("dns_rule_remove", json!({ "domain": domain }))),
        );
        out.push(pair_line(format!("{domain} uses {name}"), t, remove).into_any_element());
    }
    let picked = v
        .resolver(&ui.rule_id.borrow())
        .or_else(|| v.resolver(&v.current_id))
        .or_else(|| v.resolvers.first())
        .map(|r| r.id.clone());
    let Some(picked) = picked else {
        return out;
    };
    let (input, c2, rid) = (ui.domain.clone(), cx.clone(), picked.clone());
    let busy = v.busy.is_some();
    let add: Run = Rc::new(move |w, app| {
        let Some(domain) = logic::host(&input.value()).filter(|_| !busy) else {
            return;
        };
        for a in change("dns_rule_add", json!({"domain": domain, "id": rid})) {
            c2.act(a, w, app);
        }
        input.set("");
    });
    let typed = ui.domain.value();
    let valid = logic::host(&typed).is_some();
    let blocked = v
        .busy
        .or((!valid).then_some("Enter a domain, for example openai.com"));
    out.push(
        bar()
            .child(text_field(
                "dns-domain",
                &ui.domain,
                "e.g. openai.com",
                t,
                window,
                add.clone(),
            ))
            .child(pill("dns-rule-add", "Add rule", blocked, t, add))
            .into_any_element(),
    );
    if !typed.is_empty() && !valid {
        out.push(line("That is not a domain.", t.warn).into_any_element());
    }
    out.push(line("The new rule uses:", t.muted).into_any_element());
    let choices = v.resolvers.iter().map(|r| {
        let (slot, rid) = (ui.rule_id.clone(), r.id.clone());
        let on = r.id == picked;
        div()
            .id(id(format!("dns-pick-{}", r.id)))
            .max_w_full()
            .truncate()
            .px(sx(8.))
            .py(sx(3.))
            .rounded(sx(radius::PILL))
            .border_1()
            .border_color(if on { t.accent } else { t.edge_soft })
            .text_size(sx(size::PILL))
            .text_color(if on { t.ink } else { t.muted })
            .cursor_pointer()
            .on_click(move |_, w, _| {
                *slot.borrow_mut() = rid.clone();
                w.refresh();
            })
            .child(r.name.clone())
    });
    out.push(bar().flex_wrap().children(choices).into_any_element());
    out
}

fn network(v: &View, cx: &Cx, t: &Theme) -> Vec<AnyElement> {
    let saved = v
        .profile
        .as_ref()
        .map(|p| v.resolver(p).map_or_else(|| p.clone(), |r| r.name.clone()));
    let (words, button) = match saved {
        Some(name) => (
            format!("{}: {name} saved", v.network_name),
            pill(
                "dns-forget",
                "Forget",
                v.busy,
                t,
                run(cx, cmd("dns_profile_set", json!({ "id": null }))),
            ),
        ),
        None => {
            let unknown = v
                .resolver(&v.current_id)
                .is_none()
                .then_some("Pick a resolver from the list first");
            (
                format!("{}: nothing saved", v.network_name),
                pill(
                    "dns-remember",
                    "Remember current",
                    v.busy.or(unknown),
                    t,
                    run(cx, cmd("dns_profile_set", json!({ "id": v.current_id }))),
                ),
            )
        }
    };
    let mut out = vec![pair_line(words, t, button).into_any_element()];
    let (words, label) = if v.encrypt {
        ("Encrypted DNS is on", "Turn off")
    } else {
        ("Encrypted DNS is off", "Turn on")
    };
    let blocked = v
        .busy
        .or((!v.can_doh).then_some("This system cannot encrypt DNS"));
    let toggle = pill(
        "dns-encrypt",
        label,
        blocked,
        t,
        run(cx, change("dns_encrypt", json!({ "on": !v.encrypt }))),
    );
    out.push(pair_line(words, t, toggle).into_any_element());
    out
}

/// The collapsed, quieter half of the sheet. Scrolls when opened up.
fn tools(v: &View, s: &UiState, ui: &DnsUi, cx: &Cx, window: &Window, t: &Theme) -> Card {
    let mut body = Vec::new();
    let checking = v.site.is_some() || v.diagnosis.is_some();
    let (open, head) = section(s, cx, "dns.site", "Check a site", checking, t);
    body.extend([head]);
    if open {
        body.extend(site_check(v, ui, cx, window, t));
    }
    let (open, head) = section(s, cx, "dns.rules", "Site rules", false, t);
    body.extend([head]);
    if open {
        body.extend(site_rules(v, ui, cx, window, t));
    }
    let (open, head) = section(s, cx, "dns.net", "Network and encryption", false, t);
    body.extend([head]);
    if open {
        body.extend(network(v, cx, t));
    }
    // The rows' own right padding is wider than the scrollbar, so they may run
    // under its gutter and line up with the other cards.
    let mut scroll = FadeScroll::new("dns-tools", 300.);
    scroll.extend([div()
        .mr(sx(-space::SCROLLBAR))
        .children(body)
        .into_any_element()]);
    let mut c = card(s, "dns-tools-card")
        .py(sx(4.))
        // Keeps the scrollbar off the card border.
        .child(div().pr(sx(2.)).child(scroll));
    if let Some(note) = &v.caps_note {
        c = c.child(line(note.clone(), t.muted));
    }
    c
}

/// The whole DNS sheet (`Sheet::Dns`).
pub fn dns_screen(
    s: &UiState,
    ui: &mut DnsUi,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let t = Theme::of(app);
    let sheet = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .gap(sx(space::GAP))
        .text_size(sx(size::ROW_VALUE));
    let Some(v) = logic::view(&s.dns) else {
        let waiting = card(s, "dns-wait")
            .pb(sx(4.))
            .child(
                CardHead::new("DNS")
                    .icon(SectionGlyph::Globe)
                    .right(close(cx)),
            )
            .child(line("Reading your DNS settings\u{2026}", t.muted))
            .child(
                bar().child(
                    PrimaryButton::new("dns-retry", "Try again")
                        .on_click(cx.on(Action::cmd("dns_refresh", Value::Null))),
                ),
            );
        return sheet.child(waiting).into_any_element();
    };
    sheet
        .child(header(&v, s, cx, &t))
        .child(resolvers(&v, s, ui, cx, window, &t))
        .child(tools(&v, s, ui, cx, window, &t))
        .into_any_element()
}

/// One row for Full mode: current DNS plus a button that opens the sheet.
pub fn dns_summary(s: &UiState, cx: &Cx, _window: &mut Window, app: &mut App) -> AnyElement {
    let t = Theme::of(app);
    let words = match logic::view(&s.dns) {
        None => "Reading DNS\u{2026}".to_string(),
        Some(v) => v.busy.map_or(v.current_name, str::to_string),
    };
    let open = run(
        cx,
        vec![
            Action::OpenSheet(Sheet::Dns),
            Action::cmd("dns_refresh", Value::Null),
        ],
    );
    card(s, "dns-summary")
        .child(
            bar()
                .py(sx(8.))
                .text_size(sx(size::ROW_VALUE))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.muted)
                        .child("DNS"),
                )
                .child(div().flex_1().min_w_0().truncate().child(words))
                .child(pill("dns-open", "Change", None, &t, open)),
        )
        .into_any_element()
}
