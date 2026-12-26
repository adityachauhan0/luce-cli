//! Tables as a page keeps them: one block, whose text is all its cells with a space between two
//! and a new line between rows. So a caret, a selection, a style and a link in a cell are what
//! they are anywhere else. `rows` holds each cell's words again, which is how long each one is.

use std::ops::Range;

use luce_api::Block;
use serde_json::{Value, json};

use crate::flow::number;
use crate::{rich, text};

/// The widest a column is made before others are asked to give room, and a table to move sideways.
const NARROW: u16 = 14;
/// Room between two columns: a hairline and a space on both sides.
const BETWEEN: u16 = 3;
/// More would be slow to set and no one could read it.
pub const MOST: usize = 64;

const SPANS: [&str; 2] = ["styles", "links"];

pub type Cells = Vec<Vec<Block>>;

fn words(block: &Block) -> Vec<Vec<String>> {
    block
        .props
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|row| {
            row.as_array()
                .into_iter()
                .flatten()
                .map(|cell| cell.as_str().unwrap_or("").to_string())
                .collect()
        })
        .collect()
}

/// Each cell's bytes in the block's text. Empty when the block isn't a sound table.
pub fn cells(block: &Block) -> Vec<Vec<Range<usize>>> {
    let mut at = 0;
    let mut out = Vec::new();
    let rows = block.props.get("rows").and_then(Value::as_array);
    for row in rows.into_iter().flatten() {
        let mut cells = Vec::new();
        for cell in row.as_array().into_iter().flatten() {
            let cell = cell.as_str().unwrap_or("");
            cells.push(at..at + cell.len());
            at += cell.len() + 1;
        }
        out.push(cells);
    }
    out
}

fn is_sound(block: &Block) -> bool {
    let rows = words(block);
    let wide = rows.first().map_or(0, Vec::len);
    let text = rows
        .iter()
        .map(|row| row.join(" "))
        .collect::<Vec<_>>()
        .join("\n");
    wide > 0 && rows.iter().all(|row| row.len() == wide) && text == block.text
}

/// Makes a table whose text and cells don't agree, as another program may leave one, agree.
pub fn mend(block: &mut Block) {
    if block.kind != "table" || is_sound(block) {
        return;
    }
    let mut rows = words(block);
    if rows.iter().all(Vec::is_empty) {
        rows = block
            .text
            .lines()
            .map(|line| line.split('\t').map(String::from).collect())
            .collect();
    }
    if rows.is_empty() {
        rows.push(vec![String::new(); 2]);
    }
    let wide = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let parts = rows
        .into_iter()
        .map(|mut row| {
            row.resize(wide, String::new());
            row.into_iter().map(cell).collect()
        })
        .collect();
    build(block, parts);
}

pub fn cell(text: String) -> Block {
    Block {
        text,
        ..Block::default()
    }
}

/// The cells as blocks of their own, with their styles and links.
pub fn parts(block: &Block) -> Cells {
    cells(block)
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| rich::slice(block, cell))
                .collect()
        })
        .collect()
}

/// Puts the cells back. Rows shorter than the longest are filled.
pub fn build(block: &mut Block, mut parts: Cells) {
    let wide = parts.iter().map(Vec::len).max().unwrap_or(0).max(1);
    if parts.is_empty() {
        parts.push(Vec::new());
    }
    let mut text = String::new();
    let mut spans = [Vec::new(), Vec::new()];
    let mut rows = Vec::new();
    for (nth, mut row) in parts.into_iter().enumerate() {
        row.resize(wide, Block::default());
        if nth > 0 {
            text.push('\n');
        }
        let mut names = Vec::new();
        for (nth, cell) in row.into_iter().enumerate() {
            if nth > 0 {
                text.push(' ');
            }
            names.push(json!(cell.text));
            for (name, all) in SPANS.iter().zip(&mut spans) {
                for span in cell
                    .props
                    .get(*name)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut span = span.clone();
                    for edge in ["start", "end"] {
                        span[edge] = json!(number(&span, edge) + text.len());
                    }
                    all.push(span);
                }
            }
            text.push_str(&cell.text);
        }
        rows.push(Value::Array(names));
    }
    block.text = text;
    for (name, spans) in SPANS.iter().zip(spans) {
        if spans.is_empty() {
            block.props.remove(*name);
        } else {
            block.props.insert((*name).into(), Value::Array(spans));
        }
    }
    block.props.insert("rows".into(), Value::Array(rows));
}

pub fn size(block: &Block) -> (usize, usize) {
    let cells = cells(block);
    (cells.len(), cells.first().map_or(0, Vec::len))
}

/// The row and column a byte is in.
pub fn find(block: &Block, spot: usize) -> (usize, usize) {
    let cells = cells(block);
    for (row, all) in cells.iter().enumerate() {
        for (column, cell) in all.iter().enumerate() {
            if spot <= cell.end {
                return (row, column);
            }
        }
    }
    (
        cells.len().saturating_sub(1),
        cells.last().map_or(0, |row| row.len().saturating_sub(1)),
    )
}

pub fn range(block: &Block, (row, column): (usize, usize)) -> Range<usize> {
    cells(block)
        .get(row)
        .and_then(|row| row.get(column))
        .cloned()
        .unwrap_or(0..0)
}

/// Changes the cell a byte is in as if it were a block of its own. `change` is given the cell and
/// where in it the byte is.
pub fn within<R>(block: &mut Block, spot: usize, change: impl FnOnce(&mut Block, usize) -> R) -> R {
    let (row, column) = find(block, spot);
    let start = range(block, (row, column)).start;
    let mut parts = parts(block);
    let out = match parts.get_mut(row).and_then(|row| row.get_mut(column)) {
        Some(cell) => change(cell, spot - start),
        None => change(&mut Block::default(), 0),
    };
    build(block, parts);
    out
}

/// The parts of some bytes that are in cells, one to a cell.
pub fn pieces(block: &Block, range: Range<usize>) -> Vec<Range<usize>> {
    cells(block)
        .into_iter()
        .flatten()
        .map(|cell| cell.start.max(range.start)..cell.end.min(range.end))
        .filter(|cell| cell.start < cell.end)
        .collect()
}

pub fn heading(block: &Block) -> bool {
    block
        .props
        .get("heading")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub fn align(block: &Block, column: usize) -> Option<&str> {
    block
        .props
        .get("align")?
        .as_array()?
        .get(column)?
        .as_str()
        .filter(|align| *align != "left")
}

fn aligns(block: &Block) -> Vec<Value> {
    let mut all = block
        .props
        .get("align")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    all.resize(size(block).1, Value::Null);
    all
}

fn put_aligns(block: &mut Block, all: Vec<Value>) {
    if all.iter().all(Value::is_null) {
        block.props.remove("align");
    } else {
        block.props.insert("align".into(), Value::Array(all));
    }
}

pub fn set_align(block: &mut Block, column: usize, align: Option<&str>) {
    let mut all = aligns(block);
    if let Some(one) = all.get_mut(column) {
        *one = align.map_or(Value::Null, |align| json!(align));
    }
    put_aligns(block, all);
}

/// Rows and columns, by where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Row,
    Column,
}

/// Adds an empty row or column at `at`.
pub fn add(block: &mut Block, line: Line, at: usize) {
    let mut all = parts(block);
    let mut aligns = aligns(block);
    match line {
        Line::Row => all.insert(at.min(all.len()), Vec::new()),
        Line::Column => {
            for row in &mut all {
                row.insert(at.min(row.len()), Block::default());
            }
            aligns.insert(at.min(aligns.len()), Value::Null);
        }
    }
    build(block, all);
    put_aligns(block, aligns);
}

/// Takes one out. False when it is the last.
pub fn drop_line(block: &mut Block, line: Line, at: usize) -> bool {
    let (rows, columns) = size(block);
    let count = if line == Line::Row { rows } else { columns };
    if count < 2 || at >= count {
        return false;
    }
    let mut all = parts(block);
    let mut aligns = aligns(block);
    match line {
        Line::Row => drop(all.remove(at)),
        Line::Column => {
            all.iter_mut().for_each(|row| drop(row.remove(at)));
            aligns.remove(at);
        }
    }
    build(block, all);
    put_aligns(block, aligns);
    true
}

/// Changes places with the next one, or the one before. False at the edge.
pub fn swap(block: &mut Block, line: Line, at: usize, on: bool) -> bool {
    let (rows, columns) = size(block);
    let count = if line == Line::Row { rows } else { columns };
    let Some(to) = (if on { Some(at + 1) } else { at.checked_sub(1) }).filter(|to| *to < count)
    else {
        return false;
    };
    let mut all = parts(block);
    let mut aligns = aligns(block);
    match line {
        Line::Row => all.swap(at, to),
        Line::Column => {
            all.iter_mut().for_each(|row| row.swap(at, to));
            aligns.swap(at, to);
        }
    }
    build(block, all);
    put_aligns(block, aligns);
    true
}

/// Where a table's columns stand.
pub struct Plan {
    /// Each column's left edge and width.
    pub columns: Vec<(u16, u16)>,
    /// How wide it all is. More than its room when it has to be moved sideways.
    pub wide: u16,
}

pub fn plan(block: &Block, room: u16) -> Plan {
    let cells = cells(block);
    let count = cells.first().map_or(1, Vec::len).max(1);
    let mut want = vec![3u16; count];
    for row in &cells {
        for (column, cell) in row.iter().enumerate().take(count) {
            let wide = block.text[cell.clone()]
                .split('\n')
                .map(text::width)
                .max()
                .unwrap_or(0);
            want[column] = want[column].max(wide);
        }
    }
    let between = BETWEEN.saturating_mul(count as u16 - 1);
    // A space at both ends, for the caret and the cell's wash.
    let free = room.saturating_sub(between + 2);
    let least: Vec<u16> = want.iter().map(|wide| (*wide).min(NARROW)).collect();
    let widths = if least.iter().map(|wide| u32::from(*wide)).sum::<u32>() <= u32::from(free) {
        crate::flow::share(&want, free)
    } else {
        least
    };
    let mut x = 1u16;
    let columns = widths
        .iter()
        .map(|width| {
            let at = x;
            x = x.saturating_add(width + BETWEEN);
            (at, *width)
        })
        .collect();
    Plan {
        columns,
        wide: x.saturating_sub(BETWEEN - 1),
    }
}

/// How far a wide table goes to the left so that a cell is seen, moving it no more than needed.
pub fn aside(block: &Block, room: u16, now: u16, column: usize) -> u16 {
    let plan = plan(block, room);
    if plan.wide <= room {
        return 0;
    }
    let (x, width) = plan.columns.get(column).copied().unwrap_or((1, 1));
    let least = (x + width + 1).saturating_sub(room);
    now.max(least).min(x - 1).min(plan.wide - room)
}

/// A table from rows of words.
pub fn table(id: String, rows: Vec<Vec<String>>) -> Block {
    let mut block = Block {
        id,
        kind: "table".into(),
        ..Block::default()
    };
    let parts = rows
        .into_iter()
        .map(|row| row.into_iter().map(cell).collect())
        .collect();
    build(&mut block, parts);
    block
}

/// `| a | b |` as cells.
pub fn piped(line: &str) -> Option<Vec<String>> {
    let inside = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = vec![String::new()];
    let mut letters = inside.chars().peekable();
    while let Some(c) = letters.next() {
        match c {
            '\\' if letters.peek() == Some(&'|') => {
                letters.next();
                cells.last_mut()?.push('|');
            }
            '|' => cells.push(String::new()),
            c => cells.last_mut()?.push(c),
        }
    }
    let cells: Vec<String> = cells.iter().map(|cell| cell.trim().to_string()).collect();
    cells.iter().any(|cell| !cell.is_empty()).then_some(cells)
}

/// Lines with tabs between, as a spreadsheet copies its cells. Cells with new lines or tabs in
/// them come in quotes.
pub fn tabbed(words: &str) -> Option<Vec<Vec<String>>> {
    if !words.contains('\t') {
        return None;
    }
    let mut rows = vec![vec![String::new()]];
    let mut quoted = false;
    let mut letters = words.trim_end_matches(['\n', '\r']).chars().peekable();
    while let Some(c) = letters.next() {
        let cell = rows.last_mut()?.last_mut()?;
        match c {
            '"' if quoted && letters.peek() == Some(&'"') => {
                letters.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            '\t' if !quoted => rows.last_mut()?.push(String::new()),
            '\n' if !quoted => rows.push(vec![String::new()]),
            c => cell.push(c),
        }
    }
    let wide = rows[0].len();
    // Indented code has tabs too, but not the same number on every line.
    (!quoted && wide > 1 && rows.iter().all(|row| row.len() == wide)).then_some(rows)
}

/// Whether the table's spans are all inside its cells. For the tests.
#[cfg(test)]
pub fn check(block: &Block) {
    assert!(is_sound(block), "{block:?}");
    for name in ["styles", "links"] {
        for (range, _) in crate::flow::spans(block, name) {
            assert!(
                cells(block)
                    .iter()
                    .flatten()
                    .any(|cell| cell.start <= range.start && range.end <= cell.end),
                "{name} {range:?} in {block:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::face;

    fn sample() -> Block {
        let mut table = table(
            "t".into(),
            vec![
                vec!["Name".into(), "Age".into()],
                vec!["Ada".into(), "".into()],
            ],
        );
        within(&mut table, 9, |cell, _| {
            rich::style(cell, 0..3, face::BOLD, true)
        });
        table
    }

    #[test]
    fn cells_are_parts_of_the_text() {
        let table = sample();
        assert_eq!(table.text, "Name Age\nAda ");
        assert_eq!(cells(&table), [[0..4, 5..8], [9..12, 13..13]]);
        assert_eq!(find(&table, 4), (0, 0));
        assert_eq!(find(&table, 5), (0, 1));
        assert_eq!(find(&table, 13), (1, 1));
        assert!(rich::has(&table, 9..12, face::BOLD));
        check(&table);
    }

    #[test]
    fn styles_stay_with_their_cells() {
        let mut table = sample();
        within(&mut table, 0, |cell, at| {
            rich::insert(cell, at, "Full ", None)
        });
        assert!(rich::has(&table, 14..17, face::BOLD));
        add(&mut table, Line::Column, 0);
        add(&mut table, Line::Row, 1);
        assert_eq!(size(&table), (3, 3));
        check(&table);
        assert!(swap(&mut table, Line::Row, 2, false));
        assert!(!swap(&mut table, Line::Row, 0, false));
        assert!(swap(&mut table, Line::Column, 1, true));
        let at = table.text.find("Ada").unwrap();
        assert!(rich::has(&table, at..at + 3, face::BOLD));
        check(&table);
        assert!(drop_line(&mut table, Line::Column, 0));
        assert_eq!(table.text, "Age Full Name\n Ada\n ");
        check(&table);
    }

    #[test]
    fn aligning_moves_with_the_column() {
        let mut table = sample();
        set_align(&mut table, 1, Some("right"));
        add(&mut table, Line::Column, 1);
        assert_eq!((align(&table, 1), align(&table, 2)), (None, Some("right")));
        drop_line(&mut table, Line::Column, 2);
        assert!(!table.props.contains_key("align"));
    }

    #[test]
    fn a_broken_table_is_mended() {
        let mut table = sample();
        table.text = "nothing alike".into();
        mend(&mut table);
        check(&table);
        assert_eq!(table.text, "Name Age\nAda ");
        table
            .props
            .insert("rows".into(), json!([["a"], ["b", "c"], 7]));
        mend(&mut table);
        assert_eq!(size(&table), (3, 2));
        table.props.clear();
        table.text = "x\ty\nz".into();
        mend(&mut table);
        assert_eq!(table.text, "x y\nz ");
    }

    #[test]
    fn what_was_copied_becomes_cells() {
        assert_eq!(piped("| a | b\\|c |"), Some(vec!["a".into(), "b|c".into()]));
        assert_eq!(piped("a | b"), None);
        assert_eq!(piped("| |"), None);
        assert_eq!(
            tabbed("a\tb\n\"x\ny\"\t\"say \"\"hi\"\"\"\n"),
            Some(vec![
                vec!["a".into(), "b".into()],
                vec!["x\ny".into(), "say \"hi\"".into()]
            ])
        );
        assert_eq!(tabbed("if x:\n\tgo()\n\t\tdeep"), None);
    }

    #[test]
    fn wide_tables_move_to_the_cell() {
        let table = table("t".into(), vec![vec!["a long heading here".into(); 8]]);
        assert!(plan(&table, 60).wide > 60);
        assert_eq!(aside(&table, 60, 0, 0), 0);
        let far = aside(&table, 60, 0, 7);
        assert!(far > 0);
        assert_eq!(aside(&table, 60, far, 0), 0);
        assert_eq!(plan(&table, 200).wide, 1 + 8 * 19 + 7 * 3 + 1);
    }
}
