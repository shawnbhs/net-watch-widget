//! Port of `app/tools/make_fairies.py`: hero rig with hood, wand, tutu and wings or a cloak.

use crate::draw::Img;
use crate::pets::{FLOOR, H, Pose, Rgb, c, rect, shade};

const W: i32 = 46;

pub struct Fairy {
    pub id: &'static str,
    suit: Rgb,
    trim: Rgb,
    skin: Rgb,
    cape: Rgb,
    wing: Rgb,
    accent: Rgb,
    legs: Rgb,
    eye: Rgb,
    wings: bool,
}

pub const FAIRIES: [Fairy; 2] = [
    Fairy {
        id: "blossom",
        suit: [198, 92, 150],
        trim: [232, 146, 190],
        skin: [244, 196, 220],
        cape: [104, 40, 78],
        wing: [236, 158, 200],
        accent: [255, 226, 242],
        legs: [92, 36, 68],
        eye: [72, 26, 54],
        wings: false,
    },
    Fairy {
        id: "nightshade",
        suit: [74, 78, 90],
        trim: [146, 152, 168],
        skin: [198, 204, 216],
        cape: [26, 28, 36],
        wing: [120, 126, 142],
        accent: [222, 228, 240],
        legs: [62, 66, 80],
        eye: [22, 24, 32],
        wings: false,
    },
];

/// Both fairies are `slim`: (torso, limb, head).
const BUILD: (i32, i32, i32) = (4, 1, 5);

fn draw_wings(d: &mut Img, f: &Fairy, cx: i32, torso_t: i32, half_t: i32, beat: i32) {
    let (wing, edge, lit) = (f.wing, shade(f.wing, 0.62), shade(f.wing, 1.16));
    let root = half_t - 1;
    for sx in [-1, 1] {
        let (ux1, ux2) = (cx + sx * (root + 2), cx + sx * (root + 16 + beat));
        let utop = torso_t - 1 - beat;
        d.ellipse(
            ux1.min(ux2),
            utop,
            ux1.max(ux2),
            utop + 12,
            Some(c(wing)),
            Some(c(edge)),
        );
        let (lx1, lx2) = (cx + sx * (root + 1), cx + sx * (root + 11 + beat / 2));
        let ltop = torso_t + 9;
        d.ellipse(
            lx1.min(lx2),
            ltop,
            lx1.max(lx2),
            ltop + 9,
            Some(c(shade(wing, 0.84))),
            Some(c(edge)),
        );
        let ox = cx + sx * (root + 10 + beat);
        d.ellipse(
            ox.min(ox + sx * 4),
            utop + 2,
            ox.max(ox + sx * 4),
            utop + 6,
            Some(c(lit)),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wand(
    d: &mut Img,
    f: &Fairy,
    cx: i32,
    torso_t: i32,
    half_t: i32,
    half_l: i32,
    punch: i32,
    swing: i32,
) {
    let hx = cx + half_t + half_l + 3 + punch;
    let hy = torso_t + if punch != 0 { 4 } else { 5 + swing };
    let star = f.accent;
    rect(d, hx, hy - 9, hx + 1, hy + 3, f.trim);
    let sy = hy - 13;
    rect(d, hx - 2, sy, hx + 3, sy + 1, star);
    rect(d, hx, sy - 2, hx + 1, sy + 3, star);
    for (x, y) in [
        (hx - 1, sy - 1),
        (hx + 2, sy - 1),
        (hx - 1, sy + 2),
        (hx + 2, sy + 2),
    ] {
        d.put(x, y, c(star));
    }
}

fn draw_hood(d: &mut Img, f: &Fairy, cx: i32, head_t: i32, head_b: i32, hw: i32) {
    let (trim, skin) = (f.trim, f.skin);
    for sx in [-1, 1] {
        let inner = cx + sx * (hw - 4);
        let outer = cx + sx * hw;
        let apex = cx + sx * (hw - 1);
        d.polygon(
            &[(inner, head_t + 1), (apex, head_t - 9), (outer, head_t + 1)],
            Some(c(trim)),
            None,
        );
        d.polygon(
            &[(apex, head_t - 7), (apex + sx, head_t - 1), (outer, head_t)],
            Some(c(shade(trim, 0.62))),
            None,
        );
    }
    rect(d, cx - hw, head_t, cx + hw, head_b, trim);
    rect(d, cx - hw, head_t, cx + hw, head_t + 1, shade(trim, 1.18));
    rect(d, cx - hw + 1, head_t + 3, cx + hw - 1, head_b - 1, skin);
    rect(d, cx - hw + 1, head_t + 4, cx - 1, head_t + 5, f.eye);
    rect(d, cx + 1, head_t + 4, cx + hw - 1, head_t + 5, f.eye);
    rect(d, cx - 1, head_b - 2, cx + 1, head_b - 2, shade(skin, 0.78));
}

pub fn draw(f: &Fairy, pose: &Pose) -> Img {
    let mut img = Img::new(W, H, [0; 4]);
    let d = &mut img;
    let (half_t, half_l, hw) = BUILD;
    let (suit, trim, dark) = (f.suit, f.trim, f.legs);

    let cx = W / 2 + pose.lean;
    let foot_y = FLOOR;
    let leg_top = 23 + pose.crouch + pose.bob;
    let torso_b = leg_top + 1;
    let torso_t = torso_b - (11 - pose.crouch / 2);
    let head_b = torso_t + 1;
    let head_t = head_b - hw * 2;
    let (swing, beat) = (pose.arms, pose.cape);

    if f.wings {
        draw_wings(d, f, cx, torso_t, half_t, beat);
    } else {
        let cloak = f.cape;
        d.polygon(
            &[
                (cx - half_t - 2, torso_t),
                (cx + half_t + 2, torso_t),
                (cx + half_t + 5 + beat, foot_y - 3),
                (cx + beat / 2, foot_y - 6),
                (cx - half_t - 5 + beat, foot_y - 3),
            ],
            Some(c(cloak)),
            None,
        );
        d.polygon(
            &[
                (cx - half_t - 2, torso_t),
                (cx, torso_t + 3),
                (cx + half_t + 2, torso_t),
            ],
            Some(c(shade(cloak, 1.3))),
            None,
        );
    }

    if pose.tuck != 0 {
        for sx in [-1, 1] {
            let x0 = cx + sx;
            rect(
                d,
                x0 - half_l,
                leg_top,
                x0 + half_l + sx * 3,
                leg_top + 4,
                dark,
            );
            rect(d, x0 + sx * 2, leg_top + 3, x0 + sx * 5, leg_top + 6, trim);
        }
    } else {
        for (sx, off) in [(-1, -pose.legs), (1, pose.legs)] {
            let x0 = cx + sx * (half_l + 1) + off;
            rect(d, x0 - half_l, leg_top, x0 + half_l, foot_y - 3, dark);
            rect(
                d,
                x0 - half_l - 1,
                foot_y - 3,
                x0 + half_l + 1,
                foot_y,
                shade(dark, 1.5),
            );
        }
        let ty = leg_top - 2;
        rect(d, cx - half_t - 3, ty - 1, cx + half_t + 3, ty, f.accent);
        rect(d, cx - half_t - 7, ty, cx + half_t + 7, ty + 2, f.accent);
        rect(
            d,
            cx - half_t - 7,
            ty,
            cx + half_t + 7,
            ty,
            shade(f.accent, 1.06),
        );
        for k in (-half_t - 7..half_t + 8).step_by(3) {
            rect(d, cx + k, ty + 3, cx + k + 1, ty + 3, shade(f.accent, 0.82));
        }
    }

    rect(d, cx - half_t, torso_t, cx + half_t, torso_b, suit);
    rect(
        d,
        cx - half_t,
        torso_t,
        cx - half_t + 1,
        torso_b,
        shade(suit, 1.2),
    );
    rect(
        d,
        cx + half_t - 1,
        torso_t,
        cx + half_t,
        torso_b,
        shade(suit, 0.82),
    );
    rect(d, cx - half_t, torso_b - 2, cx + half_t, torso_b, trim);
    rect(
        d,
        cx - half_t - 1,
        torso_t,
        cx + half_t + 1,
        torso_t + 2,
        f.cape,
    );
    rect(
        d,
        cx - half_t - 1,
        torso_t,
        cx + half_t + 1,
        torso_t,
        shade(f.cape, 1.35),
    );
    rect(d, cx - 2, torso_t + 3, cx + 2, torso_t + 4, f.accent);

    let punch = pose.punch;
    let bx = cx - half_t - half_l - 1;
    rect(
        d,
        bx - half_l,
        torso_t + 1 - swing,
        bx + half_l,
        torso_b - 2 - swing,
        shade(suit, 0.86),
    );
    if punch != 0 {
        let (ay, fx) = (torso_t + 3, cx + half_t);
        rect(d, fx, ay, fx + 4 + punch, ay + half_l * 2, suit);
    } else if pose.reach != 0 {
        for sx in [-1, 1] {
            let ax = cx + sx * (half_t + half_l + 1);
            rect(d, ax - half_l, torso_t - 5, ax + half_l, torso_t + 3, suit);
        }
    } else {
        let fx = cx + half_t + half_l + 1;
        rect(
            d,
            fx - half_l,
            torso_t + 1 + swing,
            fx + half_l,
            torso_b - 2 + swing,
            suit,
        );
    }
    if pose.reach == 0 {
        draw_wand(d, f, cx, torso_t, half_t, half_l, punch, swing);
    }
    draw_hood(d, f, cx, head_t, head_b, hw);
    crate::pets::outline(&img)
}
