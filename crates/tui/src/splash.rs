//! The start screen: a roboport with drones flying around it

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme::th;

/// Rows below the art: blank, title, blank, two key hints
const TEXT_ROWS: u16 = 5;
/// Free cells around the art for the drones
const PAD_X: u16 = 7;
const PAD_Y: u16 = 2;

pub struct Art {
    rows: &'static [&'static str],
    w: u16,
}

impl Art {
    fn h(&self) -> u16 {
        self.rows.len() as u16
    }

    /// Size of the area the drones fly in
    fn field(&self) -> (u16, u16) {
        (self.w + 2 * PAD_X, self.h() + 2 * PAD_Y)
    }
}

const SMALL: Art = Art {
    rows: &[r#"      .---.      "#, r#"  |  / (o) \  |  "#, r#" -+-|  ---  |-+- "#, r#"  |_|=======|_|  "#],
    w: 17,
};

/// One drone: share of the field radii, speed in turns per second, start phase
struct Orbit {
    fx: f32,
    fy: f32,
    speed: f32,
    phase: f32,
}

const ORBITS: [Orbit; 4] = [
    Orbit { fx: 1.0, fy: 1.0, speed: 0.12, phase: 0.0 },
    Orbit { fx: 1.0, fy: 1.0, speed: 0.12, phase: 0.5 },
    Orbit { fx: 0.65, fy: 0.65, speed: -0.2, phase: 0.25 },
    Orbit { fx: 0.65, fy: 0.65, speed: -0.2, phase: 0.75 },
];

/// The biggest art that fits in the area
pub fn pick(area: Rect) -> Option<&'static Art> {
    [&SMALL].into_iter().find(|a| {
        let (w, h) = a.field();
        area.width >= w && area.height >= h + TEXT_ROWS
    })
}

/// The center cell of each drone, relative to the field, at a time
fn drones(art: &Art, t: Duration) -> Vec<(u16, u16)> {
    let (w, h) = art.field();
    let secs = t.as_secs_f32();
    // Keep the 3 wide drone inside the field
    let (cx, cy) = (w as f32 / 2.0, (h - 1) as f32 / 2.0);
    let (rx, ry) = (cx - 2.0, cy);
    ORBITS
        .iter()
        .map(|o| {
            let a = (o.phase + o.speed * secs) * std::f32::consts::TAU;
            let x = (cx + o.fx * rx * a.cos()).round().clamp(1.0, (w - 2) as f32);
            let y = (cy + o.fy * ry * a.sin()).round().clamp(0.0, (h - 2) as f32);
            (x as u16, y as u16)
        })
        .collect()
}

pub fn draw(f: &mut Frame, area: Rect, art: &Art, t: Duration, prefix: &str) {
    let (fw, fh) = art.field();
    let origin_x = area.x + (area.width - fw) / 2;
    let origin_y = area.y + area.height.saturating_sub(fh + TEXT_ROWS) / 3;
    let buf = f.buffer_mut();

    // Drones first: the tower hides what flies behind it
    for (x, y) in drones(art, t) {
        buf.set_string(origin_x + x - 1, origin_y + y, "=o=", Style::new().fg(th().working));
    }
    let tower_style = Style::new().fg(th().accent);
    let (tx, ty) = (origin_x + PAD_X, origin_y + PAD_Y);
    for (row, line) in art.rows.iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            if ch != ' ' {
                buf[(tx + col as u16, ty + row as u16)].set_char(ch).set_style(tower_style);
            }
        }
    }

    let key = |k: String| Span::styled(k, Style::new().fg(th().accent));
    let text = vec![
        Line::from(""),
        Line::from(Span::styled("roboport", Style::new().fg(th().accent).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![key(format!("{prefix} c")), Span::raw("   start a new session")]),
        Line::from(vec![key(format!("{prefix} ?")), Span::raw("   all keys")]),
    ];
    let r = Rect::new(origin_x, origin_y + fh, fw, TEXT_ROWS);
    f.render_widget(Paragraph::new(text).centered(), r);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn render(w: u16, h: u16, t: Duration) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let art = pick(f.area()).unwrap();
            draw(f, f.area(), art, t, "ctrl+b")
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect()
    }

    #[test]
    fn art_rows_have_one_width() {
        for row in SMALL.rows {
            assert_eq!(row.chars().count() as u16, SMALL.w, "{row}");
        }
    }

    #[test]
    fn picks_by_size() {
        assert_eq!(pick(Rect::new(0, 0, 80, 40)).unwrap().w, SMALL.w);
        assert!(pick(Rect::new(0, 0, 20, 40)).is_none());
        assert!(pick(Rect::new(0, 0, 80, 8)).is_none());
    }

    #[test]
    fn shows_art_and_hints() {
        let s = render(60, 24, Duration::ZERO);
        assert!(s.contains("|_|=======|_|"), "{s}");
        assert!(s.contains("roboport"));
        assert!(s.contains("ctrl+b c   start a new session"));
        assert!(s.contains("=o="));
    }

    #[test]
    fn drones_move() {
        assert_ne!(drones(&SMALL, Duration::ZERO), drones(&SMALL, Duration::from_secs(3)));
        assert_ne!(render(60, 24, Duration::ZERO), render(60, 24, Duration::from_secs(3)));
    }

    #[test]
    fn drones_stay_inside() {
        let (w, h) = SMALL.field();
        for ms in (0..60_000).step_by(100) {
            for (x, y) in drones(&SMALL, Duration::from_millis(ms)) {
                assert!((1..w - 1).contains(&x) && y + 1 < h);
            }
        }
    }
}
