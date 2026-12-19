//! Chrome preview: `cargo run -p nw-screen-chrome --example preview_chrome --
//! [--scenario <name>] [--shot <png>]`. Renders `shell([title placeholder,
//! body placeholder, (update prompt), footer])` for one FAKE fixture.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_screen_chrome::{footer, shell, update_prompt};
use nw_ui_kit::preview::{arg, run_preview};
use nw_ui_kit::theme::{size as fs, space};
use nw_ui_kit::{Card, CardHead, SectionGlyph, Theme, glass_text, set_zoom, sx};
use nw_ui_state::{Cx, fixtures};

const SCENARIOS: &[&str] = &[
    "full",
    "locked",
    "ai_wait_checks_loading_net_busy",
    "scale_160_resize_band",
    "scale_60_solo",
    "update_available",
    "update_downloading",
    "update_error",
    "update_portable",
];

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn placeholder(id: &'static str, head: &'static str, body: String, h: f32, t: &Theme) -> Card {
    Card::new(id)
        .child(CardHead::new(head).icon(SectionGlyph::Globe))
        .child(
            div()
                .px(sx(space::CARD_X))
                .pb(sx(10.))
                .h(sx(h))
                .text_size(sx(fs::ROW_LABEL))
                .text_color(t.muted)
                .child(glass_text(body, t)),
        )
}

fn main() {
    let name = arg("--scenario").unwrap_or_else(|| "full".into());
    if !SCENARIOS.contains(&name.as_str()) {
        eprintln!("unknown scenario {name}; one of {SCENARIOS:?}");
        std::process::exit(2);
    }
    let start = now_ms();
    let Some(st0) = fixtures::by_name(
        if name.starts_with("update_e") || name == "update_portable" {
            "update_available"
        } else {
            &name
        },
        start,
    ) else {
        eprintln!("fixture {name} missing");
        std::process::exit(2);
    };
    let mut st0 = st0;
    match name.as_str() {
        "update_error" | "update_portable" => {
            let (state, note) = if name == "update_error" {
                (
                    nw_updater::UpdaterState::Error {
                        msg: "bad checksum".into(),
                    },
                    None,
                )
            } else {
                (
                    nw_updater::UpdaterState::Idle,
                    Some(nw_updater::NOT_INSTALLED_NOTE.to_string()),
                )
            };
            st0.update = Some(nw_updater::View { state, note });
        }
        _ => {}
    }
    set_zoom(st0.scale as f32);
    let (w, h) = (
        372.0 * st0.scale as f32 + 40.0,
        420.0 * st0.scale as f32 + 60.0,
    );
    run_preview(
        "nw-screen-chrome preview",
        size(w, h),
        move |window, app| {
            let now = now_ms();
            let mut s = st0.clone();
            // keep the intro finished, as in the fixture
            s.boot_ms = now - 10_000.0;
            let (cx, _log): (Cx, _) = Cx::recording(now);
            let t = Theme::of(app);
            let mut children = vec![
                placeholder(
                    "title",
                    "Title placeholder",
                    format!("scenario: {name}"),
                    18.0,
                    &t,
                )
                .into_any_element(),
                placeholder(
                    "body",
                    "Body placeholder",
                    "mode body (compact / full) goes here".into(),
                    60.0,
                    &t,
                )
                .into_any_element(),
            ];
            if s.update.is_some() {
                children.push(update_prompt(&s, &cx, window, app));
            }
            children.push(footer(&s, &cx, window, app));
            div()
                .p(sx(12.))
                .child(shell(&s, children, &cx, window, app))
                .into_any_element()
        },
    );
}
