//! Window capture on Linux/X11: find a top-level window by `_NET_WM_NAME`/`WM_NAME`,
//! `GetImage` its drawable (ZPixmap), convert BGRX to RGBA, PNG.
//! macOS has no equivalent here: `shot` is cfg-gated out there (callers report
//! "capture unavailable on this OS").
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, ImageFormat, Window};

fn title_of(conn: &impl Connection, w: Window, net_name: u32, utf8: u32) -> Option<String> {
    for (prop, ty) in [
        (net_name, utf8),
        (AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()),
    ] {
        let r = conn
            .get_property(false, w, prop, ty, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        if !r.value.is_empty() {
            return Some(String::from_utf8_lossy(&r.value).into_owned());
        }
    }
    None
}

fn find(conn: &impl Connection, w: Window, title: &str, n: u32, u: u32) -> Option<Window> {
    if title_of(conn, w, n, u).as_deref() == Some(title) {
        return Some(w);
    }
    let kids = conn.query_tree(w).ok()?.reply().ok()?.children;
    kids.into_iter().find_map(|k| find(conn, k, title, n, u))
}

/// Capture the window titled `title` to a PNG; returns its size.
pub fn capture(title: &str, out: &std::path::Path) -> Result<(u32, u32), String> {
    let (conn, sn) = x11rb::connect(None).map_err(|e| format!("X11 connect: {e}"))?;
    let root = conn.setup().roots[sn].root;
    let atom = |n: &[u8]| -> Result<u32, String> {
        Ok(conn
            .intern_atom(false, n)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?
            .atom)
    };
    let (net, utf8) = (atom(b"_NET_WM_NAME")?, atom(b"UTF8_STRING")?);
    let win = find(&conn, root, title, net, utf8).ok_or_else(|| format!("no window {title:?}"))?;
    let g = conn
        .get_geometry(win)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| format!("GetGeometry: {e}"))?;
    let (w, h) = (u32::from(g.width), u32::from(g.height));
    if w == 0 || h == 0 {
        return Err(format!("bad rect {w}x{h}"));
    }
    let img = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            win,
            0,
            0,
            g.width,
            g.height,
            u32::MAX,
        )
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| format!("GetImage: {e}"))?;
    let mut buf = img.data;
    if buf.len() < (w * h * 4) as usize {
        return Err(format!("GetImage depth {} unsupported", img.depth));
    }
    buf.truncate((w * h * 4) as usize);
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    image::save_buffer(out, &buf, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("png: {e}"))?;
    Ok((w, h))
}

#[cfg(test)]
mod live {
    /// Manual: `NW_B9_BIN=<net-watch> NW_B9_OUT=<dir> cargo test -p nw-ui-kit live -- --ignored`.
    /// Spawns `net-watch --shot` on X11 (WAYLAND_DISPLAY removed: gpui picks Wayland when it
    /// is set, see gpui_platform_linux display_connection::select_backend) and polls `capture`
    /// while the window is up (the app's own capture is cfg(windows)).
    #[test]
    #[ignore]
    fn live_capture_xmessage() {
        let mut c = std::process::Command::new("xmessage")
            .args(["-name", "b9test", "hello"])
            .env_remove("WAYLAND_DISPLAY")
            .env("DISPLAY", ":0")
            .spawn()
            .expect("xmessage");
        std::thread::sleep(std::time::Duration::from_millis(800));
        let out = std::env::var("NW_B9_OUT").unwrap_or_default();
        let r = super::capture(
            "b9test",
            &std::path::PathBuf::from(out).join("B9-linux-xmessage.png"),
        );
        let _ = c.kill();
        let _ = c.wait();
        println!("xmessage: {r:?}");
        assert!(r.is_ok());
    }

    #[test]
    #[ignore]
    fn live_capture() {
        let (Ok(bin), Ok(out)) = (std::env::var("NW_B9_BIN"), std::env::var("NW_B9_OUT")) else {
            return;
        };
        for s in ["mini_top", "compact", "full", "pets_settings"] {
            let png = std::path::PathBuf::from(&out).join(format!("B9-linux-{s}.png"));
            let mut c = std::process::Command::new(&bin)
                .args(["--shot", "/tmp/b9-app.png", "--scenario", s])
                .env_remove("WAYLAND_DISPLAY")
                .env("DISPLAY", ":0")
                .spawn()
                .expect("spawn");
            let mut res = Err("never".to_string());
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                res = super::capture("net-watch-rs shot", &png);
                if res.is_ok() {
                    break;
                }
            }
            let _ = c.wait();
            println!("{s}: {res:?}");
        }
    }
}
