//! Linux probe: RandR outputs (geometry) joined with `/sys/class/drm/card*-*/edid`.
//!
//! X11 output names (`DP-1`, `HDMI-1`, `eDP-1`) and kernel connector names (`card0-DP-1`,
//! `card0-HDMI-A-1`) differ only by the card prefix and the `-A`/`-B` HDMI/DVI type letter,
//! see [`connector_key`]. Any failure is a soft `Err`: the caller falls back to scaleFactor.

use super::{Adapter, ProbeResult, join, parse_edid};
use std::collections::HashMap;
use std::path::Path;
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};

/// Normalise an X11 output name or a sysfs connector dir name so the two compare equal:
/// drop a leading `card<N>-`, drop the `-A`/`-B`/`-D`/`-I` type letter, lower-case.
/// `card0-HDMI-A-1` and `HDMI-1` both become `hdmi-1`.
pub fn connector_key(name: &str) -> String {
    let mut s = name;
    if let Some(rest) = s.strip_prefix("card") {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with('-') {
            s = &rest[digits + 1..];
        }
    }
    let parts: Vec<&str> = s.split('-').collect();
    let kept: Vec<&str> = parts
        .iter()
        .enumerate()
        .filter(|(i, p)| !(*i == 1 && matches!(**p, "A" | "B" | "D" | "I") && parts.len() > 2))
        .map(|(_, p)| *p)
        .collect();
    kept.join("-").to_lowercase()
}

/// Read every `<drm_root>/card*-*/edid` into a map keyed by [`connector_key`].
pub fn read_drm_edids(drm_root: &Path) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(drm_root) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || !name.contains('-') {
            continue;
        }
        if let Ok(b) = std::fs::read(e.path().join("edid"))
            && !b.is_empty()
        {
            out.insert(connector_key(&name), b);
        }
    }
    out
}

fn randr_adapters() -> Result<Vec<Adapter>, String> {
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| format!("X11 connect: {e}"))?;
    let root = conn.setup().roots[screen_num].root;
    let res = conn
        .randr_get_screen_resources_current(root)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let primary = conn
        .randr_get_output_primary(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.output);
    let mut adapters = Vec::new();
    for &o in &res.outputs {
        let Ok(info) = conn
            .randr_get_output_info(o, res.config_timestamp)
            .map_err(|e| e.to_string())
            .and_then(|c| c.reply().map_err(|e| e.to_string()))
        else {
            continue;
        };
        if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
            continue;
        }
        let Ok(crtc) = conn
            .randr_get_crtc_info(info.crtc, res.config_timestamp)
            .map_err(|e| e.to_string())
            .and_then(|c| c.reply().map_err(|e| e.to_string()))
        else {
            continue;
        };
        if crtc.width == 0 || crtc.height == 0 {
            continue;
        }
        let name = String::from_utf8_lossy(&info.name).into_owned();
        adapters.push(Adapter {
            monitors: vec![connector_key(&name)],
            gdi: name,
            primary: primary == Some(o),
            x: i32::from(crtc.x),
            y: i32::from(crtc.y),
            w: u32::from(crtc.width),
            h: u32::from(crtc.height),
        });
    }
    Ok(adapters)
}

pub(super) fn probe() -> ProbeResult {
    let adapters = randr_adapters().map_err(|m| ("randr", m))?;
    let blobs = read_drm_edids(Path::new("/sys/class/drm"));
    let edid: HashMap<String, _> = blobs
        .iter()
        .filter_map(|(k, b)| Some((k.clone(), parse_edid(b)?)))
        .collect();
    Ok(join(&adapters, |k| edid.get(k).cloned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 128-byte EDID literal: 1920x1080 timing, 527x296 mm, name "TESTMON".
    fn edid_literal() -> [u8; 128] {
        let mut b = [0u8; 128];
        b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        b[54] = 0x02;
        b[55] = 0x3A;
        b[56] = 0x80; // 1920 = 0x780
        b[58] = 0x70;
        b[59] = 0x38; // 1080 = 0x438
        b[61] = 0x40;
        b[66] = 0x0F; // 527 = 0x20F
        b[67] = 0x28; // 296 = 0x128
        b[68] = 0x21;
        b[72 + 3] = 0xFC;
        b[72 + 5..72 + 12].copy_from_slice(b"TESTMON");
        b[72 + 12] = 0x0A;
        b
    }

    #[test]
    fn edid_literal_parses() {
        let e = parse_edid(&edid_literal()).unwrap();
        assert_eq!((e.mm_w, e.mm_h), (527.0, 296.0));
        assert_eq!((e.px_w, e.px_h), (1920, 1080));
        assert_eq!(e.name.as_deref(), Some("TESTMON"));
    }

    #[test]
    fn keys_match_across_naming() {
        assert_eq!(connector_key("card0-HDMI-A-1"), "hdmi-1");
        assert_eq!(connector_key("HDMI-1"), "hdmi-1");
        assert_eq!(connector_key("card1-DP-2"), connector_key("DP-2"));
        assert_eq!(connector_key("card0-eDP-1"), "edp-1");
        assert_eq!(connector_key("card0-DVI-D-1"), connector_key("DVI-1"));
    }

    #[test]
    fn reads_edid_from_fake_sysfs() {
        let d = std::env::temp_dir().join(format!("nw-ppi-drm-{}", std::process::id()));
        let c = d.join("card0-DP-1");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("edid"), edid_literal()).unwrap();
        std::fs::create_dir_all(d.join("card0-HDMI-A-1")).unwrap();
        std::fs::create_dir_all(d.join("version")).unwrap();
        let m = read_drm_edids(&d);
        assert_eq!(m.len(), 1);
        assert!(parse_edid(&m["dp-1"]).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
}
