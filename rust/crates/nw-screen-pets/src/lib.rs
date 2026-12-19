//! nw-screen-pets: pets card, settings panel, card pets layer, desktop overlay
//! view (app/src/pets/*, app/src/components/Pets.jsx, app/electron/pets.js UI side).
//! Owner: W4-PETS (wave 4). Public signatures are CONTROLLER-FROZEN:
//! `PetsRuntime::{load, apply, tick, set_cards, set_displays, wants_overlay}`,
//! `pets_card`, `pets_settings`, `card_pets_layer`, `overlay_view`.
//!
//! Every UI event is an `Action::Pets(op)`; the op vocabulary is documented on
//! [`PetsRuntime::apply`].

pub mod maker;
pub mod manifest;
pub mod sprite;
mod view;
mod view_packs;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nw_pets_engine::store::{self, PetMode, PetsStore};
use nw_pets_engine::{
    Display, Gesture, OptsPatch, PetSpec, PointerBinding, PointerEvent, RenderItem, World,
    WorldInit, platforms_from_pane_rects,
};
use serde_json::{Map, Value, json};

pub use maker::{FrameRange, InstalledPack, MakerDraft, PackKind, PetsRequest};
pub use manifest::{SpeciesInfo, VariantInfo, build_manifest, build_user_manifest};
pub use sprite::{Sprite, frame_at};
pub use view::{card_pets_layer, overlay_view, pets_card, pets_settings};

/// File name of the persisted roster (`netwatch.pets.v1` payload).
pub const STORE_FILE: &str = "pets.json";

/// Settings-panel draft state (React `useState`s in `Pets.jsx`). Not persisted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsUi {
    /// Species picker open.
    pub picking: bool,
    /// Species chosen in the picker (multi-colour species wait for a colour).
    pub chosen: Option<String>,
    pub colour: Option<String>,
    /// Name typed for the pet about to be added.
    pub naming: String,
    /// Roster row expanded for rename/resize.
    pub sizing: Option<String>,
    /// Rename draft of the expanded row.
    pub rename: String,
}

/// One world (card or overlay) plus its pointer binding and drawn frame.
struct Stage {
    world: World,
    ptr: PointerBinding,
    pressed: bool,
    items: Vec<RenderItem>,
    /// pet id -> (clip, clip start ms, frame index now).
    clips: HashMap<String, (String, f64, usize)>,
}

impl Stage {
    fn new() -> Self {
        Self {
            world: World::new(WorldInit::default()),
            ptr: PointerBinding::new(),
            pressed: false,
            items: Vec::new(),
            clips: HashMap::new(),
        }
    }
}

/// Pets runtime: roster store (`netwatch.pets.v1`), the card world, the
/// overlay world, decoded GIF frames. GPUI-free state; render fns read it.
pub struct PetsRuntime {
    data_dir: PathBuf,
    assets_dir: PathBuf,
    pub store: PetsStore,
    pub manifest: Vec<SpeciesInfo>,
    pub ui: SettingsUi,
    card: Stage,
    overlay: Stage,
    /// pet id -> (mode, size) currently placed in a world.
    placed: HashMap<String, (PetMode, f64)>,
    sprites: HashMap<String, Option<Sprite>>,
    displays: Vec<Display>,
    /// Virtual-desktop origin of the overlay window (min display x/y).
    origin: (f64, f64),
    card_size_set: bool,
    /// `<app_data_dir>/pets` and `<app_data_dir>/shimeji` (None = not wired).
    user_dirs: Option<(PathBuf, PathBuf)>,
    /// Installed custom / shimeji packs (listed with Remove).
    pub packs: Vec<InstalledPack>,
    /// "Make your own" sheet open + its draft.
    pub maker_open: bool,
    pub maker: MakerDraft,
    requests: Vec<PetsRequest>,
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn mode_of(v: Option<&Value>) -> Option<PetMode> {
    match v.and_then(Value::as_str)? {
        "screen" => Some(PetMode::Screen),
        "widget" => Some(PetMode::Widget),
        _ => None,
    }
}

/// Value handed to the store's per-screen taste key (`deviceId` wins).
pub fn display_value(d: &Display) -> Value {
    json!({ "deviceId": d.id, "width": d.width, "height": d.height, "sf": d.sf })
}

/// Text-field edit for one key press. `None` = no change.
pub fn edit_text(cur: &str, key: &str, ch: Option<&str>, max: usize) -> Option<String> {
    match key {
        "backspace" => {
            let mut s = cur.to_string();
            s.pop().map(|_| s)
        }
        "escape" => (!cur.is_empty()).then(String::new),
        "enter" | "tab" => None,
        _ => {
            let ch = ch.filter(|c| !c.is_empty() && !c.chars().any(char::is_control))?;
            let s: String = format!("{cur}{ch}").chars().take(max).collect();
            (s != cur).then_some(s)
        }
    }
}

/// One stepper click: `v + dir*step`, snapped to the step grid, clamped.
pub fn step_value(v: f64, step: f64, min: f64, max: f64, dir: f64) -> f64 {
    let n = ((v + dir * step) / step).round() * step;
    (n.clamp(min, max) * 1000.0).round() / 1000.0
}

impl PetsRuntime {
    /// Load roster from `<data_dir>/pets.json` and species from `assets_dir`
    /// (`app/assets/pets` layout). Missing/corrupt files = empty roster.
    pub fn load(data_dir: &Path, assets_dir: &Path) -> Self {
        let raw = std::fs::read_to_string(data_dir.join(STORE_FILE)).ok();
        let mut rt = Self {
            data_dir: data_dir.to_path_buf(),
            assets_dir: assets_dir.to_path_buf(),
            store: PetsStore::new(store::load(raw.as_deref())),
            manifest: build_manifest(assets_dir),
            ui: SettingsUi::default(),
            card: Stage::new(),
            overlay: Stage::new(),
            placed: HashMap::new(),
            sprites: HashMap::new(),
            displays: Vec::new(),
            origin: (0.0, 0.0),
            card_size_set: false,
            user_dirs: None,
            packs: Vec::new(),
            maker_open: false,
            maker: MakerDraft::default(),
            requests: Vec::new(),
        };
        rt.sync();
        rt
    }

    /// Wire the user pet dirs (`<app_data_dir>/pets`, `<app_data_dir>/shimeji`)
    /// and scan them: their species join the picker next to the built-ins.
    /// Call again (or [`Self::refresh_packs`]) after an install/remove.
    pub fn set_user_dirs(&mut self, pets: &Path, shimeji: &Path) {
        self.user_dirs = Some((pets.to_path_buf(), shimeji.to_path_buf()));
        self.refresh_packs();
    }

    /// Rescan built-ins + user dirs; `packs` and `manifest` are rebuilt.
    pub fn refresh_packs(&mut self) {
        let mut manifest = build_manifest(&self.assets_dir);
        self.packs.clear();
        if let Some((pets, shimeji)) = self.user_dirs.clone() {
            for (dir, kind) in [(pets, PackKind::Custom), (shimeji, PackKind::Shimeji)] {
                for sp in build_user_manifest(&dir) {
                    if manifest.iter().any(|m| m.id == sp.id) {
                        continue;
                    }
                    let icon = sp
                        .variants
                        .first()
                        .and_then(|v| v.icon.as_deref())
                        .map(PathBuf::from);
                    self.packs.push(InstalledPack {
                        name: sp.id.clone(),
                        kind,
                        icon_path: icon,
                    });
                    manifest.push(sp);
                }
            }
        }
        self.manifest = manifest;
        self.sprites.clear();
        self.sync();
    }

    /// Requests the app must carry out (install / create / remove), drained.
    pub fn take_requests(&mut self) -> Vec<PetsRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn assets_dir(&self) -> &Path {
        &self.assets_dir
    }

    /// Species + variant for a roster row (`None` = not in the catalogue).
    pub fn resolve(
        &self,
        species: &str,
        color: Option<&str>,
    ) -> Option<(&SpeciesInfo, &VariantInfo)> {
        let sp = self.manifest.iter().find(|s| s.id == species)?;
        let v = color
            .and_then(|c| sp.variants.iter().find(|v| v.color == c))
            .or_else(|| sp.variants.first())?;
        Some((sp, v))
    }

    /// Apply one `Action::Pets(op)` payload; returns true if state changed
    /// (the runtime persists it itself).
    ///
    /// Op vocabulary (`{"op": ..., ...}`):
    /// - roster: `add {species, color?, mode?, name?}`, `remove {id}`, `clear`,
    ///   `rename {id, name}`, `size {id, size}`, `mode {id, mode}`, `swap {id}`
    ///   (`mode` = `"widget" | "screen"`)
    /// - options: `default_mode {mode}`, `set_opts {opts: {size|speed|liveliness|
    ///   follow|dance|shadows|calm}}`, `taste {display, value}`,
    ///   `taste_reset {display}`, `taste_reset_all` (`display` = display id)
    /// - settings drafts (not persisted): `ui {picking?, chosen?, colour?,
    ///   naming?, sizing?}`, `key {target: "naming"|"rename", key, ch?}`
    ///   (`enter` on `naming` adds the chosen pet, on `rename` commits the name)
    /// - pointer: `pointer {world: "card"|"overlay", ev: "down"|"move"|"up"|
    ///   "dbl"|"menu"|"wheel", x, y, button?, dy?}` in world design px
    pub fn apply(&mut self, op: &Value) -> bool {
        let s = |k: &str| op.get(k).and_then(Value::as_str);
        let id = s("id").unwrap_or_default().to_string();
        match s("op").unwrap_or_default() {
            "add" => {
                let Some(species) = s("species") else {
                    return false;
                };
                let name = s("name").filter(|n| !n.trim().is_empty());
                self.store.add(
                    now_epoch_ms(),
                    species,
                    s("color"),
                    mode_of(op.get("mode")),
                    name,
                );
                self.ui = SettingsUi::default();
            }
            "remove" => self.store.remove(&id),
            "clear" => self.store.clear(),
            "rename" => self.store.set_pet_name(&id, s("name").unwrap_or_default()),
            "size" => match op.get("size").and_then(Value::as_f64) {
                Some(v) => self.store.set_pet_size(&id, v),
                None => return false,
            },
            "mode" => match mode_of(op.get("mode")) {
                Some(m) => self.store.set_mode(&id, m),
                None => return false,
            },
            "swap" => self.store.swap_mode(&id),
            "default_mode" => match mode_of(op.get("mode")) {
                Some(m) => self.store.set_default_mode(m),
                None => return false,
            },
            "set_opts" => match op.get("opts").and_then(Value::as_object) {
                Some(p) => self.store.set_opts(p),
                None => return false,
            },
            o @ ("taste" | "taste_reset") => {
                let Some(d) = self
                    .displays
                    .iter()
                    .find(|d| Some(d.id.as_str()) == s("display"))
                else {
                    return false;
                };
                let dv = display_value(d);
                match op.get("value").and_then(Value::as_f64) {
                    Some(v) if o == "taste" => {
                        self.store.set_display_taste(&dv, v);
                    }
                    _ => self.store.reset_display_taste(&dv),
                }
                let ds = self.displays.clone();
                self.set_displays(ds);
            }
            "taste_reset_all" => {
                self.store.reset_all_display_taste();
                let ds = self.displays.clone();
                self.set_displays(ds);
            }
            o if o.starts_with("maker") || o == "install_pack" || o == "pack_remove" => {
                return self.apply_maker(o, op);
            }
            "ui" => return self.apply_ui(op),
            "key" => return self.apply_key(op),
            "pointer" => return self.apply_pointer(op),
            _ => return false,
        }
        self.save();
        self.sync();
        true
    }

    fn apply_maker(&mut self, o: &str, op: &Value) -> bool {
        let paths = || -> Vec<PathBuf> {
            op.get("paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default()
        };
        let u = |k: &str| op.get(k).and_then(Value::as_u64).map(|v| v as usize);
        let st = |k: &str| op.get(k).and_then(Value::as_str);
        match o {
            "install_pack" => {
                let p = paths();
                self.requests.push(PetsRequest::InstallPack(p));
            }
            "pack_remove" => {
                let kind = if st("kind") == Some("shimeji") {
                    PackKind::Shimeji
                } else {
                    PackKind::Custom
                };
                let Some(name) = st("name") else { return false };
                self.requests.push(PetsRequest::RemovePack {
                    name: name.to_string(),
                    kind,
                });
            }
            "maker_open" => {
                let open = op.get("open").and_then(Value::as_bool).unwrap_or(true);
                if open == self.maker_open {
                    return false;
                }
                self.maker_open = open;
            }
            "maker_reset" => self.maker = MakerDraft::default(),
            "maker_frames" => {
                if self.maker.add_frames(&paths()) == 0 {
                    return false;
                }
            }
            "maker_frame_rm" => match u("i") {
                Some(i) => self.maker.remove_frame(i),
                None => return false,
            },
            "maker_fps" => match u("v") {
                Some(v) => {
                    self.maker.fps = (v as u32).clamp(maker::FPS_MIN, maker::FPS_MAX);
                }
                None => return false,
            },
            "maker_size" => match u("v") {
                Some(v) => {
                    self.maker.size = (v as u32).clamp(maker::SIZE_MIN, maker::SIZE_MAX);
                }
                None => return false,
            },
            "maker_range" => match u("i") {
                Some(i) => self.maker.set_range(i, st("action"), u("start"), u("end")),
                None => return false,
            },
            "maker_range_add" => self.maker.add_range(),
            "maker_range_rm" => match u("i") {
                Some(i) => self.maker.remove_range(i),
                None => return false,
            },
            "maker_create" => {
                if self.maker.problem().is_some() {
                    return false;
                }
                let d = std::mem::take(&mut self.maker);
                self.requests.push(PetsRequest::CreatePet(d));
                self.maker_open = false;
            }
            _ => return false,
        }
        true
    }

    fn apply_ui(&mut self, op: &Value) -> bool {
        let before = self.ui.clone();
        let opt = |k: &str| op.get(k).map(|v| v.as_str().map(str::to_string));
        if let Some(p) = op.get("picking").and_then(Value::as_bool) {
            self.ui.picking = p;
            self.ui.chosen = None;
            self.ui.colour = None;
        }
        if let Some(c) = opt("chosen") {
            self.ui.chosen = c;
            self.ui.colour = None;
        }
        if let Some(c) = opt("colour") {
            self.ui.colour = c;
        }
        if let Some(n) = op.get("naming").and_then(Value::as_str) {
            self.ui.naming = n.chars().take(store::PET_NAME_MAX).collect();
        }
        if let Some(sz) = opt("sizing") {
            let sz = if sz == self.ui.sizing { None } else { sz };
            self.ui.rename = sz
                .as_deref()
                .and_then(|id| self.store.state.pets.iter().find(|p| p.id() == Some(id)))
                .map(|p| p.name().to_string())
                .unwrap_or_default();
            self.ui.sizing = sz;
        }
        self.ui != before
    }

    fn apply_key(&mut self, op: &Value) -> bool {
        let key = op.get("key").and_then(Value::as_str).unwrap_or_default();
        let ch = op.get("ch").and_then(Value::as_str);
        if op.get("target").and_then(Value::as_str) == Some("maker_name") {
            return match edit_text(&self.maker.name, key, ch, maker::NAME_MAX) {
                Some(n) => {
                    self.maker.name = n;
                    true
                }
                None => false,
            };
        }
        let rename = op.get("target").and_then(Value::as_str) == Some("rename");
        if key == "enter" {
            let next = if rename {
                self.ui
                    .sizing
                    .clone()
                    .map(|id| json!({"op": "rename", "id": id, "name": self.ui.rename}))
            } else {
                self.pending_add()
            };
            return next.is_some_and(|n| self.apply(&n));
        }
        let field = if rename {
            &mut self.ui.rename
        } else {
            &mut self.ui.naming
        };
        match edit_text(field, key, ch, store::PET_NAME_MAX) {
            Some(n) => {
                *field = n;
                true
            }
            None => false,
        }
    }

    /// The `add` op the picker would send now (`None` = nothing chosen yet).
    pub fn pending_add(&self) -> Option<Value> {
        let sp = self
            .manifest
            .iter()
            .find(|s| Some(&s.id) == self.ui.chosen.as_ref())?;
        let colour = match &self.ui.colour {
            Some(c) => c.clone(),
            None if sp.variants.len() == 1 => sp.variants[0].color.clone(),
            None => return None,
        };
        Some(json!({"op": "add", "species": sp.id, "color": colour, "name": self.ui.naming}))
    }

    fn apply_pointer(&mut self, op: &Value) -> bool {
        let n = |k: &str| op.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let (x, y) = (n("x"), n("y"));
        let ev = match op.get("ev").and_then(Value::as_str).unwrap_or_default() {
            "down" => PointerEvent::Down {
                x,
                y,
                button: n("button") as u8,
            },
            "move" => PointerEvent::Move { x, y },
            "up" => PointerEvent::Up { x, y },
            "dbl" => PointerEvent::DoubleClick { x, y },
            "menu" => PointerEvent::ContextMenu { x, y },
            "wheel" => PointerEvent::Wheel {
                x,
                y,
                delta_y: n("dy"),
            },
            _ => return false,
        };
        let down = matches!(ev, PointerEvent::Down { .. });
        let up = matches!(ev, PointerEvent::Up { .. });
        let st = if op.get("world").and_then(Value::as_str) == Some("overlay") {
            &mut self.overlay
        } else {
            &mut self.card
        };
        if let PointerEvent::Move { x, y } = ev {
            st.world.set_cursor(x, y, true);
        }
        let res = st.ptr.handle(&mut st.world, ev);
        if down {
            st.pressed = res.handled;
        } else if up {
            st.pressed = false;
        }
        if let Some(Gesture::Swap(id)) = res.gesture {
            self.store.swap_mode(&id);
            self.save();
            self.sync();
        }
        true
    }

    /// True while a pointer press on a pet is live in that world (the layer
    /// then captures move/up everywhere).
    pub fn pressed(&self, overlay: bool) -> bool {
        if overlay {
            self.overlay.pressed
        } else {
            self.card.pressed
        }
    }

    fn save(&self) {
        // Write-then-rename so a crash never leaves a half-written roster.
        let tmp = self.data_dir.join("pets.json.tmp");
        let ok = std::fs::create_dir_all(&self.data_dir).is_ok()
            && std::fs::write(&tmp, store::save(&self.store.state)).is_ok();
        if ok {
            let _ = std::fs::rename(&tmp, self.data_dir.join(STORE_FILE));
        }
    }

    /// Reconcile both worlds with the store (placement, size, options).
    fn sync(&mut self) {
        let o = self.store.engine_opts();
        let patch = OptsPatch {
            speed: Some(o.speed),
            size: Some(o.size),
            liveliness: Some(o.liveliness),
            follow: Some(o.follow),
            dance: Some(o.dance),
            shadows: Some(o.shadows),
            calm: Some(o.calm),
        };
        self.card.world.set_opts(&patch);
        self.overlay.world.set_opts(&patch);
        let mut want: HashMap<String, (PetMode, f64, PetSpec)> = HashMap::new();
        for row in &self.store.state.pets {
            let (Some(id), Some((sp, v))) = (row.id(), self.resolve(row.species_id(), row.color()))
            else {
                continue;
            };
            let spec = PetSpec {
                id: id.to_string(),
                species_scale: sp.scale,
                variant: v.variant.clone(),
                mode: row.mode().engine(),
                size: Some(row.size()),
                ..Default::default()
            };
            want.insert(id.to_string(), (row.mode(), row.size(), spec));
        }
        for (id, (mode, size)) in std::mem::take(&mut self.placed) {
            match want.get(&id) {
                Some((m, s, _)) if *m == mode => {
                    if *s != size {
                        self.stage_mut(mode).world.set_size_factor(&id, Some(*s));
                    }
                    self.placed.insert(id, (mode, *s));
                }
                _ => {
                    let st = self.stage_mut(mode);
                    st.world.remove(&id);
                    st.clips.remove(&id);
                }
            }
        }
        let mut fresh: Vec<_> = want
            .into_iter()
            .filter(|(id, _)| !self.placed.contains_key(id))
            .collect();
        fresh.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, (mode, size, spec)) in fresh {
            self.stage_mut(mode).world.add(spec);
            self.placed.insert(id, (mode, size));
        }
    }

    fn stage_mut(&mut self, mode: PetMode) -> &mut Stage {
        match mode {
            PetMode::Screen => &mut self.overlay,
            PetMode::Widget => &mut self.card,
        }
    }

    /// Advance both worlds; returns true while anything moves (keep animating).
    pub fn tick(&mut self, now_ms: f64) -> bool {
        let mut any = false;
        for overlay in [false, true] {
            let st = if overlay {
                &mut self.overlay
            } else {
                &mut self.card
            };
            if !st.world.running {
                st.world.set_now(now_ms);
                st.world.start();
            }
            st.items = st.world.frame(now_ms).unwrap_or_default();
            any |= !st.items.is_empty();
            for it in &st.items {
                let Some(clip) = &it.clip else { continue };
                let sp = self
                    .sprites
                    .entry(clip.clone())
                    .or_insert_with(|| sprite::decode(&self.assets_dir.join(clip)));
                let Some(sp) = sp else { continue };
                st.world.clip_loaded(&it.id, sp.w as f64, sp.h as f64);
                let e = st
                    .clips
                    .entry(it.id.clone())
                    .or_insert_with(|| (clip.clone(), now_ms, 0));
                if &e.0 != clip {
                    *e = (clip.clone(), now_ms, 0);
                }
                e.2 = frame_at(&sp.delays, now_ms - e.1);
            }
        }
        any
    }

    /// Card rects in window design px (PetLayer platforms).
    pub fn set_cards(&mut self, rects: &[nw_pets_engine::PaneRect]) {
        if !self.card_size_set {
            let w = rects.iter().map(|r| r.x + r.w).fold(0.0, f64::max);
            let h = rects.iter().map(|r| r.y).fold(0.0, f64::max) + 200.0;
            if w > 0.0 {
                self.card.world.set_size(w + 8.0, h);
            }
        }
        self.card
            .world
            .set_platforms(platforms_from_pane_rects(rects));
    }

    /// Card world size = the shell window in design px (default: derived
    /// from the card rects).
    pub fn set_card_size(&mut self, w: f64, h: f64) {
        self.card_size_set = true;
        self.card.world.set_size(w, h);
    }

    /// Displays for the overlay world (virtual-desktop coords, design px).
    /// The overlay world is translated so (0,0) = [`Self::overlay_bounds`] origin.
    pub fn set_displays(&mut self, displays: Vec<nw_pets_engine::Display>) {
        let x0 = displays.iter().map(|d| d.x).fold(f64::INFINITY, f64::min);
        let y0 = displays.iter().map(|d| d.y).fold(f64::INFINITY, f64::min);
        self.origin = if x0.is_finite() { (x0, y0) } else { (0.0, 0.0) };
        self.displays = displays;
        let (_, _, w, h) = self.overlay_bounds();
        self.overlay.world.set_size(w, h);
        let (ox, oy) = self.origin;
        let local = self
            .displays
            .iter()
            .map(|d| Display {
                x: d.x - ox,
                y: d.y - oy,
                floor: d.floor - oy,
                k: Some(self.store.display_taste(&display_value(d))),
                ..d.clone()
            })
            .collect();
        self.overlay.world.set_displays(local, None);
    }

    pub fn displays(&self) -> &[Display] {
        &self.displays
    }

    /// Overlay window rect `(x, y, w, h)` in virtual-desktop design px.
    pub fn overlay_bounds(&self) -> (f64, f64, f64, f64) {
        let (ox, oy) = self.origin;
        let r = self
            .displays
            .iter()
            .map(|d| d.x + d.width)
            .fold(ox, f64::max);
        let b = self
            .displays
            .iter()
            .map(|d| d.y + d.height)
            .fold(oy, f64::max);
        (ox, oy, r - ox, b - oy)
    }

    /// True when any pet is in desktop (overlay) mode: the app opens the
    /// overlay window.
    pub fn wants_overlay(&self) -> bool {
        self.placed.values().any(|(m, _)| *m == PetMode::Screen)
    }

    /// Overlay click-through test: true when (x, y) (overlay-window design px)
    /// is on a pet, or a drag is live. The app makes the window interactive
    /// only then (nw-winctl).
    pub fn overlay_hit(&self, x: f64, y: f64) -> bool {
        self.overlay.pressed || self.overlay.world.pet_at(x, y).is_some()
    }

    /// Drawn pets of one world with their sprite and current frame index.
    pub fn drawn(&self, overlay: bool) -> Vec<(&RenderItem, Option<(&Sprite, usize)>)> {
        let st = if overlay { &self.overlay } else { &self.card };
        st.items
            .iter()
            .map(|it| {
                let sp = it
                    .clip
                    .as_ref()
                    .and_then(|c| self.sprites.get(c))
                    .and_then(Option::as_ref);
                let f = st.clips.get(&it.id).map_or(0, |e| e.2);
                (it, sp.map(|s| (s, f.min(s.frames.len().saturating_sub(1)))))
            })
            .collect()
    }

    /// Store options map (settings readouts).
    pub fn opts(&self) -> &Map<String, Value> {
        &self.store.state.opts
    }
}

#[cfg(test)]
mod tests;
