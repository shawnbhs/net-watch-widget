//! Port of `app/src/pets/store.jsx` minus React: the roster/settings model, its sanitisers,
//! the per-display taste map, and the `netwatch.pets.v1` persisted shape.
//!
//! Persisted JSON (`JSON.stringify(state)`, key order as in JS):
//! ```json
//! { "pets": [ { "id", "speciesId", "color", "mode": "widget"|"screen", "size", "name", ...anything } ],
//!   "defaultMode": "widget"|"screen",
//!   "opts": { "size", "speed", "liveliness", "follow", "dance", "shadows", "calm", ...anything },
//!   "taste": { "<displayTasteKey>": K } }
//! ```
//! Rows and opts are kept as JSON objects because the JS spreads them (`{ ...p }`,
//! `{ ...DEFAULT_OPTS, ...o }`): unknown keys survive a load/save round trip untouched.
//! [`load`] salvages field by field: one unreadable field costs only itself.

use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::engine::{Opts, js_round};

/// localStorage key.
///
/// Source: `store.jsx:20`.
pub const KEY: &str = "netwatch.pets.v1";
/// Per-pet size multiplier band; MUST equal `engine::pet_factor`'s 0.1..8.
///
/// Source: `store.jsx:43`.
pub const PET_SIZE_MIN: f64 = 0.1;
/// `store.jsx:44`.
pub const PET_SIZE_MAX: f64 = 8.0;
/// `store.jsx:45`.
pub const PET_SIZE_STEP: f64 = 0.1;
/// `store.jsx:54`.
pub const PET_NAME_MAX: usize = 24;
/// `store.jsx:93`.
pub const PET_TASTE_MIN: f64 = 0.5;
/// `store.jsx:94`.
pub const PET_TASTE_MAX: f64 = 2.0;
/// `store.jsx:95`.
pub const PET_TASTE_STEP: f64 = 0.05;
/// `store.jsx:96`.
pub const PET_TASTE_DEFAULT: f64 = 1.0;
/// Manifest retry backoff (ms); after the last one the error settles.
///
/// Source: `store.jsx:317`.
pub const MANIFEST_RETRY_MS: [u64; 4] = [400, 1200, 3000, 8000];
/// `store.jsx:327-328` (`MANIFEST_ERR.failed`).
pub const MANIFEST_ERR_FAILED: &str =
    "The pet catalogue could not be loaded, so no pets can be shown. Retry, or restart the widget.";
/// `store.jsx:329-330` (`MANIFEST_ERR.empty`).
pub const MANIFEST_ERR_EMPTY: &str = "The pet catalogue loaded but listed no species, so no pets can be shown. Check that the sprite pack is installed, then retry or restart the widget.";

/// JS `Number(v)` for JSON values (`undefined` = `None` -> NaN).
///
/// Source: `Number(v)` as used at `store.jsx:73`, `store.jsx:112`.
pub fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(a)) => match a.len() {
            0 => 0.0,
            1 => js_number(a.first()),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `petName`: length-capped, `""` when not a string. Does NOT trim (keystroke path).
/// ponytail: caps by chars, JS caps by UTF-16 units; differs only past the BMP.
///
/// Source: `store.jsx:66-69`.
pub fn pet_name(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.chars().take(PET_NAME_MAX).collect(),
        _ => String::new(),
    }
}

/// `petSize`: clamp to 0.1..8 at 0.1 steps; non-finite -> 1.
///
/// Source: `store.jsx:72-76`.
pub fn pet_size(v: Option<&Value>) -> f64 {
    pet_size_f(js_number(v))
}

/// `store.jsx:73-75` on an already-numeric value.
pub fn pet_size_f(n: f64) -> f64 {
    if !n.is_finite() {
        return 1.0;
    }
    (js_round(n * 10.0) / 10.0).clamp(PET_SIZE_MIN, PET_SIZE_MAX)
}

/// `petTaste`: clamp to 0.5..2 at 0.01; non-finite or <= 0 -> 1.
///
/// Source: `store.jsx:111-115`.
pub fn pet_taste(v: Option<&Value>) -> f64 {
    pet_taste_f(js_number(v))
}

/// `store.jsx:112-114` on an already-numeric value.
pub fn pet_taste_f(n: f64) -> f64 {
    if !n.is_finite() || n <= 0.0 {
        return PET_TASTE_DEFAULT;
    }
    (js_round(n * 100.0) / 100.0).clamp(PET_TASTE_MIN, PET_TASTE_MAX)
}

/// `displayTasteKey`: `edid:<ident>` or `panel:<W>x<H>@<sf>`; `None` = nothing durable.
/// Accepts an Electron `Display` (`bounds` + `scaleFactor`) or a flat payload (`width`/`height` + `sf`).
///
/// Source: `store.jsx:162-181`.
pub fn display_taste_key(d: &Value) -> Option<String> {
    let d = d.as_object()?;
    let ident = ["edid", "monitorId", "deviceId"]
        .iter()
        .filter_map(|k| d.get(*k).and_then(Value::as_str))
        .find(|s| !s.trim().is_empty());
    if let Some(ident) = ident {
        let norm = ident.split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(format!(
            "edid:{}",
            norm.chars().take(96).collect::<String>()
        ));
    }
    // `d.scaleFactor ?? d.sf`: `??` skips only null/undefined.
    let sf_v = match d.get("scaleFactor") {
        Some(Value::Null) | None => d.get("sf"),
        v => v,
    };
    let raw = js_number(sf_v);
    let sf = if raw.is_finite() && raw > 0.0 {
        raw
    } else {
        1.0
    };
    let bx = match d.get("bounds") {
        Some(Value::Object(b)) => b,
        _ => d,
    };
    let w = js_number(bx.get("width")) * sf;
    let h = js_number(bx.get("height")) * sf;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let sf_r = js_round(sf * 100.0) / 100.0;
    Some(format!(
        "panel:{}x{}@{}",
        js_round(w) as i64,
        js_round(h) as i64,
        sf_r
    ))
}

/// `petTasteMap`: sanitise entry by entry; unreadable entries are dropped, not written as 1.
///
/// Source: `store.jsx:190-203`.
pub fn pet_taste_map(v: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(Value::Object(m)) = v else {
        return out;
    };
    for (k, raw) in m {
        if k.is_empty() {
            continue;
        }
        let n = js_number(Some(raw));
        if !n.is_finite() || n <= 0.0 {
            continue;
        }
        out.insert(k.clone(), pet_taste_f(n).into());
    }
    out
}

/// `'widget'` (walks the cards) or `'screen'` (loose on the desktop).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
/// `store.jsx:476`, `store.jsx:495`.
pub enum PetMode {
    #[default]
    Widget,
    Screen,
}

impl PetMode {
    /// `store.jsx:495`.
    pub fn as_str(self) -> &'static str {
        match self {
            PetMode::Widget => "widget",
            PetMode::Screen => "screen",
        }
    }
    /// The engine's mode for this roster mode.
    ///
    /// Source: `engine.js:146` (`'free'`/`'platform'`).
    pub fn engine(self) -> crate::engine::Mode {
        match self {
            PetMode::Screen => crate::engine::Mode::Free,
            PetMode::Widget => crate::engine::Mode::Platform,
        }
    }
}

/// One roster row: the stored object, with `size`/`name` normalised on load.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
/// `store.jsx:472-479` (row shape), `store.jsx:283` (load normalisation).
pub struct PetRow(pub Map<String, Value>);

impl PetRow {
    fn str(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(Value::as_str)
    }
    /// `store.jsx:473`.
    pub fn id(&self) -> Option<&str> {
        self.str("id")
    }
    /// `store.jsx:474`.
    pub fn species_id(&self) -> &str {
        self.str("speciesId").unwrap_or_default()
    }
    /// `store.jsx:475`.
    pub fn color(&self) -> Option<&str> {
        self.str("color")
    }
    /// Only exactly `"screen"` is loose (`p.mode === 'screen'`).
    ///
    /// Source: `store.jsx:495`, `store.jsx:632`.
    pub fn mode(&self) -> PetMode {
        if self.str("mode") == Some("screen") {
            PetMode::Screen
        } else {
            PetMode::Widget
        }
    }
    /// `store.jsx:283`.
    pub fn size(&self) -> f64 {
        pet_size(self.0.get("size"))
    }
    /// `store.jsx:283`.
    pub fn name(&self) -> &str {
        self.str("name").unwrap_or_default()
    }
}

/// `DEFAULT_OPTS` as a JSON object (key order as in the JS).
///
/// Source: `store.jsx:205-231`.
pub fn default_opts() -> Map<String, Value> {
    let d = Opts::default();
    let mut m = Map::new();
    m.insert("size".into(), d.size.into());
    m.insert("speed".into(), d.speed.into());
    m.insert("liveliness".into(), d.liveliness.into());
    m.insert("follow".into(), d.follow.into());
    m.insert("dance".into(), d.dance.into());
    m.insert("shadows".into(), d.shadows.into());
    m.insert("calm".into(), d.calm.into());
    m
}

/// The whole persisted state (`EMPTY` shape).
#[derive(Clone, Debug, PartialEq, Serialize)]
/// `store.jsx:246`.
pub struct PetsState {
    pub pets: Vec<PetRow>,
    #[serde(rename = "defaultMode")]
    pub default_mode: PetMode,
    pub opts: Map<String, Value>,
    /// K(d) only; M(d) is never stored.
    pub taste: Map<String, Value>,
}

impl Default for PetsState {
    fn default() -> Self {
        PetsState {
            pets: vec![],
            default_mode: PetMode::Widget,
            opts: default_opts(),
            taste: Map::new(),
        }
    }
}

/// `load()`: `raw` is the stored string (`None` = nothing stored). Never fails.
///
/// Source: `store.jsx:258-305`.
pub fn load(raw: Option<&str>) -> PetsState {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return PetsState::default();
    };
    let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(raw) else {
        return PetsState::default();
    };
    let mut next = PetsState::default();
    if let Some(Value::Array(rows)) = saved.get("pets") {
        next.pets = rows
            .iter()
            .filter_map(|p| {
                let m = p.as_object()?;
                let sid = m.get("speciesId")?.as_str()?;
                if sid.is_empty() {
                    return None;
                }
                let mut m = m.clone();
                let size = pet_size(m.get("size"));
                let name = pet_name(m.get("name")).trim().to_string();
                m.insert("size".into(), size.into());
                m.insert("name".into(), name.into());
                Some(PetRow(m))
            })
            .collect();
    }
    if saved.get("defaultMode").and_then(Value::as_str) == Some("screen") {
        next.default_mode = PetMode::Screen;
    }
    if let Some(Value::Object(o)) = saved.get("opts") {
        for (k, v) in o {
            next.opts.insert(k.clone(), v.clone());
        }
    }
    next.taste = pet_taste_map(saved.get("taste"));
    next
}

/// `JSON.stringify(state)` for `localStorage.setItem(KEY, ...)`.
///
/// Source: `store.jsx:465`.
pub fn save(state: &PetsState) -> String {
    serde_json::to_string(state).unwrap_or_else(|_| "{}".into())
}

/// `Number#toString(36)` for a non-negative integer.
///
/// Source: `store.jsx:336` (`Date.now().toString(36)`).
pub fn base36(mut n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = vec![];
    while n > 0 {
        out.push(D[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The roster store: state + the action set. The clock is injected (`now_ms` for ids).
#[derive(Clone, Debug, Default)]
/// `store.jsx:338-600` (`PetsProvider`).
pub struct PetsStore {
    pub state: PetsState,
    seq: u64,
}

impl PetsStore {
    /// `store.jsx:351` (`useState(load)`).
    pub fn new(state: PetsState) -> Self {
        PetsStore { state, seq: 0 }
    }

    /// `pet-<Date.now() base36>-<seq>`.
    fn uid(&mut self, now_ms: u64) -> String {
        self.seq += 1;
        format!("pet-{}-{}", base36(now_ms), self.seq)
    }

    /// Returns the new pet's id. `color` is stored as given (`null` when absent).
    ///
    /// Source: `store.jsx:469-481`.
    pub fn add(
        &mut self,
        now_ms: u64,
        species_id: &str,
        color: Option<&str>,
        mode: Option<PetMode>,
        name: Option<&str>,
    ) -> String {
        let id = self.uid(now_ms);
        let mut m = Map::new();
        m.insert("id".into(), id.clone().into());
        m.insert("speciesId".into(), species_id.into());
        m.insert("color".into(), color.map_or(Value::Null, Value::from));
        m.insert(
            "mode".into(),
            mode.unwrap_or(self.state.default_mode).as_str().into(),
        );
        m.insert("size".into(), 1.into());
        let name = name.map(Value::from);
        m.insert("name".into(), pet_name(name.as_ref()).trim().into());
        self.state.pets.push(PetRow(m));
        id
    }

    /// `store.jsx:482-484`.
    pub fn remove(&mut self, id: &str) {
        self.state.pets.retain(|p| p.id() != Some(id));
    }

    fn set_field(&mut self, id: &str, k: &str, v: Value) {
        for p in &mut self.state.pets {
            if p.id() == Some(id) {
                p.0.insert(k.into(), v.clone());
            }
        }
    }

    /// `store.jsx:485-490`.
    pub fn set_mode(&mut self, id: &str, mode: PetMode) {
        self.set_field(id, "mode", mode.as_str().into());
    }

    /// `p.mode === 'screen' ? 'widget' : 'screen'`.
    ///
    /// Source: `store.jsx:491-498`.
    pub fn swap_mode(&mut self, id: &str) {
        for p in &mut self.state.pets {
            if p.id() == Some(id) {
                let next = match p.mode() {
                    PetMode::Screen => "widget",
                    PetMode::Widget => "screen",
                };
                p.0.insert("mode".into(), next.into());
            }
        }
    }

    /// `store.jsx:499-505`.
    pub fn set_pet_size(&mut self, id: &str, size: f64) {
        self.set_field(id, "size", pet_size_f(size).into());
    }

    /// Keystroke path: capped, NOT trimmed.
    ///
    /// Source: `store.jsx:506-512`.
    pub fn set_pet_name(&mut self, id: &str, name: &str) {
        let next = pet_name(Some(&Value::from(name)));
        self.set_field(id, "name", next.into());
    }

    /// `store.jsx:513`.
    pub fn set_default_mode(&mut self, mode: PetMode) {
        self.state.default_mode = mode;
    }

    /// `{ ...s.opts, ...patch }`.
    ///
    /// Source: `store.jsx:514`.
    pub fn set_opts(&mut self, patch: &Map<String, Value>) {
        for (k, v) in patch {
            self.state.opts.insert(k.clone(), v.clone());
        }
    }

    /// Stores K for a display (the default 1.0 is stored explicitly). `false` = no stable key.
    ///
    /// Source: `store.jsx:524-539`.
    pub fn set_display_taste(&mut self, display: &Value, value: f64) -> bool {
        let Some(key) = display_taste_key(display) else {
            return false;
        };
        self.state.taste.insert(key, pet_taste_f(value).into());
        true
    }

    /// `store.jsx:541-550`.
    pub fn reset_display_taste(&mut self, display: &Value) {
        if let Some(key) = display_taste_key(display) {
            self.state.taste.remove(&key);
        }
    }

    /// `store.jsx:552`.
    pub fn reset_all_display_taste(&mut self) {
        self.state.taste.clear();
    }

    /// Clears the roster only; taste belongs to the desk, not to any pet.
    ///
    /// Source: `store.jsx:556`.
    pub fn clear(&mut self) {
        self.state.pets.clear();
    }

    /// Always a usable number (never 0/NaN).
    ///
    /// Source: `store.jsx:565-570`.
    pub fn display_taste(&self, display: &Value) -> f64 {
        match display_taste_key(display).and_then(|k| self.state.taste.get(&k)) {
            Some(v) => pet_taste(Some(v)),
            None => PET_TASTE_DEFAULT,
        }
    }

    /// `store.jsx:573-576`.
    pub fn has_display_taste(&self, display: &Value) -> bool {
        display_taste_key(display).is_some_and(|k| self.state.taste.contains_key(&k))
    }

    /// Rows whose species is not in a settled, non-empty catalogue (kept, not pruned).
    ///
    /// Source: `store.jsx:457-462`.
    pub fn missing_species(&self, settled: bool, known: &HashSet<String>) -> Vec<&PetRow> {
        if !settled || known.is_empty() {
            return vec![];
        }
        self.state
            .pets
            .iter()
            .filter(|p| !known.contains(p.species_id()))
            .collect()
    }

    /// `useOverlaySync` rows: `screen` pets, `None` until the manifest question settles.
    /// Species/variant resolution is the host's job (it owns the catalogue).
    ///
    /// Source: `store.jsx:616-645`.
    pub fn overlay_rows(&self, settled: bool) -> Option<Vec<&PetRow>> {
        settled.then(|| {
            self.state
                .pets
                .iter()
                .filter(|p| p.mode() == PetMode::Screen)
                .collect()
        })
    }

    /// Engine options from the stored JSON opts (wrong types fall back to defaults).
    ///
    /// Source: `store.jsx:205-231`, `engine.js:1465-1468`.
    pub fn engine_opts(&self) -> Opts {
        let d = Opts::default();
        let o = &self.state.opts;
        let num = |k: &str, dv: f64| o.get(k).and_then(Value::as_f64).unwrap_or(dv);
        let flag = |k: &str, dv: bool| o.get(k).and_then(Value::as_bool).unwrap_or(dv);
        Opts {
            speed: num("speed", d.speed),
            size: num("size", d.size),
            liveliness: num("liveliness", d.liveliness),
            follow: flag("follow", d.follow),
            dance: flag("dance", d.dance),
            shadows: flag("shadows", d.shadows),
            calm: flag("calm", d.calm),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trip_and_salvage() {
        let raw = r#"{"pets":[{"id":"a","speciesId":"cat","color":"red","mode":"screen","size":9,"name":"  Sir Hops the very long named one  ","x":1},{"speciesId":""},{"id":"b"}],
            "defaultMode":"screen","opts":{"speed":2,"weird":true},"taste":{"edid:X":3,"bad":"no","neg":-1,"panel:2560x1600@1.65":0.777}}"#;
        let s = load(Some(raw));
        assert_eq!(s.pets.len(), 1);
        let p = &s.pets[0];
        assert_eq!((p.size(), p.mode()), (8.0, PetMode::Screen));
        assert_eq!(p.name(), "Sir Hops the very long"); // cap 24, then trim
        assert_eq!(p.0.get("x"), Some(&json!(1)));
        assert_eq!(s.default_mode, PetMode::Screen);
        assert_eq!(s.opts.get("speed"), Some(&json!(2)));
        assert_eq!(s.opts.get("size"), Some(&json!(26.0)));
        assert_eq!(s.opts.get("weird"), Some(&json!(true)));
        assert_eq!(s.taste.len(), 2);
        assert_eq!(s.taste["edid:X"], json!(2.0));
        assert_eq!(s.taste["panel:2560x1600@1.65"], json!(0.78));
        // a save/load round trip is a fixed point
        assert_eq!(load(Some(&save(&s))), s);
        // nothing / corrupt / non-object -> defaults
        for bad in [None, Some(""), Some("{"), Some("[1]"), Some("null")] {
            assert_eq!(load(bad), PetsState::default());
        }
        // a corrupt taste map costs only itself
        let s2 = load(Some(
            r#"{"pets":[{"id":"k","speciesId":"dog"}],"taste":[1,2]}"#,
        ));
        assert_eq!((s2.pets.len(), s2.taste.len()), (1, 0));
        assert_eq!(s2.pets[0].size(), 1.0);
    }

    #[test]
    fn taste_keys_and_actions() {
        let e = json!({"edid": "  DEL   U2720Q ", "width": 1});
        assert_eq!(display_taste_key(&e).unwrap(), "edid:DEL U2720Q");
        let d = json!({"bounds": {"width": 1552, "height": 970}, "scaleFactor": 1.65});
        assert_eq!(display_taste_key(&d).unwrap(), "panel:2561x1601@1.65");
        let flat = json!({"width": 1920, "height": 1080, "sf": 1});
        assert_eq!(display_taste_key(&flat).unwrap(), "panel:1920x1080@1");
        assert_eq!(display_taste_key(&json!({"width": 0, "height": 5})), None);
        assert_eq!(display_taste_key(&json!(3)), None);

        let mut st = PetsStore::new(PetsState::default());
        let id = st.add(1_700_000_000_000, "cat", Some("red"), None, Some(" Tom "));
        assert_eq!(id, format!("pet-{}-1", base36(1_700_000_000_000)));
        assert_eq!(st.state.pets[0].name(), "Tom");
        st.set_pet_name(&id, "Sir ");
        assert_eq!(st.state.pets[0].name(), "Sir ");
        st.set_pet_size(&id, 0.04);
        assert_eq!(st.state.pets[0].size(), 0.1);
        st.swap_mode(&id);
        assert_eq!(st.overlay_rows(true).unwrap().len(), 1);
        assert!(st.overlay_rows(false).is_none());
        assert!(st.set_display_taste(&flat, 1.0));
        assert!(st.has_display_taste(&flat));
        assert_eq!(st.display_taste(&json!({})), 1.0);
        st.clear();
        assert_eq!(st.state.taste.len(), 1, "clear keeps taste");
        st.reset_display_taste(&flat);
        assert!(!st.has_display_taste(&flat));
        assert!(!st.set_display_taste(&json!({}), 1.5));
        let known: HashSet<String> = ["dog".to_string()].into();
        st.add(1, "cat", None, Some(PetMode::Widget), None);
        assert_eq!(st.missing_species(true, &known).len(), 1);
        assert_eq!(st.missing_species(false, &known).len(), 0);
        let o = st.engine_opts();
        assert_eq!((o.size, o.liveliness), (26.0, 50.0));
    }
}
