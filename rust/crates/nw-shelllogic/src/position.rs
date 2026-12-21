//! `position.json` — the shell's memory between launches (main.js:783,
//! 853-855, 1093-1125). Shape kept exactly:
//! `{x, y, tab, edge, along, scale, home?{id,label,x,y}, tabW?, tabH?}`,
//! compact JSON, written atomically under `nw_core::app_data_dir`.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::geometry::{Along, AlongF, Edge, Home, Pos, Size, valid_home};
use crate::validate::{finite_size, js_to_number_opt, js_truthy};

pub const POS_FILE_NAME: &str = "position.json";

/// `app_data_dir/position.json` (main.js:783 used `userData/position.json`).
pub fn position_path(cfg: &nw_core::Config) -> PathBuf {
    nw_core::app_data_dir(cfg).join(POS_FILE_NAME)
}

/// What `savePosition` writes, in the same key order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SavedPosition {
    pub x: i32,
    pub y: i32,
    pub tab: bool,
    pub edge: Edge,
    pub along: Along,
    /// C-ALONG: continuous position (new key `along_f`).
    pub along_f: AlongF,
    pub scale: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<Home>,
    #[serde(rename = "tabW", skip_serializing_if = "Option::is_none")]
    pub tab_w: Option<i32>,
    #[serde(rename = "tabH", skip_serializing_if = "Option::is_none")]
    pub tab_h: Option<i32>,
}

/// What a launch reads back, after the same coercions `createWindow`
/// applies (main.js:67-80). Every field is independently optional so one
/// bad value never costs the rest.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedPosition {
    /// `None` when x/y are not finite numbers (JS would carry NaN on).
    pub pos: Option<Pos>,
    /// `Boolean(saved.tab)`
    pub tab: bool,
    /// `EDGES.includes(saved.edge) ? saved.edge : 'top'`
    pub edge: Edge,
    /// `ALONGS.includes(saved.along) ? saved.along : 'end'`
    pub along: Along,
    /// `along_f` if a number, else mapped from the old `along` string.
    pub along_f: AlongF,
    /// `validHome(saved.home)`
    pub home: Option<Home>,
    /// `saved.tabW && saved.tabH ? {...} : null`, plus a finite-size check.
    pub tab_size: Option<Size>,
    /// `Number(saved.scale) || 1`, non-finite → 1.
    pub scale: f64,
}

/// Coerce a parsed `position.json` value. `None` (missing / unparsable /
/// not an object) is the first-run path.
pub fn parse_saved(v: &Value) -> Option<LoadedPosition> {
    let o = v.as_object()?;
    let coord = |k: &str| {
        o.get(k)
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite() && f.abs() <= crate::validate::MAX_COORD)
            .map(|f| crate::validate::js_round(f) as i32)
    };
    let pos = match (coord("x"), coord("y")) {
        (Some(x), Some(y)) => Some(Pos { x, y }),
        _ => None,
    };
    let edge = o
        .get("edge")
        .and_then(Value::as_str)
        .and_then(Edge::parse)
        .unwrap_or(Edge::Top);
    let along = o
        .get("along")
        .and_then(Value::as_str)
        .and_then(Along::parse)
        .unwrap_or(Along::End);
    let along_f = match o.get("along_f").and_then(Value::as_f64) {
        Some(f) if f.is_finite() => AlongF::new(f),
        _ => AlongF::from_along(along),
    };
    let tab_size = if js_truthy(o.get("tabW")) && js_truthy(o.get("tabH")) {
        match (finite_size(o.get("tabW")), finite_size(o.get("tabH"))) {
            (Some(width), Some(height)) => Some(Size { width, height }),
            _ => None,
        }
    } else {
        None
    };
    let s = js_to_number_opt(o.get("scale"));
    let scale = if s.is_finite() && s != 0.0 { s } else { 1.0 };
    Some(LoadedPosition {
        pos,
        tab: js_truthy(o.get("tab")),
        edge,
        along,
        along_f,
        home: valid_home(o.get("home")),
        tab_size,
        scale,
    })
}

/// main.js:853-855 `readSaved`: any read or parse failure is first run.
pub fn read_saved(path: &Path) -> Option<LoadedPosition> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    parse_saved(&v)
}

/// main.js:1109-1124: write, swallowing failure (a widget that cannot
/// remember where it was is still a widget). Returns whether it landed.
pub fn write_saved(path: &Path, p: &SavedPosition) -> bool {
    match serde_json::to_vec(p) {
        Ok(bytes) => nw_core::atomic_write(path, &bytes).is_ok(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> SavedPosition {
        SavedPosition {
            x: 2156,
            y: 24,
            tab: true,
            edge: Edge::Left,
            along: Along::Center,
            along_f: AlongF::CENTER,
            scale: 1.25,
            home: Some(Home {
                id: json!("\\\\.\\DISPLAY1"),
                label: "DELL U2720Q".into(),
                x: 2156,
                y: 24,
            }),
            tab_w: Some(66),
            tab_h: Some(300),
        }
    }

    #[test]
    fn old_along_maps_and_along_f_wins() {
        let l = parse_saved(&json!({"along":"start"})).unwrap();
        assert_eq!(l.along_f.get(), 0.0);
        let l = parse_saved(&json!({"along":"center"})).unwrap();
        assert_eq!(l.along_f.get(), 0.5);
        let l = parse_saved(&json!({"along":"end","along_f":0.3})).unwrap();
        assert_eq!(l.along_f.get(), 0.3);
        let l = parse_saved(&json!({"along_f":7.0})).unwrap();
        assert_eq!(l.along_f.get(), 1.0);
    }

    #[test]
    fn shape_and_key_order_exact() {
        let s = serde_json::to_string(&sample()).unwrap();
        assert_eq!(
            s,
            r#"{"x":2156,"y":24,"tab":true,"edge":"left","along":"center","along_f":0.5,"scale":1.25,"home":{"id":"\\\\.\\DISPLAY1","label":"DELL U2720Q","x":2156,"y":24},"tabW":66,"tabH":300}"#
        );
        let bare = SavedPosition {
            home: None,
            tab_w: None,
            tab_h: None,
            ..sample()
        };
        let s = serde_json::to_string(&bare).unwrap();
        assert!(!s.contains("home") && !s.contains("tabW") && !s.contains("tabH"));
    }

    #[test]
    fn roundtrip_through_disk() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join(POS_FILE_NAME);
        assert!(read_saved(&p).is_none());
        assert!(write_saved(&p, &sample()));
        let l = read_saved(&p).unwrap();
        assert_eq!(l.pos, Some(Pos { x: 2156, y: 24 }));
        assert!(l.tab);
        assert_eq!((l.edge, l.along), (Edge::Left, Along::Center));
        assert_eq!(
            l.tab_size,
            Some(Size {
                width: 66,
                height: 300
            })
        );
        assert_eq!(l.scale, 1.25);
        assert_eq!(l.home.unwrap().label, "DELL U2720Q");
    }

    #[test]
    fn reads_the_electron_file() {
        // Literal shape Electron writes (numeric display id).
        let v = json!({"x":1800,"y":40,"tab":false,"edge":"top","along":"end","scale":1,
            "home":{"id":2779098405u64,"label":"","x":1800,"y":40},"tabW":330,"tabH":62});
        let l = parse_saved(&v).unwrap();
        assert_eq!(l.pos, Some(Pos { x: 1800, y: 40 }));
        assert_eq!(l.home.unwrap().id, json!(2779098405u64));
        assert_eq!(l.scale, 1.0);
    }

    #[test]
    fn coercions_table() {
        let l = parse_saved(&json!({})).unwrap();
        assert_eq!(
            l,
            LoadedPosition {
                pos: None,
                tab: false,
                edge: Edge::Top,
                along: Along::End,
                along_f: AlongF::END,
                home: None,
                tab_size: None,
                scale: 1.0
            }
        );
        let l = parse_saved(&json!({"x":"5","y":1,"tab":1,"edge":"TOP","along":"middle","scale":"2","tabW":0,"tabH":5})).unwrap();
        assert_eq!(l.pos, None, "string x is not a coordinate");
        assert!(l.tab);
        assert_eq!((l.edge, l.along), (Edge::Top, Along::End));
        assert_eq!(l.scale, 2.0, "Number('2')");
        assert_eq!(l.tab_size, None, "tabW 0 is falsy");
        let l = parse_saved(&json!({"x":1,"y":2,"scale":0,"tabW":"abc","tabH":5})).unwrap();
        assert_eq!(l.scale, 1.0, "0 || 1");
        assert_eq!(l.tab_size, None, "non-numeric tabW rejected");
        let l = parse_saved(&json!({"x":1e9,"y":2,"scale":"Infinity"})).unwrap();
        assert_eq!(l.pos, None);
        assert_eq!(l.scale, 1.0);
        assert!(parse_saved(&json!(5)).is_none());
        assert!(parse_saved(&json!([1, 2])).is_none());
    }

    #[test]
    fn garbage_file_is_first_run() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(POS_FILE_NAME);
        std::fs::write(&p, "{not json").unwrap();
        assert!(read_saved(&p).is_none());
    }

    #[test]
    fn path_under_app_data_dir() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path().to_string_lossy().to_string();
        let env = std::collections::HashMap::from([
            ("APPDATA".to_string(), h.clone()),
            ("USERPROFILE".to_string(), h.clone()),
            ("HOME".to_string(), h),
        ]);
        let cfg = nw_core::Config::from_maps(Default::default(), env);
        assert_eq!(
            position_path(&cfg),
            nw_core::app_data_dir(&cfg).join("position.json")
        );
        assert!(position_path(&cfg).starts_with(d.path()));
    }
}
