//! Install pack / "Make your own" sheet / installed packs (W5-PETS-UI).

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
};
use nw_ui_kit::theme::{radius, space, tabular, white};
use nw_ui_kit::{Theme, sx, tooltip};
use nw_ui_state::{Action, Cx};
use serde_json::{Value, json};

use crate::PetsRuntime;
use crate::view::{act, button, eid, link, step_btn, stepper, text, text_field};

/// Open the platform picker (gpui 0.3 `App::prompt_for_paths`); on a choice
/// dispatch `Action::Pets(mk(paths))`. Cancel / no portal = nothing happens.
fn pick_paths(
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    directories: bool,
    prompt: &'static str,
    mk: fn(Vec<String>) -> Value,
) {
    let rx = app.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories,
        multiple: true,
        prompt: Some(SharedString::from(prompt)),
    });
    let d = cx.dispatch.clone();
    window
        .spawn(app, async move |w| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let v: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                w.update(|win, a| d(Action::Pets(mk(v)), win, a)).ok();
            }
        })
        .detach();
}

fn install_op(v: Vec<String>) -> Value {
    json!({"op": "install_pack", "paths": v})
}
fn frames_op(v: Vec<String>) -> Value {
    json!({"op": "maker_frames", "paths": v})
}

/// Buttons row, the maker sheet (when open) and the installed list.
pub(crate) fn packs_ui(
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> Vec<AnyElement> {
    let c1 = cx.clone();
    let mut out = vec![
        div()
            .px(sx(space::CARD_X))
            .pt(sx(6.))
            .flex()
            .gap(sx(6.))
            .child(
                button("pets-install".into(), "Install pack\u{2026}", false, t)
                    .flex_1()
                    .tooltip(tooltip(
                        "Install a pet pack (.zip or folder); Shimeji packs work too",
                    ))
                    .on_click(move |_, w, a| pick_paths(&c1, w, a, true, "Install", install_op)),
            )
            .child(
                button(
                    "pets-maker-toggle".into(),
                    if rt.maker_open {
                        "Close maker"
                    } else {
                        "Make your own\u{2026}"
                    },
                    false,
                    t,
                )
                .flex_1()
                .tooltip(tooltip("Build your own pet from picture frames"))
                .on_click(act(cx, json!({"op": "maker_open", "open": !rt.maker_open}))),
            )
            .into_any_element(),
    ];
    if rt.maker_open {
        out.push(maker_sheet(rt, cx, window, app, t));
    }
    if !rt.packs.is_empty() {
        out.push(pack_list(rt, cx, t));
    }
    out
}

fn pack_list(rt: &PetsRuntime, cx: &Cx, t: &Theme) -> AnyElement {
    let bad = t.bad;
    let mut ul = div()
        .mt(sx(6.))
        .px(sx(space::CARD_X))
        .flex()
        .flex_col()
        .gap(sx(3.))
        .child(text(t, 9., t.faint, "INSTALLED PACKS"));
    for p in &rt.packs {
        let ic = match &p.icon_path {
            Some(path) => img(path.clone())
                .size(sx(18.))
                .flex_shrink_0()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div().size(sx(18.)).flex_shrink_0().into_any_element(),
        };
        ul = ul.child(
            div()
                .flex()
                .items_center()
                .gap(sx(space::GAP))
                .child(ic)
                .child(div().flex_1().min_w_0().overflow_hidden().child(text(
                    t,
                    10.,
                    t.ink_2,
                    p.name.clone(),
                )))
                .child(text(t, 9., t.faint, p.kind.label()))
                .child(
                    div()
                        .id(eid(format!("pets-pack-rm-{}-{}", p.kind.as_str(), p.name)))
                        .px(sx(2.))
                        .text_size(sx(12.))
                        .text_color(t.faint)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(bad))
                        .tooltip(tooltip("Remove this pack"))
                        .on_click(act(
                            cx,
                            json!({"op": "pack_remove", "name": p.name, "kind": p.kind.as_str()}),
                        ))
                        .child("\u{2715}"),
                ),
        );
    }
    ul.into_any_element()
}

fn mini_step(
    id: String,
    label: &str,
    shown: String,
    down: Value,
    up: Value,
    cx: &Cx,
    t: &Theme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(sx(3.))
        .child(text(t, 8.5, t.faint, label.to_string()))
        .child(step_btn(format!("{id}-dn"), "\u{2212}", t).on_click(act(cx, down)))
        .child(
            div()
                .min_w(sx(16.))
                .flex()
                .justify_center()
                .text_size(sx(9.5))
                .font_features(tabular())
                .text_color(t.ink_2)
                .child(shown),
        )
        .child(step_btn(format!("{id}-up"), "+", t).on_click(act(cx, up)))
        .into_any_element()
}

fn range_op(i: usize, a: Option<&str>, s: Option<usize>, e: Option<usize>) -> Value {
    let mut o = json!({"op": "maker_range", "i": i});
    if let Some(a) = a {
        o["action"] = json!(a);
    }
    if let Some(s) = s {
        o["start"] = json!(s);
    }
    if let Some(e) = e {
        o["end"] = json!(e);
    }
    o
}

fn maker_sheet(
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
    t: &Theme,
) -> AnyElement {
    let m = &rt.maker;
    let bad = t.bad;
    let mut col = div()
        .mt(sx(6.))
        .mx(sx(space::CARD_X))
        .p(sx(8.))
        .flex()
        .flex_col()
        .gap(sx(6.))
        .rounded(sx(radius::MD))
        .border_1()
        .border_color(t.edge_soft)
        .bg(white(0.04))
        .child(text(t, 10.5, t.ink, "Make your own pet"));
    col = col.child(text_field(
        "pets-maker-name".into(),
        &m.name,
        "Pet name",
        "maker_name",
        cx,
        window,
        app,
        t,
    ));
    let c = cx.clone();
    let mut files = div().flex().flex_col().gap(sx(2.)).child(
        div()
            .flex()
            .items_center()
            .child(div().flex_1().child(text(
                t,
                9.,
                t.faint,
                format!("FRAMES ({})", m.frames.len()),
            )))
            .child(
                button("pets-maker-pick".into(), "Pick frames\u{2026}", false, t)
                    .px(sx(8.))
                    .on_click(move |_, w, a| pick_paths(&c, w, a, false, "Use frames", frames_op)),
            ),
    );
    if m.frames.is_empty() {
        files = files.child(text(
            t,
            9.5,
            t.faint,
            "No frames yet. PNG or GIF, in play order.",
        ));
    }
    let mut list = div()
        .id("pets-maker-frames")
        .max_h(sx(70.))
        .overflow_y_scroll()
        .flex()
        .flex_col();
    for (i, f) in m.frames.iter().enumerate() {
        let nm = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(sx(4.))
                .child(
                    img(f.clone())
                        .size(sx(14.))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Contain),
                )
                .child(text(t, 9., t.muted, format!("{i}")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(text(t, 9.5, t.ink_2, nm)),
                )
                .child(
                    div()
                        .id(eid(format!("pets-maker-frm-rm-{i}")))
                        .text_size(sx(11.))
                        .text_color(t.faint)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(bad))
                        .on_click(act(cx, json!({"op": "maker_frame_rm", "i": i})))
                        .child("\u{2715}"),
                ),
        );
    }
    col = col.child(files.child(list));
    if !m.frames.is_empty() {
        col = col.child(text(t, 9., t.faint, "ACTIONS (frame ranges)"));
        for (i, r) in m.mapping.iter().enumerate() {
            let prev = crate::maker::cycle_action(&r.action, -1);
            let next = crate::maker::cycle_action(&r.action, 1);
            col = col.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(sx(6.))
                    .child(mini_step(
                        format!("pets-maker-act-{i}"),
                        "",
                        r.action.clone(),
                        range_op(i, Some(prev), None, None),
                        range_op(i, Some(next), None, None),
                        cx,
                        t,
                    ))
                    .child(mini_step(
                        format!("pets-maker-from-{i}"),
                        "from",
                        r.start.to_string(),
                        range_op(i, None, Some(r.start.saturating_sub(1)), None),
                        range_op(i, None, Some(r.start + 1), None),
                        cx,
                        t,
                    ))
                    .child(mini_step(
                        format!("pets-maker-to-{i}"),
                        "to",
                        r.end.to_string(),
                        range_op(i, None, None, Some(r.end.saturating_sub(1))),
                        range_op(i, None, None, Some(r.end + 1)),
                        cx,
                        t,
                    ))
                    .child(
                        div()
                            .id(eid(format!("pets-maker-rng-rm-{i}")))
                            .text_size(sx(11.))
                            .text_color(t.faint)
                            .cursor_pointer()
                            .hover(move |s| s.text_color(bad))
                            .on_click(act(cx, json!({"op": "maker_range_rm", "i": i})))
                            .child("\u{2715}"),
                    ),
            );
        }
        col = col.child(
            link("pets-maker-range-add".into(), "+ Add action", t)
                .on_click(act(cx, json!({"op": "maker_range_add"}))),
        );
    }
    col = col
        .child(stepper(
            "pets-maker-fps",
            "Speed",
            format!("{} fps", m.fps),
            f64::from(m.fps),
            (
                f64::from(crate::maker::FPS_MIN),
                f64::from(crate::maker::FPS_MAX),
                1.,
            ),
            |v| json!({"op": "maker_fps", "v": v as u64}),
            cx,
            t,
        ))
        .child(stepper(
            "pets-maker-size",
            "Size",
            format!("{} px", m.size),
            f64::from(m.size),
            (
                f64::from(crate::maker::SIZE_MIN),
                f64::from(crate::maker::SIZE_MAX),
                8.,
            ),
            |v| json!({"op": "maker_size", "v": v as u64}),
            cx,
            t,
        ));
    if let Some(f) = m.preview_frame(cx.now_ms).and_then(|i| m.frames.get(i)) {
        if m.frames.len() > 1 {
            window.request_animation_frame();
        }
        let box_px = (m.size as f32).clamp(24., 96.);
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(sx(8.))
                .child(text(t, 9., t.faint, "PREVIEW"))
                .child(
                    div()
                        .size(sx(box_px + 8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(sx(radius::MD))
                        .bg(white(0.06))
                        .child(
                            img(f.clone())
                                .size(sx(box_px))
                                .object_fit(ObjectFit::Contain),
                        ),
                ),
        );
    }
    let problem = m.problem();
    let create = button("pets-maker-create".into(), "Create pet", true, t).w_full();
    let create = match problem {
        None => create.on_click(act(cx, json!({"op": "maker_create"}))),
        Some(_) => create.opacity(0.5),
    };
    if let Some(p) = problem {
        col = col.child(text(t, 9., t.faint, p));
    }
    col.child(create).into_any_element()
}
