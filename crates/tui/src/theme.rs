//! Moonlight's colours, for a terminal. The values are those of `design/moonlight/tokens.css`,
//! written as it writes them, one pair to a token; see-through ones are laid on the paper here,
//! since a cell can't be see-through.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    pub paper: Color,
    pub raised: Color,
    pub sunk: Color,
    pub ink: Color,
    pub soft: Color,
    pub faint: Color,
    pub line: Color,
    pub line_strong: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub select: Color,
    pub glow: Color,
    /// Lamp, moss, rain, petal.
    pub marks: [Color; 4],
    pub danger: Color,
    pub ok: Color,
    pub hover: Color,
    pub press: Color,
    /// A book's title on its cloth. The same by day and night.
    pub foil: Color,
}

pub const MARKS: [&str; 4] = ["lamp", "moss", "rain", "petal"];

impl Theme {
    pub fn day() -> Self {
        let paper = oklch(0.972, 0.0025, 250.0);
        let ink = oklch(0.265, 0.014, 245.0);
        let shade = oklch(0.36, 0.030, 245.0);
        Self {
            dark: false,
            paper: solid(paper),
            raised: solid(oklch(0.998, 0.001, 250.0)),
            sunk: solid(oklch(0.943, 0.004, 250.0)),
            ink: solid(ink),
            soft: solid(oklch(0.445, 0.013, 240.0)),
            faint: solid(oklch(0.515, 0.012, 240.0)),
            line: solid(over(ink, 0.11, paper)),
            line_strong: solid(over(ink, 0.30, paper)),
            accent: solid(oklch(0.520, 0.112, 75.0)),
            accent_ink: solid(oklch(0.995, 0.004, 90.0)),
            select: solid(oklch(0.895, 0.075, 88.0)),
            glow: solid(over(oklch(0.800, 0.130, 86.0), 0.20, paper)),
            marks: [
                solid(oklch(0.915, 0.078, 92.0)),
                solid(oklch(0.915, 0.052, 148.0)),
                solid(oklch(0.915, 0.038, 232.0)),
                solid(oklch(0.912, 0.042, 20.0)),
            ],
            danger: solid(oklch(0.500, 0.140, 25.0)),
            ok: solid(oklch(0.470, 0.080, 152.0)),
            hover: solid(over(shade, 0.055, paper)),
            press: solid(over(shade, 0.095, paper)),
            foil: solid(oklch(0.900, 0.045, 88.0)),
        }
    }

    pub fn night() -> Self {
        let paper = oklch(0.210, 0.009, 255.0);
        let ink = oklch(0.882, 0.014, 85.0);
        let light = oklch(0.90, 0.020, 85.0);
        Self {
            dark: true,
            paper: solid(paper),
            raised: solid(oklch(0.264, 0.011, 255.0)),
            sunk: solid(oklch(0.177, 0.008, 255.0)),
            ink: solid(ink),
            soft: solid(oklch(0.745, 0.012, 85.0)),
            faint: solid(oklch(0.668, 0.012, 100.0)),
            line: solid(over(ink, 0.11, paper)),
            line_strong: solid(over(ink, 0.34, paper)),
            accent: solid(oklch(0.815, 0.112, 84.0)),
            accent_ink: solid(oklch(0.235, 0.030, 75.0)),
            select: solid(oklch(0.430, 0.072, 84.0)),
            glow: solid(over(oklch(0.815, 0.112, 84.0), 0.17, paper)),
            marks: [
                solid(oklch(0.405, 0.062, 84.0)),
                solid(oklch(0.392, 0.045, 152.0)),
                solid(oklch(0.398, 0.045, 236.0)),
                solid(oklch(0.398, 0.052, 18.0)),
            ],
            danger: solid(oklch(0.760, 0.100, 25.0)),
            ok: solid(oklch(0.775, 0.080, 152.0)),
            hover: solid(over(light, 0.060, paper)),
            press: solid(over(light, 0.105, paper)),
            foil: solid(oklch(0.900, 0.045, 88.0)),
        }
    }

    pub fn of(dark: bool) -> Self {
        if dark { Self::night() } else { Self::day() }
    }

    /// The ink a highlight's name stands for. A name from a newer Luce is lamp.
    pub fn mark(&self, name: &str) -> Color {
        self.marks[MARKS.iter().position(|mark| *mark == name).unwrap_or(0)]
    }

    /// The token a colour is, for the tests' pictures of the screen.
    #[cfg(test)]
    pub fn name_of(&self, color: Color) -> Option<&'static str> {
        [
            ("paper", self.paper),
            ("raised", self.raised),
            ("sunk", self.sunk),
            ("ink", self.ink),
            ("soft", self.soft),
            ("faint", self.faint),
            ("line", self.line),
            ("line-strong", self.line_strong),
            ("accent", self.accent),
            ("accent-ink", self.accent_ink),
            ("select", self.select),
            ("glow", self.glow),
            ("mark-1", self.marks[0]),
            ("mark-2", self.marks[1]),
            ("mark-3", self.marks[2]),
            ("mark-4", self.marks[3]),
            ("danger", self.danger),
            ("ok", self.ok),
            ("hover", self.hover),
            ("press", self.press),
            ("foil", self.foil),
        ]
        .into_iter()
        .find_map(|(name, token)| (token == color).then_some(name))
    }
}

/// CSS `oklch(l c h)` as sRGB, 0 to 1.
pub fn oklch(l: f32, c: f32, h: f32) -> [f32; 3] {
    let (sin, cos) = h.to_radians().sin_cos();
    let (a, b) = (c * cos, c * sin);
    let long = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let medium = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let short = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * long - 3.307_711_6 * medium + 0.230_969_94 * short,
        -1.268_438 * long + 2.609_757_4 * medium - 0.341_319_4 * short,
        -0.004_196_086 * long - 0.703_418_6 * medium + 1.707_614_7 * short,
    ]
    .map(|linear| {
        let linear = linear.clamp(0.0, 1.0);
        if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    })
}

/// `top` at `alpha`, laid on `under`, as a browser does it.
pub fn over(top: [f32; 3], alpha: f32, under: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|at| top[at] * alpha + under[at] * (1.0 - alpha))
}

pub fn solid(rgb: [f32; 3]) -> Color {
    let [r, g, b] = rgb.map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8);
    Color::Rgb(r, g, b)
}

pub fn parts(color: Color) -> [f32; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b].map(|part| f32::from(part) / 255.0),
        _ => [0.5; 3],
    }
}

pub fn mix(top: Color, alpha: f32, under: Color) -> Color {
    solid(over(parts(top), alpha, parts(under)))
}

/// For a terminal without 24-bit colour: every colour becomes the nearest of the fixed 256.
pub fn to_256(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        // A Kitty picture's cell: its colour is the picture's number.
        if cell.symbol().contains('\u{10EEEE}') {
            continue;
        }
        cell.fg = nearest(cell.fg);
        cell.bg = nearest(cell.bg);
        cell.underline_color = nearest(cell.underline_color);
    }
}

fn nearest(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const STEPS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let want = [i32::from(r), i32::from(g), i32::from(b)];
    let far = |have: [i32; 3]| (0..3).map(|at| (have[at] - want[at]).pow(2)).sum::<i32>();
    let step = want.map(|part| {
        (0..6)
            .min_by_key(|at| (STEPS[*at] - part).abs())
            .unwrap_or(0)
    });
    let cube = step.map(|at| STEPS[at]);
    let level = ((want.iter().sum::<i32>() / 3 - 8).max(0) + 5) / 10;
    let level = level.min(23);
    if far([8 + level * 10; 3]) < far(cube) {
        Color::Indexed(232 + level as u8)
    } else {
        Color::Indexed((16 + step[0] * 36 + step[1] * 6 + step[2]) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_matches_a_browser() {
        // Read off Chromium's own conversion of the CSS colours.
        assert_eq!(solid(oklch(1.0, 0.0, 0.0)), Color::Rgb(255, 255, 255));
        assert_eq!(solid(oklch(0.0, 0.0, 0.0)), Color::Rgb(0, 0, 0));
        // sRGB red is oklch(.628 .2577 29.23).
        let Color::Rgb(r, g, b) = solid(oklch(0.628, 0.2577, 29.23)) else {
            panic!()
        };
        assert!(r >= 254 && g <= 2 && b <= 2, "{r} {g} {b}");
    }

    #[test]
    fn words_stand_out_on_every_surface() {
        let light = |color| {
            let [r, g, b] = parts(color).map(|part: f32| {
                if part <= 0.04045 {
                    part / 12.92
                } else {
                    ((part + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let contrast = |a, b| {
            let (a, b) = (light(a), light(b));
            (f32::max(a, b) + 0.05) / (f32::min(a, b) + 0.05)
        };
        for theme in [Theme::day(), Theme::night()] {
            for under in [theme.paper, theme.raised, theme.sunk] {
                assert!(contrast(theme.ink, under) >= 7.0);
                assert!(contrast(theme.soft, under) >= 4.5);
                assert!(contrast(theme.faint, under) >= 4.5);
                assert!(contrast(theme.accent, under) >= 4.5);
            }
            for under in theme.marks.into_iter().chain([theme.select, theme.glow]) {
                assert!(contrast(theme.ink, under) >= 4.5);
            }
        }
    }

    #[test]
    fn fixed_colours_stay_near() {
        assert_eq!(nearest(Color::Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(nearest(Color::Rgb(0, 0, 0)), Color::Indexed(16));
        assert_eq!(nearest(Color::Rgb(128, 128, 128)), Color::Indexed(244));
        assert_eq!(nearest(Color::Reset), Color::Reset);
    }
}
