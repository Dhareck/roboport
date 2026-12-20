//! The start screen: a drone hub with a scanner ring, a glowing core and drones that fly, land and charge

use std::f32::consts::TAU;
use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme::th;

/// Rows below the art: blank, title, blank, two key hints
const TEXT_ROWS: u16 = 5;
/// Drones per pad
const CREW: u64 = 2;
/// A drone with less depth than this is behind the hub
const BEHIND: f32 = -0.1;

/// One hand-drawn hub in the accent color, but for the dim cage of its core. The scanner rings are not in
/// the art, they are drawn around the mast. The cells that are alive stand in the art as a letter:
/// B b beacon, C core glow, W w window light, ( ) L landing lights, H pad hatch, P conduit to a pad,
/// Q conduit to the core, n u edges of the cage
struct Hub {
    art: &'static str,
    w: u16,
    h: u16,
    /// The hatch of each pad: its middle column and the row above it, where a drone sits
    pads: &'static [(i32, i32)],
    /// The core glow, in rows: its center, the radius of its orb and of the hot middle of that, and how
    /// far its ring of light runs (0 for none)
    core: (f32, f32, f32, f32),
    /// The scanner rings around the mast: the first of their two rows and their half width
    rings: &'static [(i32, f32)],
    /// The lanes that pass behind the top of the body and in front of its bottom, clear of the core: how
    /// far above and below the middle of the hub, in half rows
    inner: (f32, f32),
    /// The size of its drones, an index into DRONES
    drone: usize,
}

const HUGE: Hub = Hub {
    art: r"
                                        B
                                        ┃
                                        ┃
                                        ┃
                                        ┃
                                        ┃
                                        ┃
                                    ▁▂▄▆█▆▄▂▁
                             ▟██W█W█W█W█W█W█W█W█W██▙
                            ▟███▘CCCCCCCCCCCCCCC▝███▙
                           ▟███▘CCCnnnnnnnnnnnCCC▝███▙
                          ▟███▘CCC▞CCCCCCCCCCC▚CCC▝███▙
                         ▟███▘CCC▞CCCCCCCCCCCCC▚CCC▝███▙
                        ▟███▘CCC▞CCCCCCCCCCCCCCC▚CCC▝███▙
(         )            ▟███▘CCC▞CCCCCCCCCCCCCCCCC▚CCC▝███▙            (         )
▜LLLHHHLLL▛PPPPPPPPPPPP▜███▖CCC▚CCCCCCCCCCCCCCCCC▞CCC▗███▛PPPPPPPPPPPP▜LLLHHHLLL▛
                        ▜███▖CCC▚CCCCCCCCCCCCCCC▞CCC▗███▛
                         ▜███▖CCC▚CCCCCCCCCCCCC▞CCC▗███▛
                          ▜███▖CCC▚CCCCCCCCCCC▞CCC▗███▛
                           ▜███▖CCCuuuuuuuuuuuCCC▗███▛
                            ▜███▖CCCCCCCCCCCCCCC▗███▛
                             ▜██w█w█w█w█w█w█w█w█w██▛
                                     ▜██Q██▛
                                     ▐█WQW█▌
                (       )            ▐██Q██▌            (       )
                ▜LLHHHLL▛PPPPPPPPPPPP▜██Q██▛PPPPPPPPPPPP▜LLHHHLL▛
                                     ▐█WQW█▌
                                     ▟██Q██▙
                                  ▂▄▆███████▆▄▂
                           ▁▂▃▄▅▆▇█████████████▇▆▅▄▃▂▁",
    w: 81,
    h: 30,
    pads: &[(5, 14), (75, 14), (20, 24), (60, 24)],
    core: (14.5, 2.4, 1.9, 4.0),
    rings: &[(2, 5.0), (5, 13.0)],
    inner: (12.5, 12.5),
    drone: 2,
};

const LARGE: Hub = Hub {
    art: r"
                            B
                            ┃
                            ┃
                            ┃
                         ▂▄▆█▆▄▂
                     ▟██W█W█W█W█W██▙
                    ▟██▘CCCCCCCCC▝██▙
                   ▟██▘CCCCCCCCCCC▝██▙
                  ▟██▘CCCCCCCCCCCCC▝██▙
(       )        ▟██▘CCCCCCCCCCCCCCC▝██▙        (       )
▜LLHHHLL▛PPPPPPPP▜██▖CCCCCCCCCCCCCCC▗██▛PPPPPPPP▜LLHHHLL▛
                  ▜██▖CCCCCCCCCCCCC▗██▛
                   ▜██▖CCCCCCCCCCC▗██▛
                    ▜██▖CCCCCCCCC▗██▛
                     ▜██w█w█w█w█w██▛
                          ▜█Q█▛
            (     )       ▐█Q█▌       (     )
            ▜LHHHL▛PPPPPPP▜█Q█▛PPPPPPP▜LHHHL▛
                          ▟█Q█▙
                        ▃▆█████▆▃
                 ▁▂▃▄▅▆▇█████████▇▆▅▄▃▂▁",
    w: 57,
    h: 21,
    pads: &[(4, 9), (52, 9), (15, 16), (41, 16)],
    core: (9.5, 1.7, 1.2, 3.4),
    rings: &[(2, 10.0)],
    inner: (9.5, 9.5),
    drone: 1,
};

const MEDIUM: Hub = Hub {
    art: r"
                  B
                  ┃
                  ┃
             ▟██W█W█W██▙
            ▟██▘CCCCC▝██▙
(     )    ▟██▘CCCCCCC▝██▙    (     )
▜LHHHL▛PPPP▜██▖CCCCCCC▗██▛PPPP▜LHHHL▛
            ▜██▖CCCCC▗██▛
             ▜█████████▛
                 ▐Q▌
                 ▐Q▌
               ▂▅███▅▂
           ▁▃▅▇███████▇▅▃▁",
    w: 37,
    h: 13,
    pads: &[(3, 5), (33, 5)],
    core: (5.5, 1.35, 0.9, 0.0),
    rings: &[(1, 6.0)],
    inner: (4.0, 4.7),
    drone: 0,
};

const SMALL: Hub = Hub {
    art: r"
               b
               ┃
            ▟█████▙
(     )    ▟█▘CCC▝█▙    (     )
▜LHHHL▛PPP▐█CCCCCCC█▌PPP▜LHHHL▛
           ▜█▖CCC▗█▛
            ▜█████▛
              ▐Q▌
           ▁▃▅▇█▇▅▃▁",
    w: 31,
    h: 9,
    pads: &[(3, 3), (27, 3)],
    core: (4.0, 1.2, 0.7, 0.0),
    rings: &[(0, 4.5)],
    inner: (3.9, 4.7),
    drone: 0,
};

/// Biggest first
const HUBS: [&Hub; 4] = [&HUGE, &LARGE, &MEDIUM, &SMALL];

impl Hub {
    /// The middle column, where the mast and the core are
    fn mid(&self) -> f32 {
        (self.w as f32 - 1.0) / 2.0
    }

    fn cells(&self) -> impl Iterator<Item = (i32, i32, char)> {
        let rows = self.art.lines().skip(1).enumerate();
        rows.flat_map(|(y, row)| row.chars().enumerate().map(move |(x, ch)| (x as i32, y as i32, ch)))
    }
}

/// A hub and the size of the field around it that the drones fly in
#[derive(Clone, Copy)]
pub struct Scene {
    hub: &'static Hub,
    w: u16,
    h: u16,
}

/// The biggest hub that fits in the area above the text rows
pub fn pick(area: Rect) -> Option<Scene> {
    let rows = area.height.checked_sub(TEXT_ROWS)?;
    // A hub needs some free space around it, or there is no room to fly
    let fits = |h: &&Hub| area.width >= h.w + 2 * (5 + h.w / 9) && rows >= h.h + 2 * (2 + h.h / 15);
    let hub = HUBS.into_iter().find(fits)?;
    // More room gives wider orbits, up to a cap that keeps the hub the hero
    Some(Scene { hub, w: area.width.min(hub.w * 2 + 4), h: rows.min(hub.h + hub.h * 3 / 4 + 2) })
}

/// Where in a cycle of `period` ms the time is, 0..1. The integer math keeps it exact for any time
fn phase(ms: u64, period: u64) -> f32 {
    (ms % period) as f32 / period as f32
}

/// A drone in field cells: x in columns, y in half rows
struct Drone {
    x: f32,
    y: f32,
    /// Below zero it is behind the hub
    depth: f32,
    /// Its pad, if it has one, and the half row it docks in
    pad: Option<(usize, i32)>,
    /// How close it is to the dock: 1 docked, 0 at the top of the lift or away
    near: f32,
    /// 0 on the lift above its pad, 1 on its orbit
    join: f32,
}

impl Scene {
    /// The top left cell of the hub in the field
    fn hub_at(&self) -> (i32, i32) {
        ((self.w.saturating_sub(self.hub.w) / 2) as i32, (self.h.saturating_sub(self.hub.h) / 2) as i32)
    }

    /// The center of the orbits, x in columns and y in half rows, and the radii of the widest one, which
    /// keeps a whole drone in the field. Then how high an orbit is when it just clears the mast
    fn orbit(&self) -> (f32, f32, f32, f32, f32) {
        let (hub, (hx, hy)) = (self.hub, self.hub_at());
        let (cx, cy) = (hx as f32 + hub.mid(), (2 * hy) as f32 + hub.h as f32 - 0.5);
        let half = DRONES[hub.drone].0 as f32 / 4.0;
        let rx = (cx + 0.7 - half).min(self.w as f32 - 0.3 - half - cx).max(1.0);
        let ry = (cy - 1.5).min(2.0 * self.h as f32 - 0.6 - cy).max(1.0);
        (cx, cy, rx, ry, (hub.h as f32 + 0.5).min(ry))
    }

    /// A drone that lives on a pad: it charges, rises, flies a loop around the hub and lands again
    fn shuttle(&self, pad: usize, seat: u64, ms: u64) -> Drone {
        // Seconds on the pad, on the lift and between the lift and the orbit
        let (rest, rise, glide) = (4.5, 1.6, 3.0);
        let smooth = |x: f32| 0.5 - 0.5 * (x.clamp(0.0, 1.0) * TAU / 2.0).cos();
        let hub = self.hub;
        // Every pad has its own rhythm, so the picture never repeats soon
        let cycle = 22_000 + 2_600 * pad as u64;
        let shift = cycle * seat / CREW + 7_000 * pad as u64;
        let (total, u) = (cycle as f32 / 1000.0, ((ms % cycle + shift) % cycle) as f32 / 1000.0);
        // lift: 0 docked, 1 at the top above the pad. join: 0 above the pad, 1 on the orbit
        let lift = smooth((u - rest) / rise) * smooth((total - u) / rise);
        let join = smooth((u - rest - rise) / glide) * smooth((total - rise - u) / glide);
        let (hx, hy) = self.hub_at();
        let dock = 2 * (hy + hub.pads[pad].1) + 1;
        let (px, py) = ((hx + hub.pads[pad].0) as f32, dock as f32);
        let top = py - (4 + hub.h as i32 / 6) as f32;
        let ((cx, cy, rx, high, mast), (up, down)) = (self.orbit(), hub.inner);
        // The left and the right pad of a level share a lane, the seats of a pad do not. The even lanes
        // pass above the mast. The odd ones pass behind the body of the hub, the last one turns over the arms
        let (low, body) = (cy + (down - up) / 2.0, (up + down) / 2.0);
        let lanes = [
            (rx, cy, high),
            (0.85 * rx, low, body),
            (0.7 * rx, cy, 0.4 * high + 0.6 * mast),
            (0.27 * hub.w as f32, low, body),
        ];
        let (rx, cy, ry) = lanes[(pad / 2 + seat as usize * hub.pads.len() / 2) % 4];
        // The orbit starts and ends on the ray through the top of the lift
        let a = ((top - cy) / ry).atan2((px - cx) / rx) - TAU * (u - rest - rise) / (total - rest - 2.0 * rise);
        let (ox, oy) = (cx + rx * a.cos(), cy + ry * a.sin());
        let y = py + (top - py) * lift;
        let (x, y) = (px + (ox - px) * join, y + (oy - y) * join);
        Drone { x, y, depth: a.sin() * join, pad: Some((pad, dock)), near: 1.0 - lift, join }
    }

    /// A drone that never lands: it circles the edge of the field the other way round. Its orbit clears
    /// the mast and is tipped, so that it does not fly head-on into the drones of the widest lane
    fn patrol(&self, i: u32, n: u32, ms: u64) -> Drone {
        let (cx, cy, rx, high, mast) = self.orbit();
        let a = TAU * (phase(ms, 26_000 + 5_000 * i as u64) + 0.4 + i as f32 / n as f32);
        let ry = (high + mast) / 2.0;
        let tip = (high * high - ry * ry).max(0.0).sqrt() * if i.is_multiple_of(2) { 1.0 } else { -1.0 };
        let y = cy + ry * a.sin() + tip * a.cos();
        Drone { x: cx + rx * a.cos(), y, depth: a.sin(), pad: None, near: 0.0, join: 1.0 }
    }

    fn drones(&self, ms: u64) -> Vec<Drone> {
        let hub = self.hub;
        let patrols = 1 + self.w.saturating_sub(hub.w) as u32 / (hub.w as u32 * 2 / 3);
        let shuttles = (0..hub.pads.len()).flat_map(|p| (0..CREW).map(move |s| self.shuttle(p, s, ms)));
        shuttles.chain((0..patrols).map(|i| self.patrol(i, patrols, ms))).collect()
    }
}

fn fg(c: Color) -> Style {
    Style::new().fg(c)
}

/// The block and the style that show the quarters `bits` of a cell in one color and the rest in another.
/// The default color of a terminal can only be a foreground, so for that the block is turned around
fn duo(bits: usize, color: Color, rest: Color) -> (char, Style) {
    match rest {
        _ if bits == 15 || color == rest => ('█', fg(color)),
        Color::Reset => (QUADS[15 - bits], fg(rest).bg(color)),
        _ => (QUADS[bits], fg(color).bg(rest)),
    }
}

/// The screen with the field as clip: nothing is written outside of it
struct Canvas<'a> {
    buf: &'a mut Buffer,
    clip: Rect,
    /// For each cell of the clip, row by row, whether the hub is there and hides what is behind it
    solid: Vec<bool>,
}

impl Canvas<'_> {
    /// The place of a cell in the clip
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let c = self.clip;
        let inside = x >= c.left() as i32 && x < c.right() as i32 && y >= c.top() as i32 && y < c.bottom() as i32;
        inside.then(|| (y as u16 - c.y) as usize * c.width as usize + (x as u16 - c.x) as usize)
    }

    /// A cell of the clip. What is `behind` the hub gets none of the cells of the hub
    fn cell(&mut self, x: i32, y: i32, behind: bool) -> Option<&mut Cell> {
        let i = self.index(x, y)?;
        (!(behind && self.solid[i])).then(|| &mut self.buf[(x as u16, y as u16)])
    }

    fn put(&mut self, x: i32, y: i32, (ch, style): (char, Style)) {
        if let Some(cell) = self.cell(x, y, false) {
            cell.set_char(ch).set_style(style);
        }
    }

    /// Adds a braille dot: x counts half cells, y quarters of a row. It only takes a cell that is free
    /// or has dots already, unless it may go `over` what is there
    fn dot(&mut self, x: i32, y: i32, color: Color, over: bool) {
        let Some(cell) = self.cell(x.div_euclid(2), y.div_euclid(4), !over) else { return };
        let bit = [0x01, 0x02, 0x04, 0x40, 0x08, 0x10, 0x20, 0x80][(x.rem_euclid(2) * 4 + y.rem_euclid(4)) as usize];
        let old = cell.symbol().chars().next().map_or(0, |c| (c as u32).wrapping_sub(0x2800));
        if old < 0x100 || over || cell.symbol() == " " {
            let dots = if old < 0x100 { old | bit } else { bit };
            cell.set_char(char::from_u32(0x2800 + dots).unwrap_or(' ')).set_style(fg(color));
        }
    }
}

/// The drones in three sizes as rows of quarter-cell pixels: the width, the rotors wide and turned,
/// the arms (only the biggest has them) and the belly that sits on a pad
const DRONES: [(i32, [u16; 2], u16, u16); 3] = [
    (8, [0b11100111, 0b01000010], 0, 0b00111100),
    (10, [0b1111001111, 0b0110000110], 0, 0b0011111100),
    (14, [0b11110000001111, 0b01100000000110], 0b01111111111110, 0b00001111110000),
];
/// The block for each set of quarters: 1 upper left, 2 upper right, 4 lower left, 8 lower right
const QUADS: [char; 16] = [' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█'];

fn draw_drone(c: &mut Canvas, at: (i32, i32), d: &Drone, size: usize, i: usize, ms: u64) {
    let (t, behind) = (th(), d.depth < BEHIND);
    // The rotors show their turned shape on every third frame, but not on the pad
    let turned = d.near < 0.95 && (ms / 100 + i as u64).is_multiple_of(3);
    let (w, rotors, arms, belly) = DRONES[size];
    let rotors = rotors[turned as usize];
    let shape = if arms == 0 { [0, rotors, belly] } else { [rotors, arms, belly] };
    // The left and top pixel of the shape: two pixels per cell each way
    let (px, py) = ((2.0 * d.x + 1.0).round() as i32 - w / 2, d.y.round() as i32 - 2);
    // The column of its middle
    let mid = at.0 + (px + w / 2).div_euclid(2);
    // The lift beam between a drone and its pad
    if let (Some((_, dock)), true) = (d.pad, d.join == 0.0) {
        for row in (py + 4).div_euclid(2)..dock.div_euclid(2) {
            c.put(mid, at.1 + row, ('╎', fg(t.working)));
        }
    }
    // Far drones are dim. Near ones blink the light in their middle now and then, if it fills a cell
    let color = if d.depth < -0.3 { t.dim } else { t.working };
    let blink = d.depth >= -0.3 && (px + w / 2).rem_euclid(2) == 1 && phase(ms + 370 * i as u64, 1300) < 0.12;
    for cy in py.div_euclid(2)..=(py + 2).div_euclid(2) {
        for cx in px.div_euclid(2)..=(px + w - 1).div_euclid(2) {
            let quad = |q: i32| {
                let (sx, sy) = (2 * cx + q % 2 - px, 2 * cy + q / 2 - py);
                ((0..w).contains(&sx) && (0..3).contains(&sy) && shape[sy as usize] >> (w - 1 - sx) & 1 == 1) as usize
            };
            let bits = quad(0) | quad(1) << 1 | quad(2) << 2 | quad(3) << 3;
            let (x, y) = (at.0 + cx, at.1 + cy);
            let Some(k) = c.index(x, y).filter(|k| bits != 0 && !(behind && c.solid[*k])) else { continue };
            let (on_hub, cell) = (c.solid[k], &mut c.buf[(x as u16, y as u16)]);
            // The quarters of the cell that the hub fills, more or less. With two colors it is full. A
            // drone that is in the cell does not count: the new one takes the cell, which keeps them apart
            let under = match cell.symbol().chars().next() {
                _ if !on_hub => 0,
                _ if cell.bg != Color::Reset => 15,
                Some('▃'..='▅') => 12,
                Some('▆' | '▇') => 15,
                ch => QUADS.iter().position(|q| Some(*q) == ch).unwrap_or(0),
            };
            let color = if blink && x == mid { t.key } else { color };
            // A cell has two colors, so the drone, the hub and free quarters do not always fit. The drone
            // stays whole: the hub fills the rest of the cell or leaves it, whatever is less wrong
            let (ch, style) = match (under | bits).count_ones() + (under & !bits).count_ones() {
                5.. => duo(bits, color, cell.fg),
                _ => (QUADS[bits], fg(color)),
            };
            cell.set_char(ch).set_style(style);
        }
    }
}

/// One cell of the core, in half rows: an orb that breathes, with a hot middle, and a ring of light that
/// runs out from it and fades
fn core(hub: &Hub, dx: f32, dy: f32, ms: u64) -> (char, Style) {
    let ((_, orb, hot, reach), beat) = (hub.core, (TAU * phase(ms, 2600)).sin());
    let dist = |half: f32| (dx * dx / 4.0 + (dy + half) * (dy + half)).sqrt();
    let (d, orb, ring) = (dist(0.0), orb * (1.0 + 0.1 * beat), orb + 0.7 + (reach - orb - 0.7) * phase(ms, 2100));
    let lit = |half: f32| dist(half) < orb || (reach > 0.0 && (dist(half) - ring).abs() < 0.27);
    let color = match d {
        _ if d < hot * (1.0 + 0.15 * beat) => th().key,
        _ if d < orb + 0.4 || ring < orb + 0.7 + 0.6 * (reach - orb - 0.7) => th().working,
        _ => th().dim,
    };
    (QUADS[3 * lit(-0.25) as usize + 12 * lit(0.25) as usize], fg(color))
}

/// Draws the art. `pads` says for each pad how near its nearest drone is, whether one is on the lift
/// above it and whether one comes or goes
fn draw_hub(c: &mut Canvas, at: (i32, i32), hub: &Hub, pads: &[(f32, bool, bool)], ms: u64) {
    let t = th();
    for (x, y, ch) in hub.cells() {
        // The pad that the lights, the hatch and the arm of this cell belong to
        let near = |p: &usize| (hub.pads[*p].0 - x).abs() + 8 * (hub.pads[*p].1 - y).abs();
        let pad = (0..hub.pads.len()).min_by_key(near).unwrap_or(0);
        let (docked, open, busy) = pads.get(pad).map_or((false, false, false), |p| (p.0 > 0.95, p.1, p.2));
        let off = hub.pads.get(pad).map_or(0, |p| (x - p.0).unsigned_abs() as u64);
        let (dx, dy) = (x as f32 - hub.mid(), y as f32 - hub.core.0);
        // How far light has to run from the core to this cell, and how far it has come
        let (reach, flow) = ((dx.abs() + 2.0 * dy.abs()) as u64, ms / 70);
        // Each window has its own beat and is dark for one of five
        let slot = (ms + (x * 977 + y * 613) as u64 % 2500) / 2500 * 3 + (x * 7 + y * 13) as u64;
        // What a letter looks like most of the time
        let glyph = match ch {
            ' ' => continue,
            'n' | 'w' | 'B' => '▄',
            'u' | 'W' | 'P' => '▀',
            '(' => '▖',
            ')' => '▗',
            'L' | 'H' | 'Q' => '█',
            'b' => '┃',
            _ => ch,
        };
        let cell = match ch {
            'n' | 'u' | '▞' | '▚' => (glyph, fg(t.dim)),
            // The beacon flashes twice, then rests. On the smallest hub it is the tip of the mast
            'B' | 'b' if matches!(ms % 1600 / 160, 0 | 2) => (glyph, fg(t.attention)),
            'B' => (glyph, fg(t.dim)),
            'C' => core(hub, dx, dy, ms),
            // A window in a band: the band on one half of the cell, the light on the other
            'W' | 'w' if slot.is_multiple_of(5) => ('█', fg(t.accent)),
            'W' => duo(3, t.accent, t.key),
            'w' => duo(12, t.accent, t.key),
            // The landing lights run to the middle of the pad, faster when a drone comes or goes
            '(' | ')' | 'L' => {
                let lit = (off + ms / if busy { 120 } else { 450 }).is_multiple_of(3);
                (glyph, fg([t.accent, t.attention, t.ok][if docked { 2 } else { lit as usize }]))
            }
            // The hatch opens for a drone and shows the charger while it is docked
            'H' if docked => duo(12, t.accent, if ms % 900 < 450 { t.working } else { t.ok }),
            'H' if open => ('▄', fg(t.accent)),
            // Light runs through the arms to the pads, more of it while a drone charges
            'P' if (reach + 18 - flow % 18) % if docked { 6 } else { 18 } < 2 => (glyph, fg(t.working)),
            'P' => (glyph, fg(t.dim)),
            // And up the stem to the core
            'Q' if (reach + flow / 3).is_multiple_of(6) => (glyph, fg(t.working)),
            _ => (glyph, fg(t.accent)),
        };
        // The dark of the core stays free, but it hides what is behind the hub like the rest
        if let Some(i) = c.index(x + at.0, y + at.1) {
            c.solid[i] = true;
        }
        if cell.0 != ' ' {
            c.put(x + at.0, y + at.1, cell);
        }
    }
}

/// A scanner ring: an ellipse of braille dots that sways around the mast while a light runs along it
fn draw_ring(c: &mut Canvas, at: (i32, i32), hub: &Hub, n: usize, ms: u64) {
    let t = th();
    let (row, rx) = hub.rings[n];
    // In dots, two per cell across and four down: the half axes and how far the ends tip up and down
    let sway = TAU * phase(ms, 7000 + 2300 * n as u64);
    let (a, flat) = (2.0 * rx, (rx / 4.5).min(1.0));
    let (b, tip) = (flat * (2.7 + 0.8 * sway.cos()), flat * 1.5 * sway.sin());
    let turn = TAU * phase(ms, 5000 + 1900 * n as u64);
    let steps = (10.0 * a) as usize;
    // The back half comes first, so that the front half wins the cells they share
    for k in 0..steps {
        let angle = TAU * (k as f32 + 0.5) / steps as f32;
        let (u, v) = (angle.cos(), -angle.sin());
        let x = (2.0 * hub.mid() + 0.5 + a * u).round() as i32;
        let y = (((4 * row + 4) as f32 - 0.5 + b * v + tip * u).round() as i32).clamp(4 * row, 4 * row + 7);
        // How far behind the head of the scanner this dot is; every second ring turns the other way
        let tail = if n.is_multiple_of(2) { angle + turn } else { -angle - turn }.rem_euclid(TAU);
        let color = match tail {
            _ if tail < 0.5 => t.key,
            _ if tail < 1.7 => t.working,
            _ if v > 0.0 => t.accent,
            _ => t.dim,
        };
        // Only the front half passes in front of the mast
        c.dot(2 * at.0 + x, 4 * at.1 + y, color, v > 0.0);
    }
}

pub fn draw(f: &mut Frame, area: Rect, scene: Scene, t: Duration, prefix: &str) {
    let area = area.intersection(f.area());
    // Small enough to add to without overflow, and it wraps only after thousands of years
    let ms = (t.as_millis() % (1 << 48)) as u64;
    let hub = scene.hub;
    let x0 = area.x + area.width.saturating_sub(scene.w) / 2;
    let y0 = area.y + area.height.saturating_sub(scene.h + TEXT_ROWS) / 2;
    let at = (x0 as i32, y0 as i32);
    let drones = scene.drones(ms);
    let mut pads = vec![(0.0f32, false, false); hub.pads.len()];
    for d in &drones {
        if let Some((p, _)) = d.pad {
            pads[p] = (pads[p].0.max(d.near), pads[p].1 || d.join == 0.0, pads[p].2 || d.join < 1.0);
        }
    }
    let clip = Rect::new(x0, y0, scene.w, scene.h).intersection(area);
    let mut c = Canvas { buf: f.buffer_mut(), clip, solid: vec![false; clip.area() as usize] };
    let hub_at = (at.0 + scene.hub_at().0, at.1 + scene.hub_at().1);
    draw_hub(&mut c, hub_at, hub, &pads, ms);
    // Each flying drone leaves a short trail of dots where it was a moment ago
    for ago in [300, 420, 540, 660] {
        for d in scene.drones(ms.saturating_sub(ago)).iter().filter(|d| d.join > 0.0) {
            let (x, y) = ((2.0 * d.x + 1.0).round() as i32, (2.0 * d.y - 1.0).round() as i32);
            c.dot(2 * at.0 + x, 4 * at.1 + y, th().dim, false);
        }
    }
    // The hub hides the drones behind it, the others fly in front of it and of the rings
    let (back, front): (Vec<_>, Vec<_>) = drones.iter().enumerate().partition(|(_, d)| d.depth < BEHIND);
    for (i, d) in back {
        draw_drone(&mut c, at, d, hub.drone, i, ms);
    }
    for n in 0..hub.rings.len() {
        draw_ring(&mut c, hub_at, hub, n, ms);
    }
    for (i, d) in front {
        draw_drone(&mut c, at, d, hub.drone, i, ms);
    }

    let key = |k: String| Span::styled(k, fg(th().key));
    let text = vec![
        Line::from(""),
        Line::from(Span::styled("roboport", fg(th().project).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![key(format!("{prefix}c")), Span::raw("   start a new thread")]),
        Line::from(vec![key(format!("{prefix}?")), Span::raw("   all keys")]),
    ];
    // As wide as the area allows, but with the same middle as the field
    let side = (x0 - area.x).min(area.right().saturating_sub(x0.saturating_add(scene.w)));
    let rows = Rect::new(x0 - side, y0.saturating_add(scene.h), scene.w + 2 * side, TEXT_ROWS).intersection(area);
    f.render_widget(Paragraph::new(text).centered(), rows);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    /// Draws into `area` of a screen and checks that only that area and only allowed characters are used
    fn render_in(screen: (u16, u16), area: Rect, scene: Option<Scene>, t: Duration) -> String {
        // A mark on every cell that a wipe would take away
        let mark = Modifier::CROSSED_OUT;
        let mut term = Terminal::new(TestBackend::new(screen.0, screen.1)).unwrap();
        term.draw(|f| {
            let screen = f.area();
            f.buffer_mut().set_style(screen, Style::new().add_modifier(mark));
            if let Some(scene) = scene.or(pick(area)) {
                draw(f, area, scene, t, "<c-b>")
            }
        })
        .unwrap();
        let mut out = String::new();
        for (i, cell) in term.backend().buffer().content().iter().enumerate() {
            let (x, y) = ((i % screen.0 as usize) as u16, (i / screen.0 as usize) as u16);
            let ch = cell.symbol().chars().next().unwrap();
            let free = ch == ' ' && cell.bg == Color::Reset && cell.modifier == mark;
            // Free cells stay as they were, in the area too: nothing is wiped and there is no backdrop
            assert!(free || area.contains((x, y).into()) && ch != ' ', "{area:?} at {t:?}: wrote to {x},{y}");
            // ASCII, box drawing and block elements, braille
            let ok =
                ch.is_ascii() || ('\u{2500}'..='\u{259f}').contains(&ch) || ('\u{2800}'..='\u{28ff}').contains(&ch);
            assert!(ok && cell.symbol().chars().count() == 1, "{:?} is not allowed", cell.symbol());
            out.push(ch);
            if x + 1 == screen.0 {
                out.push('\n');
            }
        }
        out
    }

    fn render(w: u16, h: u16, ms: u64) -> String {
        render_in((w, h), Rect::new(0, 0, w, h), None, Duration::from_millis(ms))
    }

    #[test]
    fn hubs_and_colors_are_sound() {
        for hub in HUBS {
            let rows: Vec<&str> = hub.art.lines().skip(1).collect();
            assert_eq!(rows.len() as u16, hub.h);
            assert_eq!(rows.iter().map(|r| r.chars().count()).max().unwrap() as u16, hub.w);
            assert!(!hub.pads.is_empty() && hub.drone < DRONES.len());
            for &(x, y) in hub.pads {
                // A pad is a hatch with a free cell above it, where the drone sits
                assert_eq!(rows[y as usize + 1].chars().nth(x as usize), Some('H'));
                assert_eq!(rows[y as usize].chars().nth(x as usize), Some(' '));
            }
            for &(y, _) in hub.rings {
                // The rows of a ring are free but for the mast
                assert!(rows[y as usize..y as usize + 2].iter().all(|r| ["┃", "B", "b"].contains(&r.trim())));
            }
        }
        // Two colors in a cell work with any theme: the default color cannot be a background
        let (a, b, c) = (Color::Indexed(5), Color::Reset, Color::Rgb(1, 2, 3));
        assert_eq!([duo(3, a, c), duo(3, b, a)], [('▀', fg(a).bg(c)), ('▀', fg(b).bg(a))]);
        assert_eq!([duo(3, a, b), duo(3, b, b)], [('▄', fg(b).bg(a)), ('█', fg(b))]);
    }

    #[test]
    fn picks_by_size() {
        let hub = |w, h| pick(Rect::new(0, 0, w, h)).map(|s| s.hub.w);
        assert_eq!(hub(150, 50), Some(HUGE.w));
        assert_eq!(hub(100, 36), Some(LARGE.w));
        assert_eq!(hub(70, 24), Some(MEDIUM.w));
        assert_eq!((hub(48, 18), hub(47, 18), hub(500, 18)), (Some(SMALL.w), Some(SMALL.w), Some(SMALL.w)));
        assert_eq!((hub(46, 40), hub(80, 17), hub(0, 0)), (None, None, None));
    }

    #[test]
    fn shows_art_and_hints() {
        for (w, h) in [(47, 18), (48, 18), (70, 24), (100, 36), (150, 50)] {
            let hub = pick(Rect::new(0, 0, w, h)).unwrap().hub;
            let walls = hub.cells().filter(|c| c.2 == '█').count();
            for ms in (0..60_000).step_by(700) {
                let s = render(w, h, ms);
                // The hub is there, whatever flies in front of it
                assert!(s.matches('█').count() * 4 > walls * 3, "{s}");
                // The text rows are whole at any time: no drone flies over them
                let lines: Vec<&str> = s.lines().map(str::trim).collect();
                let title = lines.iter().position(|l| *l == "roboport").unwrap_or_else(|| panic!("{s}"));
                assert_eq!(
                    lines[title - 1..title + 4],
                    ["", "roboport", "", "<c-b>c   start a new thread", "<c-b>?   all keys"]
                );
            }
        }
    }

    #[test]
    fn moves_over_time() {
        for (w, h) in [(48, 18), (150, 50)] {
            assert_ne!(render(w, h, 0), render(w, h, 100));
            assert_ne!(render(w, h, 0), render(w, h, 3000));
            // A pure function of the time
            assert_eq!(render(w, h, 7300), render(w, h, 7300));
        }
        // After a month of cycles a drone moves as far in a frame as on the first day: no step is lost
        let scene = pick(Rect::new(0, 0, 100, 36)).unwrap();
        let step = |ms: u64| scene.drones(ms + 100)[0].x - scene.drones(ms)[0].x;
        assert!(step(8_000).abs() > 0.05 && step(8_000) == step(22_000 * 120_000 + 8_000));
    }

    #[test]
    fn drones_stay_in_the_field() {
        // The smallest field of each hub, the usual ones and a wide one
        let small = HUBS.map(|h| (h.w + 2 * (5 + h.w / 9), h.h + 2 * (2 + h.h / 15) + TEXT_ROWS));
        for (w, h) in small.into_iter().chain([(48, 18), (70, 24), (100, 36), (101, 37), (150, 50), (400, 90)]) {
            let scene = pick(Rect::new(0, 0, w, h)).unwrap();
            let (wide, mut back, mut front, mut docked) = (DRONES[scene.hub.drone].0, 0, 0, 0);
            for ms in (0..120_000).step_by(100) {
                for d in scene.drones(ms) {
                    // The pixels of its shape, as draw_drone places them
                    let (px, py) = ((2.0 * d.x + 1.0).round() as i32 - wide / 2, d.y.round() as i32 - 2);
                    let inside = px >= 0 && px + wide <= 2 * scene.w as i32 && py >= 0 && py + 3 <= 2 * scene.h as i32;
                    assert!(inside, "{w}x{h} at {ms}: a drone at {px},{py} leaves the field");
                    back += (d.depth < -0.5) as u32;
                    front += (d.depth > 0.5) as u32;
                    docked += (d.near == 1.0) as u32;
                }
            }
            assert!(back > 500 && front > 500 && docked > 500, "{w}x{h}: {back} {front} {docked}");
        }
    }

    #[test]
    fn never_draws_outside_the_area() {
        let times = [0, 1, 4_650, 61_234, 86_400_000 * 30, u64::MAX / 1000].map(Duration::from_millis);
        let sizes = [(0, 0), (1, 1), (3, 200), (200, 3), (47, 18), (48, 18), (57, 23), (70, 24), (100, 36), (150, 50)];
        // A scene that was picked for another area must be safe too
        let scenes = [None, pick(Rect::new(0, 0, 150, 50)), pick(Rect::new(0, 0, 48, 18))];
        for t in times.into_iter().chain([Duration::MAX]) {
            for ((w, h), (x, y)) in sizes.into_iter().flat_map(|s| [(s, (0, 0)), (s, (7, 5))]) {
                for scene in scenes {
                    render_in((w + x + 4, h + y + 3), Rect::new(x, y, w, h), scene, t);
                }
            }
            render_in((500, 200), Rect::new(0, 0, 500, 200), None, t);
            // An area that is bigger than the screen
            render_in((60, 20), Rect::new(10, 2, 300, 100), None, t);
        }
        // Every size up to a big screen, each at its own time
        for (w, h) in (0..=220).step_by(3).flat_map(|w| (0..=80).step_by(3).map(move |h| (w, h))) {
            let t = Duration::from_millis(w as u64 * 7_919 + h as u64 * 104_729);
            render_in((w + 2, h + 2), Rect::new(1, 1, w, h), None, t);
        }
    }
}
