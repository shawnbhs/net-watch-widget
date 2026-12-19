//! Render fns: the Pets card / settings panel, the pet layer over the shell
//! cards, and the transparent desktop overlay root.
//!
//! Sources: `Pets.jsx` (`ModeSwitch`, `petReadout`, `ScreenTaste`, `Slider`,
//! `Check`, `CatalogueNotice`, roster), `PetLayer.jsx` (pointer layer),
//! `overlay.js` (overlay root).
//!
//! ponytail: sliders are `- value +` steppers (no drag track); pet tilt is not
//! drawn (gpui `img` cannot rotate); the shadow is one soft ellipse, not a radial
//! gradient. Add a canvas element if any of those matter.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Rgba,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    Window, div, img, prelude::FluentBuilder,
};
use nw_pets_engine::store::{
    PET_SIZE_MAX, PET_SIZE_MIN, PET_SIZE_STEP, PET_TASTE_MAX, PET_TASTE_MIN, PET_TASTE_STEP,
    PetMode,
};
use nw_pets_engine::{OVERLAY_SIZE_FACTOR, PET_MAX_H, PET_MIN_H};
use nw_ui_kit::theme::{js_round, radius, space, tabular, white};
use nw_ui_kit::{Card, CardHead, SectionGlyph, Surface, Theme, glass_text, sx, tooltip, zoom};
use nw_ui_state::{Action, Cx, UiState};
use serde_json::{Value, json};

use crate::{PetsRuntime, SpeciesInfo, display_value, step_value};

/// `s.flags` key of the "How the pets behave" disclosure.
pub const TUNING_FLAG: &str = "pets-tuning";

const MODES: [(&str, &str, &str); 2] = [
    ("widget", "Widget", "Walks the cards and hops between them"),
    ("screen", "Screen", "Roams the whole desktop"),
];

const SIZE_HINT_WIDGET: &str = "Height on the card, in this window\u{2019}s own pixels. Pets are never drawn smaller than 16 px or larger than 512 px.";
const SIZE_HINT_SCREEN: &str = "Roughly the real height on the glass; a desktop pet is drawn at a different pixel size on each screen so it comes out about the same real size on all of them.";

pub(crate) fn eid(s: impl Into<String>) -> SharedString {
    SharedString::from(s.into())
}

fn surface(s: &UiState) -> Surface {
    if !s.frost() {
        Surface::Solo
    } else if s.flat() {
        Surface::Flat
    } else {
        Surface::Rest
    }
}

pub(crate) fn text(t: &Theme, px: f32, c: Rgba, s: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(sx(px))
        .text_color(c)
        .child(glass_text(s, t))
        .into_any_element()
}

// ---- petReadout (Pets.jsx) --------------------------------------------------

/// Base height before the draw clamp (`petBaseHeight`).
pub fn pet_base_height(factor: f64, size: f64, scale: f64, screen: bool) -> f64 {
    let base = if screen {
        (size * OVERLAY_SIZE_FACTOR).round()
    } else {
        size
    };
    base * factor * scale
}

/// The size read-out next to a pet's Size control (`petReadout`).
pub fn pet_readout(factor: f64, size: f64, scale: f64, screen: bool) -> String {
    let base = pet_base_height(factor, size, scale, screen);
    let drawn = base.clamp(PET_MIN_H, PET_MAX_H);
    let limit = if drawn > base {
        Some("min")
    } else if drawn < base {
        Some("max")
    } else {
        None
    };
    let value = format!("{factor:.1}x");
    let px = js_round(drawn);
    if !screen {
        return match limit {
            Some(l) => format!("{value} \u{b7} {px} px ({l})"),
            None => format!("{value} \u{b7} {px} px"),
        };
    }
    match limit {
        Some(l) => format!(
            "{value} \u{b7} {} at {px} px",
            if l == "max" { "capped" } else { "floored" }
        ),
        None => format!("{value} \u{b7} \u{2248}{:.1} mm", base / 96.0 * 25.4),
    }
}

// ---- small controls ----------------------------------------------------------

pub(crate) fn act(cx: &Cx, v: Value) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.on(Action::Pets(v))
}

fn mode_switch(
    id: &str,
    value: PetMode,
    small: bool,
    mk: impl Fn(&str) -> Value,
    cx: &Cx,
    t: &Theme,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(sx(radius::MD))
        .border_1()
        .border_color(t.edge_soft)
        .bg(white(0.06));
    for (key, label, hint) in MODES {
        let on = value.as_str() == key;
        let (px, py, fs) = if small { (6., 2., 9.) } else { (8., 3., 9.5) };
        let hover = white(0.12);
        let mut b = div()
            .id(eid(format!("{id}-{key}")))
            .px(sx(px))
            .py(sx(py))
            .text_size(sx(fs))
            .cursor_pointer()
            .tooltip(tooltip(hint));
        b = if on {
            b.bg(t.primary_fill(1.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(gpui::white())
        } else {
            b.text_color(t.muted)
                .hover(move |s| s.bg(hover))
                .on_click(act(cx, mk(key)))
        };
        row = row.child(b.child(label));
    }
    row.into_any_element()
}

pub(crate) fn button(
    id: String,
    label: &str,
    primary: bool,
    t: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let hover = white(0.2);
    let b = div()
        .id(eid(id))
        .flex()
        .items_center()
        .justify_center()
        .rounded(sx(radius::MD))
        .border_1()
        .cursor_pointer()
        .text_size(sx(10.))
        .child(label.to_string());
    if primary {
        b.border_color(white(0.35))
            .bg(t.primary_fill(1.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(gpui::white())
            .px(sx(10.))
            .py(sx(3.))
    } else {
        b.border_color(t.edge_soft)
            .bg(white(0.08))
            .text_color(t.ink_2)
            .hover(move |s| s.bg(hover))
            .py(sx(4.))
    }
}

pub(crate) fn link(id: String, label: &str, t: &Theme) -> gpui::Stateful<gpui::Div> {
    let c = t.accent;
    div()
        .id(eid(id))
        .flex_shrink_0()
        .text_size(sx(9.))
        .text_color(t.faint)
        .cursor_pointer()
        .hover(move |s| s.text_color(c))
        .child(label.to_string())
}

pub(crate) fn step_btn(id: String, label: &'static str, t: &Theme) -> gpui::Stateful<gpui::Div> {
    let hover = white(0.2);
    div()
        .id(eid(id))
        .flex()
        .items_center()
        .justify_center()
        .w(sx(16.))
        .h(sx(14.))
        .rounded(sx(radius::CHIP))
        .border_1()
        .border_color(t.edge_soft)
        .bg(white(0.08))
        .text_size(sx(11.))
        .text_color(t.ink_2)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(label)
}

/// `Slider` as a stepper: `LABEL   - value +`. `mk` builds the op for a value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stepper(
    id: &str,
    label: &str,
    shown: String,
    cur: f64,
    (min, max, step): (f64, f64, f64),
    mk: impl Fn(f64) -> Value,
    cx: &Cx,
    t: &Theme,
) -> AnyElement {
    let down = mk(step_value(cur, step, min, max, -1.));
    let up = mk(step_value(cur, step, min, max, 1.));
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(sx(space::GAP))
        .px(sx(space::CARD_X))
        .py(sx(3.))
        .child(
            div()
                .min_w_0()
                .text_size(sx(9.5))
                .text_color(t.muted)
                .child(glass_text(label.to_uppercase(), t)),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(sx(5.))
                .child(step_btn(format!("{id}-dn"), "\u{2212}", t).on_click(act(cx, down)))
                .child(
                    div()
                        .min_w(sx(70.))
                        .flex()
                        .justify_center()
                        .text_size(sx(10.))
                        .font_features(tabular())
                        .text_color(t.ink_2)
                        .child(glass_text(shown, t)),
                )
                .child(step_btn(format!("{id}-up"), "+", t).on_click(act(cx, up))),
        )
        .into_any_element()
}

fn check(id: &str, label: &str, on: bool, key: &str, hint: &str, cx: &Cx, t: &Theme) -> AnyElement {
    let op = json!({"op": "set_opts", "opts": {key: !on}});
    let mut bx = div()
        .flex()
        .items_center()
        .justify_center()
        .size(sx(11.))
        .rounded(sx(3.))
        .border_1()
        .border_color(white(0.4))
        .text_size(sx(8.))
        .text_color(gpui::white());
    bx = if on {
        bx.bg(t.primary_fill(1.0)).child("\u{2713}")
    } else {
        bx.bg(white(0.06))
    };
    let mut row = div()
        .id(eid(format!("pets-check-{id}")))
        .flex()
        .items_center()
        .gap(sx(space::GAP))
        .px(sx(space::CARD_X))
        .py(sx(2.))
        .cursor_pointer()
        .child(bx)
        .child(text(t, 10., t.ink_2, label.to_string()))
        .on_click(act(cx, op));
    if !hint.is_empty() {
        row = row.tooltip(tooltip(hint.to_string()));
    }
    row.into_any_element()
}

struct Field {
    handle: gpui::FocusHandle,
}

/// Focusable single-line text field; keys go to `Action::Pets({op: key})`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_field(
    id: String,
    value: &str,
    placeholder: &str,
    target: &'static str,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> AnyElement {
    let st = window.use_keyed_state(eid(id.clone()), app, |_, c| Field {
        handle: c.focus_handle(),
    });
    let handle = st.read(app).handle.clone();
    let focused = handle.is_focused(window);
    let d = cx.dispatch.clone();
    let h2 = handle.clone();
    let shown = if value.is_empty() && !focused {
        text(t, 10., t.faint, placeholder.to_string())
    } else {
        let caret = if focused { "\u{2502}" } else { "" };
        text(t, 10., t.ink, format!("{value}{caret}"))
    };
    div()
        .id(eid(id))
        .track_focus(&handle)
        .on_key_down(move |e: &KeyDownEvent, w, a| {
            let key = e.keystroke.key.as_str();
            if matches!(key, "enter" | "backspace" | "escape") || e.keystroke.key_char.is_some() {
                a.stop_propagation();
                d(
                    Action::Pets(json!({
                        "op": "key", "target": target, "key": key,
                        "ch": e.keystroke.key_char,
                    })),
                    w,
                    a,
                );
            }
        })
        .on_click(move |_, w, a| w.focus(&h2, a))
        .w_full()
        .overflow_hidden()
        .rounded(sx(radius::MD))
        .border_1()
        .border_color(if focused { white(0.35) } else { t.edge_soft })
        .bg(white(0.06))
        .px(sx(8.))
        .py(sx(3.))
        .child(shown)
        .into_any_element()
}

fn icon(rt: &PetsRuntime, rel: Option<&str>, px: f32) -> AnyElement {
    let Some(rel) = rel else {
        return div().size(sx(px)).flex_shrink_0().into_any_element();
    };
    img(rt.assets_dir().join(rel))
        .size(sx(px))
        .flex_shrink_0()
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

fn notice(t: &Theme, msg: &str) -> AnyElement {
    div()
        .px(sx(space::CARD_X))
        .pt(sx(6.))
        .child(
            div()
                .rounded(sx(7.))
                .border_1()
                .border_color(t.edge_soft)
                .bg(white(0.06))
                .px(sx(8.))
                .py(sx(5.))
                .child(text(t, 10., t.ink_2, msg.to_string())),
        )
        .into_any_element()
}

// ---- the panel body ------------------------------------------------------------

fn species_grid(
    rt: &PetsRuntime,
    cx: &Cx,
    t: &Theme,
    chosen: Option<&str>,
    all: &[SpeciesInfo],
) -> AnyElement {
    let hover = white(0.15);
    let mut grid = div()
        .id("pets-grid")
        .mt(sx(6.))
        .mx(sx(space::CARD_X))
        .max_h(sx(104.))
        .overflow_y_scroll()
        .flex()
        .flex_wrap()
        .gap(sx(4.));
    for sp in all {
        let on = chosen == Some(sp.id.as_str());
        let ic = icon(rt, sp.variants.first().and_then(|v| v.icon.as_deref()), 20.);
        grid = grid.child(
            div()
                .id(eid(format!("pets-sp-{}", sp.id)))
                .flex()
                .items_center()
                .justify_center()
                .size(sx(40.))
                .rounded(sx(radius::MD))
                .border_1()
                .cursor_pointer()
                .tooltip(tooltip(sp.label.clone()))
                .when(on, |d| d.border_color(white(0.45)).bg(white(0.25)))
                .when(!on, |d| {
                    d.border_color(t.edge_soft)
                        .bg(white(0.06))
                        .hover(move |s| s.bg(hover))
                })
                .on_click(act(cx, json!({"op": "ui", "chosen": sp.id})))
                .child(ic),
        );
    }
    grid.into_any_element()
}

fn picker(
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> Vec<AnyElement> {
    let ui = &rt.ui;
    let mut out = vec![
        div()
            .mt(sx(6.))
            .px(sx(space::CARD_X))
            .child(text_field(
                "pets-naming".into(),
                &ui.naming,
                "Name this pet (optional)",
                "naming",
                cx,
                window,
                app,
                t,
            ))
            .into_any_element(),
        species_grid(rt, cx, t, ui.chosen.as_deref(), &rt.manifest),
    ];
    if rt.manifest.len() > 16 {
        out.push(
            div()
                .px(sx(space::CARD_X))
                .child(text(
                    t,
                    9.,
                    t.faint,
                    format!(
                        "\u{2195} scroll the grid for all {} species",
                        rt.manifest.len()
                    ),
                ))
                .into_any_element(),
        );
    }
    let chosen = rt
        .manifest
        .iter()
        .find(|s| Some(&s.id) == ui.chosen.as_ref());
    if let Some(sp) = chosen {
        let mut row = div()
            .mt(sx(6.))
            .px(sx(space::CARD_X))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(sx(4.));
        let colour = ui.colour.as_deref();
        if sp.variants.len() > 1 {
            for v in &sp.variants {
                let on = colour == Some(v.color.as_str());
                let hover = white(0.15);
                row = row.child(
                    div()
                        .id(eid(format!("pets-col-{}", v.color)))
                        .px(sx(6.))
                        .py(sx(2.))
                        .rounded(sx(radius::MD))
                        .border_1()
                        .text_size(sx(9.))
                        .cursor_pointer()
                        .when(on, |d| {
                            d.border_color(white(0.45))
                                .bg(white(0.25))
                                .text_color(t.ink)
                        })
                        .when(!on, |d| {
                            d.border_color(t.edge_soft)
                                .bg(white(0.06))
                                .text_color(t.muted)
                                .hover(move |s| s.bg(hover))
                        })
                        .tooltip(tooltip(format!("{} \u{b7} {}", sp.label, v.label)))
                        .on_click(act(cx, json!({"op": "ui", "colour": v.color})))
                        .child(v.label.clone()),
                );
            }
        }
        let mut b = button("pets-place".into(), &format!("Add {}", sp.label), true, t).ml_auto();
        b = match rt.pending_add() {
            Some(op) => b.on_click(act(cx, op)),
            None => b.opacity(0.5),
        };
        out.push(row.child(b).into_any_element());
    }
    out
}

fn roster(rt: &PetsRuntime, cx: &Cx, window: &mut Window, app: &mut App, t: &Theme) -> AnyElement {
    let o = rt.store.engine_opts();
    let mut ul = div().mt(sx(6.)).flex().flex_col();
    for row in &rt.store.state.pets {
        let Some(pid) = row.id().map(str::to_string) else {
            continue;
        };
        let full = rt.resolve(row.species_id(), row.color());
        let mut name = if row.name().is_empty() {
            full.map_or_else(|| row.species_id().to_string(), |(s, _)| s.label.clone())
        } else {
            row.name().to_string()
        };
        if let Some((_, v)) = full.filter(|(s, _)| s.variants.len() > 1) {
            name = format!("{name} \u{b7} {}", v.label);
        }
        if (row.size() - 1.0).abs() > f64::EPSILON {
            name = format!("{name} \u{b7} {:.1}x", row.size());
        }
        let title = match full {
            Some((s, v)) => format!(
                "{} \u{b7} {} \u{b7} click to rename or resize",
                s.label, v.label
            ),
            None => format!(
                "No artwork in the catalogue for \"{}\", so this pet cannot be shown",
                row.species_id()
            ),
        };
        let open = rt.ui.sizing.as_deref() == Some(pid.as_str());
        let (ink, bad) = (t.ink, t.bad);
        let mode = row.mode();
        let head = div()
            .flex()
            .items_center()
            .gap(sx(space::GAP))
            .px(sx(space::CARD_X))
            .py(sx(2.))
            .child(icon(rt, full.and_then(|(_, v)| v.icon.as_deref()), 16.))
            .child(
                div()
                    .id(eid(format!("pets-name-{pid}")))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(sx(10.5))
                    .text_color(t.ink_2)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(ink))
                    .tooltip(tooltip(title))
                    .on_click(act(cx, json!({"op": "ui", "sizing": pid})))
                    .child(glass_text(name, t)),
            )
            .child(mode_switch(
                &format!("pets-mode-{pid}"),
                mode,
                true,
                |m| json!({"op": "mode", "id": pid, "mode": m}),
                cx,
                t,
            ))
            .child(
                div()
                    .id(eid(format!("pets-rm-{pid}")))
                    .flex_shrink_0()
                    .px(sx(2.))
                    .text_size(sx(12.))
                    .text_color(t.faint)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(bad))
                    .tooltip(tooltip("Remove this pet"))
                    .on_click(act(cx, json!({"op": "remove", "id": pid})))
                    .child("\u{2715}"),
            );
        let mut li = div().flex().flex_col().child(head);
        if open {
            let scale = full.map_or(1.0, |(s, _)| s.scale);
            let screen = mode == PetMode::Screen;
            let hint = if screen {
                SIZE_HINT_SCREEN
            } else {
                SIZE_HINT_WIDGET
            };
            li = li.child(
                div()
                    .pl(sx(18.))
                    .child(div().px(sx(space::CARD_X)).pt(sx(3.)).child(text_field(
                        format!("pets-rename-{pid}"),
                        &rt.ui.rename,
                        "Name",
                        "rename",
                        cx,
                        window,
                        app,
                        t,
                    )))
                    .child(stepper(
                        "pets-size",
                        "Size",
                        pet_readout(row.size(), o.size, scale, screen),
                        row.size(),
                        (PET_SIZE_MIN, PET_SIZE_MAX, PET_SIZE_STEP),
                        |v| json!({"op": "size", "id": pid, "size": v}),
                        cx,
                        t,
                    ))
                    .child(
                        div()
                            .px(sx(space::CARD_X))
                            .child(text(t, 9., t.faint, hint)),
                    ),
            );
        }
        ul = ul.child(li);
    }
    ul.into_any_element()
}

fn tuning(rt: &PetsRuntime, cx: &Cx, t: &Theme) -> AnyElement {
    let o = rt.store.engine_opts();
    let mut col = div()
        .mt(sx(6.))
        .pt(sx(6.))
        .border_t_1()
        .border_color(t.edge_soft)
        .flex()
        .flex_col()
        .child(stepper(
            "pets-all",
            "Size \u{b7} all pets",
            format!("{} px base", js_round(o.size)),
            o.size,
            (16., 100., 1.),
            |v| json!({"op": "set_opts", "opts": {"size": v}}),
            cx,
            t,
        ));
    if rt.displays().is_empty() {
        col = col.child(div().px(sx(space::CARD_X)).child(text(
            t,
            9.5,
            t.faint,
            "This screen cannot be identified well enough to remember a setting for it, so desktop pets use the standard size here.",
        )));
    }
    let many = rt.displays().len() > 1;
    for (i, d) in rt.displays().iter().enumerate() {
        let dv = display_value(d);
        let tuned = rt.store.has_display_taste(&dv);
        let taste = rt.store.display_taste(&dv);
        let label = if many {
            format!("Size \u{b7} screen {}", i + 1)
        } else {
            "Size \u{b7} this screen".to_string()
        };
        col = col.child(stepper(
            &format!("pets-taste-{i}"),
            &label,
            format!("{taste:.2}x"),
            taste,
            (PET_TASTE_MIN, PET_TASTE_MAX, PET_TASTE_STEP),
            |v| json!({"op": "taste", "display": d.id, "value": v}),
            cx,
            t,
        ));
        let mut line = div()
            .flex()
            .items_baseline()
            .gap(sx(space::GAP))
            .px(sx(space::CARD_X))
            .child(div().flex_1().child(text(
                t,
                9.,
                t.faint,
                if tuned {
                    "Set for this screen. Remembered per monitor."
                } else {
                    "Standard size on this screen."
                },
            )));
        if tuned {
            line = line.child(
                link(format!("pets-taste-reset-{i}"), "Reset", t)
                    .on_click(act(cx, json!({"op": "taste_reset", "display": d.id}))),
            );
        }
        col = col.child(line);
    }
    if rt.store.state.taste.len() > 1 {
        col = col.child(
            div().flex().justify_end().px(sx(space::CARD_X)).child(
                link("pets-taste-all".into(), "Reset all screens", t)
                    .on_click(act(cx, json!({"op": "taste_reset_all"}))),
            ),
        );
    }
    let live = if o.liveliness < 30. {
        "lazy"
    } else if o.liveliness > 70. {
        "hyper"
    } else {
        "balanced"
    };
    col.child(stepper(
        "pets-speed",
        "Speed",
        format!("{:.1}x", o.speed),
        o.speed,
        (0.2, 2.5, 0.1),
        |v| json!({"op": "set_opts", "opts": {"speed": v}}),
        cx,
        t,
    ))
    .child(stepper(
        "pets-live",
        "Liveliness",
        live.to_string(),
        o.liveliness,
        (0., 100., 5.),
        |v| json!({"op": "set_opts", "opts": {"liveliness": v}}),
        cx,
        t,
    ))
    .child(check(
        "follow",
        "React to the cursor",
        o.follow,
        "follow",
        "Pets notice the pointer and sometimes chase it",
        cx,
        t,
    ))
    .child(check(
        "dance",
        "Dance breaks",
        o.dance,
        "dance",
        "A pet stops where it is and has a shake",
        cx,
        t,
    ))
    .child(check(
        "shadows",
        "Contact shadows",
        o.shadows,
        "shadows",
        "",
        cx,
        t,
    ))
    .child(check(
        "calm",
        "Reduced motion",
        o.calm,
        "calm",
        "Stop the wandering and keep the pets still",
        cx,
        t,
    ))
    .child(div().mt(sx(4.)).px(sx(space::CARD_X)).child(text(
        t,
        9.5,
        t.faint,
        "Drag a pet to pick it up. Double-click one to send it between the widget and the desktop. Right-click a widget pet to hop it up a card.",
    )))
    .into_any_element()
}

fn body(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> Vec<AnyElement> {
    let mut out: Vec<AnyElement> = Vec::new();
    out.push(
        div()
            .flex()
            .items_center()
            .gap(sx(space::GAP))
            .px(sx(space::CARD_X))
            .py(sx(2.))
            .child(
                div()
                    .flex_1()
                    .child(text(t, 10., t.muted, "New pets live in the")),
            )
            .child(mode_switch(
                "pets-default",
                rt.store.state.default_mode,
                false,
                |m| json!({"op": "default_mode", "mode": m}),
                cx,
                t,
            ))
            .into_any_element(),
    );
    if rt.manifest.is_empty() {
        out.push(notice(
            t,
            "No pets are available: the sprite pack was not found, or it lists no species.",
        ));
    } else {
        out.push(
            div()
                .px(sx(space::CARD_X))
                .pt(sx(6.))
                .child(
                    button(
                        "pets-add".into(),
                        if rt.ui.picking {
                            "Close"
                        } else {
                            "+  Add a pet"
                        },
                        false,
                        t,
                    )
                    .w_full()
                    .on_click(act(cx, json!({"op": "ui", "picking": !rt.ui.picking}))),
                )
                .into_any_element(),
        );
        if rt.ui.picking {
            out.extend(picker(rt, cx, window, app, t));
        }
    }
    out.extend(crate::view_packs::packs_ui(rt, cx, window, app, t));
    if rt.store.state.pets.is_empty() {
        out.push(
            div()
                .mt(sx(6.))
                .px(sx(space::CARD_X))
                .child(text(
                    t,
                    10.,
                    t.faint,
                    "No pets yet. One in the widget walks the cards; one on the screen roams the desktop.",
                ))
                .into_any_element(),
        );
    } else {
        out.push(
            div()
                .mt(sx(8.))
                .px(sx(space::CARD_X))
                .child(text(t, 9., t.faint, "PLACED PETS"))
                .into_any_element(),
        );
        out.push(roster(rt, cx, window, app, t));
    }
    let known: HashSet<String> = rt.manifest.iter().map(|m| m.id.clone()).collect();
    let missing = rt.store.missing_species(true, &known);
    if !missing.is_empty() {
        let one = missing.len() == 1;
        let named = missing
            .iter()
            .map(|r| {
                if r.name().is_empty() {
                    r.species_id().to_string()
                } else {
                    format!("{} ({})", r.name(), r.species_id())
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        out.push(
            div()
                .mt(sx(6.))
                .px(sx(space::CARD_X))
                .child(text(
                    t,
                    9.5,
                    t.faint,
                    format!(
                        "{} in your roster, but {} artwork is not in the catalogue, so {} be shown anywhere: {named}. Nothing has been deleted.",
                        if one { "This pet is" } else { "These pets are" },
                        if one { "its" } else { "their" },
                        if one { "it cannot" } else { "they cannot" },
                    ),
                ))
                .into_any_element(),
        );
    }
    if s.flag(TUNING_FLAG) {
        out.push(tuning(rt, cx, t));
    }
    out
}

fn head_right(s: &UiState, rt: &PetsRuntime, cx: &Cx, t: &Theme, sheet: bool) -> AnyElement {
    let on = s.flag(TUNING_FLAG);
    let (accent, bad) = (t.accent, t.bad);
    let mut r = div().flex().items_center().gap(sx(space::GAP));
    if !rt.store.state.pets.is_empty() {
        r = r.child(
            link("pets-clear".into(), "Clear", t)
                .tooltip(tooltip("Remove every pet"))
                .on_click(act(cx, json!({"op": "clear"}))),
        );
    }
    r = r.child(
        div()
            .id("pets-tune")
            .text_size(sx(13.))
            .text_color(if on { t.accent } else { t.muted })
            .cursor_pointer()
            .hover(move |s| s.text_color(accent))
            .tooltip(tooltip("How the pets behave"))
            .on_click(cx.on(Action::SetFlag(TUNING_FLAG.into(), !on)))
            .child("\u{22ef}"),
    );
    if sheet {
        r = r.child(
            div()
                .id("pets-close")
                .text_size(sx(12.))
                .text_color(t.faint)
                .cursor_pointer()
                .hover(move |s| s.text_color(bad))
                .on_click(cx.on(Action::CloseSheet))
                .child("\u{2715}"),
        );
    }
    r.into_any_element()
}

fn panel(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    sheet: bool,
) -> AnyElement {
    let t = Theme::of(app);
    let mut card = Card::new(if sheet { "pets-sheet" } else { "pets" })
        .surface(surface(s))
        .pb(sx(8.))
        .child(
            CardHead::new("Pets")
                .icon(SectionGlyph::Paw)
                .right(head_right(s, rt, cx, &t, sheet)),
        );
    if !sheet && s.intro(cx.now_ms) {
        card = card.rise(Duration::from_millis(200));
    }
    for el in body(s, rt, cx, window, app, &t) {
        card = card.child(el);
    }
    card.into_any_element()
}

/// The Pets card in Full mode.
pub fn pets_card(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    panel(s, rt, cx, window, app, false)
}

/// Settings panel (Sheet::Pets).
pub fn pets_settings(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    panel(s, rt, cx, window, app, true)
}

// ---- pet layers ------------------------------------------------------------

/// Window-px pointer position -> world design px (the layer origin is the
/// window origin: both layers are `absolute`, full size).
fn design(p: gpui::Point<gpui::Pixels>) -> (f64, f64) {
    let z = f64::from(zoom()).max(0.01);
    (f64::from(f32::from(p.x)) / z, f64::from(f32::from(p.y)) / z)
}

fn send(
    d: &nw_ui_kit::Dispatch<Action>,
    overlay: bool,
    ev: &str,
    p: gpui::Point<gpui::Pixels>,
    extra: Value,
    w: &mut Window,
    a: &mut App,
) {
    let (x, y) = design(p);
    let mut op = json!({
        "op": "pointer", "world": if overlay { "overlay" } else { "card" },
        "ev": ev, "x": x, "y": y,
    });
    if let (Some(o), Some(e)) = (op.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    d(Action::Pets(op), w, a);
}

/// One world's pets: shadows under sprites, pointer ops on each pet.
fn layer(rt: &PetsRuntime, cx: &Cx, overlay: bool) -> AnyElement {
    let z = |v: f64| sx(v as f32);
    let mut root = div()
        .id(if overlay {
            "pets-overlay"
        } else {
            "pets-layer"
        })
        .absolute()
        .top(sx(0.))
        .left(sx(0.))
        .size_full();
    let mut items = rt.drawn(overlay);
    items.sort_by_key(|(it, _)| it.z);
    for (it, _) in &items {
        let sh = &it.shadow;
        if sh.opacity > 0.0 {
            let (w, h) = (sh.w * sh.scale, sh.h * sh.scale);
            root = root.child(
                div()
                    .absolute()
                    .left(z(sh.x + sh.w / 2.0 - w / 2.0))
                    .top(z(sh.y + sh.h / 2.0 - h / 2.0))
                    .w(z(w))
                    .h(z(h))
                    .rounded_full()
                    .bg(Rgba {
                        r: 0.,
                        g: 0.,
                        b: 0.,
                        a: sh.opacity as f32,
                    }),
            );
        }
    }
    for (it, spr) in &items {
        let Some((sp, f)) = spr else { continue };
        let frames = if it.flip { &sp.flipped } else { &sp.frames };
        let Some(fr) = frames.get(*f) else { continue };
        let (d1, d2, d3) = (
            cx.dispatch.clone(),
            cx.dispatch.clone(),
            cx.dispatch.clone(),
        );
        root = root.child(
            div()
                .id(eid(format!("pet-{overlay}-{}", it.id)))
                .absolute()
                .left(z(it.x))
                .top(z(it.y))
                .w(z(it.w))
                .h(z(it.h))
                .cursor(if it.held {
                    gpui::CursorStyle::ClosedHand
                } else {
                    gpui::CursorStyle::OpenHand
                })
                .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, w, a| {
                    let ev = if e.click_count >= 2 { "dbl" } else { "down" };
                    send(&d1, overlay, ev, e.position, json!({"button": 0}), w, a);
                    a.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, w, a| {
                    send(&d2, overlay, "menu", e.position, json!({}), w, a);
                    a.stop_propagation();
                })
                .on_scroll(move |e: &ScrollEvent, w, a| {
                    let dy = match e.delta {
                        ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)),
                        ScrollDelta::Lines(l) => f64::from(l.y) * 16.0,
                    };
                    send(&d3, overlay, "wheel", e.position, json!({"dy": -dy}), w, a);
                })
                .child(img(fr.clone()).size_full().object_fit(ObjectFit::Fill)),
        );
    }
    let (dm, du) = (cx.dispatch.clone(), cx.dispatch.clone());
    root.on_mouse_move(move |e: &MouseMoveEvent, w, a| {
        send(&dm, overlay, "move", e.position, json!({}), w, a);
    })
    .on_mouse_up(MouseButton::Left, move |e: &MouseUpEvent, w, a| {
        send(&du, overlay, "up", e.position, json!({}), w, a);
    })
    .into_any_element()
}

/// Pets walking on cards, absolutely positioned over the shell.
pub fn card_pets_layer(
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (window, app);
    layer(rt, cx, false)
}

/// Root content of the transparent desktop overlay window.
pub fn overlay_view(rt: &PetsRuntime, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (window, app);
    div()
        .size_full()
        .relative()
        .child(layer(rt, cx, true))
        .into_any_element()
}

#[cfg(test)]
mod readout_tests {
    use super::*;

    #[test]
    fn readout_widget_and_screen() {
        assert_eq!(pet_readout(1.0, 26., 1.0, false), "1.0x \u{b7} 26 px");
        assert_eq!(pet_readout(0.1, 26., 1.0, false), "0.1x \u{b7} 16 px (min)");
        assert_eq!(
            pet_readout(8.0, 100., 1.0, false),
            "8.0x \u{b7} 512 px (max)"
        );
        assert!(pet_readout(1.0, 26., 1.0, true).contains("mm"));
        assert_eq!(
            pet_readout(8.0, 100., 1.0, true),
            "8.0x \u{b7} capped at 512 px"
        );
        assert_eq!(
            pet_readout(0.1, 26., 1.0, true),
            "0.1x \u{b7} floored at 16 px"
        );
    }
}
