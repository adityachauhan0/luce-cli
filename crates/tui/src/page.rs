//! Drawing set lines on paper, for the reader and the writer alike.

use std::ops::Range;

use ratatui::style::{Color, Modifier, Style};

use crate::flow::{Flow, Look, Tone, face};
use crate::pictures::Key;
use crate::stage::{Stage, ink, rect};
use crate::text;

/// A place in the text: a block's place on the page, and bytes into it.
pub type Pos = (usize, usize);

/// Colour behind some words. Later ones lie over earlier ones.
pub struct Wash {
    pub from: Pos,
    pub to: Pos,
    pub color: Color,
    pub underline: bool,
}

/// Draws `lines` from the top of a column at `x`, `y`.
pub fn draw(
    stage: &mut Stage,
    flow: &Flow,
    lines: Range<usize>,
    (x, y): (u16, u16),
    width: u16,
    washes: &[Wash],
    item: &str,
) {
    let theme = stage.theme;
    for nth in flow.on_rows(lines.clone()) {
        let line = &flow.lines[nth];
        let y = y + (line.row - lines.start) as u16;
        // A block chosen whole that has no letters to show it.
        if matches!(
            line.look,
            Look::Formula | Look::Break | Look::Picture { .. }
        ) {
            let (from, to) = ((line.block, 0), (line.block, usize::MAX));
            for wash in washes.iter().filter(|wash| !wash.underline) {
                if wash.from <= from && (wash.to >= to || wash.to.0 > line.block) {
                    let (left, wide) = line.column;
                    stage.wash(rect(x + left, y, wide, 1), wash.color);
                }
            }
        }
        match &line.look {
            Look::Well | Look::Callout => {
                let back = if line.look == Look::Well {
                    theme.sunk
                } else {
                    theme.glow
                };
                // Around the sign before a card's name too.
                let sign = line.signs.iter().map(|sign| sign.x).min();
                let left = line
                    .x
                    .min(first_x(flow, nth))
                    .min(sign.unwrap_or(line.x))
                    .saturating_sub(2);
                let right = (line.column.0 + line.column.1).min(width);
                stage.fill(rect(x + left, y, right.saturating_sub(left), 1), back);
            }
            Look::Hairline => {
                for at in 0..width {
                    stage.put(x + at, y, "─", 1, ink(theme.line));
                }
            }
            Look::Break => {
                let (left, room) = line.column;
                let wide = 7.min(room);
                for at in 0..wide {
                    stage.put(
                        x + left + (room - wide) / 2 + at,
                        y,
                        "─",
                        1,
                        ink(theme.line_strong),
                    );
                }
            }
            Look::Picture {
                file,
                alt,
                row,
                rows,
                cols,
            } => {
                let area = rect(x + line.x, y, *cols, 1);
                stage.fill(area, theme.sunk);
                if *row == rows / 2 {
                    stage.text_middle(
                        rect(area.x + 1, y, cols.saturating_sub(2), 1),
                        y,
                        alt,
                        ink(theme.faint),
                    );
                }
                // Once, from the first of its rows that shows.
                if *row == 0 || line.row == lines.start {
                    let key = Key {
                        item: item.into(),
                        file: file.clone(),
                        cols: *cols,
                        rows: *rows,
                        fill: false,
                    };
                    let shows = (rows - row).min((lines.end - line.row) as u16);
                    stage.pictures.push((
                        rect(area.x, y, *cols, shows),
                        *row,
                        key,
                        stage.over.len(),
                    ));
                }
            }
            _ => {}
        }
        for sign in &line.signs {
            let color = match sign.tone {
                Tone::Accent => theme.accent,
                Tone::Faint => theme.faint,
                Tone::Soft => theme.soft,
                Tone::Ink => theme.ink,
                Tone::Line => theme.line_strong,
            };
            stage.text(
                x + sign.x,
                y,
                &sign.text,
                ink(color),
                text::width(&sign.text),
            );
        }
        for letter in &line.letters {
            let mut style = look(&line.look, letter.face, stage);
            if letter.end > letter.at {
                let at = (line.block, letter.at as usize);
                for wash in washes.iter().filter(|wash| wash.from <= at && at < wash.to) {
                    if wash.underline {
                        style = style.fg(wash.color).add_modifier(Modifier::UNDERLINED);
                    } else {
                        style = style.bg(wash.color);
                    }
                }
            }
            stage.put(
                x + letter.x,
                y,
                flow.symbol(line, letter),
                u16::from(letter.width),
                style,
            );
        }
    }
}

/// Where the block's first line stands, so a well is one box however its lines are set.
fn first_x(flow: &Flow, nth: usize) -> u16 {
    let block = flow.lines[nth].block;
    flow.lines[..=nth]
        .iter()
        .rev()
        .take_while(|line| line.block == block)
        .map(|line| line.x)
        .min()
        .unwrap_or(0)
}

fn look(look: &Look, letter: u16, stage: &Stage) -> Style {
    let theme = stage.theme;
    let mut style = match look {
        Look::Title | Look::Heading(1 | 2) | Look::Head => {
            Style::new().fg(theme.ink).add_modifier(Modifier::BOLD)
        }
        Look::Heading(_) => Style::new().fg(theme.soft).add_modifier(Modifier::BOLD),
        Look::Quote => Style::new().fg(theme.ink).add_modifier(Modifier::ITALIC),
        Look::Caption | Look::Under | Look::Tab => Style::new().fg(theme.soft),
        _ => Style::new().fg(theme.ink),
    };
    if letter & face::ADDED != 0 {
        style = style.fg(theme.faint);
    }
    if letter & face::BOLD != 0 {
        style = style.add_modifier(Modifier::BOLD);
    }
    if letter & face::ITALIC != 0 {
        // Said with stress inside words already leaning, it stands up again.
        style = if *look == Look::Quote {
            style.remove_modifier(Modifier::ITALIC)
        } else {
            style.add_modifier(Modifier::ITALIC)
        };
    }
    if letter & face::CODE != 0 && *look != Look::Well {
        style = style.bg(theme.sunk);
    }
    if letter & face::NOTE != 0 {
        style = style.fg(theme.accent);
    }
    if letter & face::LINK != 0 {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if letter & face::STRUCK != 0 {
        style = style.add_modifier(Modifier::CROSSED_OUT);
    }
    style
}

/// Where a page of text stands: Luce's rule. Two pages when each can hold 52 letters, one
/// otherwise; a line aims for 66.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub columns: u16,
    pub measure: u16,
    pub left: u16,
    pub gutter: u16,
    pub top: u16,
    pub rows: u16,
}

pub const LEAST: u16 = 52;
pub const AIM: u16 = 66;
pub const MOST: u16 = 72;

pub fn frame(width: u16, height: u16, aim: u16, may_be_two: bool) -> Frame {
    let margin = (width / 25).max(3);
    let gutter = (width / 20).max(6);
    let across = width.saturating_sub(2 * margin).max(10);
    let half = across.saturating_sub(gutter) / 2;
    let columns = if may_be_two && half >= LEAST { 2 } else { 1 };
    let measure = aim.min(if columns == 2 { half } else { across });
    let span = measure * columns + gutter * (columns - 1);
    let (top, foot) = match height {
        0..20 => (1, 2),
        20..36 => (2, 3),
        _ => (3, 4),
    };
    Frame {
        columns,
        measure,
        left: (width - span.min(width)) / 2,
        gutter,
        top,
        rows: height.saturating_sub(top + foot).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_holds_what_the_eye_can() {
        for width in 60..400 {
            for aim in LEAST..=MOST {
                let frame = frame(width, 40, aim, true);
                let span = frame.measure * frame.columns + frame.gutter * (frame.columns - 1);
                assert!(frame.left + span <= width);
                assert!(
                    frame.measure <= MOST && frame.measure >= LEAST,
                    "{width}: {frame:?}"
                );
                if frame.columns == 2 {
                    assert!(frame.measure >= LEAST);
                }
            }
        }
        assert_eq!(frame(100, 40, AIM, true).columns, 1);
        assert_eq!(frame(120, 40, AIM, true).columns, 2);
        assert_eq!(frame(200, 40, AIM, true).measure, 66);
        assert_eq!(frame(200, 40, AIM, false).columns, 1);
    }
}
