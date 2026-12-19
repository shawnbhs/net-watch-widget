//! Pets screen preview: `cargo run -p nw-screen-pets --example preview_pets --
//! [--scenario pets_settings|full|overlay] [--shot <png>]`. FAKE data only: the
//! roster is built here and written to a temp dir; sprites come from
//! `app/assets/pets`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{IntoElement, ParentElement, Styled, div, size};
use nw_pets_engine::{Display, PaneRect};
use nw_screen_pets::PetsRuntime;
use nw_ui_kit::{Card, CardHead, SectionGlyph, preview, set_zoom, sx};
use nw_ui_state::{Cx, fixtures};
use serde_json::json;

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../app/assets/pets")
}

fn main() {
    let name = preview::arg("--scenario").unwrap_or_else(|| "pets_settings".into());
    let boot = now_ms();
    let base = if matches!(name.as_str(), "pets_settings" | "pets_packs" | "pets_maker") {
        "pets_settings"
    } else {
        "full"
    };
    let mut state = fixtures::by_name(base, boot).expect("fixture");
    set_zoom(state.scale as f32);
    let z = state.scale as f32;
    let data = tempfile::tempdir().expect("tmp");
    let mut rt = PetsRuntime::load(data.path(), &assets());
    let overlay = name == "overlay";
    for (sp, col, mode, nm) in [
        (
            "fox",
            "red",
            if overlay { "screen" } else { "widget" },
            "Fennec",
        ),
        (
            "dog",
            "brown",
            if overlay { "screen" } else { "widget" },
            "",
        ),
        ("panda", "brown", "screen", ""),
    ] {
        rt.apply(&json!({"op": "add", "species": sp, "color": col, "mode": mode, "name": nm}));
    }
    if name == "pets_packs" || name == "pets_maker" {
        // FAKE installed packs: copies of the fox art under other names.
        let (pets, shimeji) = (data.path().join("pets"), data.path().join("shimeji"));
        for (root, nm) in [(&pets, "Cosmo"), (&shimeji, "Hatsune")] {
            let dst = root.join(nm);
            std::fs::create_dir_all(&dst).unwrap();
            for e in std::fs::read_dir(assets().join("fox")).unwrap().flatten() {
                if e.path().is_file() {
                    std::fs::copy(e.path(), dst.join(e.file_name())).unwrap();
                }
            }
        }
        rt.set_user_dirs(&pets, &shimeji);
        rt.apply(&json!({"op": "ui", "picking": true}));
    }
    if name == "pets_maker" {
        let frames: Vec<String> = std::fs::read_dir(assets().join("fox"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "gif"))
            .take(4)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        rt.apply(&json!({"op": "maker_open", "open": true}));
        rt.apply(&json!({"op": "maker_frames", "paths": frames}));
        rt.apply(&json!({"op": "maker_range", "i": 0, "end": 1}));
        rt.apply(&json!({"op": "maker_range_add"}));
        rt.apply(&json!({"op": "maker_fps", "v": 6}));
        rt.apply(&json!({"op": "maker_size", "v": 64}));
        rt.maker.name = "Mochi".into();
    }
    rt.set_displays(vec![Display {
        id: "d0".into(),
        x: 0.0,
        y: 0.0,
        width: 900.0,
        height: 500.0,
        floor: 470.0,
        sf: Some(1.0),
        ppi: Some(96.0),
        k: None,
    }]);
    if name == "pets_settings" {
        state.flags.insert("pets-tuning".into(), true);
        rt.apply(&json!({"op": "ui", "picking": true, "chosen": "fox"}));
        let first = rt
            .store
            .state
            .pets
            .first()
            .and_then(|p| p.id().map(str::to_string));
        rt.apply(&json!({"op": "ui", "sizing": first}));
    }
    rt.set_cards(&[
        PaneRect {
            id: "a".into(),
            x: 12.0,
            y: 40.0,
            w: 340.0,
        },
        PaneRect {
            id: "b".into(),
            x: 12.0,
            y: 200.0,
            w: 340.0,
        },
    ]);
    rt.set_card_size(372.0, 330.0);
    let mut t = boot;
    for _ in 0..240 {
        t += 16.0;
        rt.tick(t);
    }
    let rt = Rc::new(RefCell::new(rt));
    let (cx, _log) = Cx::recording(boot);
    let win = match name.as_str() {
        "overlay" => size(900. * z, 500. * z + 30.),
        "full" => size(372. * z + 2., 330. * z + 40.),
        "pets_maker" => size(388. * z + 2., 1100. * z),
        "pets_packs" => size(388. * z + 2., 800. * z),
        _ => size(388. * z + 2., 700. * z),
    };
    preview::run_preview("nw-screen-pets preview", win, move |window, app| {
        let mut cx = cx.clone();
        cx.now_ms = now_ms();
        let mut r = rt.borrow_mut();
        if r.tick(t + (cx.now_ms - boot).min(200.0)) {
            window.request_animation_frame();
        }
        match name.as_str() {
            "overlay" => nw_screen_pets::overlay_view(&r, &cx, window, app),
            "full" => {
                let dummy = |top: f32, title: &'static str| {
                    div()
                        .absolute()
                        .left(sx(12.))
                        .top(sx(top))
                        .w(sx(340.))
                        .child(
                            Card::new(title)
                                .child(CardHead::new(title).icon(SectionGlyph::Paw))
                                .child(div().h(sx(90.))),
                        )
                };
                div()
                    .size_full()
                    .relative()
                    .child(dummy(40., "Network"))
                    .child(dummy(200., "Checks"))
                    .child(nw_screen_pets::card_pets_layer(&r, &cx, window, app))
                    .into_any_element()
            }
            _ => div()
                .p(sx(8.))
                .child(
                    div()
                        .w(sx(372.))
                        .child(nw_screen_pets::pets_settings(&state, &r, &cx, window, app)),
                )
                .into_any_element(),
        }
    });
}
