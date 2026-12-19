//! `cargo run -p nw-app --example overlay_preview -- [--shot <png>] [--secs 4]`
//! Opens the pets overlay with FAKE screen-mode pets (temp data dir) on one
//! fake 1200x700 display, ticks them, optionally captures the overlay window
//! (title "net-watch-rs overlay") after 2 s, and quits.
#![allow(dead_code)]

#[path = "../src/overlay.rs"]
mod overlay;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::App;
use nw_pets_engine::Display;
use nw_screen_pets::PetsRuntime;
use nw_ui_kit::{Theme, preview};
use serde_json::json;

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../app/assets/pets");
    let secs: u64 = preview::arg("--secs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);
    let shot = preview::shot_arg();
    let data = tempfile::tempdir().expect("tmp");
    let mut rt = PetsRuntime::load(data.path(), &assets);
    for (sp, col) in [("fox", "red"), ("dog", "brown"), ("panda", "brown")] {
        rt.apply(&json!({"op": "add", "species": sp, "color": col, "mode": "screen", "name": ""}));
    }
    rt.set_displays(vec![Display {
        id: "d0".into(),
        x: 60.0,
        y: 60.0,
        width: 1200.0,
        height: 700.0,
        floor: 730.0,
        sf: Some(1.0),
        ppi: Some(96.0),
        k: None,
    }]);
    let pets = Rc::new(RefCell::new(rt));
    gpui_platform::application().run(move |cx: &mut App| {
        cx.set_global(Theme::NET_WATCH);
        let mut ov = overlay::Overlay::new();
        let ex = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let start = std::time::Instant::now();
            let mut shot_done = shot.is_none();
            while start.elapsed() < Duration::from_secs(secs) {
                ex.timer(Duration::from_millis(33)).await;
                let p = pets.clone();
                cx.update(|cx| {
                    p.borrow_mut().tick(now_ms());
                    ov.sync(&p, cx);
                });
                if !shot_done && start.elapsed() > Duration::from_secs(2) {
                    shot_done = true;
                    if let Some(png) = &shot {
                        #[cfg(windows)]
                        let res = nw_ui_kit::shot::capture(overlay::OVERLAY_TITLE, png);
                        #[cfg(not(windows))]
                        let res: Result<(u32, u32), String> = Err("windows only".into());
                        let line = match res {
                            Ok((w, h)) => format!("ok {w}x{h}\n"),
                            Err(e) => format!("shot-failed {e}\n"),
                        };
                        let _ = std::fs::write(png.with_extension("ok"), line);
                    }
                }
            }
            // Close path: drop the screen pets, overlay must close itself.
            let ids: Vec<String> = pets
                .borrow()
                .store
                .state
                .pets
                .iter()
                .filter_map(|p| p.id().map(str::to_string))
                .collect();
            for id in ids {
                pets.borrow_mut().apply(&json!({"op": "remove", "id": id}));
            }
            ex.timer(Duration::from_millis(400)).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
