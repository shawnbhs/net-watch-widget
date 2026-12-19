//! Behaviour engine: mascots, actions, physics, pointer drag/throw.
use crate::model::{ActionRef, Border, Character, Embedded, Kind, NextRef, Pack};
use nw_shimeji_expr::{Env, Expr, Value, compile};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const TICK_MS: u32 = 40;
pub const MAX_MASCOTS: usize = 50;
const MAX_TICKS_PER_CALL: u32 = 10;
const MAX_DEPTH: u8 = 16;
const EDGE: f64 = 1.0;
const THROW_MIN: f64 = 8.0;
const THROW_MAX: f64 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// Environment: work-area rects of all displays, cursor, optional platforms (e.g. widget cards; top edge = floor).
#[derive(Debug, Clone, Default)]
pub struct EnvSnapshot {
    pub work_areas: Vec<Rect>,
    pub cursor: (f64, f64),
    pub platforms: Vec<Rect>,
}

impl EnvSnapshot {
    fn areas(&self) -> Vec<Rect> {
        if self.work_areas.is_empty() {
            vec![Rect::new(0.0, 0.0, 1920.0, 1080.0)]
        } else {
            self.work_areas.clone()
        }
    }
    fn area_for(&self, x: f64, y: f64) -> Rect {
        let a = self.areas();
        if let Some(r) = a.iter().find(|r| r.contains(x, y)) {
            return *r;
        }
        let d = |r: &Rect| {
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            (cx - x).powi(2) + (cy - y).powi(2)
        };
        a.into_iter()
            .min_by(|p, q| d(p).total_cmp(&d(q)))
            .unwrap_or(Rect::new(0.0, 0.0, 1920.0, 1080.0))
    }
}

/// Everything an expression can see about one mascot.
pub struct EvalCtx<'a> {
    pub anchor: (f64, f64),
    pub look_right: bool,
    pub env: &'a EnvSnapshot,
    pub area: Rect,
    pub count: usize,
}

impl EvalCtx<'_> {
    pub fn on_floor(&self) -> bool {
        let (x, y) = self.anchor;
        (y - self.area.bottom()).abs() <= EDGE
            || self
                .env
                .platforms
                .iter()
                .any(|p| x >= p.x && x <= p.right() && (y - p.y).abs() <= EDGE)
    }
    pub fn on_wall(&self) -> bool {
        let (x, y) = self.anchor;
        y >= self.area.y
            && y <= self.area.bottom()
            && ((x - self.area.x).abs() <= EDGE || (x - self.area.right()).abs() <= EDGE)
    }
    pub fn on_ceiling(&self) -> bool {
        (self.anchor.1 - self.area.y).abs() <= EDGE
    }
}

/// Expression evaluation seam (tests inject a fake; the default wraps `nw-shimeji-expr`).
pub trait Evaluator: Send {
    /// `None` = cannot evaluate (treated as false / 0 by the engine).
    fn eval(&self, expr: &str, ctx: &EvalCtx, rand: &mut dyn FnMut() -> f64) -> Option<Value>;
}

/// Default evaluator backed by `nw-shimeji-expr`; compiled expressions are cached.
#[derive(Default)]
pub struct ExprEvaluator {
    cache: Mutex<HashMap<String, Option<Expr>>>,
}

struct CtxEnv<'a, 'b>(&'a EvalCtx<'b>);

fn num(v: f64) -> Option<Value> {
    Some(Value::Num(v))
}

impl Env for CtxEnv<'_, '_> {
    fn get(&self, path: &[&str]) -> Option<Value> {
        let c = self.0;
        match path {
            ["mascot", "anchor"] => Some(Value::Str("mascot.anchor".into())),
            ["mascot", "anchor", "x"] => num(c.anchor.0),
            ["mascot", "anchor", "y"] => num(c.anchor.1),
            ["mascot", "lookRight"] => Some(Value::Bool(c.look_right)),
            ["mascot", "count" | "totalCount"] => num(c.count as f64),
            ["mascot", "environment", "cursor", "x"] => num(c.env.cursor.0),
            ["mascot", "environment", "cursor", "y"] => num(c.env.cursor.1),
            ["mascot", "environment", "activeIE", "visible"] => Some(Value::Bool(false)),
            ["mascot", "environment", "activeIE", _] => num(0.0),
            ["mascot", "environment", "workArea" | "screen", rest @ ..] => {
                let a = c.area;
                match rest {
                    ["left"] | ["x"] => num(a.x),
                    ["top"] | ["y"] => num(a.y),
                    ["right"] => num(a.right()),
                    ["bottom"] => num(a.bottom()),
                    ["width"] => num(a.w),
                    ["height"] => num(a.h),
                    ["leftBorder", "x"] => num(a.x),
                    ["rightBorder", "x"] => num(a.right()),
                    ["topBorder", "y"] => num(a.y),
                    ["bottomBorder", "y"] => num(a.bottom()),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn call(&self, path: &[&str], _args: &[Value]) -> Option<Value> {
        let c = self.0;
        let b = match path {
            ["mascot", "environment", "floor", "isOn"] => c.on_floor(),
            ["mascot", "environment", "wall", "isOn"] => c.on_wall(),
            ["mascot", "environment", "ceiling", "isOn"] => c.on_ceiling(),
            [
                "mascot",
                "environment",
                "workArea" | "screen",
                "bottomBorder",
                "isOn",
            ] => c.on_floor(),
            [
                "mascot",
                "environment",
                "workArea" | "screen",
                "topBorder",
                "isOn",
            ] => c.on_ceiling(),
            [
                "mascot",
                "environment",
                "workArea" | "screen",
                "leftBorder" | "rightBorder",
                "isOn",
            ] => c.on_wall(),
            ["mascot", "environment", "activeIE", _] => false,
            _ => return None,
        };
        Some(Value::Bool(b))
    }
}

impl Evaluator for ExprEvaluator {
    fn eval(&self, expr: &str, ctx: &EvalCtx, rand: &mut dyn FnMut() -> f64) -> Option<Value> {
        let compiled = {
            let mut c = self.cache.lock().ok()?;
            if c.len() > 2048 {
                c.clear();
            }
            c.entry(expr.to_string())
                .or_insert_with(|| match compile(expr) {
                    Ok(e) => Some(e),
                    Err(e) => {
                        log::warn!("shimeji: bad expression: {e}");
                        None
                    }
                })
                .clone()
        }?;
        match compiled.eval(&CtxEnv(ctx), rand) {
            Ok(v) => Some(v),
            Err(e) => {
                log::debug!("shimeji: eval failed: {e}");
                None
            }
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn to_f64(v: &Value) -> f64 {
    match v {
        Value::Num(n) => *n,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Str(s) => s.trim().parse().unwrap_or(0.0),
        Value::Null => 0.0,
    }
}

fn to_bool(v: &Value) -> bool {
    match v {
        Value::Num(n) => *n != 0.0 && !n.is_nan(),
        Value::Bool(b) => *b,
        Value::Str(s) => !s.is_empty(),
        Value::Null => false,
    }
}

pub type MascotId = u32;

/// One drawable frame. `flip` = mirror the image horizontally (LookRight); `w`/`h` are 0 if the image is unreadable.
#[derive(Debug, Clone, PartialEq)]
pub struct Sprite {
    pub id: MascotId,
    pub image: PathBuf,
    pub x: i32,
    pub y: i32,
    pub flip: bool,
    pub w: u32,
    pub h: u32,
}

struct Cx<'a> {
    ev: &'a dyn Evaluator,
    env: &'a EnvSnapshot,
    rng: &'a mut Rng,
    count: usize,
}

impl Cx<'_> {
    fn eval(&mut self, expr: &str, m: &Mascot) -> Option<Value> {
        let t = expr.trim();
        if let Ok(n) = t.parse::<f64>() {
            return Some(Value::Num(n));
        }
        match t {
            "true" => return Some(Value::Bool(true)),
            "false" => return Some(Value::Bool(false)),
            _ => {}
        }
        let ctx = EvalCtx {
            anchor: (m.x, m.y),
            look_right: m.look_right,
            env: self.env,
            area: self.env.area_for(m.x, m.y),
            count: self.count,
        };
        let rng = &mut *self.rng;
        self.ev.eval(t, &ctx, &mut || rng.next())
    }
    fn num(&mut self, expr: &str, m: &Mascot) -> f64 {
        self.eval(expr, m).map_or(0.0, |v| to_f64(&v))
    }
    fn conds(&mut self, cs: &[String], m: &Mascot) -> bool {
        cs.iter()
            .all(|c| self.eval(c, m).is_some_and(|v| to_bool(&v)))
    }
}

const NUMERIC: [&str; 8] = [
    "Duration",
    "TargetX",
    "TargetY",
    "InitialVX",
    "InitialVY",
    "Gravity",
    "VelocityParam",
    "OffsetX",
];

struct Run {
    name: String,
    attrs: HashMap<String, String>,
    fixed: HashMap<String, f64>,
    t: u32,
    child: usize,
    sub: Option<Box<Run>>,
    depth: u8,
}

impl Run {
    fn num(&self, key: &str, cx: &mut Cx, m: &Mascot) -> Option<f64> {
        if let Some(v) = self.fixed.get(key) {
            return Some(*v);
        }
        self.attrs.get(key).map(|s| cx.num(s, m))
    }
    fn flag(&self, key: &str) -> bool {
        self.attrs.get(key).is_some_and(|v| v.trim() == "true")
    }
}

fn new_run(
    ch: &Character,
    name: &str,
    over: &HashMap<String, String>,
    depth: u8,
    cx: &mut Cx,
    m: &Mascot,
) -> Option<Run> {
    if depth > MAX_DEPTH {
        log::warn!("shimeji: action nesting too deep at {name}");
        return None;
    }
    let def = ch.actions.get(name)?;
    let mut attrs = def.attrs.clone();
    attrs.extend(over.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut fixed = HashMap::new();
    for k in NUMERIC {
        if let Some(v) = attrs.get(k)
            && !nw_shimeji_expr::is_dynamic(v)
        {
            fixed.insert(k.to_string(), cx.num(v, m));
        }
    }
    Some(Run {
        name: name.to_string(),
        attrs,
        fixed,
        t: 0,
        child: 0,
        sub: None,
        depth,
    })
}

#[derive(Debug, Clone)]
struct Pose {
    image: String,
    image_right: Option<String>,
    anchor: (f64, f64),
}

struct Mascot {
    id: MascotId,
    ch: usize,
    x: f64,
    y: f64,
    look_right: bool,
    behavior: Option<usize>,
    run: Option<Run>,
    next: Vec<NextRef>,
    next_add: bool,
    vx: f64,
    vy: f64,
    dragging: bool,
    drag_off: (f64, f64),
    drag_v: (f64, f64),
    pose: Option<Pose>,
    last: Option<Sprite>,
    warned: bool,
}

/// All mascots of one pack. Tick at 40 ms; feed pointer events; read sprites.
pub struct World {
    pack: Arc<Pack>,
    ev: Box<dyn Evaluator>,
    mascots: Vec<Mascot>,
    next_id: MascotId,
    acc: u32,
    rng: Rng,
}

impl World {
    pub fn new(pack: Arc<Pack>) -> Self {
        Self::with_evaluator(
            pack,
            Box::new(ExprEvaluator::default()),
            0x9E37_79B9_7F4A_7C15,
        )
    }

    pub fn with_evaluator(pack: Arc<Pack>, ev: Box<dyn Evaluator>, seed: u64) -> Self {
        World {
            pack,
            ev,
            mascots: Vec::new(),
            next_id: 1,
            acc: 0,
            rng: Rng(seed | 1),
        }
    }

    pub fn pack(&self) -> &Arc<Pack> {
        &self.pack
    }
    pub fn len(&self) -> usize {
        self.mascots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.mascots.is_empty()
    }

    /// Add a mascot of `character` (name; empty = first) with its anchor at (x, y). `None` at the 50 cap or unknown name.
    pub fn add_mascot(
        &mut self,
        character: &str,
        x: f64,
        y: f64,
        env: &EnvSnapshot,
    ) -> Option<MascotId> {
        if self.mascots.len() >= MAX_MASCOTS {
            return None;
        }
        let ch = if character.is_empty() {
            0
        } else {
            self.pack.character(character)?
        };
        let id = self.next_id;
        self.next_id += 1;
        let mut m = Mascot {
            id,
            ch,
            x,
            y,
            look_right: false,
            behavior: None,
            run: None,
            next: Vec::new(),
            next_add: true,
            vx: 0.0,
            vy: 0.0,
            dragging: false,
            drag_off: (0.0, 0.0),
            drag_v: (0.0, 0.0),
            pose: None,
            last: None,
            warned: false,
        };
        let pack = self.pack.clone();
        let c = &pack.characters[ch];
        let n = self.mascots.len() + 1;
        let mut cx = Cx {
            ev: &*self.ev,
            env,
            rng: &mut self.rng,
            count: n,
        };
        match c.find_embedded(&Embedded::Fall) {
            Some(i) => start_behavior(&mut m, c, i, false, &mut cx),
            None => choose_next(&mut m, c, &mut cx),
        }
        self.mascots.push(m);
        Some(id)
    }

    pub fn remove_mascot(&mut self, id: MascotId) -> bool {
        let n = self.mascots.len();
        self.mascots.retain(|m| m.id != id);
        self.mascots.len() != n
    }

    /// Advance by `dt_ms` (whole 40 ms ticks; remainder carried; at most 10 ticks per call) and return every mascot's frame.
    pub fn tick(&mut self, dt_ms: u32, env: &EnvSnapshot) -> Vec<Sprite> {
        self.acc = self.acc.saturating_add(dt_ms);
        let ticks = (self.acc / TICK_MS).min(MAX_TICKS_PER_CALL);
        self.acc = if self.acc / TICK_MS > MAX_TICKS_PER_CALL {
            0
        } else {
            self.acc % TICK_MS
        };
        let pack = self.pack.clone();
        let count = self.mascots.len();
        for _ in 0..ticks {
            for m in &mut self.mascots {
                let c = &pack.characters[m.ch];
                let mut cx = Cx {
                    ev: &*self.ev,
                    env,
                    rng: &mut self.rng,
                    count,
                };
                tick_one(m, c, &mut cx);
            }
        }
        let mut out = Vec::with_capacity(self.mascots.len());
        for m in &mut self.mascots {
            if let Some(s) = sprite_of(m, &pack) {
                m.last = Some(s.clone());
                out.push(s);
            }
        }
        out
    }

    /// Press at (x, y): grabs the topmost mascot whose opaque pixel is hit.
    pub fn pointer_down(&mut self, x: f64, y: f64, env: &EnvSnapshot) -> Option<MascotId> {
        let pack = self.pack.clone();
        let hit = self
            .mascots
            .iter()
            .rposition(|m| m.last.as_ref().is_some_and(|s| hit_test(s, &pack, x, y)))?;
        let count = self.mascots.len();
        let m = &mut self.mascots[hit];
        m.dragging = true;
        m.drag_off = (m.x - x, m.y - y);
        m.drag_v = (0.0, 0.0);
        let c = &pack.characters[m.ch];
        if let Some(i) = c.find_embedded(&Embedded::Dragged) {
            let mut cx = Cx {
                ev: &*self.ev,
                env,
                rng: &mut self.rng,
                count,
            };
            start_behavior(m, c, i, false, &mut cx);
        }
        Some(m.id)
    }

    pub fn pointer_move(&mut self, x: f64, y: f64) {
        for m in self.mascots.iter_mut().filter(|m| m.dragging) {
            let (nx, ny) = (x + m.drag_off.0, y + m.drag_off.1);
            m.drag_v = (nx - m.x, ny - m.y);
            m.x = nx;
            m.y = ny;
        }
    }

    /// Release: throw if moving fast and the pack has a Thrown behavior, else fall.
    pub fn pointer_up(&mut self, env: &EnvSnapshot) {
        let pack = self.pack.clone();
        let count = self.mascots.len();
        for m in self.mascots.iter_mut().filter(|m| m.dragging) {
            m.dragging = false;
            let c = &pack.characters[m.ch];
            let mut cx = Cx {
                ev: &*self.ev,
                env,
                rng: &mut self.rng,
                count,
            };
            let (dx, dy) = m.drag_v;
            let speed = dx.hypot(dy);
            if speed >= THROW_MIN
                && let Some(i) = c.find_embedded(&Embedded::Thrown)
            {
                let k = if speed > THROW_MAX {
                    THROW_MAX / speed
                } else {
                    1.0
                };
                start_behavior(m, c, i, false, &mut cx);
                m.vx = dx * k;
                m.vy = dy * k;
                m.look_right = dx > 0.0;
            } else if let Some(i) = c.find_embedded(&Embedded::Fall) {
                start_behavior(m, c, i, false, &mut cx);
            } else {
                choose_next(m, c, &mut cx);
            }
        }
    }
}

fn hit_test(s: &Sprite, pack: &Pack, x: f64, y: f64) -> bool {
    let (px, py) = (x - f64::from(s.x), y - f64::from(s.y));
    if px < 0.0 || py < 0.0 || px >= f64::from(s.w) || py >= f64::from(s.h) {
        return false;
    }
    match pack.image(&s.image, s.flip) {
        Some(im) => im.get_pixel(px as u32, py as u32).0[3] > 0,
        None => false,
    }
}

fn sprite_of(m: &Mascot, pack: &Pack) -> Option<Sprite> {
    let p = m.pose.as_ref()?;
    let c = &pack.characters[m.ch];
    let (rel, flip) = match (&p.image_right, m.look_right) {
        (Some(r), true) => (r.as_str(), false),
        _ => (p.image.as_str(), m.look_right),
    };
    let image = c.img_dir.join(rel.trim_start_matches(['/', '\\']));
    let (w, h) = pack.image(&image, flip).map_or((0, 0), |i| i.dimensions());
    let ax = if flip {
        f64::from(w) - p.anchor.0
    } else {
        p.anchor.0
    };
    Some(Sprite {
        id: m.id,
        image,
        x: (m.x - ax).round() as i32,
        y: (m.y - p.anchor.1).round() as i32,
        flip,
        w,
        h,
    })
}

fn start_behavior(m: &mut Mascot, c: &Character, idx: usize, keep_vel: bool, cx: &mut Cx) {
    let b = &c.behaviors[idx];
    m.behavior = Some(idx);
    m.next = b.next.clone();
    m.next_add = b.next_add;
    if !keep_vel {
        m.vx = 0.0;
        m.vy = 0.0;
    }
    m.run = new_run(c, &b.action, &HashMap::new(), 0, cx, m);
    if m.run.is_none() && !m.warned {
        m.warned = true;
        log::warn!(
            "shimeji: behavior {} has no usable action {}",
            b.name,
            b.action
        );
    }
}

fn choose_next(m: &mut Mascot, c: &Character, cx: &mut Cx) {
    let mut cands: Vec<(usize, f64)> = Vec::new();
    let nexts = std::mem::take(&mut m.next);
    for n in &nexts {
        if let Some(i) = c.behavior_index(&n.name)
            && cx.conds(&n.conditions, m)
        {
            let f = cx.num(&n.frequency, m);
            if f > 0.0 {
                cands.push((i, f));
            }
        }
    }
    if m.next_add || cands.is_empty() {
        for (i, b) in c.behaviors.iter().enumerate() {
            if b.hidden || !cx.conds(&b.conditions, m) {
                continue;
            }
            let f = cx.num(&b.frequency, m);
            if f > 0.0 {
                cands.push((i, f));
            }
        }
    }
    let total: f64 = cands.iter().map(|c| c.1).sum();
    let pick = if total > 0.0 {
        let mut r = cx.rng.next() * total;
        cands
            .iter()
            .find(|(_, f)| {
                r -= f;
                r < 0.0
            })
            .or(cands.last())
            .map(|c| c.0)
    } else {
        None
    };
    match pick.or_else(|| c.find_embedded(&Embedded::Fall)) {
        Some(i) => start_behavior(m, c, i, false, cx),
        None => m.run = None,
    }
}

fn leaf_border(run: &Run, c: &Character) -> (Border, Option<Embedded>) {
    match &run.sub {
        Some(s) => leaf_border(s, c),
        None => c.actions.get(&run.name).map_or((Border::None, None), |d| {
            if matches!(d.kind, Kind::Sequence | Kind::Select) {
                (Border::None, None)
            } else {
                (d.border, d.class.clone())
            }
        }),
    }
}

fn tick_one(m: &mut Mascot, c: &Character, cx: &mut Cx) {
    let area = cx.env.area_for(m.x, m.y);
    let Some(mut run) = m.run.take() else {
        choose_next(m, c, cx);
        return;
    };
    let done = step(&mut run, c, m, cx);
    if m.dragging {
        m.run = Some(run);
        return;
    }
    if done {
        m.run = None;
        choose_next(m, c, cx);
    } else {
        let (border, class) = leaf_border(&run, c);
        m.run = Some(run);
        if class.is_none() {
            let ctx = EvalCtx {
                anchor: (m.x, m.y),
                look_right: m.look_right,
                env: cx.env,
                area,
                count: cx.count,
            };
            let ok = match border {
                Border::None => true,
                Border::Floor => ctx.on_floor(),
                Border::Wall => ctx.on_wall(),
                Border::Ceiling => ctx.on_ceiling(),
            };
            if !ok {
                match c.find_embedded(&Embedded::Fall) {
                    Some(i) => start_behavior(m, c, i, false, cx),
                    None => m.y = area.bottom(),
                }
            }
        }
    }
}

/// Advance one run by one tick. `true` = finished.
fn step(run: &mut Run, c: &Character, m: &mut Mascot, cx: &mut Cx) -> bool {
    let Some(def) = c.actions.get(&run.name) else {
        return true;
    };
    let first = run.t == 0 && run.sub.is_none() && run.child == 0;
    let leaf = !matches!(def.kind, Kind::Sequence | Kind::Select);
    if (leaf || first)
        && let Some(cond) = run.attrs.get("Condition").cloned()
        && !cx.eval(&cond, m).is_some_and(|v| to_bool(&v))
    {
        return true;
    }
    if let Some(d) = run.num("Duration", cx, m)
        && !matches!(
            def.class,
            Some(Embedded::Fall | Embedded::Thrown | Embedded::Dragged)
        )
        && f64::from(run.t) >= d
        && !(def.kind == Kind::Embedded && !run.attrs.contains_key("Duration"))
    {
        return true;
    }
    match def.kind {
        Kind::Sequence | Kind::Select => step_group(run, c, m, cx, def.kind == Kind::Select),
        Kind::Embedded => step_embedded(run, c, m, cx),
        _ => step_leaf(run, c, m, cx, true),
    }
}

fn step_group(run: &mut Run, c: &Character, m: &mut Mascot, cx: &mut Cx, select: bool) -> bool {
    let Some(def) = c.actions.get(&run.name) else {
        return true;
    };
    let kids: &[ActionRef] = &def.children;
    run.t += 1;
    for _ in 0..=kids.len() {
        if run.sub.is_none() {
            if select {
                if run.child > 0 {
                    return true;
                }
                let pick = kids.iter().position(|k| {
                    k.attrs
                        .get("Condition")
                        .is_none_or(|cd| cx.eval(cd, m).is_some_and(|v| to_bool(&v)))
                });
                let Some(i) = pick else { return true };
                run.child = i + 1;
                run.sub =
                    new_run(c, &kids[i].name, &kids[i].attrs, run.depth + 1, cx, m).map(Box::new);
                if run.sub.is_none() {
                    return true;
                }
            } else {
                if run.child >= kids.len() {
                    if run.flag("Loop") && !kids.is_empty() {
                        run.child = 0;
                    } else {
                        return true;
                    }
                }
                let k = &kids[run.child];
                run.child += 1;
                run.sub = new_run(c, &k.name, &k.attrs, run.depth + 1, cx, m).map(Box::new);
                if run.sub.is_none() {
                    continue;
                }
            }
        }
        if let Some(mut s) = run.sub.take() {
            if step(&mut s, c, m, cx) {
                if select {
                    return true;
                }
                continue;
            }
            run.sub = Some(s);
            return false;
        }
    }
    false
}

fn step_leaf(run: &mut Run, c: &Character, m: &mut Mascot, cx: &mut Cx, apply_v: bool) -> bool {
    let Some(def) = c.actions.get(&run.name) else {
        return true;
    };
    let mut pick = None;
    for a in &def.animations {
        let ok = a
            .condition
            .as_ref()
            .is_none_or(|cd| cx.eval(cd, m).is_some_and(|v| to_bool(&v)));
        if ok && !a.poses.is_empty() {
            pick = Some(a);
            break;
        }
    }
    let Some(anim) = pick else { return true };
    let total: u32 = anim.poses.iter().map(|p| p.duration).sum();
    let pt = if def.kind == Kind::Animate && !run.flag("Loop") {
        run.t.min(total.saturating_sub(1))
    } else {
        run.t % total.max(1)
    };
    let mut acc = 0;
    let mut pose = &anim.poses[0];
    for p in &anim.poses {
        pose = p;
        acc += p.duration;
        if pt < acc {
            break;
        }
    }
    m.pose = Some(Pose {
        image: pose.image.clone(),
        image_right: pose.image_right.clone(),
        anchor: pose.anchor,
    });
    let area = cx.env.area_for(m.x, m.y);
    let mut reached = false;
    if apply_v {
        let (mut vx, vy) = pose.velocity;
        if let Some(tx) = run.num("TargetX", cx, m) {
            m.look_right = tx > m.x;
            let step = vx.abs();
            if (tx - m.x).abs() <= step.max(1.0) {
                m.x = tx;
                reached = true;
            } else {
                m.x += if tx > m.x { step } else { -step };
            }
            vx = 0.0;
        }
        m.x += if m.look_right { -vx } else { vx };
        m.y += vy;
        if let Some(ty) = run.num("TargetY", cx, m)
            && run.attrs.contains_key("TargetY")
            && run.attrs.contains_key("TargetX").eq(&false)
        {
            reached = (ty - m.y).abs() <= vy.abs().max(1.0);
        }
    }
    m.x = m.x.clamp(area.x, area.right());
    m.y = m.y.clamp(area.y, area.bottom());
    let hit_wall = def.border == Border::Floor
        && !run.attrs.contains_key("TargetX")
        && (m.x <= area.x || m.x >= area.right());
    run.t += 1;
    reached || hit_wall || (def.kind == Kind::Animate && !run.flag("Loop") && run.t >= total)
}

fn landing_y(env: &EnvSnapshot, area: Rect, x: f64, from_y: f64, to_y: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for p in &env.platforms {
        if x >= p.x && x <= p.right() && from_y <= p.y + EDGE && to_y >= p.y {
            best = Some(best.map_or(p.y, |b| b.min(p.y)));
        }
    }
    let floor = area.bottom();
    if to_y >= floor {
        best = Some(best.map_or(floor, |b| b.min(floor)));
    }
    best
}

fn step_embedded(run: &mut Run, c: &Character, m: &mut Mascot, cx: &mut Cx) -> bool {
    let Some(def) = c.actions.get(&run.name) else {
        return true;
    };
    let area = cx.env.area_for(m.x, m.y);
    match def.class.clone() {
        Some(Embedded::Fall | Embedded::Thrown) => {
            if run.t == 0 {
                m.vx += run.num("InitialVX", cx, m).unwrap_or(0.0);
                m.vy += run.num("InitialVY", cx, m).unwrap_or(0.0);
            }
            let g = run.num("Gravity", cx, m).unwrap_or(2.0);
            m.vy += g;
            let (from, to) = (m.y, m.y + m.vy);
            m.x = (m.x + m.vx).clamp(area.x, area.right());
            let animated = step_leaf(run, c, m, cx, false);
            let _ = animated;
            if m.vy >= 0.0
                && let Some(ly) = landing_y(cx.env, area, m.x, from, to)
            {
                m.y = ly;
                m.vx = 0.0;
                m.vy = 0.0;
                return true;
            }
            m.y = to.max(area.y);
            false
        }
        Some(Embedded::Dragged) => {
            step_leaf(run, c, m, cx, false);
            !m.dragging && run.t > 1
        }
        Some(Embedded::Jump) => {
            let tx = run.num("TargetX", cx, m).unwrap_or(m.x);
            let ty = run.num("TargetY", cx, m).unwrap_or(m.y);
            let speed = run.num("VelocityParam", cx, m).unwrap_or(20.0).max(1.0);
            let (dx, dy) = (tx - m.x, ty - m.y);
            let d = dx.hypot(dy);
            m.look_right = dx > 0.0;
            step_leaf(run, c, m, cx, false);
            if d <= speed {
                m.x = tx;
                m.y = ty;
                return true;
            }
            m.x += dx / d * speed;
            m.y += dy / d * speed;
            false
        }
        Some(Embedded::Look) => {
            m.look_right = cx.env.cursor.0 > m.x;
            step_leaf(run, c, m, cx, true)
        }
        Some(Embedded::Offset) => {
            m.x += run.num("OffsetX", cx, m).unwrap_or(0.0);
            m.y += run.attrs.get("OffsetY").map_or(0.0, |s| cx.num(s, m));
            true
        }
        other => {
            if !m.warned {
                m.warned = true;
                log::info!("shimeji: embedded class {other:?} ignored in {}", def.name);
            }
            true
        }
    }
}
