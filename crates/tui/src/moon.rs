//! The moon. Drawn, not typed: two dots to a cell, softened at the edge. Shown only while
//! something loads and when a book is finished.

use image::{Rgb, RgbImage};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::pictures::Key;
use crate::stage::Stage;
use crate::theme::{Theme, mix, solid};

/// Craters: where, how wide, how deep, on a moon one across.
const CRATERS: [(f32, f32, f32, f32); 6] = [
    (-0.30, -0.28, 0.26, 0.16),
    (0.28, -0.05, 0.18, 0.13),
    (-0.10, 0.36, 0.22, 0.14),
    (0.42, 0.40, 0.12, 0.10),
    (0.16, -0.52, 0.12, 0.09),
    (-0.58, 0.18, 0.12, 0.08),
];

/// How bright it is at a moment, 0 to 1: it breathes, once in about four seconds.
pub fn breath(ms: u128) -> f32 {
    let turn = (ms % 4000) as f32 / 4000.0 * std::f32::consts::TAU;
    0.72 - 0.28 * turn.cos()
}

/// The light of one point of the moon, 1 as bright as it gets. Nothing beyond its edge.
fn shade(x: f32, y: f32) -> Option<f32> {
    let far = (x * x + y * y).sqrt();
    if far > 0.97 {
        return None;
    }
    // Lit from above and a little to the left, as everything in the room is.
    let mut bright = 1.0 - 0.16 * (far * far) - 0.10 * (y + x * 0.4).max(0.0);
    for (cx, cy, wide, deep) in CRATERS {
        let near = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / wide;
        if near < 1.0 {
            bright -= deep * (1.0 - near * near);
        }
    }
    Some(bright)
}

/// One dot of a moon `wide` by `high` dots, softened at the edge.
fn dot(theme: &Theme, (x, y): (u32, u32), (wide, high): (u32, u32), light: f32) -> Color {
    let face = if theme.dark {
        theme.foil
    } else {
        mix(theme.accent, 0.45, theme.paper)
    };
    let at = |x: u32, part: f32, of: u32| (x as f32 + part) / of as f32 * 2.0 - 1.0;
    let seen = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
        .map(|(dx, dy)| shade(at(x, dx, wide), at(y, dy, high)));
    let on = seen.iter().flatten().count() as f32;
    if on == 0.0 {
        return theme.paper;
    }
    let bright = seen.iter().flatten().sum::<f32>() / on;
    mix(
        mix(face, bright, solid([0.0; 3])),
        on / 4.0 * light,
        theme.paper,
    )
}

fn place(area: Rect) -> Rect {
    let rows = area.height.min(area.width / 2);
    crate::stage::middle(area, rows * 2, rows)
}

/// Draws the moon `area.height` lines tall and twice as wide, in the middle of the area.
pub fn draw(stage: &mut Stage, area: Rect, light: f32) {
    let theme = stage.theme;
    let area = place(area);
    let size = (u32::from(area.width), u32::from(area.height) * 2);
    for row in 0..area.height {
        for col in 0..area.width {
            let part = |y: u16| dot(&theme, (col.into(), (row * 2 + y).into()), size, light);
            stage.put(
                area.x + col,
                area.y + row,
                "▀",
                1,
                Style::new().fg(part(0)).bg(part(1)),
            );
        }
    }
}

/// The full moon, as a true picture where the terminal can show one.
pub fn full(stage: &mut Stage, area: Rect) {
    draw(stage, area, 1.0);
    let area = place(area);
    let file = if stage.theme.dark { NIGHT } else { DAY };
    stage.pictures.push((
        area,
        0,
        Key {
            item: String::new(),
            file: file.into(),
            cols: area.width,
            rows: area.height,
            fill: false,
        },
        stage.over.len(),
    ));
}

const NIGHT: &str = "moon by night";
const DAY: &str = "moon by day";

/// The picture [`full`] asks for, `area` pixels big.
pub fn picture(file: &str, area: (u32, u32)) -> RgbImage {
    let theme = Theme::of(file == NIGHT);
    let size = area.0.min(area.1).max(1);
    let (left, top) = (
        (area.0 - size.min(area.0)) / 2,
        (area.1 - size.min(area.1)) / 2,
    );
    RgbImage::from_fn(area.0.max(1), area.1.max(1), |x, y| {
        let inside = x >= left && y >= top && x < left + size && y < top + size;
        let color = if inside {
            dot(&theme, (x - left, y - top), (size, size), 1.0)
        } else {
            theme.paper
        };
        match color {
            Color::Rgb(r, g, b) => Rgb([r, g, b]),
            _ => Rgb([0, 0, 0]),
        }
    })
}
