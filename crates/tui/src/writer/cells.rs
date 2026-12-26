//! Words inside blocks, wherever they are: every change to letters goes through here, so a cell
//! of a table is written in the way a line is, and nothing can take out what stands between two.

use std::ops::Range;

use luce_api::Block;

use super::{Pos, Writer};
use crate::flow;
use crate::grid::{self, Line};
use crate::keys::Act;
use crate::rich;
use crate::room::Room;

pub fn insert(block: &mut Block, at: usize, words: &str, look: Option<u16>) {
    if block.kind == "table" {
        grid::within(block, at, |cell, at| rich::insert(cell, at, words, look));
    } else {
        rich::insert(block, at, words, look);
    }
}

pub fn remove(block: &mut Block, range: Range<usize>) {
    if block.kind == "table" {
        for part in grid::pieces(block, range).into_iter().rev() {
            grid::within(block, part.start, |cell, at| {
                rich::remove(cell, at..at + part.len());
            });
        }
    } else {
        rich::remove(block, range);
    }
}

pub fn replace(block: &mut Block, range: Range<usize>, words: &str) {
    if block.kind == "table" {
        grid::within(block, range.start, |cell, at| {
            rich::replace(cell, at..at + range.len(), words)
        });
    } else {
        rich::replace(block, range, words);
    }
}

pub fn link(block: &mut Block, range: Range<usize>, url: Option<&str>) {
    tie(block, range, url.map(|url| serde_json::json!({"url": url})));
}

pub fn tie(block: &mut Block, range: Range<usize>, to: Option<serde_json::Value>) {
    rich::tie(block, range, to);
}

pub fn markdown(block: &mut Block, at: usize) -> Option<usize> {
    if block.kind == "table" {
        grid::within(block, at, |cell, spot| {
            rich::markdown(cell, spot).map(|to| at - spot + to)
        })
    } else {
        rich::markdown(block, at)
    }
}

/// The parts of a range words can be in: all of it, or what of it is in cells.
pub fn pieces(block: &Block, range: Range<usize>) -> Vec<Range<usize>> {
    if block.kind == "table" {
        grid::pieces(block, range)
    } else {
        vec![range]
    }
}

/// The words around a byte that go together: the cell, or the block.
pub fn around(block: &Block, at: usize) -> Range<usize> {
    if block.kind == "table" {
        grid::range(block, grid::find(block, at))
    } else {
        0..block.text.len()
    }
}

/// What can be asked of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    RowAbove,
    RowBelow,
    ColumnLeft,
    ColumnRight,
    DeleteRow,
    DeleteColumn,
    RowUp,
    RowDown,
    ColumnBack,
    ColumnOn,
    Left,
    Middle,
    Right,
    Heading,
}

/// Puts copied cells into a table from a cell on, which grows when they need more room.
pub fn fill(block: &mut Block, (row, column): (usize, usize), rows: Vec<Vec<String>>) {
    let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut parts = grid::parts(block);
    let (high, was) = grid::size(block);
    let columns = was.max((column + wide).min(grid::MOST));
    parts.resize(high.max(row + rows.len()), Vec::new());
    for part in &mut parts {
        part.resize(columns, Block::default());
    }
    for (down, cells) in rows.into_iter().enumerate() {
        for (over, words) in cells.into_iter().enumerate() {
            if column + over < columns {
                parts[row + down][column + over] = grid::cell(words);
            }
        }
    }
    grid::build(block, parts);
}

/// How a table's own list names them, with the letter that picks each.
pub const TABLE: [(char, &str, Table); 14] = [
    ('a', "Add a row above", Table::RowAbove),
    ('b', "Add a row below", Table::RowBelow),
    ('l', "Add a column to the left", Table::ColumnLeft),
    ('r', "Add a column to the right", Table::ColumnRight),
    ('u', "Move the row up", Table::RowUp),
    ('d', "Move the row down", Table::RowDown),
    ('p', "Move the column left", Table::ColumnBack),
    ('n', "Move the column right", Table::ColumnOn),
    ('1', "Line up left", Table::Left),
    ('2', "Line up in the middle", Table::Middle),
    ('3', "Line up right", Table::Right),
    ('h', "Heading row", Table::Heading),
    ('x', "Delete the row", Table::DeleteRow),
    ('c', "Delete the column", Table::DeleteColumn),
];

impl Writer {
    pub(super) fn in_table(&self) -> bool {
        self.blocks[self.caret.0].kind == "table"
    }

    fn cell(&self) -> (usize, usize) {
        grid::find(&self.blocks[self.caret.0], self.caret.1)
    }

    /// Puts the caret at a cell's end, where writing goes on.
    fn go_cell(&mut self, cell: (usize, usize)) {
        let at = self.caret.0;
        let end = grid::range(&self.blocks[at], cell).end;
        self.go((at, end), false);
    }

    /// Tab and Shift-Tab. Tab in the last cell adds a row.
    pub(super) fn next_cell(&mut self, on: bool, room: &mut Room) {
        let (row, column) = self.cell();
        let (rows, columns) = grid::size(&self.blocks[self.caret.0]);
        let now = row * columns + column;
        if !on && now == 0 {
            return;
        }
        let next = if on { now + 1 } else { now - 1 };
        if next == rows * columns {
            self.save(room);
            grid::add(&mut self.blocks[self.caret.0], Line::Row, rows);
            self.apart = true;
            self.touch(room);
        }
        self.go_cell((next / columns, next % columns));
    }

    /// Enter: the cell below, and from the last row out of the table.
    pub(super) fn cell_below(&mut self, room: &mut Room) {
        let at = self.caret.0;
        let (row, column) = self.cell();
        if row + 1 < grid::size(&self.blocks[at]).0 {
            return self.go_cell((row + 1, column));
        }
        self.below(room);
    }

    /// Backspace at the start of a cell: back into the one before. All empty, the table goes.
    pub(super) fn cell_back(&mut self, room: &mut Room) {
        let at = self.caret.0;
        if self.blocks[at].text.trim().is_empty() {
            return self.drop_block(at, room);
        }
        if self.cell() != (0, 0) {
            self.next_cell(false, room);
        }
    }

    pub(super) fn table(&mut self, what: Table, room: &mut Room) {
        if !self.in_table() {
            return room.say("Put the caret in a table first.");
        }
        self.save(room);
        let at = self.caret.0;
        let (row, column) = self.cell();
        let (rows, columns) = grid::size(&self.blocks[at]);
        let block = &mut self.blocks[at];
        let to = match what {
            Table::RowAbove | Table::RowBelow => {
                let to = row + usize::from(what == Table::RowBelow);
                grid::add(block, Line::Row, to);
                (to, column)
            }
            Table::ColumnLeft | Table::ColumnRight if columns >= grid::MOST => {
                return room.say(format!("A table holds {} columns at most.", grid::MOST));
            }
            Table::ColumnLeft | Table::ColumnRight => {
                let to = column + usize::from(what == Table::ColumnRight);
                grid::add(block, Line::Column, to);
                (row, to)
            }
            Table::DeleteRow | Table::DeleteColumn => {
                let (line, nth) = if what == Table::DeleteRow {
                    (Line::Row, row)
                } else {
                    (Line::Column, column)
                };
                // The last one takes the table with it.
                if !grid::drop_line(block, line, nth) {
                    return self.drop_block(at, room);
                }
                if line == Line::Row {
                    (row.min(rows - 2), column)
                } else {
                    (row, column.min(columns - 2))
                }
            }
            Table::RowUp | Table::RowDown => {
                let on = what == Table::RowDown;
                if !grid::swap(block, Line::Row, row, on) {
                    return;
                }
                (if on { row + 1 } else { row - 1 }, column)
            }
            Table::ColumnBack | Table::ColumnOn => {
                let on = what == Table::ColumnOn;
                if !grid::swap(block, Line::Column, column, on) {
                    return;
                }
                (row, if on { column + 1 } else { column - 1 })
            }
            Table::Left | Table::Middle | Table::Right => {
                let align = match what {
                    Table::Middle => Some("center"),
                    Table::Right => Some("right"),
                    _ => None,
                };
                grid::set_align(block, column, align);
                (row, column)
            }
            Table::Heading => {
                if grid::heading(block) {
                    block.props.insert("heading".into(), false.into());
                } else {
                    block.props.remove("heading");
                }
                (row, column)
            }
        };
        self.apart = true;
        self.touch(room);
        self.go_cell(to);
    }

    /// `| a | b |` and Enter begins a table with those headings.
    pub(super) fn table_typed(&mut self, room: &mut Room) -> bool {
        let at = self.caret.0;
        let block = &self.blocks[at];
        if block.kind != "paragraph" || self.caret.1 != block.text.len() {
            return false;
        }
        let Some(cells) = grid::piped(&block.text).filter(|cells| cells.len() > 1) else {
            return false;
        };
        let rows = vec![cells.clone(), vec![String::new(); cells.len()]];
        let made = grid::table(block.id.clone(), rows);
        let block = &mut self.blocks[at];
        (block.kind, block.text, block.props) = (made.kind, made.text, made.props);
        self.touch(room);
        self.go_cell((1, 0));
        true
    }

    /// The rows for the list of what can be done here.
    pub(super) fn table_rows(&self) -> Vec<crate::sheet::Row> {
        let block = &self.blocks[self.caret.0];
        let (_, column) = self.cell();
        let align = grid::align(block, column);
        TABLE
            .iter()
            .map(|(key, name, what)| crate::sheet::Row {
                key: Some(*key),
                words: (*name).into(),
                note: String::new(),
                act: Act::Table(*what),
                on: match what {
                    Table::Left => align.is_none(),
                    Table::Middle => align == Some("center"),
                    Table::Right => align == Some("right"),
                    Table::Heading => grid::heading(block),
                    _ => false,
                },
            })
            .collect()
    }

    /// Moves wide tables so the caret's cell is seen.
    pub(super) fn slide(&mut self, measure: u16) {
        let at = self.caret.0;
        if !self.in_table() {
            return;
        }
        let depth = self.depth(at) as u16;
        let measure = self
            .flow
            .lines
            .get(self.line())
            .filter(|line| line.block == at && line.column.1 > 0)
            .map_or(measure, |line| line.column.1);
        let room = measure - (depth * 3).min(measure / 3);
        let block = &self.blocks[at];
        let now = self.aside.get(&block.id).copied().unwrap_or(0);
        let to = grid::aside(block, room, now, self.cell().1);
        if to != now {
            self.aside.insert(block.id.clone(), to);
            self.set_for = None;
        }
    }

    /// Where the layout must know the caret is: in mathematics, which is shown as typed there.
    pub(super) fn fine(&self) -> Pos {
        let (at, spot) = self.caret;
        let block = &self.blocks[at];
        if block.kind == "equation" {
            return (at, 0);
        }
        let math = flow::spans(block, "styles").any(|(range, span)| {
            span.get("style").and_then(|style| style.as_str()) == Some("math")
                && range.start < spot
                && spot <= range.end
        });
        if math { (at, spot) } else { (usize::MAX, 0) }
    }
}
