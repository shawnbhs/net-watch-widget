//! Port of `app/tools/make_warriors.py`: hero rig on a 40px canvas, varied by equipment.

use crate::draw::Img;
use crate::pets::{FLOOR, H, Pose, Rgb, c, rect, shade};

const W: i32 = 40;

pub struct Warrior {
    pub id: &'static str,
    armour: Rgb,
    trim: Rgb,
    skin: Option<Rgb>,
    cloth: Rgb,
    accent: Rgb,
    helm: &'static str,
    shield: Option<&'static str>,
    weapon: &'static str,
    skirt: bool,
    build: &'static str,
    bare_arms: bool,
    bare_legs: bool,
    eye: Rgb,
}

pub const WARRIORS: [Warrior; 6] = [
    Warrior {
        id: "gladiator",
        armour: [138, 92, 42],
        trim: [238, 202, 110],
        skin: Some([226, 176, 128]),
        cloth: [162, 62, 52],
        accent: [255, 236, 176],
        helm: "galea",
        shield: Some("round"),
        weapon: "sword",
        skirt: true,
        build: "bulky",
        bare_arms: true,
        bare_legs: true,
        eye: [40, 28, 22],
    },
    Warrior {
        id: "centurion",
        armour: [198, 60, 52],
        trim: [240, 208, 116],
        skin: Some([226, 178, 132]),
        cloth: [150, 40, 38],
        accent: [255, 240, 190],
        helm: "transverse",
        shield: Some("scutum"),
        weapon: "spear",
        skirt: true,
        build: "normal",
        bare_arms: false,
        bare_legs: false,
        eye: [40, 28, 22],
    },
    Warrior {
        id: "knight",
        armour: [168, 178, 196],
        trim: [86, 104, 150],
        skin: None,
        cloth: [62, 82, 146],
        accent: [226, 236, 252],
        helm: "great",
        shield: Some("kite"),
        weapon: "sword",
        skirt: false,
        build: "bulky",
        bare_arms: false,
        bare_legs: false,
        eye: [24, 30, 44],
    },
    Warrior {
        id: "samurai",
        armour: [58, 58, 72],
        trim: [188, 52, 60],
        skin: Some([230, 186, 142]),
        cloth: [34, 36, 46],
        accent: [240, 206, 110],
        helm: "kabuto",
        shield: None,
        weapon: "sword",
        skirt: true,
        build: "normal",
        bare_arms: false,
        bare_legs: false,
        eye: [32, 26, 26],
    },
    Warrior {
        id: "viking",
        armour: [122, 92, 62],
        trim: [176, 166, 150],
        skin: Some([232, 186, 146]),
        cloth: [96, 70, 46],
        accent: [226, 216, 196],
        helm: "horned",
        shield: Some("round"),
        weapon: "axe",
        skirt: false,
        build: "bulky",
        bare_arms: true,
        bare_legs: false,
        eye: [60, 100, 150],
    },
    Warrior {
        id: "pharaoh",
        armour: [54, 102, 166],
        trim: [238, 198, 72],
        skin: Some([206, 144, 90]),
        cloth: [242, 228, 194],
        accent: [255, 244, 206],
        helm: "nemes",
        shield: None,
        weapon: "crook",
        skirt: true,
        build: "slim",
        bare_arms: true,
        bare_legs: true,
        eye: [34, 26, 22],
    },
];

fn build(b: &str) -> (i32, i32, i32) {
    match b {
        "slim" => (4, 1, 5),
        "normal" => (5, 2, 6),
        _ => (6, 3, 6),
    }
}

fn draw_helm(d: &mut Img, w: &Warrior, cx: i32, head_t: i32, head_b: i32, hw: i32) {
    let (armour, trim, accent, cloth, eye) = (w.armour, w.trim, w.accent, w.cloth, w.eye);
    let skin = w.skin.unwrap_or(armour);
    match w.helm {
        "galea" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, armour);
            rect(d, cx - hw, head_t, cx + hw, head_t + 1, shade(armour, 1.2));
            rect(d, cx - 2, head_t - 6, cx + 2, head_t, cloth);
            rect(d, cx - 2, head_t - 6, cx, head_t - 1, shade(cloth, 1.32));
            rect(d, cx - 3, head_t - 3, cx + 3, head_t - 1, cloth);
            rect(
                d,
                cx - hw,
                head_t + 3,
                cx - hw + 1,
                head_b,
                shade(armour, 0.8),
            );
            rect(
                d,
                cx + hw - 1,
                head_t + 3,
                cx + hw,
                head_b,
                shade(armour, 0.8),
            );
            rect(d, cx - hw + 2, head_t + 3, cx + hw - 2, head_b - 1, skin);
            rect(d, cx - hw + 2, head_t + 4, cx - 1, head_t + 5, eye);
            rect(d, cx + 1, head_t + 4, cx + hw - 2, head_t + 5, eye);
        }
        "transverse" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, armour);
            rect(d, cx - hw - 2, head_t - 3, cx + hw + 2, head_t - 1, cloth);
            rect(
                d,
                cx - hw - 2,
                head_t - 3,
                cx + hw + 2,
                head_t - 3,
                shade(cloth, 1.3),
            );
            rect(d, cx - hw, head_t, cx + hw, head_t + 1, shade(armour, 1.2));
            rect(d, cx - hw + 1, head_t + 3, cx + hw - 1, head_b - 1, skin);
            rect(d, cx - hw + 1, head_t + 4, cx - 1, head_t + 5, eye);
            rect(d, cx + 1, head_t + 4, cx + hw - 1, head_t + 5, eye);
        }
        "great" => {
            rect(d, cx - hw - 1, head_t - 1, cx + hw + 1, head_b + 1, armour);
            rect(
                d,
                cx - hw - 1,
                head_t - 1,
                cx + hw + 1,
                head_t,
                shade(armour, 1.22),
            );
            rect(
                d,
                cx - hw - 1,
                head_t + 4,
                cx + hw + 1,
                head_t + 5,
                shade(armour, 0.34),
            );
            rect(
                d,
                cx - 1,
                head_t + 6,
                cx + 1,
                head_b + 1,
                shade(armour, 0.5),
            );
            rect(d, cx - hw, head_b, cx + hw, head_b + 1, trim);
        }
        "kabuto" => {
            rect(d, cx - hw, head_t + 1, cx + hw, head_b, armour);
            rect(
                d,
                cx - hw - 2,
                head_b - 3,
                cx + hw + 2,
                head_b - 1,
                shade(armour, 0.86),
            );
            rect(
                d,
                cx - hw - 3,
                head_b - 2,
                cx + hw + 3,
                head_b - 1,
                shade(armour, 0.7),
            );
            rect(
                d,
                cx - hw,
                head_t + 1,
                cx + hw,
                head_t + 2,
                shade(armour, 1.2),
            );
            rect(d, cx - 3, head_t - 2, cx + 3, head_t - 1, accent);
            rect(d, cx - 4, head_t - 1, cx - 3, head_t, accent);
            rect(d, cx + 3, head_t - 1, cx + 4, head_t, accent);
            rect(d, cx - hw + 1, head_t + 4, cx + hw - 1, head_b - 3, skin);
            rect(d, cx - hw + 1, head_t + 4, cx - 1, head_t + 5, eye);
            rect(d, cx + 1, head_t + 4, cx + hw - 1, head_t + 5, eye);
        }
        "horned" => {
            rect(d, cx - hw, head_t + 1, cx + hw, head_b, skin);
            rect(d, cx - hw, head_t + 1, cx + hw, head_t + 4, trim);
            rect(
                d,
                cx - hw,
                head_t + 1,
                cx + hw,
                head_t + 1,
                shade(trim, 1.25),
            );
            rect(d, cx - 1, head_t + 4, cx, head_t + 7, shade(trim, 0.8));
            for sx in [-1, 1] {
                rect(
                    d,
                    cx + sx * (hw + 1),
                    head_t + 1,
                    cx + sx * (hw + 2),
                    head_t + 2,
                    accent,
                );
                rect(
                    d,
                    cx + sx * (hw + 2),
                    head_t - 1,
                    cx + sx * (hw + 3),
                    head_t + 1,
                    accent,
                );
            }
            rect(d, cx - hw + 1, head_t + 5, cx - 2, head_t + 6, eye);
            rect(d, cx + 2, head_t + 5, cx + hw - 1, head_t + 6, eye);
            rect(
                d,
                cx - hw + 1,
                head_b - 2,
                cx + hw - 1,
                head_b,
                shade(cloth, 1.1),
            );
        }
        _ => {
            rect(d, cx - hw, head_t + 1, cx + hw, head_b, skin);
            rect(d, cx - hw, head_t, cx + hw, head_t + 3, armour);
            rect(d, cx - hw - 1, head_t + 3, cx + hw + 1, head_b - 2, armour);
            rect(d, cx - hw - 2, head_b - 2, cx + hw + 2, head_b + 1, armour);
            for k in -1..2 {
                rect(d, cx + k * 3, head_t + 3, cx + k * 3, head_b, trim);
            }
            rect(d, cx - hw + 2, head_t + 4, cx + hw - 2, head_b - 1, skin);
            rect(d, cx - hw + 2, head_t + 5, cx - 1, head_t + 6, eye);
            rect(d, cx + 1, head_t + 5, cx + hw - 2, head_t + 6, eye);
            rect(d, cx, head_t + 1, cx, head_t + 2, trim);
        }
    }
}

fn draw_shield(d: &mut Img, w: &Warrior, cx: i32, torso_t: i32, half_t: i32, swing: i32) {
    let Some(kind) = w.shield else { return };
    let (face, edge) = (w.cloth, shade(w.cloth, 0.55));
    let (x, y) = (cx - half_t - 10, torso_t - 1 - swing);
    match kind {
        "round" => {
            d.ellipse(x, y, x + 8, y + 10, Some(c(face)), Some(c(edge)));
            d.ellipse(x + 3, y + 4, x + 5, y + 6, Some(c(w.accent)), None);
        }
        "kite" => {
            d.polygon(
                &[
                    (x + 1, y),
                    (x + 8, y),
                    (x + 8, y + 7),
                    (x + 4, y + 13),
                    (x + 1, y + 7),
                ],
                Some(c(face)),
                Some(c(edge)),
            );
            rect(d, x + 4, y + 2, x + 5, y + 10, w.accent);
        }
        _ => {
            rect(d, x + 1, y - 1, x + 8, y + 13, face);
            rect(d, x + 1, y - 1, x + 2, y + 13, edge);
            rect(d, x + 7, y - 1, x + 8, y + 13, edge);
            rect(d, x + 4, y + 5, x + 5, y + 7, w.accent);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_weapon(
    d: &mut Img,
    w: &Warrior,
    cx: i32,
    torso_t: i32,
    half_t: i32,
    half_l: i32,
    punch: i32,
    swing: i32,
) {
    let (steel, grip) = (w.accent, shade(w.cloth, 0.6));
    let hx = cx + half_t + half_l + 3 + punch;
    let hy = torso_t + if punch != 0 { 4 } else { 5 + swing };
    match w.weapon {
        "sword" => {
            rect(d, hx, hy - 12, hx + 1, hy - 1, steel);
            rect(d, hx, hy - 12, hx, hy - 1, shade(steel, 1.15));
            rect(d, hx - 2, hy - 1, hx + 3, hy, w.trim);
            rect(d, hx, hy, hx + 1, hy + 3, grip);
        }
        "spear" => {
            rect(d, hx, hy - 14, hx + 1, hy + 5, grip);
            d.polygon(
                &[(hx - 1, hy - 14), (hx + 1, hy - 19), (hx + 3, hy - 14)],
                Some(c(steel)),
                None,
            );
        }
        "axe" => {
            rect(d, hx, hy - 12, hx + 1, hy + 4, grip);
            d.polygon(
                &[
                    (hx + 1, hy - 12),
                    (hx + 7, hy - 11),
                    (hx + 8, hy - 7),
                    (hx + 7, hy - 3),
                    (hx + 1, hy - 4),
                ],
                Some(c(steel)),
                None,
            );
            rect(d, hx + 1, hy - 12, hx + 2, hy - 4, shade(steel, 0.7));
        }
        _ => {
            rect(d, hx, hy - 11, hx + 1, hy + 4, steel);
            d.polygon(
                &[
                    (hx, hy - 15),
                    (hx + 4, hy - 15),
                    (hx + 4, hy - 11),
                    (hx + 3, hy - 11),
                    (hx + 3, hy - 14),
                    (hx, hy - 14),
                ],
                Some(c(steel)),
                None,
            );
        }
    }
}

pub fn draw(w: &Warrior, pose: &Pose) -> Img {
    let mut img = Img::new(W, H, [0; 4]);
    let d = &mut img;
    let (half_t, half_l, hw) = build(w.build);
    let (armour, trim) = (w.armour, w.trim);
    let skin = w.skin.unwrap_or(armour);
    let dark = shade(armour, 0.62);

    let cx = W / 2 + pose.lean;
    let foot_y = FLOOR;
    let leg_top = 23 + pose.crouch + pose.bob;
    let torso_b = leg_top + 1;
    let torso_t = torso_b - (11 - pose.crouch / 2);
    let head_b = torso_t + 1;
    let head_t = head_b - hw * 2;
    let swing = pose.arms;

    let leg = if w.bare_legs { skin } else { dark };
    if pose.tuck != 0 {
        for sx in [-1, 1] {
            let x0 = cx + sx;
            rect(
                d,
                x0 - half_l,
                leg_top,
                x0 + half_l + sx * 3,
                leg_top + 4,
                leg,
            );
            rect(d, x0 + sx * 2, leg_top + 3, x0 + sx * 5, leg_top + 6, trim);
        }
    } else {
        for (sx, off) in [(-1, -pose.legs), (1, pose.legs)] {
            let x0 = cx + sx * (half_l + 1) + off;
            rect(d, x0 - half_l, leg_top, x0 + half_l, foot_y - 3, leg);
            rect(
                d,
                x0 - half_l - 1,
                foot_y - 3,
                x0 + half_l + 1,
                foot_y,
                trim,
            );
        }
    }

    if w.skirt && pose.tuck == 0 {
        let sy = leg_top - 1;
        rect(d, cx - half_t, sy, cx + half_t, sy + 2, w.cloth);
        rect(d, cx - half_t, sy, cx + half_t, sy, shade(w.cloth, 1.25));
        for k in (-half_t..half_t + 1).step_by(2) {
            rect(d, cx + k, sy + 3, cx + k, sy + 4, shade(w.cloth, 0.78));
        }
    }

    rect(d, cx - half_t, torso_t, cx + half_t, torso_b, armour);
    rect(
        d,
        cx - half_t,
        torso_t,
        cx - half_t + 1,
        torso_b,
        shade(armour, 1.2),
    );
    rect(
        d,
        cx + half_t - 1,
        torso_t,
        cx + half_t,
        torso_b,
        shade(armour, 0.82),
    );
    rect(d, cx - half_t, torso_t, cx - half_t + 2, torso_t + 1, trim);
    rect(d, cx + half_t - 2, torso_t, cx + half_t, torso_t + 1, trim);
    rect(d, cx - half_t, torso_b - 2, cx + half_t, torso_b, trim);
    rect(d, cx - 1, torso_t + 3, cx + 1, torso_t + 5, w.accent);

    let punch = pose.punch;
    let arm = if w.bare_arms { skin } else { armour };
    let bx = cx - half_t - half_l - 1;
    rect(
        d,
        bx - half_l,
        torso_t + 1 - swing,
        bx + half_l,
        torso_b - 2 - swing,
        shade(arm, 0.86),
    );
    if punch != 0 {
        let (ay, fx) = (torso_t + 3, cx + half_t);
        rect(d, fx, ay, fx + 4 + punch, ay + half_l * 2, arm);
    } else if pose.reach != 0 {
        for sx in [-1, 1] {
            let ax = cx + sx * (half_t + half_l + 1);
            rect(d, ax - half_l, torso_t - 5, ax + half_l, torso_t + 3, arm);
        }
    } else {
        let fx = cx + half_t + half_l + 1;
        rect(
            d,
            fx - half_l,
            torso_t + 1 + swing,
            fx + half_l,
            torso_b - 2 + swing,
            arm,
        );
    }

    if pose.reach == 0 {
        draw_shield(d, w, cx, torso_t, half_t, swing);
        draw_weapon(d, w, cx, torso_t, half_t, half_l, punch, swing);
    }
    draw_helm(d, w, cx, head_t, head_b, hw);
    crate::pets::outline(&img)
}
