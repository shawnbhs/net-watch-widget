//! MiniBar preview: `cargo run -p nw-screen-mini --example preview_mini --
//! [--scenario <name>] [--edge top|bottom|left|right] [--shot <png>]`.
//! Renders `mini_bar` at the fixture's zoom (`set_zoom(s.scale)`). FAKE data
//! only (nw-ui-state fixtures).

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_ui_kit::{preview, set_zoom, sx};
use nw_ui_state::{Cx, Edge, fixtures};

/// Scenarios this screen is checked against.
const SCENARIOS: [&str; 7] = [
    "mini_top",
    "mini_left",
    "mini_ipv6",
    "ip_changed",
    "booting_empty",
    "locked",
    "picker_open",
];

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn edge_of(name: &str) -> Option<Edge> {
    Some(match name {
        "top" => Edge::Top,
        "bottom" => Edge::Bottom,
        "left" => Edge::Left,
        "right" => Edge::Right,
        _ => return None,
    })
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "mini_top".into());
    if !SCENARIOS.contains(&name.as_str()) {
        eprintln!("unknown scenario {name}; one of {SCENARIOS:?}");
    }
    let boot = now_ms();
    let Some(mut state) = fixtures::by_name(&name, boot) else {
        eprintln!("no fixture {name}");
        std::process::exit(2);
    };
    if let Some(e) = preview::arg("--edge").as_deref().and_then(edge_of) {
        state.edge = e;
    }
    let column = nw_screen_mini::is_column(state.edge);
    set_zoom(state.scale as f32);
    let z = state.scale as f32;
    let (cx, _log) = Cx::recording(boot);
    let win = if column {
        size(150. * z, 640. * z)
    } else {
        size(980. * z, 96. * z)
    };
    preview::run_preview("nw-screen-mini preview", win, move |window, app| {
        let mut cx = cx.clone();
        cx.now_ms = now_ms();
        div()
            .p(sx(6.))
            .flex()
            .child(nw_screen_mini::mini_bar(&state, &cx, window, app))
            .into_any_element()
    });
}
