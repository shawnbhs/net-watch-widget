//! Port of `app/tools/make_heroes.py`: 32x36 chibi rig, per-hero palette and mask.

use crate::draw::Img;
use crate::pets::{FLOOR, H, Pose, Rgb, c, rect, shade};

const W: i32 = 32;

pub struct Hero {
    pub id: &'static str,
    suit: Rgb,
    trim: Rgb,
    skin: Option<Rgb>,
    cape: Option<Rgb>,
    emblem: Option<Rgb>,
    belt: Option<Rgb>,
    mask: &'static str,
    build: &'static str,
    eye: Rgb,
}

#[allow(clippy::too_many_arguments)]
const fn h(
    id: &'static str,
    suit: Rgb,
    trim: Rgb,
    skin: Option<Rgb>,
    cape: Option<Rgb>,
    emblem: Option<Rgb>,
    mask: &'static str,
    build: &'static str,
    eye: Rgb,
) -> Hero {
    Hero {
        id,
        suit,
        trim,
        skin,
        cape,
        emblem,
        belt: None,
        mask,
        build,
        eye,
    }
}

pub const HEROES: [Hero; 16] = [
    h(
        "crimson",
        [206, 52, 48],
        [250, 196, 74],
        None,
        None,
        Some([255, 236, 160]),
        "helmet",
        "normal",
        [126, 226, 255],
    ),
    h(
        "verdant",
        [86, 170, 74],
        [52, 62, 108],
        Some([86, 170, 74]),
        None,
        Some([52, 62, 108]),
        "none",
        "bulky",
        [28, 40, 30],
    ),
    h(
        "midnight",
        [84, 102, 178],
        [40, 46, 86],
        None,
        Some([54, 64, 124]),
        Some([190, 206, 255]),
        "cowl",
        "normal",
        [232, 240, 255],
    ),
    h(
        "frost",
        [226, 238, 250],
        [120, 190, 232],
        None,
        Some([150, 206, 240]),
        Some([90, 160, 214]),
        "helmet",
        "slim",
        [58, 140, 200],
    ),
    h(
        "ember",
        [238, 138, 42],
        [176, 62, 34],
        Some([247, 206, 166]),
        None,
        Some([255, 226, 130]),
        "domino",
        "normal",
        [44, 30, 24],
    ),
    h(
        "violet",
        [126, 78, 190],
        [222, 106, 190],
        Some([247, 206, 166]),
        Some([222, 106, 190]),
        Some([245, 226, 255]),
        "domino",
        "slim",
        [44, 30, 24],
    ),
    h(
        "onyx",
        [82, 86, 106],
        [186, 192, 206],
        None,
        Some([26, 28, 38]),
        Some([214, 222, 240]),
        "cowl",
        "bulky",
        [150, 220, 255],
    ),
    h(
        "solar",
        [244, 190, 52],
        [255, 246, 214],
        None,
        Some([236, 158, 40]),
        Some([255, 252, 230]),
        "visor",
        "normal",
        [255, 240, 180],
    ),
    h(
        "abyss",
        [28, 102, 116],
        [96, 208, 206],
        None,
        None,
        Some([150, 240, 236]),
        "helmet",
        "slim",
        [140, 246, 240],
    ),
    h(
        "sable",
        [56, 60, 54],
        [124, 142, 84],
        Some([224, 186, 150]),
        None,
        Some([170, 190, 120]),
        "hood",
        "slim",
        [236, 240, 220],
    ),
    h(
        "bronze",
        [168, 104, 56],
        [86, 166, 164],
        Some([238, 198, 160]),
        Some([140, 84, 44]),
        Some([240, 214, 170]),
        "hood",
        "bulky",
        [255, 236, 196],
    ),
    h(
        "vermeil",
        [198, 46, 120],
        [255, 214, 140],
        None,
        Some([168, 36, 102]),
        Some([255, 236, 200]),
        "visor",
        "normal",
        [255, 230, 250],
    ),
    h(
        "rose",
        [196, 74, 140],
        [247, 168, 214],
        None,
        Some([148, 44, 102]),
        Some([255, 226, 244]),
        "cowl",
        "slim",
        [255, 255, 255],
    ),
    h(
        "crucible",
        [198, 46, 42],
        [248, 190, 60],
        None,
        None,
        Some([206, 250, 255]),
        "visor",
        "bulky",
        [226, 252, 255],
    ),
    h(
        "cinnabar",
        [206, 54, 50],
        [56, 92, 178],
        None,
        None,
        Some([232, 238, 250]),
        "lenses",
        "slim",
        [250, 252, 255],
    ),
    Hero {
        id: "nocturne",
        suit: [92, 96, 108],
        trim: [44, 46, 58],
        skin: Some([226, 186, 150]),
        cape: Some([28, 30, 40]),
        emblem: None,
        belt: Some([232, 200, 74]),
        mask: "eared",
        build: "bulky",
        eye: [238, 242, 250],
    },
];

/// (torso, limb, head) half-widths.
fn build(b: &str) -> (i32, i32, i32) {
    match b {
        "slim" => (4, 1, 5),
        "normal" => (5, 2, 6),
        _ => (7, 3, 6),
    }
}

pub fn draw(hero: &Hero, pose: &Pose) -> Img {
    let mut img = Img::new(W, H, [0; 4]);
    let d = &mut img;
    let (half_t, half_l, hw) = build(hero.build);
    let (suit, trim) = (hero.suit, hero.trim);
    let skin = hero.skin.unwrap_or(suit);
    let dark = shade(suit, 0.66);

    let cx = W / 2 + pose.lean;
    let foot_y = FLOOR;
    let leg_top = 23 + pose.crouch + pose.bob;
    let torso_b = leg_top + 1;
    let torso_t = torso_b - (11 - pose.crouch / 2);
    let head_b = torso_t + 1;
    let head_t = head_b - hw * 2;

    if let Some(cape) = hero.cape {
        let flare = pose.cape;
        d.polygon(
            &[
                (cx - half_t - 1, torso_t + 1),
                (cx + half_t + 1, torso_t + 1),
                (cx + half_t + 3 + flare, foot_y - 2),
                (cx + flare / 2, foot_y - 4),
                (cx - half_t - 3 + flare, foot_y - 2),
            ],
            Some(c(cape)),
            None,
        );
        d.polygon(
            &[
                (cx - half_t - 1, torso_t + 1),
                (cx, torso_t + 3),
                (cx + half_t + 1, torso_t + 1),
            ],
            Some(c(shade(cape, 1.25))),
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
                trim,
            );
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
    rect(
        d,
        cx - half_t,
        torso_b - 2,
        cx + half_t,
        torso_b,
        hero.belt.unwrap_or(trim),
    );
    if let Some(em) = hero.emblem {
        let ey = torso_t + 3;
        rect(d, cx - 1, ey, cx + 1, ey + 2, em);
        d.put(cx, ey - 1, c(em));
    }

    let (punch, swing) = (pose.punch, pose.arms);
    let bx = cx - half_t - half_l - 1;
    rect(
        d,
        bx - half_l,
        torso_t + 1 - swing,
        bx + half_l,
        torso_b - 2 - swing,
        shade(suit, 0.86),
    );
    rect(
        d,
        bx - half_l,
        torso_b - 3 - swing,
        bx + half_l,
        torso_b - 1 - swing,
        trim,
    );

    if punch != 0 {
        let (ay, fx) = (torso_t + 3, cx + half_t);
        rect(d, fx, ay, fx + 5 + punch, ay + half_l * 2, suit);
        rect(
            d,
            fx + 4 + punch,
            ay - 1,
            fx + 7 + punch,
            ay + half_l * 2 + 1,
            trim,
        );
    } else if pose.reach != 0 {
        for sx in [-1, 1] {
            let ax = cx + sx * (half_t + half_l + 1);
            rect(d, ax - half_l, torso_t - 5, ax + half_l, torso_t + 3, suit);
            rect(d, ax - half_l, torso_t - 7, ax + half_l, torso_t - 4, trim);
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
        rect(
            d,
            fx - half_l,
            torso_b - 3 + swing,
            fx + half_l,
            torso_b - 1 + swing,
            trim,
        );
    }

    rect(d, cx - hw, head_t, cx + hw, head_b, skin);
    let eye = hero.eye;
    match hero.mask {
        "helmet" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, suit);
            rect(d, cx - hw, head_t, cx + hw, head_t + 2, shade(suit, 1.18));
            rect(d, cx - hw + 1, head_t + 4, cx + hw - 1, head_t + 6, eye);
            rect(d, cx - hw, head_b - 2, cx + hw, head_b, trim);
        }
        "cowl" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, trim);
            rect(d, cx - hw + 1, head_t + 4, cx - 1, head_t + 6, eye);
            rect(d, cx + 1, head_t + 4, cx + hw - 1, head_t + 6, eye);
        }
        "visor" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, suit);
            rect(d, cx - hw, head_t, cx + hw, head_t + 2, shade(suit, 1.15));
            rect(d, cx - hw, head_t + 3, cx + hw, head_t + 6, trim);
            rect(d, cx - hw, head_t + 4, cx + hw, head_t + 5, eye);
        }
        "hood" => {
            rect(d, cx - hw - 1, head_t - 1, cx + hw + 1, head_b, trim);
            rect(
                d,
                cx - hw - 1,
                head_t - 1,
                cx + hw + 1,
                head_t + 1,
                shade(trim, 1.22),
            );
            rect(
                d,
                cx - hw + 1,
                head_t + 3,
                cx + hw - 1,
                head_b - 1,
                shade(skin, 0.42),
            );
            rect(d, cx - hw + 2, head_t + 4, cx - 1, head_t + 5, eye);
            rect(d, cx + 1, head_t + 4, cx + hw - 2, head_t + 5, eye);
        }
        "eared" => {
            let jaw_top = head_b - 3;
            let skull_top = jaw_top - 5;
            let ear_apex = (skull_top - 6).max(0);
            d.rect(
                cx - hw,
                head_t,
                cx + hw,
                skull_top - 1,
                Some([0, 0, 0, 0]),
                None,
            );
            for sx in [-1, 1] {
                let inner = cx + sx * (hw - 3);
                let outer = cx + sx * hw;
                let apex = cx + sx * (hw - 1);
                d.polygon(
                    &[
                        (inner, skull_top + 1),
                        (apex, ear_apex),
                        (outer, skull_top + 1),
                    ],
                    Some(c(trim)),
                    None,
                );
            }
            rect(d, cx - hw, skull_top, cx + hw, jaw_top, trim);
            rect(d, cx - hw, skull_top, cx + hw, skull_top, shade(trim, 1.2));
            rect(d, cx - hw + 2, jaw_top, cx + hw - 2, head_b, skin);
            rect(d, cx - hw + 1, skull_top + 2, cx - 1, skull_top + 3, eye);
            rect(d, cx + 1, skull_top + 2, cx + hw - 1, skull_top + 3, eye);
            rect(d, cx - 2, head_b - 1, cx + 2, head_b - 1, shade(skin, 0.74));
        }
        "lenses" => {
            rect(d, cx - hw, head_t, cx + hw, head_b, suit);
            rect(d, cx - hw, head_t, cx + hw, head_t + 1, shade(suit, 1.18));
            for sx in [-1, 1] {
                let inner = cx + sx;
                let outer = cx + sx * (hw - 1);
                rect(d, inner, head_t + 3, outer, head_t + 5, eye);
                rect(d, outer, head_t + 3, outer, head_t + 3, suit);
                rect(d, inner, head_t + 6, outer, head_t + 6, shade(suit, 0.6));
            }
            rect(d, cx, head_t + 3, cx, head_t + 6, shade(suit, 0.6));
        }
        "domino" => {
            d.rect(
                cx - hw,
                head_t,
                cx + hw,
                head_t + 3,
                Some(c(shade(skin, 0.72))),
                None,
            );
            d.rect(
                cx - hw,
                head_t + 3,
                cx + hw,
                head_t + 6,
                Some(c(trim)),
                None,
            );
            rect(
                d,
                cx - hw + 1,
                head_t + 4,
                cx - 2,
                head_t + 5,
                [255, 255, 255],
            );
            rect(
                d,
                cx + 2,
                head_t + 4,
                cx + hw - 1,
                head_t + 5,
                [255, 255, 255],
            );
        }
        _ => {
            d.rect(
                cx - hw,
                head_t,
                cx + hw,
                head_t + 2,
                Some(c(shade(skin, 0.6))),
                None,
            );
            rect(d, cx - hw + 2, head_t + 5, cx - hw + 3, head_t + 6, eye);
            rect(d, cx + hw - 3, head_t + 5, cx + hw - 2, head_t + 6, eye);
            d.rect(
                cx - 2,
                head_t + 8,
                cx + 2,
                head_t + 9,
                Some(c(shade(skin, 0.72))),
                None,
            );
        }
    }
    crate::pets::outline(&img)
}
