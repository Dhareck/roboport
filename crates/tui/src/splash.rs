//! The start screen: a drone hub at work, ray cast in 3D and drawn with half-block pixels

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
const VIEW_H: f32 = 2.56;
/// Pixels per world unit: a pixel is one cell wide and half a cell high
const MIN_SCALE: f32 = 9.5;
const MAX_SCALE: f32 = 35.0;
/// The camera looks at this height from this distance, tilted down by ELEV
const TARGET_Y: f32 = 0.66;
const DIST: f32 = 9.0;
const ELEV: f32 = 0.47;
/// Pads: distance from the axis, radius, height of the top
const PAD_AT: f32 = 1.1;
const PAD_R: f32 = 0.3;
const DECK_TOP: f32 = 0.92;
const BEACON_Y: f32 = 1.86;
/// Crates are cubes with this edge, drones are this wide from the middle to the rim
const CRATE: f32 = 0.15;
const DRONE: f32 = 0.16;
/// A drone rests this high above what it stands on
const GAP: f32 = 0.03;
/// In the air all drones circle the hub in one lane at one speed, so they keep their distance there: its
/// distance from the axis, its height, the seconds for a turn
const LANE: (f32, f32, f32) = (1.55, 1.3, 12.0);
/// Seconds to rise into the lane or to sink out of it
const RAMP: f32 = 2.0;
/// The pile of crates lies on a low pad on the ground: its height
const APRON: f32 = 0.04;
/// Where drones stop: turns around the axis, distance from it, the height they rest at. The three pads (the
/// second one is for crates: a drone stands on the crate), the pile of crates beside the foot, and the place
/// to wait for the first pad: beside it, a little higher
const PLACES: [(f32, f32, f32); 5] = [
    (0.0, PAD_AT, DECK_TOP + GAP),
    (1.0 / 3.0, PAD_AT, DECK_TOP + CRATE + GAP),
    (2.0 / 3.0, PAD_AT, DECK_TOP + GAP),
    (1.0 / 6.0, 0.93, APRON + 2.0 * CRATE + GAP),
    (-1.0 / 12.0, PAD_AT, 1.1),
];
const PILE: usize = 3;
const QUEUE: usize = 4;
/// The round of a drone: the place, when it lands and leaves in seconds, and if it brings a crate. All
/// drones fly it, each LAG after the one before, in a loop of LOOP milliseconds. The times fit the speed of
/// the lane, keep the drones apart, and free the first pad a second before the drone in the queue moves
const ROUTE: [(usize, f32, f32, bool); 7] = [
    (PILE, 0.0, 2.5, false),
    (1, 18.5, 20.5, true),
    (QUEUE, 29.5, 35.0, false),
    (0, 37.5, 58.0, false),
    (1, 76.0, 79.0, false),
    (PILE, 91.0, 93.0, true),
    (2, 101.0, 112.0, false),
];
const DRONES: usize = 5;
const LAG: u128 = 24_000;
const LOOP: u128 = 120_000;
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

/// A theme color as RGB in 0..1. Palette numbers get the xterm values, the first 16 a softer set: terminals differ there
fn rgb(c: Color) -> V {
    const BASE: [u32; 16] = [
        0x262626, 0xd75f5f, 0x5faf5f, 0xd7af5f, 0x5f87d7, 0xaf5fd7, 0x5fafaf, 0xd0d0d0, 0x808080, 0xff5f5f, 0x87d75f,
        0xffd75f, 0x5fafff, 0xd787ff, 0x5fd7d7, 0xeeeeee,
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
    /// Round: half the height along the local vertical axis, the radius at the bottom and at the top, of the hole
    Round(f32, f32, f32, f32),
    Ball(f32),
    /// A cube: half the edge
    Cube(f32),
}

#[derive(Clone, Copy)]
enum Mat {
    /// A tier of the foot; the next tier stands on it with this radius
    Foot(f32),
    Stem,
    Deck,
    /// The boom to a pad, and the pad
    Arm(usize),
    Pad(usize),
    Core,
    /// The mast and the cone under the deck
    Frame,
    Ring,
    Beacon,
    Saucer(usize),
    Dome(usize),
    Crate,
    /// The ring of light on the ground
    Wave,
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
            Shape::Round(half, r0, r1, _) => r0.max(r1) * (1.0 - u.1 * u.1).max(0.0).sqrt() + half * u.1.abs(),
            Shape::Ball(r) => r,
            Shape::Cube(half) => 1.74 * half,
        }
    }

    /// The first hit of the ray from the camera along `d`: distance and local normal (any length)
    fn hit(&self, d: V) -> Option<(f32, V)> {
        let (o, d) = (self.eye, self.local(d));
        match self.shape {
            Shape::Round(half, r0, r1, hole) => {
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
            Shape::Cube(half) => {
                // The ray is inside from the last entry into a pair of faces to the first exit
                let (mut near, mut far, mut n) = (f32::MIN, f32::MAX, V(0.0, 1.0, 0.0));
                for (o, d, axis) in
                    [(o.0, d.0, V(1.0, 0.0, 0.0)), (o.1, d.1, V(0.0, 1.0, 0.0)), (o.2, d.2, V(0.0, 0.0, 1.0))]
                {
                    let (a, b) = ((-half - o) / d, (half - o) / d);
                    far = far.min(a.max(b));
                    if a.min(b) > near {
                        (near, n) = (a.min(b), axis * -d.signum());
                    }
                }
                (near < far).then_some((near, n))
            }
        }
    }
}

/// A drone at a time
struct Drone {
    at: V,
    /// It flies with a crate under the hull, it waits in the queue, the pad it charges on
    cargo: bool,
    waits: bool,
    pad: Option<usize>,
    /// The battery in 0..1, and how much it flies: 0 when it stands, 1 in the air
    charge: f32,
    lift: f32,
}

/// How far something gets in `x` seconds when it speeds up to 1 per second over the first `ramp` seconds
fn glide(x: f32, ramp: f32) -> f32 {
    let s = (x / ramp).min(1.0);
    if x < ramp { ramp * (s * s * s - s * s * s * s / 2.0) } else { x - ramp / 2.0 }
}

/// Where a drone is in its round, in seconds
fn phase(i: usize, ms: u128) -> f32 {
    ((ms + i as u128 * LAG) % LOOP) as f32 / 1000.0
}

/// How many crates lie at a place for the drones to take: one or none. A drone that brings one adds it when
/// it lands, one that takes one along removes it when it leaves
fn lying(place: usize, ms: u128) -> i32 {
    let mut n = [0, -2, 0, 4, 0][place];
    for at in (0..DRONES).map(|i| phase(i, ms)) {
        for (j, stop) in ROUTE.iter().enumerate().filter(|s| s.1.0 == place) {
            let takes = ROUTE[(j + 1) % ROUTE.len()].3;
            n += (stop.3 && at >= stop.1) as i32 - (takes && at >= stop.2) as i32;
        }
    }
    n
}

/// Where drone `i` is in its round and what it does there
fn drone(i: usize, ms: u128) -> Drone {
    let (at, n, secs) = (phase(i, ms), ROUTE.len(), LOOP as f32 / 1000.0);
    // The stop it flies to or stands at, and the one before
    let j = ROUTE.iter().position(|s| at < s.2).unwrap_or(0);
    let (to, from) = (ROUTE[j], ROUTE[(j + n - 1) % n]);
    let stands = (to.1..to.2).contains(&at);
    // Seconds since it left and until it lands
    let (since, left) = ((at - from.2).rem_euclid(secs), (to.1 - at).rem_euclid(secs));
    let ((a0, r0, y0), (a1, r1, y1)) = (PLACES[from.0], PLACES[to.0]);
    let (a, r, y, lift) = if stands {
        // In the queue it bobs
        let bob = smooth(0.0, 0.6, at - to.1) * smooth(0.0, 0.6, to.2 - at) * (TAU * at / 1.7).sin();
        (a1, r1, y1 + if to.0 == QUEUE { 0.035 * bob } else { 0.0 }, 0.0)
    } else {
        // Straight up, out into the lane, around at its speed, back in and straight down. From the queue it
        // slides over to the pad, below the lane
        let (time, hop) = (since + left, from.0 == QUEUE);
        let ramp = RAMP.min(time / 2.0);
        let go = (glide(since, ramp) + left - ramp / 2.0 - glide(left, ramp)) / (time - ramp);
        let out = smooth(0.25 * RAMP, RAMP, since) * smooth(0.25 * RAMP, RAMP, left);
        let (turns, far, high) = if hop { (a1 - a0, r1, y0) } else { ((time - RAMP) / LANE.2, LANE.0, LANE.1) };
        let (up, down) = (smooth(0.0, 0.75 * RAMP, since), smooth(0.0, 0.75 * RAMP, left));
        let r = r0 + (r1 - r0) * go;
        let y = high + (y0 - high) * (1.0 - up) + (y1 - high) * (1.0 - down);
        (a0 + turns * go, r + (far - r) * out, y, smooth(0.0, 1.0, since.min(left)))
    };
    // The battery fills up on a pad for charging and runs down until the next one
    let fills = |s: &(usize, f32, f32, bool)| s.0 == 0 || s.0 == 2;
    let pad = (stands && fills(&to)).then_some(to.0);
    let charge = if pad.is_some() {
        (at - to.1) / (to.2 - to.1)
    } else {
        let last = (1..n).map(|b| ROUTE[(j + n - b) % n]).find(fills).map_or(0.0, |s| s.2);
        let next = (0..n).map(|b| ROUTE[(j + b) % n]).find(fills).map_or(0.0, |s| s.1);
        1.0 - (at - last).rem_euclid(secs) / (next - last).rem_euclid(secs)
    };
    let at = V(r * (TAU * a).cos(), y, r * (TAU * a).sin());
    Drone { at, cargo: !stands && to.3, pad, waits: stands && to.0 == QUEUE, charge, lift }
}

/// The centers of all crates: under the drones that carry one, on the second pad and in the pile, where two
/// lie side by side and one on top
fn crates(drones: &[Drone], ms: u128) -> Vec<V> {
    let carried = drones.iter().filter(|d| d.cargo).map(|d| d.at - V(0.0, GAP + CRATE / 2.0, 0.0));
    let lie = |place: usize, side: f32, level: f32| {
        let ((a, r, y), side) = (PLACES[place], side * CRATE / PLACES[place].1);
        let (s, c) = (TAU * a + side).sin_cos();
        V(r * c, y - GAP - CRATE * (level + 0.5), r * s)
    };
    let top = [1, PILE].into_iter().filter(|&place| lying(place, ms) > 0).map(|place| lie(place, 0.0, 0.0));
    carried.chain([lie(PILE, -0.6, 1.0), lie(PILE, 0.6, 1.0)]).chain(top).collect()
}

/// The scene at one time, seen by a camera that circles the hub
struct Hub {
    prims: Vec<Prim>,
    /// Pixels per world unit
    scale: f32,
    /// Colors from the theme: structure, plating, the light of the core, the pad lights, the drones, the beacon,
    /// the crates, and the brightest light
    colors: [V; 8],
    /// The camera and its axes, and the direction to the light
    cam: V,
    fwd: V,
    right: V,
    up: V,
    light: V,
    /// Flat round things that throw a soft shadow: index in `prims`, center, radius
    shades: Vec<(usize, V, f32)>,
    /// Where the loop of the lights is, in 0..1: every light runs a whole number of times in it
    time: f32,
    drones: Vec<Drone>,
    /// The battery of the drone on each pad, or -1 for a free pad
    pads: [f32; 3],
    /// The pulse of the beacon: how far its front is, down the mast and out from the axis, and how strong
    front: f32,
    pulse: f32,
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
            let shape = Shape::Round((y.1 - y.0) / 2.0, r.0, r.1, 0.0);
            prim(shape, V(x, (y.0 + y.1) / 2.0, z), None, mat)
        };
        let mast = thin(0.04, 0.55);
        // The scanner ring leans and its lean goes around the mast
        let (sin_p, cos_p) = (TAU * turn(ms, 7_000)).sin_cos();
        let (lean, side) = (V(0.2 * cos_p, 0.98, 0.2 * sin_p), V(-sin_p, 0.0, cos_p));
        let ring_axes = [V(lean.1 * side.2, lean.2 * side.0 - lean.0 * side.2, -lean.1 * side.0), lean, side];
        let ring = Shape::Round(thin(0.035, 0.7), 0.52, 0.52, 0.52 - thin(0.11, 1.6));
        let mut prims = vec![
            round(0.0, 0.0, (0.0, 0.07), (0.66, 0.6), Mat::Foot(0.46)),
            round(0.0, 0.0, (0.07, 0.18), (0.46, 0.4), Mat::Foot(0.3)),
            round(0.0, 0.0, (0.18, 0.62), (0.3, 0.24), Mat::Stem),
            round(0.0, 0.0, (0.62, 0.82), (0.24, 0.6), Mat::Frame),
            round(0.0, 0.0, (0.82, DECK_TOP), (0.62, 0.62), Mat::Deck),
            round(0.0, 0.0, (1.2, BEACON_Y - 0.02), (mast, mast * 0.6), Mat::Frame),
            prim(Shape::Ball(0.34), V(0.0, DECK_TOP, 0.0), None, Mat::Core),
            prim(Shape::Ball(thin(0.06, 0.9)), V(0.0, BEACON_Y, 0.0), None, Mat::Beacon),
            prim(ring, V(0.0, 1.46, 0.0), Some(ring_axes), Mat::Ring),
        ];
        // The pulse runs for 3.3 of every 6 seconds and slows down. On the ground it is a ring that widens
        let lap = turn(ms, 6_000) / 0.55;
        let (front, pulse) = if lap < 1.0 { (3.06 * lap * (2.0 - lap), 1.0 - lap * lap) } else { (0.0, 0.0) };
        let (wave, line) = (front - BEACON_Y, thin(0.03, 0.75));
        if wave > 0.6 {
            let ring = Shape::Round(0.004, wave + line, wave + line, wave - line);
            prims.push(prim(ring, V(0.0, 0.004, 0.0), None, Mat::Wave));
        }
        // The shadows of the deck and of the core, with their places in `prims`
        let mut shades = vec![(4, V(0.0, 0.82, 0.0), 0.62), (6, V(0.0, DECK_TOP + 0.12, 0.0), 0.31)];
        for k in 0..3 {
            let (s, c) = (TAU * k as f32 / 3.0).sin_cos();
            // A boom from the deck to the pad: its local axis points out
            let boom = Shape::Round(0.26, thin(0.085, 0.9), thin(0.06, 0.7), 0.0);
            let axes = [V(-s, 0.0, c), V(c, 0.0, s), V(0.0, 1.0, 0.0)];
            prims.push(prim(boom, V(0.8 * c, 0.85, 0.8 * s), Some(axes), Mat::Arm(k)));
            shades.push((prims.len(), V(PAD_AT * c, 0.8, PAD_AT * s), PAD_R - 0.03));
            prims.push(round(PAD_AT * c, PAD_AT * s, (0.8, DECK_TOP), (PAD_R - 0.05, PAD_R), Mat::Pad(k)));
        }
        // The pile lies on a low pad with the lights of the pad for crates
        let (r, (s, c)) = (PLACES[PILE].1, (TAU * PLACES[PILE].0).sin_cos());
        prims.push(round(r * c, r * s, (0.0, APRON), (PAD_R - 0.03, PAD_R - 0.04), Mat::Pad(1)));
        // A drone is a saucer with a glowing dome on top
        let (wide, flat, dome) = (thin(DRONE, 1.7), thin(0.022, 0.5), thin(0.08, 0.8));
        let drones: Vec<Drone> = (0..DRONES).map(|i| drone(i, ms)).collect();
        let mut pads = [-1.0; 3];
        for (i, d) in drones.iter().enumerate() {
            if let Some(k) = d.pad {
                pads[k] = d.charge;
            }
            shades.push((prims.len(), d.at, wide));
            prims.push(round(d.at.0, d.at.2, (d.at.1 - flat, d.at.1 + flat), (wide * 0.55, wide), Mat::Saucer(i)));
            prims.push(prim(Shape::Ball(dome), d.at + V(0.0, flat, 0.0), None, Mat::Dome(i)));
        }
        // Each crate faces the axis
        for at in crates(&drones, ms) {
            let out = V(at.0, 0.0, at.2).norm();
            let axes = [V(-out.2, 0.0, out.0), V(0.0, 1.0, 0.0), out];
            prims.push(prim(Shape::Cube(thin(CRATE / 2.0, 0.8)), at, Some(axes), Mat::Crate));
        }
        for p in &mut prims {
            p.eye = p.local(cam - p.at);
        }
        let light = (right * -0.55 + up * 0.62 - fwd * 0.56).norm();
        let hue = |c: Color, lum: f32| tone(rgb(c), lum);
        let steel = tone(dim.mix(accent, 0.3), 0.46);
        let (body, energy, signal) = (tone(accent, 0.5), hue(th().working, 0.66), hue(th().attention, 0.62));
        // The drones take the key color, or the color of the pad lights when that is too close to the body
        let (hull, same) = (hue(th().key, 0.56), tone(accent, 0.56));
        let near = (hull - same).dot(hull - same) < 0.02;
        let (hull, bright) = (if near { signal } else { hull }, energy.mix(WHITE, 0.35));
        let colors = [body, steel, energy, signal, hull, hue(th().error, 0.55), hue(th().ok, 0.6), bright];
        let (time, detail) = (turn(ms, 27_600), smooth(13.0, 22.0, scale));
        Hub { prims, scale, colors, cam, fwd, right, up, light, shades, time, drones, pads, front, pulse, detail }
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
        let [body, steel, energy, signal, hull, alarm, cargo, bright] = self.colors;
        match mat {
            Mat::Foot(inner) if top => (steel * (0.6 + 0.4 * smooth(inner, inner + 0.12, rad)), bright, 0.0),
            // Tall windows around the stem, their light rises
            Mat::Stem => {
                let slit = smooth(0.35, 0.6, wave(around() * 6.0)) * smooth(0.19, 0.15, q.1.abs());
                (body * 0.8, bright, slit * (0.5 + 0.4 * wave(q.1 * 1.6 - 12.0 * time)))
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
            // The ring of landing lights: three lights turn on the pad for crates and one on a free pad. It fills
            // up as a drone charges; a small hub has no room for that, there the whole ring gets brighter
            Mat::Pad(k) if top && (0.5..0.85).contains(&(rad / PAD_R)) => match self.pads[k] {
                _ if k == 1 => (cargo * 0.6, cargo, 0.2 + 0.5 * wave(around() * 3.0 + 12.0 * time)),
                level if level < 0.0 => (signal * 0.6, signal, 0.15 + 0.7 * wave(around() - 12.0 * time)),
                level if self.detail < 0.3 => (signal * 0.5, bright, 0.1 + 0.8 * level),
                level => (signal * 0.6, bright, 0.1 + 0.8 * smooth(0.02, 0.0, around().rem_euclid(1.0) - level)),
            },
            Mat::Pad(_) if top => (steel * 0.8, bright, 0.6 * smooth(0.26, 0.18, rad / PAD_R)),
            // The whole boom lights up where a pulse of energy runs out to the pad
            Mat::Arm(k) => (steel, bright, 0.85 * self.feed(k, 0.8 + q.1)),
            Mat::Foot(_) | Mat::Pad(_) => (steel, bright, 0.0),
            Mat::Core => (energy * 0.8, bright, 0.3 + 0.3 * wave(8.0 * time) + 0.25 * wave(n.1 * 2.0 - 12.0 * time)),
            Mat::Frame => (body.mix(WHITE, 0.2), bright, 0.0),
            // The inside of the ring glows, one light goes around the outside
            Mat::Ring if n.1 == 0.0 && n.0 * q.0 + n.2 * q.2 < 0.0 => (body, bright, 0.2 + 0.5 * self.detail),
            Mat::Ring => (body.mix(WHITE, 0.3), signal, wave(around() - 9.0 * time).powi(6)),
            // It blinks, and flashes when it sends a pulse
            Mat::Beacon => {
                let flash = self.pulse * smooth(0.9, 0.3, self.front);
                (alarm * 0.6, alarm.mix(WHITE, 0.15), (0.2 + 0.8 * wave(14.0 * time)).max(flash))
            }
            // The hull, and around it the rotor ring: its lights turn while it flies. Ring and rim show what the
            // drone does: green with a crate, a blinking signal in the queue, a slow glow while it charges
            Mat::Saucer(i) => {
                let d = &self.drones[i];
                let turns = d.lift * wave(around() * 3.0 - 42.0 * time + i as f32 * 0.3);
                let (lamp, on) = match d {
                    d if d.cargo => (cargo.mix(WHITE, 0.15), 0.5 + 0.5 * turns),
                    d if d.waits => (signal.mix(WHITE, 0.2), wave(40.0 * time)),
                    d if d.pad.is_some() => (bright, 0.25 + 0.35 * wave(16.0 * time)),
                    _ => (hull.mix(WHITE, 0.35), 0.5 * turns),
                };
                match rad / DRONE.max(1.7 / self.scale) {
                    _ if !top => (hull * (1.0 - 0.4 * self.detail), lamp, (0.3 + 0.6 * on) * (0.3 + 0.7 * self.detail)),
                    x if x < 0.62 => (hull, bright, 0.0),
                    x => (hull * (1.0 - 0.45 * self.detail * smooth(0.74, 0.62, x)), lamp, on * smooth(0.62, 0.74, x)),
                }
            }
            // The dome is as bright as the battery is full
            Mat::Dome(i) => (hull * 0.45, bright.mix(WHITE, 0.3), self.drones[i].charge),
            Mat::Crate => (cargo * if top { 1.15 } else { 1.0 }, cargo, 0.25),
            Mat::Wave => (tone(energy, 0.55), bright, 0.0),
        }
    }

    /// The pulses of energy that run out to pad `k` while a drone charges there, at `far` from the axis
    fn feed(&self, k: usize, far: f32) -> f32 {
        if self.pads[k] < 0.0 { 0.0 } else { wave(far * 2.0 - 24.0 * self.time).powi(3) }
    }

    /// A conduit runs from the core over the deck and along each boom to the middle of the pad: its surface, if
    /// the point `p` of a top face is on one
    fn conduit(&self, p: V) -> Option<(V, V, f32)> {
        let (far, turn) = ((p.0 * p.0 + p.2 * p.2).sqrt(), p.2.atan2(p.0) / TAU * 3.0);
        let (k, off) = (turn.round().rem_euclid(3.0) as usize, (turn - turn.round()).abs() / 3.0 * TAU * far);
        let on = off < 0.05f32.max(0.7 / self.scale) && (0.4..PAD_AT).contains(&far);
        on.then(|| (self.colors[1] * 0.5, self.colors[7].mix(WHITE, 0.3), self.feed(k, far)))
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
        let lid = matches!(prim.mat, Mat::Deck | Mat::Arm(_) | Mat::Pad(_)) && n.1 > 0.5;
        let feed = if lid { self.conduit(p) } else { None };
        let (base, glow, share) = feed.unwrap_or_else(|| self.surface(prim.mat, prim.eye + prim.local(d) * t, nl));
        let rad = (p.0 * p.0 + p.2 * p.2).sqrt();
        if let Mat::Wave = prim.mat {
            // The ring on the ground breaks up into dashes as it widens, and they get shorter
            let dash = wave(p.2.atan2(p.0) / TAU * (0.55 * self.scale).round());
            return (dash > 0.65 * smooth(0.75, 1.2, rad)).then_some(base);
        }
        // Soft shadows of the deck, the core, the pads and the drones, that fade with the distance. A face that
        // looks away from the light needs none, and a crate gets none: it stays bright under its drone
        let (facing, mut lit) = (n.dot(self.light), 1.0f32);
        let dark = !matches!(prim.mat, Mat::Crate) && facing > 0.0;
        for &(_, c, r) in self.shades.iter().filter(|s| dark && s.0 != k) {
            let along = (c.1 - p.1) / self.light.1;
            let off = p - c + self.light * along;
            let far = off.dot(off) / (r * r);
            if along > 0.02 && far < 1.2 {
                lit = lit.min(0.3 + 0.7 * smooth(0.7, 1.2, far).max(smooth(2.0, 3.0, along / r)));
            }
        }
        let (key, energy) = (facing.max(0.0) * lit, self.colors[2]);
        let spec = n.dot((self.light + view).norm()).max(0.0).powi(24) * lit;
        let rim = (1.0 - n.dot(view).max(0.0)).powi(3);
        let shaded = base * (0.4 + 0.17 * n.1 + 0.85 * key) + WHITE * (0.4 * spec) + energy * (0.3 * rim);
        // The pulse of the beacon lights what its front passes
        let lit = self.pulse * smooth(0.25, 0.0, (BEACON_Y - p.1 + rad - self.front).abs());
        Some(shaded.mix(glow, share.clamp(0.0, 1.0)).mix(self.colors[7], 0.6 * lit))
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

    /// All drones at a time
    fn fleet(ms: u128) -> Vec<Drone> {
        (0..DRONES).map(|i| drone(i, ms)).collect()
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
        // After a month a step of 100 ms is still a small step: the time is reduced before it becomes a float
        let month = 30 * 86_400_000;
        assert_ne!(at(month), at(month + 100));
        assert_eq!(drone(1, 4_321).at, drone(1, 4_321 + LOOP * 1_000_000_007).at);
        // A drone flies and stands in its round, and never jumps
        let lifts: Vec<f32> = (0..LOOP).step_by(100).map(|ms| drone(0, ms).lift).collect();
        assert!(lifts.contains(&0.0) && lifts.contains(&1.0));
        for ms in (0..LOOP).step_by(100).map(|ms| month as u128 + ms) {
            let step = drone(3, ms + 100).at - drone(3, ms).at;
            assert!(step.dot(step).sqrt() < 0.11, "{ms}: {step:?}");
        }
    }

    #[test]
    fn drones_keep_their_distance() {
        let flat = |v: V| (v.0 * v.0 + v.2 * v.2).sqrt();
        // Drone 0 starts on the pile
        let (pile, mut waits) = (drone(0, 0).at, 0);
        for ms in (0..LOOP).step_by(50) {
            let all = fleet(ms);
            for (i, a) in all.iter().enumerate() {
                for b in &all[i + 1..] {
                    let gap = a.at - b.at;
                    assert!(gap.dot(gap).sqrt() > 0.45, "{ms}: {:?} and {:?}", a.at, b.at);
                }
                // Not through the hub: outside the deck, and lower than the pads only above the pile
                let clear = a.at.1 > DECK_TOP + 0.02 || flat(a.at - pile) < 0.2;
                assert!(flat(a.at) > 0.9 && clear, "{ms}: drone {i} at {:?}", a.at);
                // It waits while another drone is on the pad, and moves soon after that one is gone
                let taken = all.iter().any(|d| d.pad == Some(0));
                assert!(!a.waits || taken || drone(i, ms + 1_100).lift > 0.0, "{ms}: drone {i} waits for a free pad");
                waits += (a.waits && taken) as u128 * 50;
            }
        }
        assert!(waits > 4_000 * DRONES as u128, "the queue is too short to see: {waits} ms");
    }

    #[test]
    fn crates_are_always_somewhere() {
        let (mut pile, mut flying) = ([false; 2], [false; 2]);
        for ms in (0..LOOP).step_by(50) {
            let (now, next) = (crates(&fleet(ms), ms), crates(&fleet(ms + 50), ms + 50));
            assert_eq!(now.len(), 4, "{ms}");
            // No crate jumps: each one is near where one was a moment ago
            for c in &next {
                let near = now.iter().map(|&o| (o - *c).dot(o - *c).sqrt()).fold(f32::MAX, f32::min);
                assert!(near < 0.06, "{ms}: a crate jumped by {near}");
            }
            assert!((0..=1).contains(&lying(1, ms)) && (0..=1).contains(&lying(PILE, ms)), "{ms}");
            pile[lying(PILE, ms) as usize] = true;
            flying[fleet(ms).iter().any(|d| d.cargo) as usize] = true;
        }
        // The pile grows and shrinks, and crates fly at some times
        assert_eq!((pile, flying), ([true; 2], [true; 2]));
    }

    #[test]
    fn a_stay_on_a_pad_charges() {
        // The battery is empty when it lands on the first pad and full when it leaves
        let (lands, leaves) = ((ROUTE[3].1 * 1000.0) as u128, (ROUTE[3].2 * 1000.0) as u128);
        let levels: Vec<f32> = (lands + 1..leaves).step_by(100).map(|ms| drone(0, ms).charge).collect();
        assert!(levels[0] < 0.02 && levels[levels.len() - 1] > 0.98, "{levels:?}");
        assert!(levels.windows(2).all(|w| w[0] < w[1]) && drone(0, lands + 500).pad == Some(0));
        // In the air it only runs down, and it never jumps
        for ms in (0..LOOP).step_by(50) {
            let (a, b) = (drone(0, ms), drone(0, ms + 50));
            assert!((a.charge - b.charge).abs() < 0.03 && (0.0..=1.0).contains(&a.charge), "{ms}");
            assert!(a.pad.is_some() || b.pad.is_some() || b.charge <= a.charge, "{ms}");
        }
    }

    #[test]
    fn boxes_hide_nothing_and_the_scene_fits() {
        for step in 0..48 {
            let scale = [MIN_SCALE, 16.0, 21.5, MAX_SCALE][step % 4];
            // Every third time is one where the ring on the ground is at its widest
            let ms = if step % 3 == 0 { 6_000 * step as u64 + 3_250 } else { 2_733 * step as u64 };
            let hub = Hub::new(Duration::from_millis(ms), scale);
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
        let sizes =
            [(0, 0), (1, 1), (3, 200), (500, 200), (37, 17), (48, 18), (61, 23), (100, 36), (150, 50), (220, 80)];
        let times = [Duration::ZERO, Duration::from_millis(4_321), Duration::from_secs(86_400 * 400), Duration::MAX];
        for (i, (aw, ah)) in sizes.into_iter().enumerate() {
            // In the corner and at an offset; the big ones reach over the edge of the screen
            for (area, t) in [0, i as u16].into_iter().flat_map(|o| times.map(|t| (Rect::new(o * 3, o, aw, ah), t))) {
                let (w, h) = (180, 60);
                let buf = render(w, h, area, t);
                // An Art that does not match the area must be safe too
                let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
                term.draw(|f| draw(f, area, Art { cols: 300, rows: 90, scale: MAX_SCALE }, t, "")).unwrap();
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
