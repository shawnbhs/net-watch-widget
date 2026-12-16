//! Preview harness smoke: `cargo run -p nw-ui-kit --example preview_smoke -- --shot <png>`.

use gpui::{IntoElement, div, prelude::*, size};
use nw_ui_kit::{Card, CardHead, Figure, SectionGlyph, preview::run_preview, set_zoom, sx};

fn main() {
    set_zoom(1.25);
    run_preview("nw preview smoke", size(420., 220.), |_, _| {
        div()
            .p(sx(12.))
            .w(sx(372.))
            .child(
                Card::new("ip")
                    .child(CardHead::new("IP address").icon(SectionGlyph::Globe))
                    .child(Figure::new("fig", "203.0.113.47")),
            )
            .into_any_element()
    });
}
