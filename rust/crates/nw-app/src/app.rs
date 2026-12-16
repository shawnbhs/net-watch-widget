//! The GPUI half of the shell: `AppView` owns the `UiState`, pumps engine
//! messages in, turns `Action`s into host commands / window effects and
//! renders the screen for the current mode. Decisions live in `plan.rs`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, Render, TitlebarOptions, Window, WindowBounds,
    WindowKind, WindowOptions, div, point, prelude::*, px, size,
};
use nw_host::{Host, HostOptions};
use nw_pets_engine as _;
use nw_screen_accounts::AccountsUi;
use nw_screen_pets::PetsRuntime;
use nw_ui_kit::{Theme, set_zoom};
use nw_ui_state::{Action, Cx, Mode, Sheet, UiState, fixtures};
use serde_json::Value;

use crate::cli::Run;
use crate::plan::{self, Side};

const TITLE: &str = "Net Watch";
/// Unique shot-mode title so the capture never grabs another Net Watch window.
const SHOT_TITLE: &str = "net-watch-rs shot";

pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

pub struct AppView {
    st: UiState,
    host: Option<Host>,
    pets: PetsRuntime,
    accounts: Option<AccountsUi>,
    updater: Option<nw_updater::UpdaterHandle>,
    data_dir: std::path::PathBuf,
    /// Measured content size (logical px), written by the prepaint hook.
    measured: Rc<Cell<(f32, f32)>>,
    last_size: (f32, f32),
    /// Shot mode: window is opaque (PrintWindow), so paint a dark backdrop.
    backdrop: bool,
}

impl AppView {
    fn new(st: UiState, host: Option<Host>, data_dir: std::path::PathBuf) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_default();
        let assets = plan::pets_assets(std::env::var("NW_PETS_ASSETS").ok(), &exe_dir, |p| {
            p.exists()
        });
        Self {
            pets: PetsRuntime::load(&data_dir, &assets),
            st,
            host,
            accounts: None,
            updater: None,
            data_dir,
            measured: Rc::new(Cell::new((0.0, 0.0))),
            last_size: (0.0, 0.0),
            backdrop: false,
        }
    }

    /// Drain the bus, tick, poll the updater. True = redraw.
    fn pump(&mut self) -> bool {
        let now = now_ms();
        let mut dirty = false;
        if let Some(h) = &self.host {
            for m in h.ui.drain() {
                self.st.apply(&m, now);
                dirty = true;
            }
        }
        if let Some(v) = self.updater.as_ref().and_then(|u| u.poll()) {
            self.st.update = Some(v);
            dirty = true;
        }
        crate::logger::check();
        dirty |= self.st.tick(now);
        dirty |= self.pets.tick(now);
        dirty
    }

    fn act(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        let now = now_ms();
        let cmd = self.st.reduce_action(&a, now);
        if let (Some(c), Some(h)) = (cmd, &self.host) {
            h.ui.send(c);
        }
        match plan::side_effect(&a, &self.st) {
            Side::None | Side::Relayout => {}
            // ponytail: window move uses gpui's native loop; shell-state
            // snapping/dock on drag end is the upgrade (ShellState).
            Side::StartDrag => window.start_window_move(),
            Side::Scale(save) => {
                set_zoom(self.st.scale as f32);
                if let (Some(v), Some(h)) = (save, &self.host) {
                    h.ui.send(serde_json::json!({"cmd": "scale", "value": v}));
                }
            }
            Side::SavePicks(p) => {
                plan::save_picks(&plan::picks_path(&self.data_dir), &p);
            }
            Side::Pets(op) => {
                self.pets.apply(&op);
            }
            Side::UpdateAccept => {
                if let Some(u) = &self.updater {
                    u.accept();
                }
            }
            Side::UpdateLater => {
                if let Some(u) = &self.updater {
                    u.later();
                }
            }
            Side::UpdateCheckNow => {
                if let Some(u) = &self.updater {
                    u.check_now();
                }
            }
            Side::Quit => cx.quit(),
        }
        cx.notify();
    }

    fn body(&mut self, cxs: &Cx, window: &mut Window, app: &mut App) -> Vec<AnyElement> {
        let s = self.st.clone();
        let picker =
            (s.sheet == Sheet::Picker).then(|| nw_screen_ai::picker_sheet(&s, cxs, window, app));
        match s.mode {
            Mode::Mini => vec![nw_screen_mini::mini_bar_with(&s, picker, cxs, window, app)],
            Mode::Compact => vec![
                nw_screen_compact::title_card(&s, cxs, window, app),
                nw_screen_compact::compact_with(&s, picker, cxs, window, app),
                nw_screen_chrome::footer(&s, cxs, window, app),
            ],
            Mode::Full => {
                let accounts = if s.sc.ai.get("accounts").is_some_and(Value::is_array) {
                    let ui = self
                        .accounts
                        .get_or_insert_with(|| AccountsUi::new(window, app, cxs.dispatch.clone()));
                    Some(nw_screen_accounts::accounts(&s, ui, cxs, window, app))
                } else {
                    None
                };
                let mut v = vec![
                    nw_screen_compact::title_card(&s, cxs, window, app),
                    nw_screen_full::net_cards(&s, cxs, window, app),
                    nw_screen_full::checks_card(&s, cxs, window, app),
                    nw_screen_ai::ai_card(&s, accounts, cxs, window, app),
                    nw_screen_pets::pets_card(&s, &self.pets, cxs, window, app),
                ];
                if s.update.is_some() {
                    v.push(nw_screen_chrome::update_prompt(&s, cxs, window, app));
                }
                v.push(nw_screen_chrome::footer(&s, cxs, window, app));
                v
            }
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_ms();
        set_zoom(self.st.scale as f32);
        let t = Theme::of(cx);
        let me = cx.entity().downgrade();
        let me2 = me.clone();
        let dispatch: nw_ui_kit::Dispatch<Action> = Rc::new(move |a, w, app| {
            if let Some(e) = me.upgrade() {
                e.update(app, |v, cx| v.act(a, w, cx));
            }
        });
        let cxs = Cx {
            dispatch,
            now_ms: now,
        };
        let children = self.body(&cxs, window, cx);
        let shell = nw_screen_chrome::shell(&self.st, children, &cxs, window, cx);
        let measured = self.measured.clone();
        // Window follows content (React's ResizeObserver, App.jsx:307).
        let want = measured.get();
        // fitScale (App.jsx:221-232): the ceiling keeps the widget on screen.
        if want.0 > 1.0
            && let Some(d) = window.display(cx)
        {
            let a = d.visible_bounds().size;
            let fit = plan::fit_scale(
                (f64::from(want.0), f64::from(want.1)),
                self.st.scale,
                (f64::from(f32::from(a.width)), f64::from(f32::from(a.height))),
            );
            if self.st.fit_max != Some(fit) {
                self.st.fit_max = Some(fit);
                let c = nw_ui_state::clamp_scale(self.st.scale, Some(fit));
                if c != self.st.scale {
                    self.st.scale = c;
                    cx.notify();
                }
            }
        }
        if want.0 > 1.0 && want.1 > 1.0 && want != self.last_size {
            self.last_size = want;
            window.resize(size(px(want.0), px(want.1)));
        }
        // Content-sized child: no stretch, no shrink, so `measured` is the
        // content and not the (possibly too small) window.
        let backdrop = self.backdrop;
        div()
            .flex()
            .items_start()
            .justify_start()
            .when(backdrop, |d| d.bg(gpui::rgb(0x0b0f16)))
            .font(t.font())
            .text_color(t.ink)
            .on_children_prepainted(move |b: Vec<Bounds<gpui::Pixels>>, _, app| {
                if let Some(b) = b.first() {
                    let m = (f32::from(b.size.width), f32::from(b.size.height));
                    if measured.get() != m {
                        measured.set(m);
                        if let Some(e) = me2.upgrade() {
                            e.update(app, |_, cx| cx.notify());
                        }
                    }
                }
            })
            .child(div().flex_none().child(shell))
    }
}

fn initial_size(mode: Mode, scale: f64) -> gpui::Size<gpui::Pixels> {
    let s = scale as f32;
    match mode {
        Mode::Mini => size(px(120.0 * s), px(40.0 * s)),
        Mode::Compact => size(px(372.0 * s), px(300.0 * s)),
        Mode::Full => size(px(372.0 * s), px(760.0 * s)),
    }
}

/// Entry from `main` for every widget run mode.
pub fn run(run: Run) {
    let fake = run.fake();
    let (shot, scenario) = match &run {
        Run::Shot { png, scenario } => (Some(png.clone()), Some(scenario.clone())),
        _ => (None, None),
    };
    let smoke = matches!(run, Run::Smoke);
    let hidden = matches!(run, Run::Normal { hidden: true, .. });

    let cfg = nw_core::Config::load_default();
    let data_dir = if fake {
        std::env::temp_dir().join("net-watch-fake")
    } else {
        nw_core::app_data_dir(&cfg)
    };
    let _ = std::fs::create_dir_all(&data_dir);

    let (st, host) = match &scenario {
        Some(name) => {
            let mut st = fixtures::by_name(name, now_ms()).unwrap_or_else(|| {
                eprintln!("unknown scenario {name}");
                std::process::exit(2)
            });
            st.boot_ms = now_ms() - 10_000.0;
            (st, None)
        }
        None => {
            let st = UiState {
                boot_ms: now_ms(),
                picks: plan::load_picks(&plan::picks_path(&data_dir)),
                ..Default::default()
            };
            (st, Some(nw_host::start(HostOptions { cfg, fake })))
        }
    };

    gpui_platform::application().run(move |app: &mut App| {
        app.set_global(Theme::NET_WATCH);
        let mode = st.mode;
        let scale = st.scale;
        let frameless = shot.is_none();
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(60.0), px(40.0)),
                initial_size(mode, scale),
            ))),
            // Title kept (frameless PopUp) so shot mode can FindWindow it.
            titlebar: Some(TitlebarOptions {
                title: Some(if frameless { TITLE } else { SHOT_TITLE }.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::PopUp,
            window_background: if frameless {
                gpui::WindowBackgroundAppearance::Transparent
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            },
            show: !hidden,
            focus: false,
            ..Default::default()
        };
        let data_dir2 = data_dir.clone();
        let handle = app.open_window(opts, move |_, cx| {
            cx.new(move |cx: &mut Context<AppView>| {
                let mut v = AppView::new(st, host, data_dir2);
                v.backdrop = !frameless;
                if !fake
                    && plan::is_velopack_install(
                        &std::env::current_exe().unwrap_or_default(),
                        |p| p.exists(),
                    )
                {
                    v.updater = nw_updater::spawn(nw_updater::VelopackBackend::new(), || {}).ok();
                }
                // 50 ms pump: bus -> state -> redraw.
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                        let ok = this.update(cx, |v, cx| {
                            if v.host.as_ref().is_some_and(|h| h.quit_requested()) {
                                cx.quit();
                            }
                            if v.pump() || v.measured.get() != v.last_size {
                                cx.notify();
                            }
                        });
                        if ok.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                v
            })
        });
        app.spawn(async move |cx| {
            if handle.await.is_err() {
                eprintln!("open_window failed");
                cx.update(|cx| cx.quit());
                return;
            }
            if let Some(png) = shot {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                #[cfg(windows)]
                let res = nw_ui_kit::shot::capture(SHOT_TITLE, &png);
                #[cfg(not(windows))]
                let res: Result<(u32, u32), String> = Err("windows only".into());
                let line = match res {
                    Ok((w, h)) => format!(
                        "ok {w}x{h}
"
                    ),
                    Err(e) => format!(
                        "shot-failed {e}
"
                    ),
                };
                let _ = std::fs::write(png.with_extension("ok"), line);
                cx.update(|cx| cx.quit());
            } else if smoke {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let f = plan::smoke_file(&std::env::temp_dir());
                let _ = std::fs::write(
                    f, "ok
",
                );
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
