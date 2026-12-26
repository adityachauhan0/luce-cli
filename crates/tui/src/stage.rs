//! What a screen draws on: the cells, and with them what a click there does, which pictures
//! stand where, and what lies over them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;

use crate::keys::Act;
use crate::pictures::Key;
use crate::text;
use crate::theme::Theme;

pub struct Hot {
    pub area: Rect,
    pub act: Act,
}

pub struct Stage<'a> {
    pub buf: &'a mut Buffer,
    pub theme: Theme,
    pub mouse: Option<(u16, u16)>,
    pub hots: Vec<Hot>,
    /// Where each shows, how many of its rows are above that, and what lay over it by then.
    pub pictures: Vec<(Rect, u16, Key, usize)>,
    /// Sheets and trays: a picture under one isn't drawn, as some terminals can't lay text on it.
    pub over: Vec<Rect>,
    /// Where the terminal's own caret goes. An input method opens beside it.
    pub caret: Option<(u16, u16)>,
}

pub fn ink(color: Color) -> Style {
    Style::new().fg(color)
}

pub fn strong(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

pub fn italic(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::ITALIC)
}

pub fn rect(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A box in the middle of another.
pub fn middle(area: Rect, width: u16, height: u16) -> Rect {
    let (width, height) = (width.min(area.width), height.min(area.height));
    rect(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

impl Stage<'_> {
    pub fn area(&self) -> Rect {
        self.buf.area
    }

    /// Writes one line, cut with an ellipsis at `room`. Gives where it ended.
    pub fn text(&mut self, x: u16, y: u16, words: &str, style: Style, room: u16) -> u16 {
        let room = room.min(self.buf.area.right().saturating_sub(x));
        if y >= self.buf.area.bottom() || room == 0 {
            return x;
        }
        let mut at = x;
        for cluster in text::cut(words, room).graphemes(true) {
            let width = text::width_of(cluster);
            if width == 0 {
                continue;
            }
            self.put(at, y, cluster, width, style);
            at += width;
        }
        at
    }

    /// Writes one line ending at `right`.
    pub fn text_right(&mut self, right: u16, y: u16, words: &str, style: Style, room: u16) -> u16 {
        let words = text::cut(words, room);
        let x = right.saturating_sub(text::width(&words));
        self.text(x, y, &words, style, room);
        x
    }

    pub fn text_middle(&mut self, area: Rect, y: u16, words: &str, style: Style) {
        let words = text::cut(words, area.width);
        let x = area.x + (area.width - text::width(&words)) / 2;
        self.text(x, y, &words, style, area.width);
    }

    /// Writes words on as many lines as they need, up to `rows`. Gives how many it took.
    pub fn paragraph(&mut self, area: Rect, words: &str, style: Style) -> u16 {
        let lines = text::wrap(words, area.width, area.width);
        let rows = usize::from(area.height);
        for (row, line) in lines.iter().take(rows).enumerate() {
            let last = row + 1 == rows && lines.len() > rows;
            let line = words[line.clone()].trim_end();
            let line = if last {
                format!(
                    "{}…",
                    text::cut(line, area.width.saturating_sub(1)).trim_end_matches('…')
                )
            } else {
                line.into()
            };
            self.text(area.x, area.y + row as u16, &line, style, area.width);
        }
        lines.len().min(rows) as u16
    }

    /// Sets one cluster, whatever it is.
    pub fn put(&mut self, x: u16, y: u16, cluster: &str, width: u16, style: Style) {
        let symbol = if cluster == "\t" || cluster.starts_with(char::is_control) {
            " "
        } else {
            cluster
        };
        if x + width > self.buf.area.right() {
            return;
        }
        if let Some(cell) = self.buf.cell_mut((x, y)) {
            cell.set_symbol(symbol).set_style(style);
        }
        for more in 1..width {
            if let Some(cell) = self.buf.cell_mut((x + more, y)) {
                cell.set_symbol(if cluster == "\t" { " " } else { "" })
                    .set_style(style);
            }
        }
    }

    pub fn fill(&mut self, area: Rect, color: Color) {
        let area = area.intersection(self.buf.area);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(cell) = self.buf.cell_mut((x, y)) {
                    cell.reset();
                    cell.set_symbol(" ").set_fg(self.theme.ink).set_bg(color);
                }
            }
        }
    }

    /// Colours what is there without touching the words.
    pub fn wash(&mut self, area: Rect, color: Color) {
        self.buf
            .set_style(area.intersection(self.buf.area), Style::new().bg(color));
    }

    /// Something standing on the paper: half a cell of room above and below, corners rounded as
    /// far as a cell can. Gives the room inside.
    pub fn sheet(&mut self, area: Rect) -> Rect {
        let area = area.intersection(self.buf.area);
        self.over.push(area);
        let (paper, raised) = (self.theme.paper, self.theme.raised);
        if area.height < 3 || area.width < 6 {
            self.fill(area, raised);
            return area;
        }
        self.fill(area, raised);
        let edge = ink(raised).bg(paper);
        for (y, left, across, right) in
            [(area.y, "▗", "▄", "▖"), (area.bottom() - 1, "▝", "▀", "▘")]
        {
            self.put(area.x, y, left, 1, edge);
            for x in area.x + 1..area.right() - 1 {
                self.put(x, y, across, 1, edge);
            }
            self.put(area.right() - 1, y, right, 1, edge);
        }
        rect(area.x + 2, area.y + 1, area.width - 4, area.height - 2)
    }

    /// One line in a well: a field, a piece of code.
    pub fn well(&mut self, area: Rect) {
        self.fill(area, self.theme.sunk);
    }

    /// Makes a place answer a click. True while the pointer is on it.
    pub fn hot(&mut self, area: Rect, act: Act) -> bool {
        let on = self.under(area);
        self.hots.push(Hot { area, act });
        on
    }

    pub fn under(&self, area: Rect) -> bool {
        self.mouse
            .is_some_and(|(x, y)| area.contains((x, y).into()))
    }

    /// A tray: words you can press, on one raised line. `None` for plain words.
    pub fn tray(&mut self, x: u16, y: u16, words: &[(&str, Option<Act>)]) -> u16 {
        let raised = self.theme.raised;
        let wide: u16 = words.iter().map(|(word, _)| text::width(word) + 2).sum();
        self.over.push(rect(x, y, wide + 2, 1));
        self.put(x, y, "▐", 1, ink(raised).bg(self.theme.paper));
        let mut at = x + 1;
        for (word, act) in words {
            let area = rect(at, y, text::width(word) + 2, 1);
            self.fill(area, raised);
            let style = match act {
                Some(act) => {
                    if self.hot(area, act.clone()) {
                        self.fill(area, self.theme.press);
                    }
                    ink(self.theme.ink)
                }
                None => ink(self.theme.soft),
            };
            self.text(at + 1, y, word, style, area.width);
            at = area.right();
        }
        self.put(at, y, "▌", 1, ink(raised).bg(self.theme.paper));
        at + 1
    }

    /// How wide a tray of these words is.
    pub fn tray_width(words: &[(&str, Option<Act>)]) -> u16 {
        words
            .iter()
            .map(|(word, _)| text::width(word) + 2)
            .sum::<u16>()
            + 2
    }

    /// The line showing how far along something is.
    pub fn groove(&mut self, area: Rect, share: f64) {
        let theme = self.theme;
        let at = (f64::from(area.width.saturating_sub(1)) * share.clamp(0.0, 1.0)).round() as u16;
        for x in 0..area.width {
            let color = if x < at {
                theme.accent
            } else {
                theme.line_strong
            };
            self.put(area.x + x, area.y, "─", 1, ink(color));
        }
        self.put(
            area.x + at.min(area.width.saturating_sub(1)),
            area.y,
            "●",
            1,
            ink(theme.accent),
        );
    }
}
