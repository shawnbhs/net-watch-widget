//! Accounts screen preview: `cargo run -p nw-screen-accounts --example preview --
//! [--scenario <name>] [--shot <png>]`. Renders `accounts()` in the 372-design-px
//! column at the fixture's zoom. FAKE data only (nw-ui-state fixtures).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_screen_accounts::AccountsUi;
use nw_ui_kit::{preview, set_zoom, sx};
use nw_ui_state::{Cx, fixtures};

/// Scenarios this screen is checked against.
const SCENARIOS: [&str; 8] = [
    "accounts_selected",
    "accounts_login_expired",
    "accounts_add_sheet",
    "accounts_signin_warning",
    "accounts_rename",
    "accounts_remove_confirm",
    "full",
    "booting_empty",
];

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "accounts_selected".into());
    if !SCENARIOS.contains(&name.as_str()) {
        eprintln!("unknown scenario {name}; one of {SCENARIOS:?}");
    }
    let boot = now_ms();
    let Some(state) = fixtures::by_name(&name, boot) else {
        eprintln!("no fixture {name}");
        std::process::exit(2);
    };
    set_zoom(state.scale as f32);
    let z = state.scale as f32;
    let (cx, _log) = Cx::recording(boot);
    let ui: Rc<RefCell<Option<AccountsUi>>> = Rc::default();
    let win = size(388. * z + 2., 230. * z + 8.);
    preview::run_preview("nw-screen-accounts preview", win, move |window, app| {
        let mut cx = cx.clone();
        cx.now_ms = now_ms();
        let mut slot = ui.borrow_mut();
        let ui = slot.get_or_insert_with(|| AccountsUi::new(window, app, cx.dispatch.clone()));
        div()
            .p(sx(8.))
            .child(
                div()
                    .w(sx(372.))
                    .py(sx(8.))
                    .rounded(sx(12.))
                    .bg(gpui::rgba(0x0b1220e6))
                    .child(nw_screen_accounts::accounts(&state, ui, &cx, window, app)),
            )
            .into_any_element()
    });
}
