//! The start screen: a drone hub, drawn as a small 3D scene in braille dots
//!
//! A braille cell holds 2x4 dots, so the art has 8 times the resolution of the cells. The scene is made of convex
//! solids and spheres, drawn with a depth buffer per dot. Brightness becomes dot density through a fixed dither
//! pattern. A cell has one color: the one of the material that has the most weight in it. Dots of other things in
//! that cell stay off.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme::th;

/// Rows below the art: blank, title, blank, two key hints
const TEXT_ROWS: u16 = 5;
/// The smallest art, in cells, that still reads as a hub
const MIN_W: u16 = 34;
const MIN_H: u16 = 11;
/// The art stops growing here
const MAX_H: u16 = 40;
/// The part of the scene on screen, in world units. The tower is about 2 high
const VIEW_W: f32 = 3.8;
const VIEW_H: f32 = 2.78;
const VIEW_BOTTOM: f32 = -0.65;
/// The camera looks down on the scene by 22 degrees
const SIN_P: f32 = 0.3746;
const COS_P: f32 = 0.9272;
/// The light comes from the upper left, a bit from the front
const LIGHT: V3 = [-0.717, 0.563, 0.41];
/// From this scale on, in dots per world unit, the scene gets more detail
const BIG: f32 = 34.0;

/// Materials: each one maps to a theme color
const BODY: u8 = 1;
const GLOW: u8 = 2;
const FAR: u8 = 3;
const RING: u8 = 4;
const CRAFT: u8 = 5;
/// How much a lit dot of a material counts when a cell picks its color
const WEIGHT: [u16; 6] = [0, 2, 15, 1, 7, 9];
/// A dither level above all thresholds
const ON: u8 = 17;
/// Objects from this id on are thin lines: they get no outline
const LINE: u8 = 128;

const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
/// The braille bit of each dot, by row and column
const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];

const PAD_R: f32 = 1.28;
const PAD_TOP: f32 = 0.60;
/// One flight from pad to pad, in ms
const TRIP: u128 = 12_000;
/// The flight height of each shuttle drone. The patrol drones fly above them
const CRUISE: [f32; 3] = [0.95, 1.08, 0.84];

type V3 = [f32; 3];
/// Gives the dither level of a face from its index and its normal
type Level<'a> = &'a dyn Fn(usize, V3) -> u8;

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A point at a radius and angle around the tower axis
fn polar(r: f32, a: f32, y: f32) -> V3 {
    [r * a.cos(), y, r * a.sin()]
}

/// World to view space: x to the right, y up on screen, z toward the camera
fn view(p: V3) -> V3 {
    [p[0], p[1] * COS_P - p[2] * SIN_P, p[1] * SIN_P + p[2] * COS_P]
}

/// The dither level of a lit face with this world normal
fn lit(_: usize, n: V3) -> u8 {
    // Sides stay light so that the edge lines show, faces that look up are dense
    (0.6 + 5.0 * dot(n, LIGHT).max(0.0) + 9.0 * n[1].max(0.0)).round() as u8
}

/// The plane of one side of a cut cone around the tower axis: `r0` at height `y`, `r1` at `y + h`, facing angle `a`
fn side(y: f32, h: f32, r0: f32, r1: f32, a: f32) -> (V3, f32) {
    let len = (r1 - r0).hypot(h);
    ([h / len * a.cos(), (r0 - r1) / len, h / len * a.sin()], (h * r0 + (r0 - r1) * y) / len)
}

/// Ease from 0 to 1 while x runs from a to b
fn ease(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The size of the art in cells
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Art {
    w: u16,
    h: u16,
}

/// The biggest art that fits in the area above the text rows
pub fn pick(area: Rect) -> Option<Art> {
    if area.width < MIN_W || area.height < MIN_H + TEXT_ROWS {
        return None;
    }
    // Dots are square: a cell has 2 across and 4 down
    let h = (area.height - TEXT_ROWS).min(MAX_H);
    let w = area.width.min((h as f32 * 2.0 * VIEW_W / VIEW_H).ceil() as u16);
    let h = h.min((w as f32 * 0.5 * VIEW_H / VIEW_W).ceil() as u16);
    Some(Art { w, h })
}

/// One side of a convex solid: the depth limit it sets is `k[0] + k[1] * x + k[2] * y` at the dot (x, y)
struct Face {
    k: [f32; 3],
    front: bool,
    lvl: u8,
}

/// The dot grid with a depth buffer
struct Canvas {
    w: usize,
    h: usize,
    /// Dots per world unit
    s: f32,
    /// The dot position of the world origin
    ox: f32,
    oy: f32,
    depth: Vec<f32>,
    /// The object each dot belongs to, 0 for none
    id: Vec<u8>,
    /// The face of the object, to draw a line where two faces meet
    face: Vec<u8>,
    lvl: Vec<u8>,
    mat: Vec<u8>,
    cur: u8,
}

impl Canvas {
    fn new(cols: u16, rows: u16) -> Self {
        let (w, h) = (cols as usize * 2, rows as usize * 4);
        let s = (w as f32 / VIEW_W).min(h as f32 / VIEW_H);
        let (ox, oy, none) = (w as f32 / 2.0, h as f32 + VIEW_BOTTOM * s, vec![0; w * h]);
        let depth = vec![f32::NEG_INFINITY; w * h];
        Self { w, h, s, ox, oy, depth, id: none.clone(), face: none.clone(), lvl: none.clone(), mat: none, cur: 0 }
    }

    /// Starts a new object. The outline pass separates objects from each other
    fn obj(&mut self, line: bool) -> &mut Self {
        self.cur = ((self.cur & (LINE - 1)) % (LINE - 1) + 1) | if line { LINE } else { 0 };
        self
    }

    /// The dot ranges that a sphere around a world point can touch
    fn bounds(&self, c: V3, r: f32) -> Option<(usize, usize, usize, usize)> {
        let v = view(c);
        let (cx, cy, r) = (self.ox + v[0] * self.s, self.oy - v[1] * self.s, r * self.s + 1.0);
        let cut = |v: f32, max: usize| v.clamp(0.0, max as f32) as usize;
        let (x0, x1) = (cut((cx - r).floor(), self.w), cut((cx + r).ceil(), self.w));
        let (y0, y1) = (cut((cy - r).floor(), self.h), cut((cy + r).ceil(), self.h));
        (x0 < x1 && y0 < y1).then_some((x0, x1, y0, y1))
    }

    fn put(&mut self, i: usize, depth: f32, face: usize, lvl: u8, mat: u8) {
        if depth > self.depth[i] {
            (self.depth[i], self.id[i], self.face[i]) = (depth, self.cur, face as u8);
            (self.lvl[i], self.mat[i]) = (lvl, mat);
        }
    }

    /// A convex solid from planes `n . p <= c`, inside a sphere around `center`
    fn convex(&mut self, planes: &[(V3, f32)], center: V3, radius: f32, mat: u8, level: Level) {
        let Some((x0, x1, y0, y1)) = self.bounds(center, radius) else { return };
        let (s, ox, oy) = (self.s, self.ox - 0.5, self.oy - 0.5);
        let faces: Vec<Face> = planes
            .iter()
            .enumerate()
            .map(|(k, &(n, c))| {
                let v = view(n);
                // A plane seen edge on: keep the division finite
                let nz = if v[2].abs() < 1e-4 { 1e-4f32.copysign(v[2]) } else { v[2] };
                let k0 = (c + (v[0] * ox - v[1] * oy) / s) / nz;
                Face { k: [k0, -v[0] / (nz * s), v[1] / (nz * s)], front: nz > 0.0, lvl: level(k, n) }
            })
            .collect();
        for py in y0..y1 {
            for px in x0..x1 {
                // The ray is inside the solid between the nearest back face and the farthest front face
                let (mut lo, mut hi, mut hit) = (f32::NEG_INFINITY, f32::INFINITY, 0);
                for (k, f) in faces.iter().enumerate() {
                    let d = f.k[0] + f.k[1] * px as f32 + f.k[2] * py as f32;
                    if !f.front {
                        lo = lo.max(d);
                    } else if d < hi {
                        (hi, hit) = (d, k);
                    }
                }
                if lo <= hi && hi.is_finite() {
                    self.put(py * self.w + px, hi, hit + 1, faces[hit].lvl, mat);
                }
            }
        }
    }

    /// A prism or a cut cone with `sides` sides that stands on `base`: `h` high, `r0` wide at the bottom, `r1` on top
    fn frustum(&mut self, base: V3, sides: usize, rot: f32, [h, r0, r1]: [f32; 3], mat: u8, level: Level) {
        // The radii are those of the corners: the faces are closer to the axis
        let apo = (PI / sides as f32).cos();
        let mut planes = Vec::with_capacity(sides + 2);
        for k in 0..sides {
            let (n, c) = side(0.0, h, r0 * apo, r1 * apo, rot + (k as f32 + 0.5) * TAU / sides as f32);
            planes.push((n, c + dot(n, base)));
        }
        planes.push(([0.0, 1.0, 0.0], base[1] + h));
        planes.push(([0.0, -1.0, 0.0], -base[1]));
        self.convex(&planes, [base[0], base[1] + h / 2.0, base[2]], r0.max(r1).hypot(h / 2.0), mat, level);
    }

    /// A sphere with one dither level: the balls of this scene are lights and small parts
    fn ball(&mut self, c: V3, r: f32, mat: u8, lvl: u8) {
        let Some((x0, x1, y0, y1)) = self.bounds(c, r) else { return };
        let v = view(c);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - self.ox) / self.s - v[0];
                let dy = (self.oy - py as f32 - 0.5) / self.s - v[1];
                let d2 = r * r - dx * dx - dy * dy;
                if d2 >= 0.0 {
                    self.put(py * self.w + px, v[2] + d2.sqrt(), 0, lvl, mat);
                }
            }
        }
    }

    /// A point of a line: one dot when thin, a small sphere when the scale makes it thicker
    fn point(&mut self, p: V3, r: f32, mat: u8, lvl: u8) {
        if r * self.s >= 0.9 {
            return self.ball(p, r, mat, lvl);
        }
        let v = view(p);
        let (x, y) = ((self.ox + v[0] * self.s).floor(), (self.oy - v[1] * self.s).floor());
        if x >= 0.0 && y >= 0.0 && (x as usize) < self.w && (y as usize) < self.h {
            self.put(y as usize * self.w + x as usize, v[2], 0, lvl, mat);
        }
    }

    /// Makes the edges crisp: a solid gets a line of dots where it ends and where two of its faces meet, and what
    /// lies right behind an edge gets a gap
    fn outline(&mut self) {
        let eps = 3.0 / self.s;
        for y in 0..self.h {
            for x in 0..self.w {
                let i = y * self.w + x;
                let (id, d) = (self.id[i], self.depth[i]);
                if id == 0 {
                    continue;
                }
                let (mut edge, mut gap) = (false, false);
                let around = [(x.wrapping_sub(1), y), (x, y.wrapping_sub(1)), (x + 1, y), (x, y + 1)];
                for (k, (nx, ny)) in around.into_iter().enumerate() {
                    let j = ny.wrapping_mul(self.w).wrapping_add(nx);
                    let inside = nx < self.w && ny < self.h;
                    let (nid, nd) = if inside { (self.id[j], self.depth[j]) } else { (0, 0.0) };
                    // A steep face is no edge of its own. At a fold one side draws the line, so it is one dot wide
                    let same = nid == id && self.face[j] == self.face[i];
                    edge |= nid == 0 || !same && (nd < d - eps || nd <= d + eps && k >= 2);
                    gap |= nid != 0 && nid != id && nd > d + eps;
                }
                if gap {
                    self.lvl[i] = 0;
                } else if edge && id < LINE {
                    self.lvl[i] = ON;
                }
            }
        }
    }

    /// Writes the dots as braille cells with the top left at (x0, y0). Cells without dots stay untouched
    fn paint(&self, buf: &mut Buffer, x0: u16, y0: u16) {
        let t = th();
        let colors = [t.accent, t.accent, t.attention, t.dim, t.key, t.working];
        for cy in 0..self.h / 4 {
            for cx in 0..self.w / 2 {
                let (mut bits, mut votes) = ([0u8; 6], [0u16; 6]);
                for (dy, row) in BITS.iter().enumerate() {
                    for (dx, bit) in row.iter().enumerate() {
                        let (px, py) = (cx * 2 + dx, cy * 4 + dy);
                        let (i, m) = (py * self.w + px, self.mat[py * self.w + px] as usize % 6);
                        if self.lvl[i] > BAYER[py & 3][px & 3] {
                            bits[m] |= bit;
                            votes[m] += WEIGHT[m];
                        }
                    }
                }
                let pos = (x0 + cx as u16, y0 + cy as u16);
                // The body wins a tie
                let best = (1..6).rev().max_by_key(|m| votes[*m]).unwrap_or(1);
                if votes[best] == 0 || !buf.area().contains(pos.into()) {
                    continue;
                }
                // Dots of another thing would take the wrong color: they stay off, which also sets the two apart.
                // The tower and its lights are one thing: there the color spills
                let tower = |m: usize| m <= GLOW as usize;
                let bits = (1..6).filter(|m| *m == best || tower(*m) && tower(best)).fold(0, |all, m| all | bits[m]);
                let ch = char::from_u32(0x2800 + bits as u32).unwrap_or(' ');
                buf[pos].set_char(ch).set_fg(colors[best]);
            }
        }
    }
}

/// A drone at a point: a round body under a rotor ring with a blade that spins by `spin`
fn drone(cv: &mut Canvas, p: V3, spin: f32) {
    cv.obj(false).ball(p, 0.075, CRAFT, ON);
    let n = ((TAU * 0.19 * cv.s * 1.5) as usize).max(8);
    for i in 0..n {
        let c = polar(0.19, i as f32 * TAU / n as f32, 0.10);
        cv.point([p[0] + c[0], p[1] + c[1], p[2] + c[2]], 0.0, CRAFT, ON);
        // The blade makes a small drone a blob
        if cv.s >= 24.0 {
            let c = polar(0.19 * (2.0 * i as f32 / n as f32 - 1.0), spin, 0.10);
            cv.point([p[0] + c[0], p[1] + c[1], p[2] + c[2]], 0.0, CRAFT, ON);
        }
    }
}

/// Where shuttle drone `j` is: radius, angle from the first arm, height. It waits on a pad, lifts off, flies in a
/// bow to the next pad and lands. The pad it flies to is free: the drone before it left a third of a trip ago
fn shuttle(ms: u128, j: u128) -> V3 {
    let tt = ms + j * TRIP / 3;
    let (trips, u) = (tt / TRIP, (tt % TRIP) as f32 / TRIP as f32);
    let go = ease(0.2, 0.8, u);
    let lift = ease(0.05, 0.25, u) * (1.0 - ease(0.75, 0.95, u));
    let (pad, y) = (((trips + 2 * j) % 3) as f32, PAD_TOP + 0.05 + (CRUISE[j as usize] - PAD_TOP) * lift);
    [PAD_R + 0.34 * (go * PI).sin(), (pad + go) * TAU / 3.0, y]
}

/// Builds the whole scene at a time in ms
fn scene(cv: &mut Canvas, ms: u128) {
    // The angle of a turn with a period in ms. The integer modulo keeps the precision for any time
    let turn = |period: u128| (ms % period) as f32 / period as f32 * TAU;
    let (big, s) = (cv.s >= BIG, cv.s);
    let thin = |r: f32, dots: f32| r.max(dots / s);
    // The planes of a bar that points away from the axis at angle `a`: from radius `r` out to the plane `end`
    let bar = |a: f32, end: (V3, f32), r: f32, half: f32, y0: f32, y1: f32| {
        let (sin, cos) = a.sin_cos();
        let (out, up) = ([-cos, 0.0, -sin], [0.0, 1.0, 0.0]);
        [end, (out, -r), ([-sin, 0.0, cos], half), ([sin, 0.0, -cos], half), (up, y1), ([0.0, -1.0, 0.0], -y0)]
    };
    let (hub, spin) = (turn(36_000), turn(700));

    // The landing zone: a dotted circle on the ground, with a scan that runs around it and leaves a tail
    cv.obj(true);
    let (n, scan) = (((TAU * 1.62 * s / 0.8) as usize).max(8), turn(9_000));
    for i in 0..n {
        let a = i as f32 * TAU / n as f32;
        let behind = (a - scan).rem_euclid(TAU);
        if behind < 0.35 || i % 3 == 0 || (behind < 0.9 && i % 3 == 1) {
            cv.point(polar(1.62, a, 0.0), 0.0, if behind < 0.35 { RING } else { FAR }, ON);
        }
    }

    // The tower: foot, body, glowing core with a running gap, head, roof, mast
    cv.obj(false).frustum([0.0; 3], 6, hub, [0.16, 0.80, 0.72], BODY, &lit);
    cv.obj(false).frustum([0.0, 0.16, 0.0], 6, hub, [0.78, 0.52, 0.40], BODY, &lit);
    // A lit window in each side of the body, when there is room
    let apo = (PI / 6.0).cos();
    for k in 0..if s < 24.0 { 0 } else { 6 } {
        let a = hub + (k as f32 + 0.5) * TAU / 6.0;
        let (n, c) = side(0.16, 0.78, 0.52 * apo, 0.40 * apo, a);
        let slit = bar(a, (n, c + 0.012), 0.2, thin(0.045, 0.8), 0.40, 0.74);
        cv.obj(false).convex(&slit, polar(0.4, a, 0.57), 0.3, GLOW, &|_, _| ON);
    }
    let core = |k: usize, _: V3| if (k as u128 + ms / 200).is_multiple_of(4) { 3 } else { 16 };
    cv.obj(false).frustum([0.0, 0.94, 0.0], 12, hub, [0.18, 0.30, 0.30], GLOW, &core);
    cv.obj(false).frustum([0.0, 1.12, 0.0], 6, hub + PI / 6.0, [0.24, 0.42, 0.50], BODY, &lit);
    cv.obj(false).frustum([0.0, 1.36, 0.0], 6, hub + PI / 6.0, [0.16, 0.50, 0.14], BODY, &lit);
    cv.obj(false).frustum([0.0, 1.52, 0.0], 6, hub, [0.62, thin(0.028, 0.75), thin(0.028, 0.75)], BODY, &lit);
    // The beacon on top blinks
    let (r, mat) = if ms % 1600 < 500 { (thin(0.065, 1.3), GLOW) } else { (thin(0.035, 0.8), BODY) };
    cv.obj(false).ball([0.0, 2.16, 0.0], r, mat, ON);

    // Three arms with landing pads
    for k in 0..3u128 {
        let a = hub + PI / 6.0 + k as f32 * TAU / 3.0;
        let beam = bar(a, (polar(1.0, a, 0.0), PAD_R), 0.38, thin(0.05, 0.8), 0.57 - thin(0.07, 1.2), 0.57);
        cv.obj(false).convex(&beam, polar(0.83, a, 0.54), 0.5, BODY, &lit);
        let pad = polar(PAD_R, a, PAD_TOP - 0.10);
        cv.obj(false).frustum(pad, 6, a, [0.10, 0.22, 0.31], BODY, &lit);
        // Landing lights: a chase around the rim, or one that blinks in the middle of a small pad
        cv.obj(true);
        let (count, rim, r, step) = if big { (6, 0.22, 0.03, 200) } else { (1, 0.0, 0.0, 400) };
        for j in (0..count).filter(|j| (ms / step + j + k).is_multiple_of(3)) {
            let l = polar(rim, a + j as f32 * TAU / 6.0, PAD_TOP + 0.01);
            cv.point([pad[0] + l[0], l[1], pad[2] + l[2]], r, GLOW, ON);
        }
    }

    // The scanner ring around the mast: it is tilted and the tilt turns. The far half is dim and dotted
    cv.obj(true);
    let (tilt, around) = (0.45f32, turn(7_000) + 1.2);
    let ring = |u: f32| {
        let (x, y, z) = (0.52 * u.cos(), 0.52 * u.sin() * tilt.sin(), 0.52 * u.sin() * tilt.cos());
        [x * around.cos() - z * around.sin(), 1.80 + y, x * around.sin() + z * around.cos()]
    };
    let n = ((TAU * 0.52 * s * 1.5) as usize).max(8);
    for i in 0..n {
        let p = ring(i as f32 * TAU / n as f32);
        let near = view(p)[2] >= view([0.0, 1.80, 0.0])[2];
        if near || i % 2 == 0 {
            cv.point(p, 0.02, if near { RING } else { FAR }, ON);
        }
    }
    // The scan head runs along the ring
    cv.obj(false).ball(ring(turn(2_600)), thin(0.06, 1.3), GLOW, ON);

    for j in 0..3 {
        let [r, a, y] = shuttle(ms, j);
        drone(cv, polar(r, hub + PI / 6.0 + a, y), spin + j as f32);
    }
    // Patrol drones circle above the shuttles: a wide round behind and in front of the tower, and one around the mast
    let a = turn(13_000);
    drone(cv, polar(1.66, a, 1.36 + 0.07 * a.cos()), spin + 4.0);
    if big {
        let a = 3.3 - turn(17_000);
        drone(cv, polar(1.05, a, 1.64 + 0.04 * a.cos()), spin + 5.0);
    }
}

pub fn draw(f: &mut Frame, area: Rect, art: Art, t: Duration, prefix: &str) {
    let area = area.intersection(f.area());
    let (w, h) = (art.w.min(area.width), art.h.min(area.height.saturating_sub(TEXT_ROWS)));
    let free = area.height - h - TEXT_ROWS.min(area.height - h);
    let top = area.y + (free as u32 * 2 / 5) as u16;
    if w > 0 && h > 0 {
        let mut cv = Canvas::new(w, h);
        scene(&mut cv, t.as_millis());
        cv.outline();
        cv.paint(f.buffer_mut(), area.x + (area.width - w) / 2, top);
    }

    let key = |k: String| Span::styled(k, Style::new().fg(th().key));
    let text = vec![
        Line::from(""),
        Line::from(Span::styled("roboport", Style::new().fg(th().project).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![key(format!("{prefix}c")), Span::raw("   start a new thread")]),
        Line::from(vec![key(format!("{prefix}?")), Span::raw("   all keys")]),
    ];
    let r = Rect::new(area.x, top + h, area.width, TEXT_ROWS).intersection(area);
    f.render_widget(Paragraph::new(text).centered(), r);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    /// Draws into `area` of a screen filled with '#' and returns the rows
    fn render_in(screen: (u16, u16), area: Rect, art: Option<Art>, t: Duration) -> Vec<Vec<String>> {
        let mut term = Terminal::new(TestBackend::new(screen.0, screen.1)).unwrap();
        term.draw(|f| {
            f.area().positions().for_each(|pos| _ = f.buffer_mut()[pos].set_char('#'));
            if let Some(art) = art.or_else(|| pick(area)) {
                draw(f, area, art, t, "<c-b>");
            }
        })
        .unwrap();
        let buf = term.backend().buffer();
        (0..screen.1).map(|y| (0..screen.0).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect()
    }

    fn render(w: u16, h: u16, ms: u64) -> String {
        let rows = render_in((w, h), Rect::new(0, 0, w, h), None, Duration::from_millis(ms));
        rows.iter().map(|r| r.concat().replace('#', " ") + "\n").collect()
    }

    fn is_braille(s: &str) -> bool {
        s.chars().all(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
    }

    #[test]
    fn picks_by_size() {
        assert!(
            [(20, 40), (80, 12), (0, 0), (33, 99), (99, 15)].iter().all(|s| pick(Rect::new(0, 0, s.0, s.1)).is_none())
        );
        let small = pick(Rect::new(0, 0, 48, 18)).unwrap();
        let mid = pick(Rect::new(0, 0, 100, 36)).unwrap();
        let big = pick(Rect::new(0, 0, 150, 50)).unwrap();
        assert_eq!(small.h, 13);
        assert!(small.h < mid.h && mid.h < big.h && small.w < mid.w && mid.w < big.w);
        // The art has a cap and never takes the text rows
        assert_eq!(pick(Rect::new(0, 0, 500, 200)), Some(big));
        for (w, h) in [(34, 16), (48, 18), (70, 24), (40, 80), (300, 20)] {
            let art = pick(Rect::new(0, 0, w, h)).unwrap();
            assert!(art.w <= w && art.h + TEXT_ROWS <= h && art.h >= 8, "{w}x{h} {art:?}");
        }
    }

    #[test]
    fn shows_art_and_hints() {
        for (w, h) in [(48, 18), (70, 24), (100, 36), (150, 50)] {
            let s = render(w, h, 700);
            let lines: Vec<&str> = s.lines().collect();
            let title = lines.iter().position(|l| l.trim() == "roboport").unwrap_or_else(|| panic!("{s}"));
            assert_eq!(lines[title + 2].trim(), "<c-b>c   start a new thread", "{s}");
            assert_eq!(lines[title + 3].trim(), "<c-b>?   all keys", "{s}");
            assert!(lines[title - 1].trim().is_empty() && lines[title + 1].trim().is_empty(), "{s}");
            // The art is above the text, it is made of braille only and it fills a good part of its rows
            let art: String = lines[..title].iter().flat_map(|l| l.chars()).filter(|c| *c != ' ').collect();
            assert!(is_braille(&art) && art.chars().count() > 60, "{s}");
            assert!(lines[title..].iter().all(|l| !l.chars().any(|c| is_braille(&c.to_string()))), "{s}");
        }
    }

    #[test]
    fn moves_over_time() {
        // Two frames in a row differ by a steady share of the cells, also after 30 days: nothing stalls or jumps
        for ms in [0, 100, 5_000, 86_400_000 * 30, 86_400_000 * 30 + 4_700] {
            let (a, b) = (render(100, 36, ms), render(100, 36, ms + 100));
            let changed = a.chars().zip(b.chars()).filter(|(x, y)| x != y).count();
            assert!((150..600).contains(&changed), "{changed} cells changed at {ms} ms");
            assert_eq!(a, render(100, 36, ms));
        }
        assert_ne!(render(48, 18, 0), render(48, 18, 3_000));
    }

    #[test]
    fn drones_take_off_and_land() {
        for j in 0..3 {
            let start = TRIP * 7 - j * TRIP / 3;
            let [r, a, y] = shuttle(start, j);
            assert_eq!((r, y), (PAD_R, PAD_TOP + 0.05), "drone {j} rests on a pad");
            assert!(shuttle(start + TRIP / 2, j)[2] > PAD_TOP + 0.2, "drone {j} flies");
            // It lands on the next pad, and the next trip starts there
            let [r1, a1, y1] = shuttle(start + TRIP - 1, j);
            let [_, a2, _] = shuttle(start + TRIP, j);
            assert!((r1 - r).abs() < 0.01 && (y1 - y).abs() < 0.01);
            let turns = (a1 - a2) / TAU;
            assert!((a1 - a - TAU / 3.0).abs() < 0.01 && (turns - turns.round()).abs() < 0.01, "{a} {a1} {a2}");
        }
        // Two drones are never at one pad: they keep more than a drone apart
        for ms in (0..3 * TRIP).step_by(50) {
            let p: Vec<V3> = (0..3).map(|j| shuttle(ms, j)).map(|[r, a, y]| polar(r, a, y)).collect();
            for (i, j) in [(0, 1), (0, 2), (1, 2)] {
                let d = [p[i][0] - p[j][0], p[i][1] - p[j][1], p[i][2] - p[j][2]];
                assert!(dot(d, d).sqrt() > 0.7, "drones {i} and {j} meet at {ms} ms");
            }
        }
    }

    #[test]
    fn a_cell_shows_one_thing() {
        // Drone dots in front of the tower take the cell: the tower dots there stay off
        let mut cv = Canvas::new(1, 1);
        (cv.lvl, cv.mat) = (vec![ON; 8], [CRAFT, CRAFT, BODY, BODY, BODY, BODY, BODY, BODY].to_vec());
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        cv.paint(&mut buf, 0, 0);
        assert_eq!((buf[(0, 0)].symbol(), buf[(0, 0)].fg), ("\u{2809}", th().working));
        // The lights of the tower color the cell and keep its dots
        (cv.mat[0], cv.mat[1]) = (GLOW, GLOW);
        cv.paint(&mut buf, 0, 0);
        assert_eq!((buf[(0, 0)].symbol(), buf[(0, 0)].fg), ("\u{28ff}", th().attention));
    }

    #[test]
    fn never_writes_outside_the_area() {
        let times = [0, 100, 4_300, 59_950, 86_400_000 * 400, u64::MAX].map(Duration::from_millis);
        let wh = [(0, 0), (1, 1), (3, 200), (500, 200), (48, 18), (34, 16), (70, 24), (100, 36), (150, 50), (200, 17)];
        for (i, (w, h)) in wh.into_iter().enumerate() {
            let area = Rect::new(i as u16 % 4 * 3, i as u16 % 3 * 2, w, h);
            let screen = (area.right() + 6, area.bottom() + 4);
            // The art that fits, and two that do not match the area
            for art in [pick(area), Some(Art { w: 300, h: 90 }), Some(Art { w: 1, h: 1 })] {
                for t in times.into_iter().chain([Duration::MAX]) {
                    let rows = render_in(screen, area, art, t);
                    for (y, row) in rows.iter().enumerate() {
                        for (x, sym) in row.iter().enumerate() {
                            let inside = area.contains((x as u16, y as u16).into());
                            assert!(inside || sym == "#", "{area:?} {art:?} {t:?}: wrote at {x},{y}");
                            // The art has braille with dots only: empty cells stay as they were
                            assert!(sym.is_ascii() || is_braille(sym), "{area:?} {art:?} {t:?}: {sym:?} at {x},{y}");
                        }
                    }
                }
            }
        }
        // An area that sticks out of the screen is cut, and a very high one does not overflow
        render_in((40, 20), Rect::new(10, 5, 100, 60), Some(Art { w: 90, h: 30 }), Duration::from_secs(9));
        let rows = render_in((34, 40_000), Rect::new(0, 0, 34, 40_000), None, Duration::ZERO);
        assert!(rows[15_992..16_005].iter().all(|row| row.iter().any(|s| is_braille(s))));
    }
}
