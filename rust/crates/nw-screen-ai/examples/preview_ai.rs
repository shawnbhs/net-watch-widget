//! AI screen preview: `cargo run -p nw-screen-ai --example preview_ai --
//! [--scenario <name>] [--part card|accounts|picker] [--shot <png>]`.
//! `card` = legacy rows (accounts_body = None), `accounts` = the accounts path
//! with a placeholder body, `picker` = the `+` sheet. FAKE data only.

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_ui_kit::{Theme, preview, set_zoom, sx};
use nw_ui_state::{Cx, fixtures};

const SCENARIOS: [&str; 5] = [
    "full",
    "ai_off_iran",
    "ai_wait_checks_loading_net_busy",
    "picker_open",
    "booting_empty",
];

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "full".into());
    let part = preview::arg("--part").unwrap_or_else(|| "card".into());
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
    let win = size(372. * z + 40., 260. * z + 40.);
    preview::run_preview("nw-screen-ai preview", win, move |window, app| {
        let mut cx = cx.clone();
        cx.now_ms = now_ms();
        let t = Theme::of(app);
        let el = match part.as_str() {
            "picker" => nw_screen_ai::picker_sheet(&state, &cx, window, app),
            "accounts" => {
                let body = div()
                    .mx(sx(12.))
                    .p(sx(8.))
                    .border_1()
                    .border_color(t.edge_soft)
                    .text_color(t.muted)
                    .child("[AiAccounts body from nw-screen-accounts]")
                    .into_any_element();
                nw_screen_ai::ai_card(&state, Some(body), &cx, window, app)
            }
            _ => nw_screen_ai::ai_card(&state, None, &cx, window, app),
        };
        div()
            .p(sx(8.))
            .child(div().w(sx(372.)).px(sx(4.)).py(sx(8.)).child(el))
            .into_any_element()
    });
}
