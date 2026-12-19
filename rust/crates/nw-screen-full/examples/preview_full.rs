//! Full-mode screen preview: `cargo run -p nw-screen-full --example preview_full --
//! [--scenario <name>] [--shot <png>]`. Renders `net_cards` + `checks_card` in
//! the 372-design-px column (`w-[372px] px-1 py-2`, App.jsx:654) at the
//! fixture's zoom (`set_zoom(s.scale)`). FAKE data only (nw-ui-state fixtures).

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_ui_kit::{preview, set_zoom, sx};
use nw_ui_state::{Cx, fixtures};

/// Scenarios this screen is checked against.
const SCENARIOS: [&str; 8] = [
    "full",
    "ip_changed",
    "booting_empty",
    "ai_off_iran",
    "ai_wait_checks_loading_net_busy",
    "checks_failed",
    "scale_60_solo",
    "scale_160_resize_band",
];

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "full".into());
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
    // Client area = 8 px margin + the 372 column + 8 px margin, zoomed; height
    // fits the tallest state (loading line) with a small floor.
    let win = size(388. * z + 2., 612. * z + 8.);
    preview::run_preview("nw-screen-full preview", win, move |window, app| {
        let mut cx = cx.clone();
        cx.now_ms = now_ms();
        div()
            .p(sx(8.))
            .child(
                div()
                    .w(sx(372.))
                    .px(sx(4.))
                    .py(sx(8.))
                    .flex()
                    .flex_col()
                    .gap(sx(8.))
                    .child(nw_screen_full::net_cards(&state, &cx, window, app))
                    .child(nw_screen_full::checks_card(&state, &cx, window, app)),
            )
            .into_any_element()
    });
}
