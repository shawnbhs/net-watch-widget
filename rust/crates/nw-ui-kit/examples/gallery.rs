//! Net Watch UI-kit gallery: every component in every state.
//!
//! `cargo run -p nw-ui-kit --example gallery` opens the window.
//! `--smoke` retargets the meters at 1 s (so the 500 ms transitions run),
//! captures the window to PNG at 2.6 s (Windows only; path from `--shot <png>`,
//! default `%TEMP%\nw-ui-kit-gallery.png`), writes
//! `%TEMP%\nw-ui-kit-gallery-ok.txt` and quits at 3 s.

use std::time::Duration;

use gpui::{
    App, Bounds, Context, FontWeight, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb, size,
};
use gpui_platform::application;
use nw_ui_kit::theme::{size as fs, white};
use nw_ui_kit::{
    Bar, Card, CardHead, Cell, CountryChip, FadeScroll, Figure, FooterGlyph, Hue, IconButton,
    Meter, NetDot, PrimaryButton, Provider, ProviderIcon, Ring, Row, SectionGlyph, SectionIcon,
    Surface, Theme, glass_text, pair, widgets::Pill,
};

const TITLE: &str = "Net Watch UI Kit Gallery";
const PERSIAN: &str = "سلام ۱۲۳";
const FLAG: &str = "🇬🇧";

struct Gallery {
    phase: usize,
    copied: Option<SharedString>,
}

/// Values per phase so the gallery shows the seeded first paint, then animates.
fn vals(phase: usize) -> [Option<f64>; 6] {
    if phase.is_multiple_of(2) {
        [
            Some(12.0),
            Some(46.0),
            Some(74.0),
            Some(93.0),
            None,
            Some(100.0),
        ]
    } else {
        [
            Some(64.0),
            Some(8.0),
            Some(91.0),
            Some(71.0),
            None,
            Some(35.0),
        ]
    }
}

fn label(text: &str, t: &Theme) -> impl IntoElement {
    div()
        .px(px(12.))
        .pt(px(6.))
        .text_size(px(fs::CELL_LABEL))
        .text_color(t.faint)
        .child(text.to_uppercase())
}

impl Gallery {
    fn cards_states(&self, t: &Theme) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap(px(8.));
        for (i, (s, name)) in [
            (Surface::Rest, "rest"),
            (Surface::Flat, "flat"),
            (Surface::Solo, "solo"),
        ]
        .into_iter()
        .enumerate()
        {
            col = col.child(
                pair()
                    .child(
                        Card::new(("card", i * 2))
                            .surface(s)
                            .rise(Duration::from_millis(40 * i as u64))
                            .pb(px(8.))
                            .child(
                                CardHead::new(format!("{name} card"))
                                    .icon(SectionGlyph::Globe)
                                    .tight(true),
                            )
                            .child(Row::new(("cr", i * 2), "State", format!("{name} · normal"))),
                    )
                    .child(
                        Card::new(("card", i * 2 + 1))
                            .surface(s)
                            .alert(true)
                            .rise(Duration::from_millis(40 * i as u64 + 20))
                            .pb(px(8.))
                            .child(
                                CardHead::new(format!("{name} alert"))
                                    .icon(SectionGlyph::Shield)
                                    .tight(true),
                            )
                            .child(
                                Row::new(("cr", i * 2 + 1), "State", format!("{name} · alert"))
                                    .tone(t.warn),
                            ),
                    ),
            );
        }
        col
    }

    fn main_card(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let copied = self.copied.clone();
        Card::new("main")
            .pb(px(8.))
            .child(
                CardHead::new("Public IP")
                    .icon(SectionGlyph::Globe)
                    .right(div().flex().gap(px(6.)).items_center().child(CountryChip::new("cc1", Some("gb"))).child(
                        CountryChip::new("cc2", Some("IR")).small(true),
                    )),
            )
            .child(Figure::new("fig", "203.0.113.47").on_copy(cx.listener(|this, _, _, cx| {
                this.copied = Some("203.0.113.47".into());
                cx.notify();
            })))
            .child(Figure::new("fig2", PERSIAN))
            .child(Row::new("r1", "ISP", "Example Telecom AS64500").title("Full ISP name tooltip"))
            .child(Row::new("r2", "Persian", PERSIAN))
            .child(Row::new("r3", "Flag", format!("{FLAG} United Kingdom")))
            .child(Row::new("r4", "Ping", "42 ms").mono(true).tone(t.good))
            .child(Row::new("r5", "Loss", "50%").mono(true).tone(t.bad))
            .child(Row::new("r6", "Busy", "toggling…").tone(t.warn))
            .child(
                Row::new("r7", "Copyable", copied.unwrap_or_else(|| "click me".into()))
                    .on_copy(cx.listener(|this, _, _, cx| {
                        this.copied = Some("row copied".into());
                        cx.notify();
                    })),
            )
            .child(Row::new(
                "r8",
                "Wrapped",
                "AS64500 Example Telecommunication Company with a very long description that wraps",
            )
            .wrap(true))
            .child(Row::new("r9", "Truncated", "AS64500 Example Telecommunication Company with a very long description that truncates"))
            .child(Row::new("r10", "Wide label", "label width 110").label_width(110.))
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .child(Cell::new("ASN", "AS64500 Example Telecommunication Co."))
                    .child(Cell::new("DNS leak", "none").tone(t.good))
                    .child(Cell::new("Proxy", "detected").tone(t.bad))
                    .child(Cell::new("Persian", PERSIAN)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .px(px(12.))
                    .pt(px(6.))
                    .child(Pill::new("p1", "ipinfo").title("Open ipinfo.io"))
                    .child(Pill::new("p2", "bgp.he"))
                    .child(Pill::new("p3", PERSIAN))
                    .child(PrimaryButton::new("pb", "Save").title("Save picks").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.phase += 1;
                            cx.notify();
                        },
                    ))),
            )
    }

    fn meters_card(&self, t: &Theme) -> impl IntoElement {
        let v = vals(self.phase);
        let mut rings = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .items_center();
        rings = rings
            .child(Ring::new("g0", "CPU", v[0]))
            .child(Ring::new("g1", "RAM", v[1]))
            .child(Ring::new("g2", "GPU", v[2]))
            .child(Ring::new("g3", "Disk", v[3]))
            .child(Ring::new("g4", "Net", v[4]).note("no reading yet"))
            .child(Ring::new("g5", "5h", v[0]).hue(Hue::Ai).reset("2h 5m"))
            .child(Ring::new("g6", "7d", v[1]).hue(Hue::Ai).thin(true))
            .child(Ring::new("g7", "Claude", v[3]).color(Provider::Claude.accent()))
            .child(
                Ring::new("g8", "Codex", v[2])
                    .color(Provider::Codex.accent())
                    .thin(true),
            )
            .child(Ring::new("g9", "stale", v[1]).stale(true).note("timeout"))
            .child(Ring::new("g10", "full", v[5]));
        let mut meters = div().flex().flex_col().gap(px(6.)).px(px(12.)).py(px(4.));
        for (i, (name, val)) in ["cpu", "ram", "gpu", "disk", "net", "max"]
            .iter()
            .zip(v)
            .enumerate()
        {
            meters = meters.child(
                Meter::new(("m", i), *name, val)
                    .fallback("n/a")
                    .title(format!("{name} meter")),
            );
        }
        meters = meters
            .child(
                Meter::new("mbrand", "claude", v[1])
                    .tone(Provider::Claude.accent().opacity(0xaa as f32 / 255.0)),
            )
            .child(
                div().flex().flex_col().gap(px(4.)).children([
                    Bar::new("b0", v[0]).into_any_element(),
                    Bar::new("b1", v[2])
                        .tone(t.bar_fill_for(v[2]))
                        .into_any_element(),
                    Bar::new("b2", v[3])
                        .tone(t.bar_fill_for(v[3]))
                        .into_any_element(),
                    Bar::new("b3", None).into_any_element(),
                ]),
            );
        Card::new("meters")
            .pb(px(8.))
            .child(CardHead::new("Rings · bars · meters").icon(SectionGlyph::Chip))
            .child(rings)
            .child(meters)
    }

    fn icons_card(&self, t: &Theme) -> impl IntoElement {
        let mut providers = div().flex().flex_wrap().gap(px(8.)).px(px(12.)).py(px(4.));
        for (i, p) in Provider::ALL.iter().enumerate() {
            providers = providers.child(ProviderIcon::new(*p).size(20.).id(("pi", i)));
        }
        let mut muted = div().flex().flex_wrap().gap(px(8.)).px(px(12.)).py(px(4.));
        for (i, p) in Provider::ALL.iter().enumerate() {
            muted = muted.child(ProviderIcon::new(*p).size(16.).muted(true).id(("pm", i)));
        }
        let mut sections = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .items_center();
        for g in SectionGlyph::ALL {
            sections = sections.child(SectionIcon::new(*g));
        }
        sections = sections.child(SectionIcon::new(SectionGlyph::Signal).size(24.));
        let mut footer = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .items_center();
        for (i, g) in FooterGlyph::ALL.iter().enumerate() {
            footer = footer.child(IconButton::new(("ib", i), *g, g.key()));
        }
        footer = footer
            .child(IconButton::new("ib-spin", FooterGlyph::Refresh, "Refreshing").spinning(true))
            .child(IconButton::new("ib-active", FooterGlyph::Lock, "Locked").active(true))
            .child(IconButton::new("ib-tone", FooterGlyph::Power, "Network").tone(t.good))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .px(px(4.))
                    .children([
                        NetDot::new(true, false),
                        NetDot::new(false, false),
                        NetDot::new(true, true),
                    ]),
            )
            .child(CountryChip::new("cc3", None))
            .child(CountryChip::new("cc4", Some("USA")).small(true));
        Card::new("icons")
            .pb(px(8.))
            .child(CardHead::new("Icons").icon(SectionGlyph::Spark))
            .child(label("13 providers", t))
            .child(providers)
            .child(label("muted", t))
            .child(muted)
            .child(label("section badges (19 / 24)", t))
            .child(sections)
            .child(label("icon buttons · net dots · chips", t))
            .child(footer)
    }

    fn scroll_card(&self, t: &Theme) -> impl IntoElement {
        let mut list = FadeScroll::new("fs", 104.);
        for i in 0..14usize {
            let text = if i == 3 {
                PERSIAN.to_string()
            } else {
                format!("account {i:02}")
            };
            list = list.child(Row::new(("fr", i), format!("Row {i}"), text).mono(true));
        }
        Card::new("scroll")
            .pb(px(8.))
            .child(
                CardHead::new("Fade scroll")
                    .icon(SectionGlyph::Route)
                    .tight(true),
            )
            .child(list)
            .child(
                div()
                    .px(px(12.))
                    .text_size(px(fs::PILL))
                    .text_color(t.muted)
                    .child(glass_text(
                        "scroll the list: 14px fades appear at hidden edges",
                        t,
                    )),
            )
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(cx);
        div()
            .id("root")
            .size_full()
            .font(t.font())
            .text_size(px(fs::BASE))
            .text_color(t.ink)
            .bg(linear_gradient(
                135.0,
                linear_color_stop(rgb(0x1d3b6b), 0.0),
                linear_color_stop(rgb(0x6b3f78), 1.0),
            ))
            .overflow_y_scroll()
            .p(px(12.))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(372.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(self.main_card(&t, cx))
                            .child(self.scroll_card(&t)),
                    )
                    .child(
                        div()
                            .w(px(372.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(self.meters_card(&t))
                            .child(self.icons_card(&t))
                            .child(self.cards_states(&t)),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .text_size(px(fs::PILL))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white(0.7))
                    .line_height(relative(1.4))
                    .child(format!("phase {} · click Save to retarget meters · hover rows, pills, rings for tooltips", self.phase)),
            )
    }
}

#[cfg(windows)]
mod shot {
    //! Window capture: FindWindowW by title, PrintWindow(PW_RENDERFULLCONTENT)
    //! into a memory DC (works when the window is covered/unfocused, and
    //! captures DirectComposition content), GetDIBits to top-down BGRA, PNG.
    //! PrintWindow is declared by raw FFI because the workspace `windows`
    //! crate does not enable `Win32_Storage_Xps` (CONTRACT ISSUES).
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HDC, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
    use windows::core::HSTRING;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
    }
    const PW_RENDERFULLCONTENT: u32 = 2;

    pub fn capture(title: &str, out: &std::path::Path) -> Result<(u32, u32), String> {
        // SAFETY: plain Win32 GDI calls on handles we create and release here;
        // every buffer passed is sized from the same w/h; PrintWindow matches
        // the documented user32 signature (HWND, HDC, UINT) -> BOOL.
        unsafe {
            let hwnd = FindWindowW(None, &HSTRING::from(title))
                .map_err(|e| format!("FindWindowW: {e}"))?;
            let mut r = RECT::default();
            GetWindowRect(hwnd, &mut r).map_err(|e| format!("GetWindowRect: {e}"))?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 {
                return Err(format!("bad rect {w}x{h}"));
            }
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let printed = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            SelectObject(mem, old);
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            if printed == 0 {
                return Err("PrintWindow failed".into());
            }
            if lines != h {
                return Err(format!("GetDIBits copied {lines}/{h} lines"));
            }
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            image::save_buffer(
                out,
                &buf,
                w as u32,
                h as u32,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| format!("png: {e}"))?;
            Ok((w as u32, h as u32))
        }
    }
}

fn arg_after(flag: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let smoke = std::env::args().any(|a| a == "--smoke");
    let shot_path = arg_after("--shot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("nw-ui-kit-gallery.png"));
    application().run(move |cx: &mut App| {
        cx.set_global(Theme::NET_WATCH);
        let b = Bounds::centered(None, size(px(784.), px(1000.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(b)),
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| Gallery {
                    phase: 0,
                    copied: None,
                })
            },
        );
        cx.activate(true);
        if !smoke {
            window.detach_and_log_err(cx);
            return;
        }
        cx.spawn(async move |cx| {
            let ex = cx.background_executor().clone();
            let window = match window.await {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("open_window failed: {e}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            ex.timer(Duration::from_millis(1000)).await;
            let _ = window.update(cx, |g, _, cx| {
                g.phase += 1;
                cx.notify();
            });
            ex.timer(Duration::from_millis(1600)).await;
            #[cfg(windows)]
            let shot = shot::capture(TITLE, &shot_path);
            #[cfg(not(windows))]
            let shot: Result<(u32, u32), String> = Err("capture is Windows-only".into());
            let msg = match &shot {
                Ok((w, h)) => format!("ok\nshot {} {w}x{h}\n", shot_path.display()),
                Err(e) => format!("ok\nshot-failed {e}\n"),
            };
            ex.timer(Duration::from_millis(400)).await;
            let _ = std::fs::write(std::env::temp_dir().join("nw-ui-kit-gallery-ok.txt"), msg);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
