//! Pack model + parsing (Shimeji-ee conf/actions.xml, behaviors.xml, settings.properties, img/).
use image::RgbaImage;
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_XML: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_IMG_DIM: u32 = 2048;
/// Total decoded-RGBA byte budget of the per-pack image cache.
pub(crate) const CACHE_BYTES: usize = 256 * 1024 * 1024;
const MAX_DESCEND: usize = 8;

#[derive(Debug, Default)]
struct ImgCache {
    map: HashMap<(PathBuf, bool), Arc<RgbaImage>>,
    bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io {0}: {1}")]
    Io(String, std::io::Error),
    #[error("xml {0}: {1}")]
    Xml(String, String),
    #[error("pack has no usable character: {0}")]
    NoCharacter(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Stay,
    Move,
    Animate,
    Sequence,
    Select,
    Embedded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Border {
    None,
    Floor,
    Wall,
    Ceiling,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Embedded {
    Fall,
    Jump,
    Dragged,
    Thrown,
    Look,
    Offset,
    Breed,
    Other(String),
}

#[derive(Debug, Clone)]
pub struct Pose {
    pub image: String,
    pub image_right: Option<String>,
    pub anchor: (f64, f64),
    pub velocity: (f64, f64),
    /// In 40 ms ticks (min 1).
    pub duration: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Animation {
    pub condition: Option<String>,
    pub poses: Vec<Pose>,
}

#[derive(Debug, Clone)]
pub struct ActionRef {
    pub name: String,
    /// Attributes on the reference (Condition, Duration, TargetX, ...); they override the action's.
    pub attrs: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ActionDef {
    pub name: String,
    pub kind: Kind,
    pub class: Option<Embedded>,
    pub border: Border,
    pub animations: Vec<Animation>,
    pub children: Vec<ActionRef>,
    pub attrs: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct NextRef {
    pub name: String,
    pub frequency: String,
    pub conditions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BehaviorDef {
    pub name: String,
    pub frequency: String,
    pub action: String,
    pub conditions: Vec<String>,
    pub hidden: bool,
    pub next_add: bool,
    pub next: Vec<NextRef>,
}

#[derive(Debug)]
pub struct Character {
    pub name: String,
    pub img_dir: PathBuf,
    pub actions: HashMap<String, ActionDef>,
    pub behaviors: Vec<BehaviorDef>,
}

impl Character {
    pub fn behavior_index(&self, name: &str) -> Option<usize> {
        self.behaviors.iter().position(|b| b.name == name)
    }
    /// First behavior whose action is the given Embedded class (Fall/Dragged/Thrown).
    /// Stock packs wrap the Embedded actions in Sequences, so fall back to the behavior
    /// named after the class, then to a behavior whose Sequence descends into the class.
    pub fn find_embedded(&self, class: &Embedded) -> Option<usize> {
        let direct = |name: &str| self.has_class(name, class, 0, true);
        if let Some(i) = self.behaviors.iter().position(|b| direct(&b.action)) {
            return Some(i);
        }
        let want = match class {
            Embedded::Fall => "Fall",
            Embedded::Dragged => "Dragged",
            Embedded::Thrown => "Thrown",
            _ => return None,
        };
        if let Some(i) = self.behaviors.iter().position(|b| b.name == want) {
            return Some(i);
        }
        self.behaviors
            .iter()
            .position(|b| self.has_class(&b.action, class, 0, false))
    }

    fn has_class(&self, name: &str, class: &Embedded, depth: usize, top_only: bool) -> bool {
        let Some(a) = self.actions.get(name) else {
            return false;
        };
        if a.kind == Kind::Embedded {
            return a.class.as_ref() == Some(class);
        }
        !top_only
            && depth < MAX_DESCEND
            && a.kind == Kind::Sequence
            && a.children
                .iter()
                .any(|c| self.has_class(&c.name, class, depth + 1, false))
    }
}

#[derive(Debug)]
pub struct Pack {
    pub root: PathBuf,
    pub characters: Vec<Character>,
    cache: Mutex<ImgCache>,
}

impl Pack {
    /// Load a pack directory (`conf/`, `img/` flat or `img/<Char>/`).
    pub fn load(dir: &Path) -> Result<Pack, Error> {
        let conf = dir.join("conf");
        let img = dir.join("img");
        let props = read_props(&conf.join("settings.properties"));
        let active: Vec<String> = props
            .get("ActiveShimeji")
            .map(|s| {
                s.split(['/', ','])
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let mut subdirs: Vec<String> = std::fs::read_dir(&img)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        subdirs.sort();
        let names: Vec<String> = if active.is_empty() {
            subdirs
        } else {
            active
                .into_iter()
                .filter(|n| img.join(n).is_dir())
                .collect()
        };
        let mut characters = Vec::new();
        if names.is_empty() {
            let n = dir
                .file_name()
                .map_or("default".into(), |n| n.to_string_lossy().into_owned());
            characters.push(load_character(n, &img, &conf)?);
        } else {
            for n in names {
                let own = img.join(&n).join("conf");
                let c = if own.join("actions.xml").is_file() {
                    own
                } else {
                    conf.clone()
                };
                characters.push(load_character(n.clone(), &img.join(&n), &c)?);
            }
        }
        if characters.is_empty() {
            return Err(Error::NoCharacter(dir.display().to_string()));
        }
        Ok(Pack {
            root: dir.to_path_buf(),
            characters,
            cache: Mutex::new(ImgCache::default()),
        })
    }

    /// Join `rel` (from actions.xml) under `img_dir`; `None` if it would leave `img_dir`.
    pub fn contained_image(img_dir: &Path, rel: &str) -> Option<PathBuf> {
        use std::path::Component;
        let rel = rel.trim_start_matches(['/', '\\']).replace('\\', "/");
        let rel = rel.as_str();
        let ok = Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !ok || rel.contains(':') {
            return None;
        }
        let joined = img_dir.join(rel);
        if let (Ok(base), Ok(real)) = (img_dir.canonicalize(), joined.canonicalize())
            && !real.starts_with(base)
        {
            return None;
        }
        Some(joined)
    }

    pub fn character(&self, name: &str) -> Option<usize> {
        self.characters.iter().position(|c| c.name == name)
    }

    /// Lazily decode an image as RGBA (optionally mirrored for LookRight). `None` if missing/oversized/invalid.
    pub fn image(&self, path: &Path, flip: bool) -> Option<Arc<RgbaImage>> {
        let key = (path.to_path_buf(), flip);
        if let Ok(c) = self.cache.lock()
            && let Some(i) = c.map.get(&key)
        {
            return Some(i.clone());
        }
        let (w, h) = image::image_dimensions(path).ok()?;
        if w > MAX_IMG_DIM || h > MAX_IMG_DIM {
            log::warn!("shimeji: image too large {}", path.display());
            return None;
        }
        let mut reader = image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?;
        let mut lim = image::Limits::default();
        lim.max_image_width = Some(MAX_IMG_DIM);
        lim.max_image_height = Some(MAX_IMG_DIM);
        lim.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(lim);
        let mut im = reader.decode().ok()?.to_rgba8();
        if flip {
            image::imageops::flip_horizontal_in_place(&mut im);
        }
        let size = im.as_raw().len();
        let a = Arc::new(im);
        if let Ok(mut c) = self.cache.lock() {
            if c.bytes + size > CACHE_BYTES {
                c.map.clear();
                c.bytes = 0;
            }
            c.bytes += size;
            c.map.insert(key, a.clone());
        }
        Some(a)
    }
}

fn io_err(p: &Path, e: std::io::Error) -> Error {
    Error::Io(p.display().to_string(), e)
}

fn read_props(p: &Path) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Ok(s) = std::fs::read_to_string(p) {
        for l in s.lines() {
            let l = l.trim();
            if l.starts_with('#') || l.starts_with('!') {
                continue;
            }
            if let Some((k, v)) = l.split_once('=') {
                m.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    m
}

fn read_xml(p: &Path) -> Result<String, Error> {
    let md = std::fs::metadata(p).map_err(|e| io_err(p, e))?;
    if md.len() > MAX_XML {
        return Err(Error::Xml(p.display().to_string(), "file too large".into()));
    }
    std::fs::read_to_string(p).map_err(|e| io_err(p, e))
}

fn load_character(name: String, img_dir: &Path, conf: &Path) -> Result<Character, Error> {
    let ap = conf.join("actions.xml");
    let bp = conf.join("behaviors.xml");
    let actions =
        parse_actions(&read_xml(&ap)?).map_err(|e| Error::Xml(ap.display().to_string(), e))?;
    let behaviors =
        parse_behaviors(&read_xml(&bp)?).map_err(|e| Error::Xml(bp.display().to_string(), e))?;
    Ok(Character {
        name,
        img_dir: img_dir.to_path_buf(),
        actions,
        behaviors,
    })
}

/// Canonical element name (English plus the Japanese names of original Shimeji).
fn canon(n: &str) -> &str {
    match n {
        "動作リスト" => "ActionList",
        "動作" => "Action",
        "動作参照" => "ActionReference",
        "行動リスト" => "BehaviorList",
        "行動" => "Behavior",
        "行動参照" => "BehaviorReference",
        "次の行動リスト" => "NextBehaviorList",
        "条件" => "Condition",
        "アニメーション" => "Animation",
        "ポーズ" => "Pose",
        x => x,
    }
}

fn canon_attr(n: &str) -> &str {
    match n {
        "名前" => "Name",
        "種類" => "Type",
        "枠" => "BorderType",
        "クラス" => "Class",
        "画像" => "Image",
        "基準座標" => "ImageAnchor",
        "移動速度" | "速度" => "Velocity",
        "長さ" => "Duration",
        "頻度" => "Frequency",
        "条件" => "Condition",
        "追加" => "Add",
        x => x,
    }
}

fn canon_kind(s: &str) -> &str {
    match s {
        "静止" => "Stay",
        "移動" => "Move",
        "固定" => "Animate",
        "複合" => "Sequence",
        "選択" => "Select",
        "組込" | "組み込み" => "Embedded",
        x => x,
    }
}

fn attrs(n: Node) -> HashMap<String, String> {
    n.attributes()
        .map(|a| (canon_attr(a.name()).to_string(), a.value().to_string()))
        .collect()
}

fn pair(s: &str) -> (f64, f64) {
    let mut it = s.split(',').map(|x| x.trim().parse::<f64>().unwrap_or(0.0));
    (it.next().unwrap_or(0.0), it.next().unwrap_or(0.0))
}

fn elems<'a, 'b>(n: Node<'a, 'b>) -> impl Iterator<Item = Node<'a, 'b>> {
    n.children().filter(|c| c.is_element())
}

fn parse_actions(xml: &str) -> Result<HashMap<String, ActionDef>, String> {
    let doc = Document::parse(xml).map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for n in doc
        .descendants()
        .filter(|n| n.is_element() && canon(n.tag_name().name()) == "Action")
    {
        if n.parent()
            .is_some_and(|p| canon(p.tag_name().name()) == "ActionList")
        {
            parse_action(n, &mut out);
        }
    }
    Ok(out)
}

fn parse_action(n: Node, out: &mut HashMap<String, ActionDef>) -> String {
    let mut a = attrs(n);
    let name = a
        .remove("Name")
        .unwrap_or_else(|| format!("anon{}", out.len()));
    let ks = a.remove("Type").unwrap_or_default();
    let kind = match canon_kind(&ks) {
        "Move" => Kind::Move,
        "Animate" => Kind::Animate,
        "Sequence" => Kind::Sequence,
        "Select" => Kind::Select,
        "Embedded" => Kind::Embedded,
        _ => Kind::Stay,
    };
    let class = a
        .remove("Class")
        .map(|c| match c.rsplit('.').next().unwrap_or("") {
            "Fall" => Embedded::Fall,
            "Jump" => Embedded::Jump,
            "Dragged" => Embedded::Dragged,
            "Thrown" => Embedded::Thrown,
            "Look" => Embedded::Look,
            "Offset" => Embedded::Offset,
            "Breed" => Embedded::Breed,
            o => Embedded::Other(o.to_string()),
        });
    let border = match a.remove("BorderType").as_deref() {
        Some("Floor") => Border::Floor,
        Some("Wall") => Border::Wall,
        Some("Ceiling") => Border::Ceiling,
        _ => Border::None,
    };
    let mut animations = Vec::new();
    let mut children = Vec::new();
    for c in elems(n) {
        match canon(c.tag_name().name()) {
            "Animation" => {
                let ca = attrs(c);
                let poses = elems(c)
                    .filter(|p| canon(p.tag_name().name()) == "Pose")
                    .map(|p| {
                        let pa = attrs(p);
                        Pose {
                            image: pa.get("Image").cloned().unwrap_or_default(),
                            image_right: pa.get("ImageRight").cloned(),
                            anchor: pa.get("ImageAnchor").map_or((0.0, 0.0), |s| pair(s)),
                            velocity: pa.get("Velocity").map_or((0.0, 0.0), |s| pair(s)),
                            duration: pa
                                .get("Duration")
                                .and_then(|s| s.trim().parse::<u32>().ok())
                                .unwrap_or(1)
                                .max(1),
                        }
                    })
                    .collect();
                animations.push(Animation {
                    condition: ca.get("Condition").cloned(),
                    poses,
                });
            }
            "ActionReference" => {
                let mut ra = attrs(c);
                let nm = ra.remove("Name").unwrap_or_default();
                children.push(ActionRef {
                    name: nm,
                    attrs: ra,
                });
            }
            "Action" => {
                let nm = parse_action(c, out);
                children.push(ActionRef {
                    name: nm,
                    attrs: HashMap::new(),
                });
            }
            _ => {}
        }
    }
    out.insert(
        name.clone(),
        ActionDef {
            name: name.clone(),
            kind,
            class,
            border,
            animations,
            children,
            attrs: a,
        },
    );
    name
}

fn parse_behaviors(xml: &str) -> Result<Vec<BehaviorDef>, String> {
    let doc = Document::parse(xml).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for l in doc
        .descendants()
        .filter(|n| n.is_element() && canon(n.tag_name().name()) == "BehaviorList")
    {
        walk_behaviors(l, &mut Vec::new(), &mut out);
    }
    Ok(out)
}

fn with_cond<F: FnOnce(&mut Vec<String>)>(c: Node, conds: &mut Vec<String>, f: F) {
    let pushed = if let Some(cd) = attrs(c).get("Condition") {
        conds.push(cd.clone());
        true
    } else {
        false
    };
    f(conds);
    if pushed {
        conds.pop();
    }
}

fn walk_behaviors(n: Node, conds: &mut Vec<String>, out: &mut Vec<BehaviorDef>) {
    for c in elems(n) {
        match canon(c.tag_name().name()) {
            "Condition" => with_cond(c, conds, |cs| walk_behaviors(c, cs, out)),
            "Behavior" => {
                let a = attrs(c);
                let name = a.get("Name").cloned().unwrap_or_default();
                let mut bc = conds.clone();
                if let Some(cd) = a.get("Condition") {
                    bc.push(cd.clone());
                }
                let mut b = BehaviorDef {
                    action: a.get("Action").cloned().unwrap_or_else(|| name.clone()),
                    name,
                    frequency: a.get("Frequency").cloned().unwrap_or_else(|| "0".into()),
                    conditions: bc,
                    hidden: a.get("Hidden").is_some_and(|h| h == "true"),
                    next_add: true,
                    next: Vec::new(),
                };
                for nl in elems(c).filter(|x| canon(x.tag_name().name()) == "NextBehaviorList") {
                    b.next_add = attrs(nl).get("Add").is_none_or(|v| v != "false");
                    collect_next(nl, &mut Vec::new(), &mut b.next);
                }
                out.push(b);
            }
            _ => {}
        }
    }
}

fn collect_next(n: Node, conds: &mut Vec<String>, out: &mut Vec<NextRef>) {
    for c in elems(n) {
        match canon(c.tag_name().name()) {
            "Condition" => with_cond(c, conds, |cs| collect_next(c, cs, out)),
            "BehaviorReference" => {
                let a = attrs(c);
                let mut cs = conds.clone();
                if let Some(cd) = a.get("Condition") {
                    cs.push(cd.clone());
                }
                out.push(NextRef {
                    name: a.get("Name").cloned().unwrap_or_default(),
                    frequency: a.get("Frequency").cloned().unwrap_or_else(|| "1".into()),
                    conditions: cs,
                });
            }
            _ => {}
        }
    }
}
