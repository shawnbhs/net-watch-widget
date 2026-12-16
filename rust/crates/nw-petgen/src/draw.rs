//! Pillow 12.3 `ImageDraw` on an RGBA canvas, ported from `libImaging/Draw.c`.
//! Only the opaque (`blend=0`, `draw32`) path the generators hit: rectangle,
//! polygon, ellipse, point. Every pixel write is an overwrite, as in Pillow.

pub type Rgba = [u8; 4];

#[derive(Clone)]
pub struct Img {
    pub w: i32,
    pub h: i32,
    pub px: Vec<Rgba>,
}

impl Img {
    pub fn new(w: i32, h: i32, c: Rgba) -> Self {
        Img {
            w,
            h,
            px: vec![c; (w * h) as usize],
        }
    }
    pub fn get(&self, x: i32, y: i32) -> Rgba {
        self.px[(y * self.w + x) as usize]
    }
    fn point(&mut self, x: i32, y: i32, c: Rgba) {
        if x >= 0 && x < self.w && y >= 0 && y < self.h {
            self.px[(y * self.w + x) as usize] = c;
        }
    }
    fn hline(&mut self, mut x0: i32, y: i32, mut x1: i32, c: Rgba) {
        if y < 0 || y >= self.h {
            return;
        }
        if x0 < 0 {
            x0 = 0;
        } else if x0 >= self.w {
            return;
        }
        if x1 < 0 {
            return;
        } else if x1 >= self.w {
            x1 = self.w - 1;
        }
        for x in x0..=x1 {
            self.px[(y * self.w + x) as usize] = c;
        }
    }
    /// `line32`: Bresenham that stops one short of the end point.
    fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, c: Rgba) {
        let (mut dx, mut dy) = (x1 - x0, y1 - y0);
        let xs = if dx < 0 {
            dx = -dx;
            -1
        } else {
            1
        };
        let ys = if dy < 0 {
            dy = -dy;
            -1
        } else {
            1
        };
        if dx == 0 {
            for _ in 0..dy {
                self.point(x0, y0, c);
                y0 += ys;
            }
        } else if dy == 0 {
            for _ in 0..dx {
                self.point(x0, y0, c);
                x0 += xs;
            }
        } else if dx > dy {
            let n = dx;
            dy += dy;
            let mut e = dy - dx;
            dx += dx;
            for _ in 0..n {
                self.point(x0, y0, c);
                if e >= 0 {
                    y0 += ys;
                    e -= dx;
                }
                e += dy;
                x0 += xs;
            }
        } else {
            let n = dy;
            dx += dx;
            let mut e = dx - dy;
            dy += dy;
            for _ in 0..n {
                self.point(x0, y0, c);
                if e >= 0 {
                    x0 += xs;
                    e -= dy;
                }
                e += dx;
                y0 += ys;
            }
        }
    }

    // ------------------------------------------------------------ ImageDraw API

    pub fn put(&mut self, x: i32, y: i32, c: Rgba) {
        self.point(x, y, c);
    }

    /// `d.rectangle([x0,y0,x1,y1], fill=, outline=)` (width 1).
    pub fn rect(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        fill: Option<Rgba>,
        outline: Option<Rgba>,
    ) {
        assert!(x1 >= x0 && y1 >= y0, "x1 must be >= x0 and y1 >= y0");
        if let Some(c) = fill {
            // hline clips rows outside the canvas, so Draw.c's y clamps are no-ops here
            for y in y0..=y1 {
                self.hline(x0, y, x1, c)
            }
        }
        if let Some(c) = outline
            && Some(c) != fill
        {
            self.hline(x0, y0, x1, c);
            self.hline(x0, y1, x1, c);
            self.line(x1, y0 + 1, x1, y1, c);
            self.line(x0, y0 + 1, x0, y1, c);
        }
    }

    /// `d.polygon(pts, fill=, outline=)` (width 1).
    pub fn polygon(&mut self, xy: &[(i32, i32)], fill: Option<Rgba>, outline: Option<Rgba>) {
        if xy.is_empty() {
            return;
        }
        if let Some(c) = fill {
            self.poly_fill(xy, c);
        }
        if let Some(c) = outline
            && Some(c) != fill
        {
            let n = xy.len();
            for i in 0..n - 1 {
                self.line(xy[i].0, xy[i].1, xy[i + 1].0, xy[i + 1].1, c);
            }
            self.line(xy[n - 1].0, xy[n - 1].1, xy[0].0, xy[0].1, c);
        }
    }

    fn poly_fill(&mut self, xy: &[(i32, i32)], ink: Rgba) {
        let mut e: Vec<Edge> = Vec::with_capacity(xy.len());
        let count = xy.len();
        let mut i = 0;
        while i + 1 < count {
            let (x0, y0) = xy[i];
            let (x1, y1) = xy[i + 1];
            if y0 == y1 && i != 0 && y0 == xy[i - 1].1 {
                let last = e.last_mut().unwrap();
                if x1 > x0 && x0 > xy[i - 1].0 {
                    last.xmax = x1;
                    i += 1;
                    continue;
                } else if x1 < x0 && x0 < xy[i - 1].0 {
                    last.xmin = x1;
                    i += 1;
                    continue;
                }
            }
            e.push(Edge::new(x0, y0, x1, y1));
            i += 1;
        }
        if xy[i] != xy[0] {
            e.push(Edge::new(xy[i].0, xy[i].1, xy[0].0, xy[0].1));
        }
        // polygon_generic, non-alpha branch
        let mut ymin = self.h - 1;
        let mut ymax = 0;
        let mut table: Vec<&Edge> = Vec::new();
        let horiz: Vec<Edge> = Vec::new();
        let _ = horiz;
        let mut flat = Vec::new();
        for ed in &e {
            ymin = ymin.min(ed.ymin);
            ymax = ymax.max(ed.ymax);
            if ed.ymin == ed.ymax {
                flat.push((ed.xmin, ed.ymin, ed.xmax));
                continue;
            }
            table.push(ed);
        }
        // horizontal edges are drawn in edge order before the scan, as in C
        for (a, y, b) in flat {
            self.hline(a, y, b, ink);
        }
        if ymin < 0 {
            ymin = 0
        }
        if ymax > self.h {
            ymax = self.h
        }
        let mut xx: Vec<f32> = Vec::with_capacity(table.len() * 2);
        let mut y = ymin;
        while y <= ymax {
            xx.clear();
            for (i, cur) in table.iter().enumerate() {
                if y >= cur.ymin && y <= cur.ymax {
                    xx.push(cur.at(y));
                    if y == cur.ymax && y < ymax {
                        let v = *xx.last().unwrap();
                        xx.push(v);
                    } else if (y == cur.ymin || y == cur.ymax) && cur.dx != 0.0 {
                        for other in &table[..i] {
                            if (y != other.ymin && y != other.ymax) || other.dx == 0.0 {
                                continue;
                            }
                            let last = *xx.last().unwrap();
                            if last.round() == other.at(y).round() {
                                let off = if y == cur.ymax { -1 } else { 1 };
                                let adj = cur.at(y + off);
                                if y + off >= other.ymin && y + off <= other.ymax {
                                    let adj_o = other.at(y + off);
                                    let j = xx.len() - 1;
                                    if xx[j] > adj + 1.0 && xx[j] > adj_o + 1.0 {
                                        xx[j] = (adj.max(adj_o) as f64).round() as f32 + 1.0;
                                    } else if xx[j] < adj - 1.0 && xx[j] < adj_o - 1.0 {
                                        xx[j] = (adj.min(adj_o) as f64).round() as f32 - 1.0;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            xx.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let mut k = 1;
            while k < xx.len() {
                self.hline(round_up(xx[k - 1]), y, round_down(xx[k]), ink);
                k += 2;
            }
            y += 1;
        }
    }

    /// `d.ellipse([x0,y0,x1,y1], fill=, outline=)` (width 1).
    pub fn ellipse(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        fill: Option<Rgba>,
        outline: Option<Rgba>,
    ) {
        assert!(x1 >= x0 && y1 >= y0, "x1 must be >= x0 and y1 >= y0");
        if let Some(c) = fill {
            self.ellipse_new(x0, y0, x1, y1, c, true);
        }
        if let Some(c) = outline
            && Some(c) != fill
        {
            self.ellipse_new(x0, y0, x1, y1, c, false);
        }
    }

    fn ellipse_new(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, ink: Rgba, fill: bool) {
        let a = x1 - x0;
        let b = y1 - y0;
        if a < 0 || b < 0 {
            return;
        }
        let w = if fill { a + b } else { 1 };
        let mut st = EllipseState::new(a, b, w);
        while let Some((lx, y, rx)) = st.next() {
            // C integer division truncates toward zero, as Rust's `/` does
            self.hline(x0 + (lx + a) / 2, y0 + (y + b) / 2, x0 + (rx + a) / 2, ink);
        }
    }
}

fn round_up(f: f32) -> i32 {
    if f >= 0.0 {
        (f + 0.5).floor() as i32
    } else {
        -((f.abs() + 0.5).floor() as i32)
    }
}
fn round_down(f: f32) -> i32 {
    if f >= 0.0 {
        (f - 0.5).ceil() as i32
    } else {
        -((f.abs() - 0.5).ceil() as i32)
    }
}

struct Edge {
    x0: i32,
    y0: i32,
    xmin: i32,
    ymin: i32,
    xmax: i32,
    ymax: i32,
    dx: f32,
}

impl Edge {
    fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let dx = if y0 == y1 {
            0.0
        } else {
            (x1 - x0) as f32 / (y1 - y0) as f32
        };
        Edge {
            x0,
            y0,
            xmin: x0.min(x1),
            xmax: x0.max(x1),
            ymin: y0.min(y1),
            ymax: y0.max(y1),
            dx,
        }
    }
    /// `(y - y0) * dx + x0` evaluated in float, as C does (int promoted to float).
    fn at(&self, y: i32) -> f32 {
        (y - self.y0) as f32 * self.dx + self.x0 as f32
    }
}

struct Quarter {
    cx: i32,
    cy: i32,
    ex: i32,
    ey: i32,
    a2: i64,
    b2: i64,
    a2b2: i64,
    finished: bool,
}

impl Quarter {
    fn new(a: i32, b: i32) -> Self {
        if a < 0 || b < 0 {
            return Quarter {
                cx: 0,
                cy: 0,
                ex: 0,
                ey: 0,
                a2: 0,
                b2: 0,
                a2b2: 0,
                finished: true,
            };
        }
        let (a2, b2) = (a as i64 * a as i64, b as i64 * b as i64);
        Quarter {
            cx: a,
            cy: b % 2,
            ex: a % 2,
            ey: b,
            a2,
            b2,
            a2b2: a2 * b2,
            finished: false,
        }
    }
    fn delta(&self, x: i64, y: i64) -> i64 {
        (self.a2 * y * y + self.b2 * x * x - self.a2b2).abs()
    }
    fn next(&mut self) -> Option<(i32, i32)> {
        if self.finished {
            return None;
        }
        let ret = (self.cx, self.cy);
        if self.cx == self.ex && self.cy == self.ey {
            self.finished = true;
        } else {
            let mut nx = self.cx;
            let mut ny = self.cy + 2;
            let mut nd = self.delta(nx as i64, ny as i64);
            if nx > 1 {
                let d2 = self.delta((self.cx - 2) as i64, (self.cy + 2) as i64);
                if nd > d2 {
                    nx = self.cx - 2;
                    ny = self.cy + 2;
                    nd = d2;
                }
                let d3 = self.delta((self.cx - 2) as i64, self.cy as i64);
                if nd > d3 {
                    nx = self.cx - 2;
                    ny = self.cy;
                }
            }
            self.cx = nx;
            self.cy = ny;
        }
        Some(ret)
    }
}

struct EllipseState {
    o: Quarter,
    i: Quarter,
    py: i32,
    pl: i32,
    pr: i32,
    buf: Vec<(i32, i32, i32)>,
    finished: bool,
    leftmost: i32,
}

impl EllipseState {
    fn new(a: i32, b: i32, w: i32) -> Self {
        let mut o = Quarter::new(a, b);
        let leftmost = a % 2;
        let first = if w < 1 { None } else { o.next() };
        match first {
            None => EllipseState {
                o,
                i: Quarter::new(-1, -1),
                py: 0,
                pl: 0,
                pr: 0,
                buf: vec![],
                finished: true,
                leftmost,
            },
            Some((pr, py)) => EllipseState {
                o,
                i: Quarter::new(a - 2 * (w - 1), b - 2 * (w - 1)),
                py,
                pl: leftmost,
                pr,
                buf: vec![],
                finished: false,
                leftmost,
            },
        }
    }
    fn next(&mut self) -> Option<(i32, i32, i32)> {
        if self.buf.is_empty() {
            if self.finished {
                return None;
            }
            let y = self.py;
            let mut l = self.pl;
            let r = self.pr;
            let c = loop {
                match self.o.next() {
                    Some((_, cy)) if cy <= y => continue,
                    c => break c,
                }
            };
            match c {
                None => self.finished = true,
                Some((cx, cy)) => {
                    self.pr = cx;
                    self.py = cy;
                }
            }
            let mut ci;
            loop {
                ci = self.i.next();
                match ci {
                    Some((cx, cy)) if cy <= y => l = cx,
                    _ => break,
                }
            }
            self.pl = match ci {
                None => self.leftmost,
                Some((cx, _)) => cx,
            };
            // pushed in C order; popped from the back
            if (l > 0 || l < r) && y > 0 {
                self.buf.push((if l == 0 { 2 } else { l }, y, r));
            }
            if y > 0 {
                self.buf.push((-r, y, -l));
            }
            if l > 0 || l < r {
                self.buf.push((if l == 0 { 2 } else { l }, -y, r));
            }
            self.buf.push((-r, -y, -l));
        }
        self.buf.pop()
    }
}

#[cfg(test)]
mod tests {
    //! Expected masks are literal output of real Pillow 12.3 (scratch ref.py):
    //! `.` transparent, `#` red, `o` any other colour.
    use super::*;
    const R: Rgba = [255, 0, 0, 255];
    const B: Rgba = [0, 0, 255, 255];

    fn mask(i: &Img) -> String {
        (0..i.h)
            .map(|y| {
                (0..i.w)
                    .map(|x| match i.get(x, y) {
                        [_, _, _, 0] => '.',
                        p if p == R => '#',
                        _ => 'o',
                    })
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }
    fn canvas(w: i32, h: i32) -> Img {
        Img::new(w, h, [0; 4])
    }

    #[test]
    fn primitives_match_pillow() {
        let cases: Vec<(&str, Img, &str)> = vec![
            (
                "ellipse7",
                {
                    let mut i = canvas(7, 7);
                    i.ellipse(0, 0, 6, 6, Some(R), None);
                    i
                },
                "..###..\n.#####.\n#######\n#######\n#######\n.#####.\n..###..\n",
            ),
            (
                "tri",
                {
                    let mut i = canvas(7, 5);
                    i.polygon(&[(0, 4), (3, 0), (6, 4)], Some(R), None);
                    i
                },
                "...#...\n..###..\n..###..\n.#####.\n#######\n",
            ),
            (
                "shield",
                {
                    let mut i = canvas(9, 11);
                    i.ellipse(0, 0, 8, 10, Some(R), Some(B));
                    i.ellipse(3, 4, 5, 6, Some(B), None);
                    i
                },
                "...ooo...\n..o###o..\n.o#####o.\no#######o\no###o###o\no##ooo##o\no###o###o\no#######o\n.o#####o.\n..o###o..\n...ooo...\n",
            ),
            (
                "kite",
                {
                    let mut i = canvas(10, 14);
                    i.polygon(&[(1, 0), (8, 0), (8, 7), (4, 13), (1, 7)], Some(R), Some(B));
                    i
                },
                ".oooooooo.\n.o######o.\n.o######o.\n.o######o.\n.o######o.\n.o######o.\n.o######o.\n.o######o.\n.o#####o..\n..o####o..\n..o###o...\n...o#o....\n...o#o....\n....o.....\n",
            ),
            (
                "crook",
                {
                    let mut i = canvas(6, 6);
                    i.polygon(
                        &[(0, 0), (4, 0), (4, 4), (3, 4), (3, 1), (0, 1)],
                        Some(R),
                        None,
                    );
                    i
                },
                "#####.\n#####.\n...##.\n...##.\n...##.\n......\n",
            ),
            (
                "axe",
                {
                    let mut i = canvas(10, 10);
                    i.polygon(&[(1, 0), (7, 1), (8, 5), (7, 9), (1, 8)], Some(R), None);
                    i
                },
                ".#........\n.#######..\n.#######..\n.#######..\n.########.\n.########.\n.########.\n.#######..\n.#######..\n.......#..\n",
            ),
            (
                "spear",
                {
                    let mut i = canvas(6, 7);
                    i.polygon(&[(0, 5), (2, 0), (4, 5)], Some(R), None);
                    i
                },
                "..#...\n..#...\n.###..\n.###..\n#####.\n#####.\n......\n",
            ),
            (
                "ear",
                {
                    let mut i = canvas(8, 12);
                    i.polygon(&[(1, 11), (4, 1), (5, 11)], Some(R), None);
                    i
                },
                "........\n....#...\n....#...\n...##...\n...##...\n...##...\n...##...\n..####..\n..####..\n..####..\n.#####..\n.#####..\n",
            ),
            (
                "cape",
                {
                    let mut i = canvas(20, 16);
                    i.polygon(
                        &[(3, 1), (13, 1), (17, 14), (9, 12), (1, 14)],
                        Some(R),
                        None,
                    );
                    i
                },
                "....................\n...###########......\n...###########......\n...############.....\n...############.....\n..#############.....\n..##############....\n..##############....\n..##############....\n..##############....\n..###############...\n.################...\n.################...\n.#####.......#####..\n.#...............#..\n....................\n",
            ),
            (
                "clip",
                {
                    let mut i = canvas(6, 6);
                    i.rect(-3, -2, 2, 1, Some(R), None);
                    i.polygon(&[(4, -3), (9, 3), (3, 8)], Some(B), None);
                    i.put(5, 5, R);
                    i
                },
                "###.oo\n###.oo\n....oo\n...ooo\n...ooo\n...oo#\n",
            ),
        ];
        let bad: Vec<String> = cases
            .iter()
            .filter(|(_, i, want)| mask(i) != *want)
            .map(|(n, i, want)| format!("{n}:\ngot\n{}want\n{}", mask(i), want))
            .collect();
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
