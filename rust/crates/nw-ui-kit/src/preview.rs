//! Shared preview / screenshot harness for screen owners (wave 4).
//!
//! `run_preview(title, size, build)` opens a normal window titled `title`,
//! renders `build(window, cx)` every frame, and when `--shot <png>` is on the
//! command line captures the window after ~1.2 s (PrintWindow, works while
//! covered), writes `<png>.ok` with `ok WxH` (or `shot-failed <why>`) and
//! quits. Without `--shot` it stays open for a human look.
//!
//! Used by every screen crate's `examples/preview_<screen>.rs` so all screenshots are
//! produced the same way. FAKE data only (nw-ui-state fixtures).

use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, Render, Size, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px,
};

type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct Preview {
    build: Build,
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::Theme::of(cx);
        div()
            .size_full()
            .bg(gpui::rgb(0x1b2330))
            .font(t.font())
            .text_color(t.ink)
            .child((self.build)(window, cx))
    }
}

/// `--shot <png>` value, if present.
pub fn shot_arg() -> Option<std::path::PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == "--shot")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from)
}

/// Value after `flag`, if present.
pub fn arg(flag: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

/// Open the preview. `build` is called every frame.
pub fn run_preview(
    title: &'static str,
    size: Size<f32>,
    build: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) {
    let shot = shot_arg();
    gpui_platform::application().run(move |cx: &mut App| {
        cx.set_global(crate::Theme::NET_WATCH);
        let b = Bounds::centered(None, gpui::size(px(size.width), px(size.height)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(b)),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| Preview {
                    build: Box::new(build),
                })
            },
        );
        cx.activate(true);
        let Some(shot) = shot else {
            window.detach_and_log_err(cx);
            return;
        };
        cx.spawn(async move |cx| {
            let ex = cx.background_executor().clone();
            if window.await.is_err() {
                let _ = std::fs::write(shot.with_extension("ok"), "shot-failed open_window\n");
                cx.update(|cx| cx.quit());
                return;
            }
            ex.timer(Duration::from_millis(1200)).await;
            #[cfg(any(windows, target_os = "linux"))]
            let res = crate::shot::capture(title, &shot);
            #[cfg(not(any(windows, target_os = "linux")))]
            let res: Result<(u32, u32), String> = Err("capture unavailable on this OS".into());
            let line = match res {
                Ok((w, h)) => format!("ok {w}x{h}\n"),
                Err(e) => format!("shot-failed {e}\n"),
            };
            let _ = std::fs::write(shot.with_extension("ok"), line);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
