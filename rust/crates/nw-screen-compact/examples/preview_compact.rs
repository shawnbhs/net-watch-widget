//! Compact-mode preview: `cargo run -p nw-screen-compact --example preview_compact --
//! [--scenario <name>] [--shot <png>]`. Renders `title_card` + `compact`
//! stacked in the 372-design-px column (`w-[372px] px-1 py-2 gap-2`,
//! App.jsx:654,673) at the fixture's zoom (`set_zoom(s.scale)`). FAKE data
//! only (nw-ui-state fixtures).

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_ui_kit::{preview, set_zoom, sx};
use nw_ui_state::{Cx, Mode, fixtures};

/// Scenarios this screen is checked against.
const SCENARIOS: [&str; 7] = [
    "compact",
    "ip_changed",
    "booting_empty",
    "ai_off_iran",
    "scale_60_solo",
    "locked",
    "picker_open",
];

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "compact".into());
    if !SCENARIOS.contains(&name.as_str()) {
        eprintln!("unknown scenario {name}; one of {SCENARIOS:?}");
    }
    let boot = now_ms();
    let Some(mut state) = fixtures::by_name(&name, boot) else {
        eprintln!("no fixture {name}");
        std::process::exit(2);
    };
    // The compact screen is what is under test: every fixture renders in it,
    // with the compact fixture's picks so the AI row has meters.
    if state.mode != Mode::Compact {
        state.mode = Mode::Compact;
        state.compact = true;
        if state.picks.is_empty()
            && let Some(c) = fixtures::by_name("compact", boot)
        {
            state.picks = c.picks;
        }
    }
    set_zoom(state.scale as f32);
    let z = state.scale as f32;
    let (cx, _log) = Cx::recording(boot);
    let win = size(388. * z + 2., 372. * z + 8.);
    preview::run_preview("nw-screen-compact preview", win, move |window, app| {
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
                    .child(nw_screen_compact::title_card(&state, &cx, window, app))
                    .child(nw_screen_compact::compact(&state, &cx, window, app)),
            )
            .into_any_element()
    });
}
