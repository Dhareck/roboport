//! The start screen: a drone hub, ray cast in 3D and drawn with half-block pixels

use std::f32::consts::TAU;
use std::ops::{Add, Mul, Sub};
use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme::th;

/// Rows below the art: blank, title, blank, two key hints
const TEXT_ROWS: u16 = 5;
/// The part of the scene the art shows, in world units
const VIEW_W: f32 = 3.8;
const VIEW_H: f32 = 2.45;
/// Pixels per world unit: a pixel is one cell wide and half a cell high
const MIN_SCALE: f32 = 9.5;
const MAX_SCALE: f32 = 34.0;
/// The camera looks at this height from this distance, tilted down by ELEV
const TARGET_Y: f32 = 0.863;
const DIST: f32 = 9.0;
const ELEV: f32 = 0.47;
/// Pads: distance from the axis, radius, height of the top
const PAD_AT: f32 = 1.1;
const PAD_R: f32 = 0.3;
const DECK_TOP: f32 = 0.92;
/// Output luminance stays in this band, to show on dark and on light terminals
const LUM: (f32, f32) = (0.27, 0.82);
const WHITE: V = V(1.0, 1.0, 1.0);
/// Cell glyph by covered quarters: bit 0 top left, 1 top right, 2 bottom left, 3 bottom right
const QUADS: [char; 16] = [' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█'];

/// A point, a direction or a color
#[derive(Clone, Copy, Debug, PartialEq)]
struct V(f32, f32, f32);

impl Add for V {
    type Output = V;
    fn add(self, o: V) -> V {
        V(self.0 + o.0, self.1 + o.1, self.2 + o.2)
    }
}

impl Sub for V {
    type Output = V;
    fn sub(self, o: V) -> V {
        V(self.0 - o.0, self.1 - o.1, self.2 - o.2)
    }
}

impl Mul<f32> for V {
    type Output = V;
    fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k, self.2 * k)
    }
}

impl V {
    fn dot(self, o: V) -> f32 {
        self.0 * o.0 + self.1 * o.1 + self.2 * o.2
    }

    fn norm(self) -> V {
        self * (1.0 / self.dot(self).sqrt().max(1e-9))
    }

    fn mix(self, o: V, k: f32) -> V {
        self + (o - self) * k
    }

    fn lum(self) -> f32 {
        self.dot(V(0.299, 0.587, 0.114))
    }
}

/// 0 below `a`, 1 above `b`, a soft step between
fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A soft pulse with period 1: 0 at x = 0.75, 1 at x = 0.25
fn wave(x: f32) -> f32 {
    let s = 0.5 + 0.5 * (TAU * x).sin();
    s * s
}

/// Where a loop of `period` milliseconds is, in 0..1. Integer math keeps it exact after days
fn turn(ms: u128, period: u128) -> f32 {
    (ms % period) as f32 / period as f32
}

/// A theme color as RGB in 0..1: palette numbers get the xterm defaults
fn rgb(c: Color) -> V {
    const BASE: [u32; 16] = [
        0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f, 0xff0000, 0x00ff00,
        0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    let (r, g, b) = match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i @ 0..=15) => {
            let hex = BASE[i as usize];
            ((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
        }
        Color::Indexed(i @ 16..=231) => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (level((i - 16) / 36), level((i - 16) / 6 % 6), level((i - 16) % 6))
        }
        Color::Indexed(i) => (8 + 10 * (i - 232), 8 + 10 * (i - 232), 8 + 10 * (i - 232)),
        // The terminal default and named colors: we can not know them, take a neutral tone
        _ => (140, 140, 150),
    };
    V(r as f32, g as f32, b as f32) * (1.0 / 255.0)
}

/// The color with its luminance set to `lum`, less saturated when it does not fit in RGB
fn tone(c: V, lum: f32) -> V {
    let gray = V(lum, lum, lum);
    let l = c.lum();
    if l < 1e-3 {
        return gray;
    }
    let c = c * (lum / l);
    let max = c.0.max(c.1).max(c.2);
    if max > 1.0 { gray.mix(c, (1.0 - lum) / (max - lum)) } else { c }
}

/// A shaded color as a terminal color inside the LUM band
fn paint(c: V) -> Color {
    let l = c.lum();
    let c = if l < LUM.0 { c + WHITE * (LUM.0 - l) } else { c * (LUM.1 / l).min(1.0) };
    let u = |x: f32| (x.clamp(0.0, 1.0) * 255.0) as u8;
    Color::Rgb(u(c.0), u(c.1), u(c.2))
}

#[derive(Clone, Copy)]
enum Shape {
    /// Round, `half` up and down the local vertical axis, radius `r0` at the bottom and `r1` at the top, with a `hole`
    Round {
        half: f32,
        r0: f32,
        r1: f32,
        hole: f32,
    },
    Ball(f32),
    /// A box with these half sizes
    Slab(V),
}

#[derive(Clone, Copy)]
enum Mat {
    /// A tier of the foot; the next tier stands on it with this radius
    Foot(f32),
    Stem,
    Deck,
    Arm,
    Pad(usize),
    Core,
    /// The mast, the struts and the cone under the deck
    Frame,
    Ring,
    Beacon,
    Saucer(usize),
    Dome(usize),
}

struct Prim {
    shape: Shape,
    /// The center
    at: V,
    /// The local axes in world space, when the shape is turned
    axes: Option<[V; 3]>,
    mat: Mat,
    /// The camera in local space
    eye: V,
}

/// A ray against a cone around the vertical axis: entry distance, entry normal (any length), exit distance
fn cone(o: V, d: V, half: f32, r0: f32, r1: f32) -> Option<(f32, V, f32)> {
    let (k, mid) = ((r1 - r0) / (2.0 * half), (r0 + r1) / 2.0);
    let rr = mid + k * o.1;
    let a = d.0 * d.0 + d.2 * d.2 - k * k * d.1 * d.1;
    let b = o.0 * d.0 + o.2 * d.2 - k * rr * d.1;
    let disc = b * b - a * (o.0 * o.0 + o.2 * o.2 - rr * rr);
    let (mut near, mut far, mut n) = (f32::MAX, f32::MIN, V(0.0, 1.0, 0.0));
    if disc > 0.0 && a.abs() > 1e-9 {
        for t in [(-b - disc.sqrt()) / a, (-b + disc.sqrt()) / a] {
            let y = o.1 + t * d.1;
            if y.abs() <= half {
                far = far.max(t);
                if t < near {
                    (near, n) = (t, V((o.0 + t * d.0) / (mid + k * y), -k, (o.2 + t * d.2) / (mid + k * y)));
                }
            }
        }
    }
    for (y, r) in [(-half, r0), (half, r1)] {
        let t = (y - o.1) / d.1;
        if (o.0 + t * d.0).powi(2) + (o.2 + t * d.2).powi(2) <= r * r {
            far = far.max(t);
            if t < near {
                (near, n) = (t, V(0.0, y.signum(), 0.0));
            }
        }
    }
    (near < f32::MAX).then_some((near, n, far))
}

impl Prim {
    fn local(&self, v: V) -> V {
        self.axes.map_or(v, |m| V(v.dot(m[0]), v.dot(m[1]), v.dot(m[2])))
    }

    fn world(&self, v: V) -> V {
        self.axes.map_or(v, |m| m[0] * v.0 + m[1] * v.1 + m[2] * v.2)
    }

    /// How far the shape reaches from `at` in the direction `u`
    fn reach(&self, u: V) -> f32 {
        let u = self.local(u);
        match self.shape {
            Shape::Round { half, r0, r1, .. } => r0.max(r1) * (1.0 - u.1 * u.1).max(0.0).sqrt() + half * u.1.abs(),
            Shape::Ball(r) => r,
            Shape::Slab(h) => h.0 * u.0.abs() + h.1 * u.1.abs() + h.2 * u.2.abs(),
        }
    }

    /// The first hit of the ray from the camera along `d`: distance and local normal (any length)
    fn hit(&self, d: V) -> Option<(f32, V)> {
        let (o, d) = (self.eye, self.local(d));
        match self.shape {
            Shape::Round { half, r0, r1, hole } => {
                let (t, n, out) = cone(o, d, half, r0, r1)?;
                // The stretch of the ray that is inside the hole
                let (a, b) = (d.0 * d.0 + d.2 * d.2, o.0 * d.0 + o.2 * d.2);
                let disc = b * b - a * (o.0 * o.0 + o.2 * o.2 - hole * hole);
                let (s0, s1) = ((-b - disc.max(0.0).sqrt()) / a, (-b + disc.max(0.0).sqrt()) / a);
                if hole == 0.0 || disc <= 0.0 || t < s0 || t > s1 {
                    Some((t, n))
                } else {
                    (s1 < out).then(|| (s1, V(-o.0 - s1 * d.0, 0.0, -o.2 - s1 * d.2)))
                }
            }
            Shape::Ball(r) => {
                let (a, b) = (d.dot(d), o.dot(d));
                let disc = b * b - a * (o.dot(o) - r * r);
                let t = (-b - disc.max(0.0).sqrt()) / a;
                (disc >= 0.0).then(|| (t, o + d * t))
            }
            Shape::Slab(h) => {
                let (mut near, mut far, mut n) = (f32::MIN, f32::MAX, V(0.0, 1.0, 0.0));
                let sides = [(o.0, d.0, h.0, V(1.0, 0.0, 0.0)), (o.1, d.1, h.1, n), (o.2, d.2, h.2, V(0.0, 0.0, 1.0))];
                for (o, d, h, axis) in sides {
                    let (t0, t1) = ((-h - o) / d, (h - o) / d);
                    if t0.min(t1) > near {
                        (near, n) = (t0.min(t1), axis * -d.signum());
                    }
                    far = far.min(t0.max(t1));
                }
                (near <= far).then_some((near, n))
            }
        }
    }
}

/// Where drone `i` is at a time, and how far it is off its pad: 0 parked, 1 cruising
fn drone(i: usize, ms: u128) -> (V, f32) {
    let k = i % 3;
    if i < 3 {
        // Take off from pad `k`, fly two turns around the hub, land again
        let u = turn(ms + [0, 9_500, 21_000][k], [31_000, 27_000, 35_000][k]);
        let lift = smooth(0.10, 0.22, u) * (1.0 - smooth(0.82, 0.94, u));
        let out = smooth(0.16, 0.32, u) * (1.0 - smooth(0.72, 0.88, u));
        let a = TAU * (k as f32 / 3.0 + 2.0 * smooth(0.14, 0.90, u));
        let r = PAD_AT + (0.6 - 0.07 * k as f32) * out;
        (V(r * a.cos(), DECK_TOP + 0.03 + 0.3 * lift - 0.2 * out, r * a.sin()), lift)
    } else {
        // Patrol on a tilted circle
        let a = TAU * (turn(ms, [13_000, 17_500, 11_500][k]) * [1.0, -1.0, 1.0][k] + k as f32 * 0.37);
        let r = [1.56, 1.68, 1.42][k];
        (V(r * a.cos(), 0.95 + 0.2 * (a + k as f32 * 2.0).sin(), r * a.sin()), 1.0)
    }
}

/// The scene at one time, seen by a camera that circles the hub
struct Hub {
    prims: Vec<Prim>,
    /// Pixels per world unit
    scale: f32,
    /// Colors from the theme: structure, plating, the light of the core, the signal lights
    body: V,
    steel: V,
    energy: V,
    signal: V,
    /// The camera and its axes, and the direction to the light
    cam: V,
    fwd: V,
    right: V,
    up: V,
    light: V,
    /// Round things that throw a soft shadow: index in `prims`, center, radius
    shades: Vec<(usize, V, f32)>,
    /// Where the loop of the lights is, in 0..1: every light runs a whole number of times in it
    time: f32,
    /// How far each drone is off its pad: 0 parked, 1 cruising
    lifts: [f32; 6],
    /// How much of the small details show: 0 on a small hub, 1 on a big one
    detail: f32,
}

impl Hub {
    fn new(t: Duration, scale: f32) -> Hub {
        let ms = t.as_millis();
        let (accent, dim) = (rgb(th().accent), rgb(th().dim));
        let (sin_o, cos_o) = (TAU * turn(ms, 40_000)).sin_cos();
        let (sin_e, cos_e) = ELEV.sin_cos();
        let fwd = V(-cos_e * sin_o, -sin_e, -cos_e * cos_o);
        let (right, up) = (V(cos_o, 0.0, -sin_o), V(-sin_e * sin_o, cos_e, -sin_e * cos_o));
        let cam = V(0.0, TARGET_Y, 0.0) - fwd * DIST;
        // Thin parts stay at least about a pixel thick
        let thin = |size: f32, px: f32| size.max(px / scale);
        let prim = |shape, at, axes, mat| Prim { shape, at, axes, mat, eye: cam };
        let round = |x: f32, z: f32, y: (f32, f32), r: (f32, f32), mat| {
            let shape = Shape::Round { half: (y.1 - y.0) / 2.0, r0: r.0, r1: r.1, hole: 0.0 };
            prim(shape, V(x, (y.0 + y.1) / 2.0, z), None, mat)
        };
        let mast = thin(0.04, 0.55);
        // The scanner ring leans and its lean goes around the mast
        let (sin_p, cos_p) = (TAU * turn(ms, 7_000)).sin_cos();
        let (lean, side) = (V(0.2 * cos_p, 0.98, 0.2 * sin_p), V(-sin_p, 0.0, cos_p));
        let ring_axes = [V(lean.1 * side.2, lean.2 * side.0 - lean.0 * side.2, -lean.1 * side.0), lean, side];
        let ring = Shape::Round { half: thin(0.035, 0.45), r0: 0.52, r1: 0.52, hole: 0.52 - thin(0.11, 1.3) };
        let mut prims = vec![
            round(0.0, 0.0, (0.0, 0.07), (0.66, 0.6), Mat::Foot(0.46)),
            round(0.0, 0.0, (0.07, 0.18), (0.46, 0.4), Mat::Foot(0.3)),
            round(0.0, 0.0, (0.18, 0.62), (0.3, 0.24), Mat::Stem),
            round(0.0, 0.0, (0.62, 0.82), (0.24, 0.6), Mat::Frame),
            round(0.0, 0.0, (0.82, DECK_TOP), (0.62, 0.62), Mat::Deck),
            round(0.0, 0.0, (1.2, 1.98), (mast, mast * 0.6), Mat::Frame),
            prim(Shape::Ball(0.34), V(0.0, DECK_TOP, 0.0), None, Mat::Core),
            prim(Shape::Ball(thin(0.06, 0.9)), V(0.0, 2.0, 0.0), None, Mat::Beacon),
            prim(ring, V(0.0, 1.56, 0.0), Some(ring_axes), Mat::Ring),
        ];
        let mut shades = vec![(6, V(0.0, DECK_TOP, 0.0), 0.34)];
        for k in 0..3 {
            let (s, c) = (TAU * k as f32 / 3.0).sin_cos();
            let axes = [V(c, 0.0, s), V(0.0, 1.0, 0.0), V(-s, 0.0, c)];
            prims.push(prim(Shape::Slab(V(0.25, 0.04, 0.1)), V(0.8 * c, 0.87, 0.8 * s), Some(axes), Mat::Arm));
            prims.push(round(PAD_AT * c, PAD_AT * s, (0.8, DECK_TOP), (PAD_R - 0.05, PAD_R), Mat::Pad(k)));
            // From a middle size on, three struts lean from the foot to the deck, between the arms
            let (s, c) = (TAU * (k as f32 + 0.5) / 3.0).sin_cos();
            let axes = [V(-0.205 * c, 0.979, -0.205 * s), V(-0.979 * c, -0.205, -0.979 * s), V(-s, 0.0, c)];
            if scale >= 16.0 {
                let strut = Shape::Slab(V(0.342, thin(0.03, 0.6), 0.045));
                prims.push(prim(strut, V(0.51 * c, 0.405, 0.51 * s), Some(axes), Mat::Frame));
            }
        }
        // A drone is a saucer with a glowing dome on top
        let (wide, flat, dome) = (thin(0.15, 1.7), thin(0.022, 0.4), thin(0.075, 0.85));
        let lifts = [0, 1, 2, 3, 4, 5].map(|i| {
            let (at, lift) = drone(i, ms);
            shades.push((prims.len(), at, wide));
            prims.push(round(at.0, at.2, (at.1 - flat, at.1 + flat), (wide * 0.55, wide), Mat::Saucer(i)));
            prims.push(prim(Shape::Ball(dome), at + V(0.0, flat, 0.0), None, Mat::Dome(i)));
            lift
        });
        for p in &mut prims {
            p.eye = p.local(cam - p.at);
        }
        let light = (right * -0.55 + up * 0.62 - fwd * 0.56).norm();
        let (body, steel) = (tone(accent, 0.5), tone(dim.mix(accent, 0.3), 0.46));
        let (energy, signal) = (tone(rgb(th().working), 0.66), tone(rgb(th().attention), 0.62));
        let (time, detail) = (turn(ms, 27_600), smooth(13.0, 22.0, scale));
        Hub { prims, scale, body, steel, energy, signal, cam, fwd, right, up, light, shades, time, lifts, detail }
    }

    /// The box of each shape on the grid of samples: first and last column, first and last row
    fn boxes(&self, cols: u16, rows: u16) -> Vec<[i32; 4]> {
        let bound = |p: &Prim| {
            let v = p.at - self.cam;
            // Sideways and up as the ray to the shape sees them
            let dir = v.norm();
            let side = (self.right - dir * self.right.dot(dir)).norm();
            let rise = (self.up - dir * self.up.dot(dir) - side * self.up.dot(side)).norm();
            let z = v.dot(self.fwd).max(1.0);
            let (k, near) = (DIST / z * self.scale, 1.05 * DIST / (z - p.reach(dir)).max(0.5) * self.scale);
            let (x, y) = (cols as f32 / 2.0 + v.dot(self.right) * k, rows as f32 - v.dot(self.up) * k);
            let (rx, ry) = (p.reach(side) * near, p.reach(rise) * near);
            [(2.0 * (x - rx)) as i32 - 2, (2.0 * (x + rx)) as i32 + 2, (y - ry) as i32 - 2, (y + ry) as i32 + 2]
        };
        self.prims.iter().map(bound).collect()
    }

    /// The base color, the glow color and the share of the glow at the local point `q` with the local normal `n`
    fn surface(&self, mat: Mat, q: V, n: V) -> (V, V, f32) {
        let rad = (q.0 * q.0 + q.2 * q.2).sqrt();
        let (top, time) = (n.1 > 0.5, self.time);
        // The angle around the axis, in turns
        let around = || q.2.atan2(q.0) / TAU;
        let (body, steel, signal, bright) = (self.body, self.steel, self.signal, self.energy.mix(WHITE, 0.35));
        match mat {
            Mat::Foot(inner) if top => (steel * (0.6 + 0.4 * smooth(inner, inner + 0.12, rad)), bright, 0.0),
            // Lights run out to the pad along the middle of the arm
            Mat::Arm if top && q.2.abs() < 0.035 => (steel, bright, 0.2 + 0.8 * wave(q.0 * 2.0 - 16.0 * time)),
            Mat::Foot(_) | Mat::Arm => (steel, bright, 0.0),
            // A band of light runs up the stem past a row of windows; it is darker under the deck
            Mat::Stem => {
                let band = wave(q.1 * 1.6 - 12.0 * time).powi(3);
                let window = smooth(0.3, 0.6, wave(around() * 8.0)) * smooth(0.17, 0.13, q.1.abs());
                let glow = (0.85 * band).max(self.detail * window * (0.45 + 0.4 * band));
                (body * (1.0 - 0.35 * smooth(-0.1, 0.22, q.1)), bright, glow)
            }
            // A groove of light around the core
            Mat::Deck if top => {
                let groove = self.detail * smooth(0.46, 0.48, rad) * smooth(0.55, 0.53, rad);
                (steel * (0.6 + 0.4 * smooth(0.34, 0.5, rad)), bright, groove * (0.4 + 0.4 * wave(8.0 * time)))
            }
            // Lights around the rim, a bright spot goes around
            Mat::Deck => {
                let lights = wave(around() * 10.0).max(1.0 - self.detail);
                (steel, bright, lights * (0.25 + 0.75 * wave(around() - 6.0 * time)))
            }
            // A ring of landing lights that blink while the drone is away, and a center light
            Mat::Pad(k) if top && (0.5..0.85).contains(&(rad / PAD_R)) => {
                (signal * 0.6, signal, 0.3 + 0.7 * self.lifts[k] * wave(25.0 * time + k as f32 / 3.0))
            }
            Mat::Pad(_) if top => (steel * 0.8, bright, 0.6 * smooth(0.26, 0.18, rad / PAD_R)),
            Mat::Pad(_) => (steel, bright, 0.0),
            Mat::Core => {
                let glow = 0.3 + 0.3 * wave(8.0 * time) + 0.25 * wave(n.1 * 2.0 - 12.0 * time);
                (self.energy * 0.8, bright, glow)
            }
            Mat::Frame => (body.mix(WHITE, 0.2), bright, 0.0),
            // The inside of the ring glows, one light goes around the outside
            Mat::Ring if n.1 == 0.0 && n.0 * q.0 + n.2 * q.2 < 0.0 => (body, bright, 0.2 + 0.5 * self.detail),
            Mat::Ring => (body.mix(WHITE, 0.3), signal, wave(around() - 9.0 * time).powi(6)),
            Mat::Beacon => (signal * 0.6, signal, 0.2 + 0.8 * wave(14.0 * time)),
            // The rim and the underside glow more when it flies, the dome blinks
            Mat::Saucer(_) if top => (signal, bright, 0.0),
            Mat::Saucer(i) => (signal * 0.6, signal.mix(WHITE, 0.5), 0.3 + 0.6 * self.lifts[i]),
            Mat::Dome(i) => (self.energy, bright.mix(WHITE, 0.3), 0.3 + 0.6 * wave(14.0 * time + i as f32 * 0.37)),
        }
    }

    /// The color the ray along `d` sees, if it hits one of the `live` shapes; `col` is the sample column
    fn trace(&self, d: V, col: i32, live: &[usize], boxes: &[[i32; 4]]) -> Option<V> {
        let mut best: Option<(f32, usize, V)> = None;
        for &k in live.iter().filter(|&&k| boxes[k][0] <= col && col <= boxes[k][1]) {
            let Some((t, n)) = self.prims[k].hit(d) else { continue };
            if best.is_none_or(|b| t < b.0) {
                best = Some((t, k, n));
            }
        }
        let (t, k, nl) = best?;
        let (prim, nl) = (&self.prims[k], nl.norm());
        let (n, p, view) = (prim.world(nl), self.cam + d * t, (d * -1.0).norm());
        let (base, glow, share) = self.surface(prim.mat, prim.eye + prim.local(d) * t, nl);
        // Soft round shadows of the core and the drones, that fade with the distance
        let mut lit = 1.0f32;
        for &(j, c, r) in &self.shades {
            let along = (c - p).dot(self.light);
            if j != k && along > 0.0 {
                let edge = smooth(0.4, 1.2, ((c - p).dot(c - p) - along * along) / (r * r));
                lit = lit.min(edge.max(smooth(2.0, 3.0, along / r)));
            }
        }
        let key = n.dot(self.light).max(0.0) * lit;
        let spec = n.dot((self.light + view).norm()).max(0.0).powi(24) * lit;
        let rim = (1.0 - n.dot(view).max(0.0)).powi(3);
        let shaded = base * (0.4 + 0.17 * n.1 + 0.85 * key) + WHITE * (0.4 * spec) + self.energy * (0.3 * rim);
        Some(shaded.mix(glow, share.clamp(0.0, 1.0)))
    }

    /// Draw `cols` x `rows` cells from the cell `at`. Each shape is only tried on the samples in its box
    fn render(&self, buf: &mut Buffer, at: (u16, u16), (cols, rows): (u16, u16), boxes: &[[i32; 4]]) {
        let wide = 2 * cols as usize;
        // Four samples per cell: two rows of two
        let mut px: Vec<Option<V>> = vec![None; 2 * wide];
        let mut live = Vec::with_capacity(boxes.len());
        for row in 0..rows {
            px.fill(None);
            for half in 0..2 {
                let j = 2 * row as i32 + half as i32;
                // Only the shapes on this row of samples, and only the columns they reach
                live.clear();
                live.extend((0..boxes.len()).filter(|&k| boxes[k][2] <= j && j <= boxes[k][3]));
                let first = live.iter().map(|&k| boxes[k][0]).min().unwrap_or(0).max(0);
                let last = live.iter().map(|&k| boxes[k][1]).max().unwrap_or(-1).min(wide as i32 - 1);
                let y = (rows as f32 - (j as f32 + 0.5)) / self.scale;
                for i in first..=last {
                    let x = ((i as f32 + 0.5) / 2.0 - cols as f32 / 2.0) / self.scale;
                    let d = self.fwd * DIST + self.right * x + self.up * y;
                    px[half * wide + i as usize] = self.trace(d, i, &live, boxes);
                }
            }
            for col in 0..cols as usize {
                let quad = [px[2 * col], px[2 * col + 1], px[wide + 2 * col], px[wide + 2 * col + 1]];
                let mask = (0..4).filter(|&b| quad[b].is_some()).fold(0, |m, b| m | 1 << b);
                // The mean color of the samples that hit, picked by a mask of quarters
                let mean = |pick: usize| {
                    let hits = (0..4).filter(|b| pick >> b & 1 == 1).filter_map(|b| quad[b]);
                    let (sum, n) = hits.fold((V(0.0, 0.0, 0.0), 0.0), |(sum, n), c| (sum + c, n + 1.0));
                    paint(sum * (1.0 / n))
                };
                let Some(cell) = buf.cell_mut((at.0 + col as u16, at.1 + row)) else { continue };
                match mask {
                    0 => {}
                    // A full cell shows two pixels: the top in the foreground, the bottom in the background
                    15 => drop(cell.set_char('▀').set_fg(mean(3)).set_bg(mean(12))),
                    // On the edge only the covered quarters are drawn, the rest stays transparent
                    _ => drop(cell.set_char(QUADS[mask]).set_fg(mean(15))),
                }
            }
        }
    }
}

/// The size of the art in cells and its pixels per world unit
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Art {
    cols: u16,
    rows: u16,
    scale: f32,
}

/// The biggest hub that fits in the area above the text rows
pub fn pick(area: Rect) -> Option<Art> {
    let rows = area.height.checked_sub(TEXT_ROWS)?;
    let scale = (rows as f32 * 2.0 / VIEW_H).min(area.width as f32 / VIEW_W).min(MAX_SCALE);
    let cols = ((scale * VIEW_W).ceil() as u16).min(area.width);
    let rows = ((scale * VIEW_H / 2.0).ceil() as u16).min(rows);
    (scale >= MIN_SCALE).then_some(Art { cols, rows, scale })
}

pub fn draw(f: &mut Frame, area: Rect, art: Art, t: Duration, prefix: &str) {
    let area = area.intersection(f.area());
    let text_rows = TEXT_ROWS.min(area.height);
    let (cols, rows) = (art.cols.min(area.width), art.rows.min(area.height - text_rows));
    let left = area.x + (area.width - cols) / 2;
    let top = area.y + (area.height - rows - text_rows) / 2;
    if cols > 0 && rows > 0 {
        let hub = Hub::new(t, art.scale);
        hub.render(f.buffer_mut(), (left, top), (cols, rows), &hub.boxes(cols, rows));
    }

    let key = |k: String| Span::styled(k, Style::new().fg(th().key));
    let text = vec![
        Line::from(""),
        Line::from(Span::styled("roboport", Style::new().fg(th().project).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![key(format!("{prefix}c")), Span::raw("   start a new thread")]),
        Line::from(vec![key(format!("{prefix}?")), Span::raw("   all keys")]),
    ];
    let r = Rect::new(area.x, top + rows, area.width, text_rows);
    f.render_widget(Paragraph::new(text).centered(), r);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    /// Draw the splash in `area` of a `w` x `h` screen that is full of '#' on red
    fn render(w: u16, h: u16, area: Rect, t: Duration) -> Buffer {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            for y in 0..h {
                f.buffer_mut().set_string(0, y, "#".repeat(w as usize), Style::new().bg(Color::Indexed(1)));
            }
            if let Some(art) = pick(area) {
                draw(f, area, art, t, "<c-b>");
            }
        })
        .unwrap();
        term.backend().buffer().clone()
    }

    fn text(buf: &Buffer) -> String {
        let a = buf.area;
        (0..a.height).map(|y| (0..a.width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect()
    }

    #[test]
    fn picks_by_size() {
        let big = pick(Rect::new(0, 0, 150, 50)).unwrap();
        let small = pick(Rect::new(0, 0, 48, 18)).unwrap();
        assert!(big.scale > small.scale && big.rows > small.rows && big.cols > small.cols);
        assert_eq!(pick(Rect::new(9, 9, 500, 200)).unwrap(), big);
        for (w, h) in [(0, 0), (1, 1), (3, 200), (30, 40), (80, 12), (200, 5)] {
            assert!(pick(Rect::new(0, 0, w, h)).is_none(), "{w}x{h}");
        }
        // The art and the text rows always fit
        for (w, h) in (0..160).flat_map(|w| (0..60).map(move |h| (w, h))) {
            if let Some(a) = pick(Rect::new(0, 0, w, h)) {
                assert!(a.cols <= w && a.rows + TEXT_ROWS <= h && a.rows >= 10, "{w}x{h}: {a:?}");
            }
        }
    }

    #[test]
    fn shows_art_and_hints() {
        for (w, h) in [(48, 18), (70, 24), (100, 36), (150, 50)] {
            let s = text(&render(w, h, Rect::new(0, 0, w, h), Duration::ZERO));
            assert!(s.contains("<c-b>c   start a new thread") && s.contains("<c-b>?   all keys"), "{s}");
            // The hub is a solid picture above the text, not a few cells
            let art = pick(Rect::new(0, 0, w, h)).unwrap();
            let full = s.chars().filter(|&c| c == '▀').count();
            assert!(full > (art.cols as usize * art.rows as usize) / 8, "{full} full cells\n{s}");
            let title = s.lines().position(|l| l.contains("roboport")).unwrap();
            assert!(s.lines().skip(title - 1).all(|l| !l.contains(&QUADS[1..])), "art in the text rows\n{s}");
        }
    }

    #[test]
    fn moves_over_time() {
        let at = |ms| render(70, 24, Rect::new(0, 0, 70, 24), Duration::from_millis(ms));
        assert_ne!(at(0), at(100));
        assert_ne!(at(0), at(3_000));
        assert_eq!(at(700), at(700));
        // Drones leave their pads and come back, also after a very long time
        let lifts: Vec<f32> = (0..400).map(|i| drone(0, i * 100).1).collect();
        assert!(lifts.contains(&0.0) && lifts.contains(&1.0));
        assert_eq!(drone(1, 0).0, drone(1, 27_000 * 1_000_000_007).0);
    }

    #[test]
    fn boxes_hide_nothing_and_the_scene_fits() {
        for step in 0..45 {
            let scale = [MIN_SCALE, 16.0, 21.5, MAX_SCALE][step % 4];
            let hub = Hub::new(Duration::from_millis(step as u64 * 2_733), scale);
            // Two cells more than the art on each side: they must stay empty
            let (cols, rows) = ((scale * VIEW_W).ceil() as u16 + 4, (scale * VIEW_H / 2.0).ceil() as u16 + 4);
            let mut bufs = [Buffer::empty(Rect::new(0, 0, cols, rows)), Buffer::empty(Rect::new(0, 0, cols, rows))];
            hub.render(&mut bufs[0], (0, 0), (cols, rows), &hub.boxes(cols, rows));
            hub.render(&mut bufs[1], (0, 0), (cols, rows), &vec![[0, i32::MAX, 0, i32::MAX]; hub.prims.len()]);
            assert_eq!(bufs[0], bufs[1], "step {step}");
            for (x, y) in (0..cols).flat_map(|x| (0..rows).map(move |y| (x, y))) {
                let inside = (2..cols - 2).contains(&x) && (2..rows - 2).contains(&y);
                assert!(inside || bufs[0][(x, y)].symbol() == " ", "step {step}: the art is cut at {x},{y}");
            }
        }
    }

    #[test]
    fn colors_stay_visible() {
        let odd =
            [Color::Reset, Color::Indexed(0), Color::Indexed(15), Color::Indexed(208), Color::Indexed(255), Color::Red];
        for (c, shade) in odd.into_iter().flat_map(|c| [0.0, 0.5, 2.0].map(|s| (c, s))) {
            let Color::Rgb(r, g, b) = paint(tone(rgb(c), 0.5) * shade) else { panic!() };
            let l = V(r as f32, g as f32, b as f32).lum() / 255.0;
            assert!((LUM.0 - 0.02..=LUM.1 + 0.02).contains(&l), "{c:?} x {shade}: {l}");
        }
        assert_eq!(rgb(Color::Indexed(196)), V(1.0, 0.0, 0.0));
        assert_eq!(rgb(Color::Indexed(232)), rgb(Color::Rgb(8, 8, 8)));
    }

    #[test]
    fn never_draws_outside_the_area() {
        let sizes = [(0, 0), (1, 1), (3, 200), (500, 200), (48, 18), (61, 23), (100, 36), (150, 50)];
        let times = [Duration::ZERO, Duration::from_millis(4_321), Duration::from_secs(86_400 * 400), Duration::MAX];
        for (i, (aw, ah)) in sizes.into_iter().enumerate() {
            let area = Rect::new(i as u16 * 3, i as u16, aw, ah);
            for t in times {
                let (w, h) = (180, 60);
                let buf = render(w, h, area, t);
                // An Art that does not match the area must be safe too
                let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
                term.draw(|f| draw(f, area, Art { cols: 300, rows: 90, scale: 34.0 }, t, "")).unwrap();
                for (x, y) in (0..w).flat_map(|x| (0..h).map(move |y| (x, y))) {
                    let cell = &buf[(x, y)];
                    let kept = cell.symbol() == "#" && cell.bg == Color::Indexed(1);
                    assert!(kept || area.contains((x, y).into()), "{area:?} {t:?}: wrote at {x},{y}");
                    // Transparent: a cell gets a background only when the art covers all of it
                    assert!(cell.bg == Color::Indexed(1) || cell.symbol() == "▀", "{area:?}: backdrop at {x},{y}");
                }
            }
        }
    }
}
