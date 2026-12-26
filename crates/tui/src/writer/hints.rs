//! The line at the foot of a page being written: what can be done just here, by which key. And
//! the list one key opens with everything that can be done here, each with a letter, so nothing
//! needs a key that some terminal keeps for itself.

use ratatui::layout::Rect;
use serde_json::Value;

use super::{KINDS, Writer};
use crate::flow::{self, face};
use crate::foot::{self, Hint};
use crate::keys::{self, Act, On};
use crate::rich;
use crate::room::Room;
use crate::sheet::{Pick, Row, Sheet};
use crate::stage::{Stage, rect};

/// What a letter turns a block into, in the order of `KINDS`.
const LETTERS: [(&str, u8, char); 13] = [
    ("paragraph", 0, 'p'),
    ("heading", 1, '1'),
    ("heading", 2, '2'),
    ("heading", 3, '3'),
    ("bullet", 0, 'b'),
    ("number", 0, 'n'),
    ("todo", 0, 't'),
    ("toggle", 0, 'g'),
    ("quote", 0, 'q'),
    ("callout", 0, 'c'),
    ("code", 0, 'e'),
    ("equation", 0, 'm'),
    ("diagram", 0, 'w'),
];

const STYLES: [(char, &str, u16); 5] = [
    ('b', "Bold", face::BOLD),
    ('i', "Italic", face::ITALIC),
    ('e', "Code", face::CODE),
    ('s', "Strike", face::STRUCK),
    ('m', "Maths", face::MATH),
];

fn row(key: char, words: &str, act: Act) -> Row {
    Row {
        key: Some(key),
        words: words.into(),
        note: String::new(),
        act,
        on: false,
    }
}

impl Writer {
    /// Where the keys count, the nearest first.
    pub fn places(&self) -> Vec<On> {
        let mut out = Vec::new();
        if self.find.is_some() {
            out.push(On::Finding);
        }
        if self.range().is_some() {
            out.push(On::Words);
        }
        if self.in_table() {
            out.push(On::Table);
        }
        out.push(On::Writer);
        out
    }

    /// Whether the chosen words, or the letters to come, have a style.
    pub(super) fn has_style(&self, style: u16) -> bool {
        let pieces = self.pieces();
        if pieces.is_empty() {
            let (at, spot) = self.caret;
            let look = self
                .look
                .unwrap_or_else(|| rich::look_at(&self.blocks[at], spot));
            return look & style != 0;
        }
        pieces
            .iter()
            .all(|(at, range)| rich::has(&self.blocks[*at], range.clone(), style))
    }

    pub fn hints(&self, room: &Room) -> Vec<Hint> {
        let places = self.places();
        let hint = |act: Act, name| Hint {
            key: keys::shown(&places, &act, &room.can),
            name,
            on: matches!(act, Act::Style(style) if self.has_style(style)),
            act,
        };
        let press = |key: &'static str, name| Hint {
            key: keys::pretty(key),
            name,
            act: Act::Press(key),
            on: false,
        };
        let block = &self.blocks[self.caret.0];
        let mut out = if self.menu.is_some() {
            vec![
                press("enter", "Put it in"),
                Hint {
                    key: "↑ ↓".into(),
                    name: "Choose",
                    act: Act::Press("down"),
                    on: false,
                },
                press("esc", "Never mind"),
            ]
        } else if !self.pieces().is_empty() {
            vec![
                hint(Act::Style(face::BOLD), "Bold"),
                hint(Act::Style(face::ITALIC), "Italic"),
                hint(Act::Link, "Link"),
                hint(Act::Turn, "More"),
                hint(Act::Style(face::CODE), "Code"),
                hint(Act::Style(face::STRUCK), "Strike"),
                hint(Act::Copy, "Copy"),
                hint(Act::Cut, "Cut"),
            ]
        } else if self.in_table() {
            vec![
                press("tab", "Next cell"),
                press("enter", "Down"),
                hint(Act::Turn, "Rows and columns"),
                hint(Act::MoveUp, "Row up"),
                hint(Act::MoveDown, "Row down"),
                hint(Act::Undo, "Undo"),
            ]
        } else if self.stands_for().is_some() {
            vec![
                hint(Act::Follow, "Open"),
                hint(
                    Act::Turn,
                    if self.has_file() {
                        "Replace, save, move"
                    } else {
                        "Change, move, delete"
                    },
                ),
                press(
                    if block.text.is_empty() {
                        "backspace"
                    } else {
                        "enter"
                    },
                    if block.text.is_empty() {
                        "Delete"
                    } else {
                        "Go on below"
                    },
                ),
                hint(Act::Undo, "Undo"),
            ]
        } else {
            match block.kind.as_str() {
                "bullet" | "number" | "todo" => {
                    let mut out = Vec::new();
                    if block.kind == "todo" {
                        out.push(hint(Act::Tick, "Tick"));
                    }
                    out.extend([
                        press("tab", "Go in"),
                        press("shift-tab", "Come out"),
                        hint(Act::Turn, "Change"),
                        hint(Act::MoveUp, "Move up"),
                        hint(Act::Undo, "Undo"),
                    ]);
                    out
                }
                "toggle" => vec![
                    hint(Act::Tick, "Open or shut"),
                    hint(Act::Turn, "Change"),
                    hint(Act::Undo, "Undo"),
                ],
                "code" | "diagram" => vec![
                    Hint {
                        key: "Enter Enter".into(),
                        name: "Go on below",
                        act: Act::Below,
                        on: false,
                    },
                    press("tab", "Indent"),
                    hint(Act::Turn, "Change"),
                    hint(Act::Undo, "Undo"),
                ],
                "footnote" => vec![
                    press("enter", "Back to the words"),
                    hint(Act::Turn, "Change"),
                    hint(Act::Undo, "Undo"),
                ],
                "equation" => vec![
                    press("enter", "Go on below"),
                    hint(Act::Turn, "Change"),
                    hint(Act::Undo, "Undo"),
                ],
                _ if self.link_here().is_some() => vec![
                    hint(Act::Follow, "Open the link"),
                    hint(Act::Link, "Change it"),
                    hint(Act::Turn, "Change"),
                    hint(Act::Undo, "Undo"),
                ],
                _ if self.caret.0 == 0 => vec![
                    press("enter", "Start the text"),
                    hint(Act::Close, "Library"),
                    hint(Act::Undo, "Undo"),
                ],
                _ => vec![
                    hint(Act::Style(face::BOLD), "Bold"),
                    hint(Act::Style(face::ITALIC), "Italic"),
                    foot::by("/", "Add", Act::Blocks),
                    hint(Act::Turn, "Change"),
                    hint(Act::Link, "Link"),
                    hint(Act::Find, "Find"),
                    hint(Act::Undo, "Undo"),
                    hint(Act::Redo, "Redo"),
                    hint(Act::SelectAll, "Select"),
                    hint(Act::NewPage, "New page"),
                    hint(Act::Commands, "Commands"),
                    hint(Act::Close, "Library"),
                ],
            }
        };
        out.push(hint(Act::Keys, "All keys"));
        out
    }

    pub(super) fn draw_hints(&self, stage: &mut Stage, area: Rect, room: &Room) {
        let across = area.width - 6;
        let two = area.height >= 24;
        foot::draw(
            stage,
            rect(area.x + 3, area.y, across, area.height),
            self.hints(room),
            two,
        );
    }

    /// Everything that can be done to what the caret is on.
    pub(super) fn change_sheet(&self) -> Sheet {
        let title;
        let mut rows = Vec::new();
        if !self.pieces().is_empty() {
            title = "These words";
            for (key, name, style) in STYLES {
                let mut one = row(key, name, Act::Style(style));
                one.on = self.has_style(style);
                rows.push(one);
            }
            rows.push(row('l', "Link", Act::Link));
            rows.push(row('t', "Turn into…", Act::TurnBlock));
            rows.push(row('y', "Copy", Act::Copy));
            rows.push(row('x', "Cut", Act::Cut));
            for (key, name, nth) in [
                ('1', "Highlight in lamp", 0),
                ('2', "Highlight in moss", 1),
                ('3', "Highlight in rain", 2),
                ('4', "Highlight in petal", 3),
            ] {
                rows.push(row(key, name, Act::Mark(nth)));
            }
            rows.push(row('n', "Highlight with a note", Act::Note));
            if self.mark_here().is_some() {
                rows.push(row('0', "Remove the highlight", Act::Unmark));
            }
        } else if self.in_table() {
            title = "This table";
            rows = self.table_rows();
            rows.push(row('y', "Copy of the table below", Act::Duplicate));
            rows.push(row('z', "Delete the table", Act::DropBlock));
        } else if let Some(what) = self.stands_for() {
            title = what;
            rows.push(row('o', "Open", Act::Follow));
            if self.has_file() {
                rows.push(row('r', "Replace…", Act::Replace));
                rows.push(row('s', "Save a copy…", Act::SaveFile));
            } else if self.blocks[self.caret.0].props.contains_key("url") {
                rows.push(row('l', "Change where it leads", Act::Link));
            }
            rows.extend(self.moving_rows());
        } else {
            return self.turn_sheet();
        }
        rows.extend(self.part_rows());
        self.beside_caret(title, rows)
    }

    fn moving_rows(&self) -> Vec<Row> {
        vec![
            row('u', "Move up", Act::MoveUp),
            row('d', "Move down", Act::MoveDown),
            row('y', "Make a copy", Act::Duplicate),
            row('x', "Delete", Act::DropBlock),
        ]
    }

    /// What a line can be, and where it can go.
    pub(super) fn turn_sheet(&self) -> Sheet {
        let block = &self.blocks[self.caret.0];
        let level = block
            .props
            .get("level")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u8;
        let mut rows = Vec::new();
        if matches!(block.kind.as_str(), "todo" | "toggle") {
            let name = if block.kind == "todo" {
                "Tick it, or not"
            } else {
                "Open or shut it"
            };
            rows.push(row('k', name, Act::Tick));
        }
        if self.joins(self.caret.0) {
            for (kind, of, key) in LETTERS {
                let Some((name, _, _, typed, _)) = KINDS
                    .iter()
                    .find(|(_, one, level, ..)| *one == kind && *level == of)
                else {
                    continue;
                };
                let mut one = row(key, name, Act::TurnTo(kind, of));
                one.note = (*typed).into();
                one.on = block.kind == kind && (of == 0 || of == level);
                rows.push(one);
            }
        }
        if let Some(mark) = self.mark_here() {
            let name = if mark.note.is_empty() {
                "Write a note on the highlight"
            } else {
                "Read or change the note"
            };
            rows.push(row('o', name, Act::Note));
            rows.push(row('0', "Remove the highlight", Act::Unmark));
        }
        rows.extend(self.moving_rows());
        rows.extend(self.part_rows());
        self.beside_caret("Change", rows)
    }

    fn beside_caret(&self, title: &str, rows: Vec<Row>) -> Sheet {
        let mut sheet = Pick::sheet(title, rows);
        if let Sheet::Pick(pick) = &mut sheet {
            pick.letters = true;
            pick.at = 0;
            let line = &self.flow.lines[self.line()];
            let y = self.leaf.y + self.row().saturating_sub(self.top) as u16;
            pick.by = Some((self.leaf.x + line.column.0, y));
        }
        sheet
    }

    /// What the block is, when it stands for something elsewhere.
    pub(super) fn stands_for(&self) -> Option<&'static str> {
        let block = &self.blocks[self.caret.0];
        Some(match block.kind.as_str() {
            _ if flow::kind(block) == "figure" => "This picture",
            "video" => "This video",
            "audio" => "This sound",
            "pdf" => "This PDF",
            "file" => "This file",
            "embed" | "bookmark" => "This link",
            "highlight" if block.props.contains_key("item") => "This passage",
            "subpage" => "This page",
            _ => return None,
        })
    }

    pub(super) fn has_file(&self) -> bool {
        let block = &self.blocks[self.caret.0];
        flow::kind(block) == "figure"
            || matches!(block.kind.as_str(), "video" | "audio" | "pdf" | "file")
    }

    /// The address under the caret, or of the block it is on.
    pub(super) fn link_here(&self) -> Option<String> {
        let (at, spot) = self.caret;
        let block = &self.blocks[at];
        if let Some(url) = block.props.get("url").and_then(Value::as_str) {
            return Some(url.into());
        }
        if block.kind == "subpage" {
            let item = block.props.get("item").and_then(Value::as_str)?;
            return Some(format!("luce:{item}"));
        }
        flow::spans(block, "links")
            .find(|(range, _)| range.start <= spot && spot <= range.end)
            .and_then(|(_, link)| Some(link.get("url")?.as_str()?.to_string()))
    }
}
