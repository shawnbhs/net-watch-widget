//! `cargo run -p nw-screen-dns --example preview_dns -- [--scenario <name>]
//! [--open <flag,flag>] [--shot <png>]`. FAKE data only (`fixtures`).
//! Scenario `summary` renders the Full-mode row.

use std::cell::RefCell;

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_screen_dns::{DnsUi, dns_screen, dns_summary, fixtures};
use nw_ui_kit::{preview, sx};
use nw_ui_state::{Cx, UiState};

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "active_speeds".into());
    let summary = name == "summary";
    let Some(msg) = fixtures::by_name(if summary { "active_speeds" } else { &name }) else {
        eprintln!("unknown scenario {name}; one of {:?}", fixtures::NAMES);
        std::process::exit(2);
    };
    let mut state = UiState {
        dns: msg,
        ..UiState::default()
    };
    for flag in preview::arg("--open").iter().flat_map(|f| f.split(',')) {
        state.flags.insert(flag.into(), true);
    }
    let (cx, _log) = Cx::recording(0.0);
    let height = if summary { 60. } else { 700. };
    let ui: RefCell<Option<DnsUi>> = RefCell::default();
    preview::run_preview(
        "nw-screen-dns preview",
        size(388., height),
        move |window, app| {
            let body = if summary {
                dns_summary(&state, &cx, window, app)
            } else {
                let mut slot = ui.borrow_mut();
                let ui = slot.get_or_insert_with(|| DnsUi::new(window, app, cx.dispatch.clone()));
                dns_screen(&state, ui, &cx, window, app)
            };
            div()
                .p(sx(8.))
                .child(div().w(sx(372.)).px(sx(4.)).py(sx(8.)).child(body))
                .into_any_element()
        },
    );
}
