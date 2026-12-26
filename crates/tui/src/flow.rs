//! Blocks set as lines: where every letter of a chapter or a page stands. One layout serves the
//! reader and the writer. Each letter knows the bytes it came from, so marks, selection, clicks
//! and the caret all read the same map, and nothing here knows about colour.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use luce_api::Block;
use serde_json::{Map, Value};
use unicode_segmentation::UnicodeSegmentation;

use crate::{grid, text};

/// How a letter is drawn.
pub mod face {
    pub const BOLD: u16 = 1;
    pub const ITALIC: u16 = 2;
    pub const CODE: u16 = 4;
    pub const LINK: u16 = 8;
    /// Added by the page, not in the text: a reading over a word.
    pub const ADDED: u16 = 16;
    pub const STRUCK: u16 = 32;
    pub const MIRROR: u16 = 64;
    /// Mathematics, as LaTeX. Shown as what it means unless the caret is in it.
    pub const MATH: u16 = 256;
    /// A footnote's number.
    pub const NOTE: u16 = 512;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letter {
    pub x: u16,
    pub width: u8,
    pub face: u16,
    /// Its bytes in the block's text. Nothing added by the page has any.
    pub at: u32,
    pub end: u32,
    /// Its bytes in the block's text as shown.
    shown: (u32, u32),
}

/// What a line is, beyond its letters.
#[derive(Debug, Clone, PartialEq)]
pub enum Look {
    Text,
    Heading(u8),
    Title,
    Quote,
    Verse,
    Caption,
    /// In a well: code, a card, a block Luce doesn't know.
    Well,
    Callout,
    /// A table's row of heads.
    Head,
    /// A row of a grid whose cells can be written in.
    Row,
    /// A tab's name.
    Tab,
    /// Mathematics, drawn. Its letters are signs: none can be stood on.
    Formula,
    /// A picture's words on a page being written.
    Under,
    /// A hairline across the text.
    Hairline,
    /// The short centred line between two parts.
    Break,
    /// The `row`th line of a picture `rows` tall.
    Picture {
        file: String,
        alt: String,
        row: u16,
        rows: u16,
        cols: u16,
    },
    Blank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Faint,
    Accent,
    Soft,
    Ink,
    Line,
}

/// Something the page puts beside the letters: a bullet, a quote's bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Sign {
    pub x: u16,
    pub text: String,
    pub tone: Tone,
}

/// One cell's words on one line of a grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// From the column's left edge to the next one's.
    pub x: u16,
    pub width: u16,
    pub start: usize,
    pub end: usize,
    /// Where its words begin on the line.
    pub words: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub block: usize,
    /// How far down it stands. Columns beside each other share rows.
    pub row: usize,
    /// The left edge and width of the column it is in.
    pub column: (u16, u16),
    pub cells: Vec<Cell>,
    /// A block a click here leads to.
    pub to: Option<usize>,
    pub start: usize,
    pub end: usize,
    /// Where its text begins, in cells from the column's edge.
    pub x: u16,
    pub letters: Vec<Letter>,
    pub signs: Vec<Sign>,
    pub look: Look,
}

impl Line {
    fn new(block: usize, look: Look) -> Self {
        Self {
            block,
            row: 0,
            column: (0, 0),
            cells: Vec::new(),
            to: None,
            start: 0,
            end: 0,
            x: 0,
            letters: Vec::new(),
            signs: Vec::new(),
            look,
        }
    }

    pub fn is_blank(&self) -> bool {
        self.look == Look::Blank
    }

    /// A line a caret or a selection can stand on.
    pub fn has_text(&self) -> bool {
        !matches!(
            self.look,
            Look::Blank | Look::Hairline | Look::Break | Look::Formula | Look::Picture { .. }
        )
    }

    /// The cell at `x`, or the nearest.
    pub fn cell_at(&self, x: u16) -> Option<&Cell> {
        self.cells.iter().min_by_key(|cell| {
            if x < cell.x {
                cell.x - x
            } else {
                (x + 1).saturating_sub(cell.x + cell.width)
            }
        })
    }

    /// The cell a byte is in.
    fn cell_of(&self, at: usize) -> Option<&Cell> {
        self.cells
            .iter()
            .find(|cell| (cell.start..=cell.end).contains(&at))
    }

    /// The byte nearest to `x`: the letter's start in its first half, its end in its second.
    pub fn byte_at(&self, x: u16) -> usize {
        let cell = self.cell_at(x);
        let mut best = (u16::MAX, cell.map_or(self.start, |cell| cell.start));
        let within = |letter: &&Letter| {
            letter.end > letter.at
                && cell.is_none_or(|cell| {
                    letter.at as usize >= cell.start && letter.end as usize <= cell.end
                })
        };
        for letter in self.letters.iter().filter(within) {
            let rtl = letter.face & face::MIRROR != 0;
            let (left, right) = (letter.x, letter.x + u16::from(letter.width));
            for (edge, at) in [
                (left, if rtl { letter.end } else { letter.at }),
                (right, if rtl { letter.at } else { letter.end }),
            ] {
                let far = edge.abs_diff(x);
                if far < best.0 {
                    best = (far, at as usize);
                }
            }
        }
        best.1
    }

    /// The letter under `x`, for a click on a link or a mark.
    pub fn letter_at(&self, x: u16) -> Option<&Letter> {
        self.letters
            .iter()
            .find(|letter| (letter.x..letter.x + u16::from(letter.width)).contains(&x))
    }

    /// Where a caret before `at` stands.
    pub fn x_of(&self, at: usize) -> u16 {
        let cell = self.cell_of(at);
        let real = || {
            self.letters.iter().filter(|letter| {
                letter.end > letter.at
                    && cell.is_none_or(|cell| {
                        letter.at as usize >= cell.start && letter.end as usize <= cell.end
                    })
            })
        };
        if let Some(letter) =
            real().find(|letter| (letter.at as usize..letter.end as usize).contains(&at))
        {
            return if letter.face & face::MIRROR != 0 {
                letter.x + u16::from(letter.width)
            } else {
                letter.x
            };
        }
        // The last in the text, which right to left isn't the last on the line.
        let before = real()
            .filter(|letter| letter.end as usize <= at)
            .max_by_key(|letter| (letter.end, letter.x));
        match before {
            Some(letter) if letter.face & face::MIRROR != 0 => letter.x,
            Some(letter) => letter.x + u16::from(letter.width),
            None => cell.map_or(self.x, |cell| cell.words),
        }
    }
}

/// A chapter or a page, set.
#[derive(Debug, Clone, Default)]
pub struct Flow {
    pub lines: Vec<Line>,
    /// How many rows the lines stand on.
    pub rows: usize,
    /// Which lines are each block's.
    of: Vec<Range<usize>>,
    /// Each block's text as shown.
    shown: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Setting<'a> {
    pub width: u16,
    /// Room between paragraphs, instead of a book's indent.
    pub air: bool,
    /// The tallest a picture may be, in lines.
    pub tallest: u16,
    /// One cell, in pixels.
    pub cell: (u16, u16),
    /// Right-to-left letters are put in order by the terminal itself.
    pub terminal_orders: bool,
    pub folded: Option<&'a HashSet<String>>,
    /// Pictures whose size the text doesn't say, once it is known.
    pub sizes: Option<&'a HashMap<String, (u32, u32)>>,
    /// Set for a page being written.
    pub writing: Option<Writing<'a>>,
}

/// What the setting of a page depends on while it is being written.
#[derive(Debug, Clone, Copy)]
pub struct Writing<'a> {
    /// Mathematics around the caret is shown as it is typed.
    pub caret: (usize, usize),
    /// How far each wide table is moved to the left.
    pub aside: &'a HashMap<String, u16>,
}

#[cfg(test)]
impl Setting<'_> {
    pub fn plain(width: u16) -> Self {
        Self {
            width,
            air: true,
            tallest: 20,
            cell: (10, 20),
            terminal_orders: false,
            folded: None,
            sizes: None,
            writing: None,
        }
    }
}

/// A block's kind as the page sets it, whoever wrote it: some parsers keep a figure or a table's
/// row as a paragraph with more to say.
pub fn kind(block: &Block) -> &str {
    let has = |name: &str| block.props.get(name).is_some_and(|value| !value.is_null());
    match block.kind.as_str() {
        "figure" | "image" => "figure",
        "paragraph" | "Paragraph" if has("picture") => "figure",
        "caption" | "Caption" => "caption",
        "paragraph" | "Paragraph" | "Table" if has("table") => "table_row",
        "paragraph" | "Paragraph" | "verse" | "Verse" if flag(&block.props, "code") => "code",
        "Paragraph" | "text" => "paragraph",
        "Heading" => "heading",
        "Quote" => "quote",
        "Verse" => "verse",
        "quotation" => "quote",
        kind => kind,
    }
}

pub fn flag(props: &Map<String, Value>, name: &str) -> bool {
    props.get(name).and_then(Value::as_bool).unwrap_or(false)
}

pub fn number(value: &Value, name: &str) -> usize {
    value.get(name).and_then(Value::as_u64).unwrap_or(0) as usize
}

/// A prop's list of `{start, end, …}`, in bounds of the text and on its letters.
pub fn spans<'a>(block: &'a Block, name: &str) -> impl Iterator<Item = (Range<usize>, &'a Value)> {
    let text = &block.text;
    block
        .props
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(move |span| {
            let (start, end) = (number(span, "start"), number(span, "end").min(text.len()));
            (start < end && text.is_char_boundary(start) && text.is_char_boundary(end))
                .then_some((start..end, span))
        })
}

pub fn picture(block: &Block) -> Option<(String, String, u32, u32)> {
    let picture = block
        .props
        .get("picture")
        .filter(|value| value.is_object())
        .or_else(|| {
            block
                .props
                .get("media")?
                .get("still")
                .map(|_| &block.props["media"])
        })?;
    let file = picture
        .get("file")
        .or_else(|| picture.get("still"))
        .and_then(Value::as_str)?;
    let alt = picture.get("alt").and_then(Value::as_str).unwrap_or("");
    Some((
        file.into(),
        alt.into(),
        number(picture, "width") as u32,
        number(picture, "height") as u32,
    ))
}

/// The bytes' faces, one to a byte.
pub fn faces(block: &Block) -> Vec<u16> {
    let mut out = vec![0; block.text.len()];
    for (range, span) in spans(block, "styles") {
        let style = span
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let add = match style.as_str() {
            "bold" => face::BOLD,
            "italic" => face::ITALIC,
            "bolditalic" => face::BOLD | face::ITALIC,
            "code" => face::CODE,
            "strike" | "strikethrough" => face::STRUCK,
            "math" => face::MATH,
            _ => 0,
        };
        out[range].iter_mut().for_each(|face| *face |= add);
    }
    for (range, link) in spans(block, "links") {
        let add = if link.get("note").and_then(Value::as_bool) == Some(true) {
            face::NOTE
        } else {
            face::LINK
        };
        out[range].iter_mut().for_each(|face| *face |= add);
    }
    out
}

/// Where a stretch of shown text comes from.
#[derive(Debug, Clone, Copy)]
enum From {
    /// The text itself, from this byte on.
    Text(usize),
    /// Added by the page at this byte.
    Added(usize),
    /// Shown instead of these bytes, all as one.
    Instead(usize, usize),
}

/// The text as shown, with what the page adds or shows otherwise, and which bytes are whose.
struct Shown {
    text: String,
    parts: Vec<(usize, From)>,
}

impl Shown {
    /// `caret` is where it is being written: mathematics there is shown as typed.
    fn of(block: &Block, caret: Option<usize>) -> Self {
        let mut other: Vec<(Range<usize>, String, bool)> = spans(block, "ruby")
            .filter_map(|(at, span)| {
                let reading = span.get("text")?.as_str()?;
                Some((at.end..at.end, format!("({reading})"), true))
            })
            .collect();
        for (at, span) in spans(block, "styles") {
            let math = span.get("style").and_then(Value::as_str) == Some("math");
            if math
                && !caret.is_some_and(|caret| at.start < caret && caret <= at.end)
                && let Some(shown) = crate::maths::line(&block.text[at.clone()])
            {
                other.push((at, shown, false));
            }
        }
        other.sort_by_key(|(at, ..)| (at.start, at.end));
        let mut out = Self {
            text: String::new(),
            parts: vec![(0, From::Text(0))],
        };
        let mut from = 0;
        for (at, words, added) in other {
            if at.start < from {
                continue;
            }
            out.text.push_str(&block.text[from..at.start]);
            let how = if added {
                From::Added(at.start)
            } else {
                From::Instead(at.start, at.end)
            };
            out.parts.push((out.text.len(), how));
            out.text.push_str(&words);
            out.parts.push((out.text.len(), From::Text(at.end)));
            from = at.end;
        }
        out.text.push_str(&block.text[from..]);
        out
    }

    fn part(&self, at: usize) -> (usize, From) {
        let part = self
            .parts
            .partition_point(|(shown, _)| *shown <= at)
            .saturating_sub(1);
        self.parts[part]
    }

    /// The byte of the text a byte shown stands for.
    fn source(&self, at: usize) -> usize {
        match self.part(at) {
            (shown, From::Text(source)) => source + at - shown,
            (_, From::Added(source) | From::Instead(source, _)) => source,
        }
    }

    /// Where a byte of the text is shown.
    fn shown_of(&self, at: usize) -> usize {
        let mut best = 0;
        for (nth, (shown, from)) in self.parts.iter().enumerate() {
            match *from {
                From::Text(source) if source <= at => {
                    let end = self
                        .parts
                        .get(nth + 1)
                        .map_or(self.text.len(), |next| next.0);
                    best = (shown + at - source).min(end);
                }
                From::Instead(start, end) if start < at && at < end => best = *shown,
                _ => {}
            }
        }
        best
    }

    /// The bytes a letter shown stands for: none when the page added it.
    fn bytes(&self, at: usize, len: usize) -> Range<usize> {
        match self.part(at) {
            (shown, From::Text(source)) => source + at - shown..source + at - shown + len,
            (_, From::Added(source)) => source..source,
            (_, From::Instead(start, end)) => start..end,
        }
    }
}

struct Setter<'a> {
    setting: &'a Setting<'a>,
    blocks: &'a [Block],
    depths: Vec<usize>,
    hidden: Vec<bool>,
    out: Flow,
    /// The row the next line stands on.
    row: usize,
    /// The left edge and width of the column being filled.
    left: u16,
    width: u16,
    /// How deep the column itself is.
    deep: usize,
}

/// Narrower than this, columns go under each other.
const LEAST_COLUMN: u16 = 16;
const GUTTER: u16 = 3;

pub fn set(blocks: &[Block], setting: &Setting) -> Flow {
    let mut setter = Setter {
        setting,
        blocks,
        depths: depths(blocks),
        hidden: hidden(blocks, setting.folded),
        out: Flow {
            shown: vec![String::new(); blocks.len()],
            ..Flow::default()
        },
        row: 0,
        left: 0,
        width: setting.width,
        deep: 0,
    };
    setter.run(0..blocks.len());
    let mut out = setter.out;
    out.rows = setter.row;
    let none = Range {
        start: usize::MAX,
        end: 0,
    };
    let mut of: Vec<Range<usize>> = vec![none; blocks.len()];
    for (nth, line) in out.lines.iter().enumerate() {
        if !line.is_blank() {
            let of = &mut of[line.block];
            *of = of.start.min(nth)..nth + 1;
        }
    }
    out.of = of;
    out
}

/// Holds others and shows nothing itself.
pub fn holds(kind: &str) -> bool {
    matches!(kind, "columns" | "column" | "tabs" | "synced")
}

impl Setter<'_> {
    fn push(&mut self, mut line: Line) {
        line.row = self.row;
        line.column = (self.left, self.width);
        self.row += 1;
        self.out.lines.push(line);
    }

    fn end_of(&self, at: usize) -> usize {
        (at + 1..self.blocks.len())
            .find(|next| self.depths[*next] <= self.depths[at])
            .unwrap_or(self.blocks.len())
    }

    /// The blocks right inside one, each with all that is inside it.
    fn inside(&self, at: usize, kind: &str) -> Vec<Range<usize>> {
        let end = self.end_of(at);
        let mut out = Vec::new();
        let mut next = at + 1;
        while next < end {
            let to = self.end_of(next);
            if self.blocks[next].kind == kind {
                out.push(next..to);
            }
            next = to;
        }
        out
    }

    fn run(&mut self, range: Range<usize>) {
        let blocks = self.blocks;
        let mut numbers: HashMap<(Option<&str>, usize), usize> = HashMap::new();
        let mut last: Option<usize> = None;
        let mut at = range.start;
        while at < range.end {
            let block = &blocks[at];
            let depth = self.depths[at];
            // A number goes on from the item before it, with only its own children between.
            let place = (block.parent.as_deref(), depth);
            if block.kind == "number" {
                *numbers.entry(place).or_insert(0) += 1;
            } else {
                numbers.remove(&place);
            }
            if self.hidden[at] || flag(&block.props, "page_words") {
                at += 1;
                continue;
            }
            let beside = matches!(block.kind.as_str(), "columns" | "tabs");
            if holds(&block.kind) && !beside {
                at += 1;
                continue;
            }
            if let Some(before) = last {
                for _ in 0..gap(&blocks[before], block, self.setting.air) {
                    self.push(Line::new(at, Look::Blank));
                }
            }
            last = Some(at);
            if beside {
                let end = self.end_of(at).min(range.end);
                if block.kind == "tabs" {
                    self.tabs(at)
                } else {
                    self.columns(at)
                }
                at = end;
                continue;
            }
            if kind(block) == "table_row" && !is_caption(block) {
                let table = table_of(block);
                let mut end = at + 1;
                while end < range.end
                    && kind(&blocks[end]) == "table_row"
                    && !is_caption(&blocks[end])
                    && table_of(&blocks[end]) == table
                {
                    end += 1;
                }
                self.table(blocks, at..end);
                last = Some(end - 1);
                at = end;
                continue;
            }
            let count = numbers.get(&place).copied().unwrap_or(0);
            self.block(
                blocks,
                at,
                depth.saturating_sub(self.deep),
                count,
                at.checked_sub(1).map(|at| &blocks[at]),
            );
            at += 1;
        }
    }

    /// Fills a column of its own with some blocks, from this row on. Gives the row it ends on.
    fn column(&mut self, range: Range<usize>, left: u16, width: u16) -> usize {
        let was = (self.left, self.width, self.deep, self.row);
        self.deep = range
            .clone()
            .next()
            .map_or(self.deep, |first| self.depths[first]);
        (self.left, self.width) = (left, width);
        self.run(range);
        let end = self.row;
        (self.left, self.width, self.deep, self.row) = was;
        end
    }

    fn columns(&mut self, at: usize) {
        let all = self.inside(at, "column");
        let count = all.len().max(1) as u16;
        let room = self.width.saturating_sub(GUTTER * (count - 1)) / count;
        let beside = room >= LEAST_COLUMN;
        let (left, mut end) = (self.left, self.row);
        for (nth, column) in all.into_iter().enumerate() {
            let within = column.start + 1..column.end;
            if beside {
                let x = left + nth as u16 * (room + GUTTER);
                end = end.max(self.column(within, x, room));
            } else {
                if nth > 0 {
                    self.push(Line::new(at, Look::Blank));
                }
                self.row = self.column(within, left, self.width);
                end = self.row;
            }
        }
        self.row = end;
    }

    /// The names on one row, or as many as they need, then what is in the open one.
    fn tabs(&mut self, at: usize) {
        const ROOM: u16 = 3;
        let all = self.inside(at, "tab");
        let (left, width) = (self.left, self.width);
        let mut x = left;
        for tab in &all {
            let block = &self.blocks[tab.start];
            let wide = text::width(&block.text)
                .max(3)
                .min(width.saturating_sub(2).max(1));
            if x > left && x + wide > left + width {
                x = left;
                self.row += 1;
            }
            let open = !self
                .setting
                .folded
                .is_some_and(|folded| folded.contains(&block.id));
            (self.left, self.width) = (x, wide + 2);
            let (row, from) = (self.row, self.out.lines.len());
            self.lines(block, tab.start, x + 1, wide + 1, 0, 0, &Look::Tab);
            self.out.lines.truncate(from + 1);
            self.row = row;
            if open {
                self.out.lines[from].signs.push(Sign {
                    x,
                    text: "›".into(),
                    tone: Tone::Accent,
                });
            }
            x += wide + ROOM;
        }
        (self.left, self.width) = (left, width);
        self.row += 1;
        let mut rule = Line::new(at, Look::Blank);
        rule.signs.push(Sign {
            x: left,
            text: "─".repeat(usize::from(width)),
            tone: Tone::Line,
        });
        self.push(rule);
        for tab in all {
            if tab.len() > 1 && !self.hidden[tab.start + 1] {
                self.row = self.column(tab.start + 1..tab.end, left, width);
            }
        }
    }
}

fn is_caption(block: &Block) -> bool {
    block.props.get("table").is_some_and(|table| {
        table
            .get("caption")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    })
}

fn table_of(block: &Block) -> usize {
    block
        .props
        .get("table")
        .map_or(0, |table| number(table, "table"))
}

/// How many blocks each one is inside.
pub fn depths(blocks: &[Block]) -> Vec<usize> {
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    blocks
        .iter()
        .map(|block| {
            let depth = block
                .parent
                .as_deref()
                .and_then(|parent| by_id.get(parent))
                .map_or(0, |depth| depth + 1);
            by_id.insert(&block.id, depth);
            depth
        })
        .collect()
}

/// Whether each block is inside a toggle that is shut, or a tab that isn't the one open.
pub fn hidden(blocks: &[Block], folded: Option<&HashSet<String>>) -> Vec<bool> {
    let Some(folded) = folded.filter(|folded| !folded.is_empty()) else {
        return vec![false; blocks.len()];
    };
    let mut shut: HashSet<&str> = HashSet::new();
    blocks
        .iter()
        .map(|block| {
            let hidden = block
                .parent
                .as_deref()
                .is_some_and(|parent| shut.contains(parent));
            if hidden
                || (matches!(block.kind.as_str(), "toggle" | "tab") && folded.contains(&block.id))
            {
                shut.insert(&block.id);
            }
            hidden
        })
        .collect()
}

fn is_list(kind: &str) -> bool {
    matches!(kind, "bullet" | "number" | "todo" | "toggle")
}

/// One row in a well that stands for something elsewhere.
pub fn is_card(kind: &str) -> bool {
    matches!(
        kind,
        "video" | "audio" | "file" | "pdf" | "embed" | "bookmark" | "subpage"
    )
}

/// Blank lines between two blocks.
fn gap(before: &Block, block: &Block, air: bool) -> usize {
    let (one, two) = (kind(before), kind(block));
    let in_list = |block: &Block, kind: &str| {
        is_list(kind) || block.props.get("list").is_some_and(Value::is_object)
    };
    match (one, two) {
        ("title", _) => 1,
        ("heading", "heading") => 1,
        (_, "heading") => 2,
        ("heading", _) => 1,
        ("verse", "verse") | ("code", "code") | ("footnote", "footnote") => 0,
        (one, two) if is_card(one) && is_card(two) => 0,
        ("figure", "caption") => 0,
        ("table_row", "table_row") => usize::from(table_of(before) != table_of(block)),
        ("caption", "table_row") if is_caption(before) => 0,
        _ if in_list(before, one) && in_list(block, two) => 0,
        ("paragraph", "paragraph") => usize::from(air),
        _ => 1,
    }
}

impl Setter<'_> {
    fn block(
        &mut self,
        blocks: &[Block],
        at: usize,
        depth: usize,
        count: usize,
        before: Option<&Block>,
    ) {
        let block = &blocks[at];
        let width = self.width;
        let mut left = self.left + (depth as u16 * 3).min(width / 3);
        let edge = self.left + width;
        let caret = self
            .setting
            .writing
            .filter(|writing| writing.caret.0 == at)
            .map(|writing| writing.caret.1);
        let mut signs = Vec::new();
        let mut first = 0;
        let mut hang = 0;
        let mut sign = |x: u16, text: &str, tone| {
            signs.push(Sign {
                x,
                text: text.into(),
                tone,
            })
        };
        let look = match kind(block) {
            "title" => Look::Title,
            "heading" => Look::Heading(
                block
                    .props
                    .get("level")
                    .and_then(Value::as_u64)
                    .unwrap_or(2)
                    .clamp(1, 6) as u8,
            ),
            "figure" if picture(block).is_some() => return self.figure(block, at, left),
            // One that is somewhere else, as a page from outside may have.
            "figure" if block.kind == "image" => {
                left += 4;
                sign(left - 2, "▨", Tone::Soft);
                Look::Well
            }
            "figure" => return self.figure(block, at, left),
            "table" => return self.grid(block, at, left),
            "contents" => return self.contents(at, left),
            "divider" => {
                self.push(Line::new(at, Look::Break));
                return;
            }
            "equation" if caret.is_none() && self.formula(block, at, left, false) => return,
            "quote" | "highlight" => {
                left += 2;
                Look::Quote
            }
            "verse" => {
                left += (width / 10).clamp(2, 6);
                hang = 2;
                Look::Verse
            }
            "caption" | "table_row" => Look::Caption,
            "code" | "equation" | "diagram" => {
                left += 2;
                Look::Well
            }
            "callout" => {
                left += 2;
                Look::Callout
            }
            "footnote" => {
                let label = block
                    .props
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("•");
                sign(left, label, Tone::Accent);
                left += text::width(label) + 1;
                Look::Caption
            }
            card if is_card(card) => {
                let (mark, note) = card_words(block);
                left += 2;
                sign(left, mark, Tone::Soft);
                left += 2;
                let wide = text::width(&note);
                if wide + 24 < edge.saturating_sub(left) {
                    sign(edge - 2 - wide, &note, Tone::Faint);
                }
                Look::Well
            }
            "bullet" => {
                sign(
                    left,
                    if depth.is_multiple_of(2) {
                        "•"
                    } else {
                        "◦"
                    },
                    Tone::Faint,
                );
                left += 2;
                Look::Text
            }
            "number" => {
                let count = block
                    .props
                    .get("list")
                    .map(|list| number(list, "ordinal"))
                    .filter(|count| *count > 0)
                    .unwrap_or(count);
                let mark = format!("{count}.");
                sign(left, &mark, Tone::Faint);
                left += (mark.len() as u16 + 1).max(3);
                Look::Text
            }
            "todo" => {
                let done = flag(&block.props, "checked");
                sign(
                    left,
                    if done { "▣" } else { "▢" },
                    if done { Tone::Accent } else { Tone::Faint },
                );
                left += 2;
                Look::Text
            }
            "toggle" => {
                let shut = self
                    .setting
                    .folded
                    .is_some_and(|folded| folded.contains(&block.id));
                sign(left, if shut { "▸" } else { "▾" }, Tone::Faint);
                left += 2;
                Look::Text
            }
            "paragraph" => {
                if let Some(list) = block.props.get("list").filter(|list| list.is_object()) {
                    left += number(list, "depth").min(8) as u16 * 3;
                    let ordinal = number(list, "ordinal");
                    let mark = if ordinal > 0 {
                        format!("{ordinal}.")
                    } else {
                        "•".into()
                    };
                    if !list
                        .get("continuation")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        sign(left, &mark, Tone::Faint);
                    }
                    left += if ordinal > 0 {
                        (mark.len() as u16 + 1).max(3)
                    } else {
                        2
                    };
                    Look::Text
                } else if block.props.get("embed").is_some_and(Value::is_object) {
                    left += 2;
                    Look::Well
                } else {
                    if !self.setting.air && before.is_some_and(|before| kind(before) == "paragraph")
                    {
                        first = 2;
                    }
                    Look::Text
                }
            }
            // One this Luce doesn't know: its words, in a well.
            _ => {
                left += 2;
                Look::Well
            }
        };
        let right = if matches!(look, Look::Well | Look::Callout) {
            2
        } else {
            0
        };
        let room = edge.saturating_sub(left + right).max(4);
        let from = self.out.lines.len();
        self.lines(block, at, left, room, first, hang, &look);
        if block.kind == "equation" && caret.is_some() {
            self.formula(block, at, left - 2, true);
        }
        let made = &mut self.out.lines[from..];
        made[0].signs = signs;
        if look == Look::Quote {
            for line in made {
                line.signs.push(Sign {
                    x: left - 2,
                    text: "▎".into(),
                    tone: Tone::Accent,
                });
            }
        }
        if block.kind == "highlight"
            && let Some(source) = block.props.get("source").and_then(Value::as_str)
        {
            let mut line = Line::new(at, Look::Blank);
            line.signs.push(Sign {
                x: left,
                text: text::cut(source, room),
                tone: Tone::Faint,
            });
            self.push(line);
        }
        if self.synced(at) {
            for line in &mut self.out.lines[from..] {
                line.signs.push(Sign {
                    x: self.left,
                    text: "┆".into(),
                    tone: Tone::Accent,
                });
            }
        }
    }

    /// Whether it is inside a block kept the same in several places.
    fn synced(&self, at: usize) -> bool {
        let mut up = self.blocks[at].parent.as_deref();
        let mut before = at;
        while let Some(id) = up {
            let Some(parent) = self.blocks[..before].iter().rposition(|one| one.id == id) else {
                return false;
            };
            if self.blocks[parent].kind == "synced" {
                return true;
            }
            up = self.blocks[parent].parent.as_deref();
            before = parent;
        }
        false
    }

    /// Mathematics on lines of its own. `again` is for under its source, while it is written.
    fn formula(&mut self, block: &Block, at: usize, left: u16, again: bool) -> bool {
        let room = (self.left + self.width).saturating_sub(left);
        let Some(lines) =
            crate::maths::lines(&block.text).filter(|lines| text::width(&lines[0]) <= room)
        else {
            return false;
        };
        let x = left + (room - text::width(&lines[0])) / 2;
        let count = lines.len();
        for (nth, words) in lines.into_iter().enumerate() {
            let mut line = Line::new(at, if again { Look::Blank } else { Look::Formula });
            (line.x, line.end) = (x, block.text.len());
            if nth + 1 < count && !again {
                line.end = 0;
            }
            line.signs.push(Sign {
                x,
                text: words,
                tone: if again { Tone::Soft } else { Tone::Ink },
            });
            self.push(line);
        }
        true
    }

    /// The page's headings, each leading to its own.
    fn contents(&mut self, at: usize, left: u16) {
        let blocks = self.blocks;
        let from = self.out.lines.len();
        for (to, heading) in blocks.iter().enumerate() {
            if heading.kind != "heading" || heading.text.trim().is_empty() {
                continue;
            }
            let deep = heading
                .props
                .get("level")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 4) as u16
                - 1;
            let x = left + deep * 2;
            let mut line = Line::new(at, Look::Formula);
            (line.x, line.to) = (left, Some(to));
            line.signs.push(Sign {
                x,
                text: text::cut(&heading.text, (self.left + self.width).saturating_sub(x)),
                tone: Tone::Soft,
            });
            self.push(line);
        }
        if self.out.lines.len() == from {
            let mut line = Line::new(at, Look::Formula);
            line.x = left;
            line.signs.push(Sign {
                x: left,
                text: "Headings will be listed here.".into(),
                tone: Tone::Faint,
            });
            self.push(line);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lines(
        &mut self,
        block: &Block,
        at: usize,
        left: u16,
        room: u16,
        first: u16,
        hang: u16,
        look: &Look,
    ) {
        let caret = self
            .setting
            .writing
            .filter(|writing| writing.caret.0 == at)
            .map(|writing| writing.caret.1);
        let shown = Shown::of(block, caret);
        let faces = faces(block);
        let rtl = text::has_rtl(&shown.text);
        let bidi = rtl.then(|| unicode_bidi::BidiInfo::new(&shown.text, None));
        let whole = 0..shown.text.len();
        for (nth, range) in text::wrap(
            &shown.text,
            room.saturating_sub(first),
            room.saturating_sub(hang),
        )
        .into_iter()
        .enumerate()
        {
            let x = left + if nth == 0 { first } else { hang };
            let mut line = Line::new(at, look.clone());
            line.x = x;
            line.start = shown.source(range.start);
            line.end = shown.source(range.end);
            if range.end == whole.end {
                line.end = block.text.len();
            }
            self.place(&shown, &faces, range.clone(), x, &mut line);
            if let Some(info) = &bidi
                && let Some(para) = info
                    .paragraphs
                    .iter()
                    .find(|para| para.range.contains(&range.start) || para.range.end == range.start)
            {
                order(&mut line, info, para, &range, self.setting.terminal_orders);
                if para.level.is_rtl() {
                    let end = line
                        .letters
                        .iter()
                        .filter(|letter| letter.face & SPACE == 0)
                        .map(|letter| letter.x + u16::from(letter.width))
                        .max()
                        .unwrap_or(x);
                    let push = (left + room).saturating_sub(end);
                    line.x += push;
                    line.letters.iter_mut().for_each(|letter| letter.x += push);
                }
            }
            line.letters
                .iter_mut()
                .for_each(|letter| letter.face &= !SPACE);
            self.push(line);
        }
        self.out.shown[at] = shown.text;
    }

    fn place(
        &self,
        shown: &Shown,
        faces: &[u16],
        range: Range<usize>,
        mut x: u16,
        line: &mut Line,
    ) {
        let piece = &shown.text[range.clone()];
        let bare = range.start + piece.trim_end().len();
        for (at, cluster) in piece.grapheme_indices(true) {
            let at = range.start + at;
            let Range { start: source, end } = shown.bytes(at, cluster.len());
            let mut look = if end > source {
                faces.get(source).copied().unwrap_or(0)
            } else {
                face::ADDED
            };
            if at >= bare {
                look |= SPACE;
            }
            let width = text::width_of(cluster);
            line.letters.push(Letter {
                x,
                width: width as u8,
                face: look,
                at: source as u32,
                end: end as u32,
                shown: (at as u32, (at + cluster.len()) as u32),
            });
            x += width;
        }
    }

    fn figure(&mut self, block: &Block, at: usize, left: u16) {
        let Some((file, alt, mut wide, mut high)) = picture(block) else {
            let mut line = Line::new(at, Look::Caption);
            line.x = left;
            self.push(line);
            return;
        };
        if (wide == 0 || high == 0)
            && let Some(size) = self.setting.sizes.and_then(|sizes| sizes.get(&file))
        {
            (wide, high) = *size;
        }
        if wide == 0 || high == 0 {
            (wide, high) = (600, 450);
        }
        let (cols, rows) = fit(
            (wide, high),
            (self.left + self.width).saturating_sub(left),
            self.setting.tallest,
            self.setting.cell,
        );
        for row in 0..rows {
            let mut line = Line::new(
                at,
                Look::Picture {
                    file: file.clone(),
                    alt: alt.clone(),
                    row,
                    rows,
                    cols,
                },
            );
            line.x = left + ((self.left + self.width).saturating_sub(left + cols)) / 2;
            self.push(line);
        }
        if self.setting.writing.is_some() {
            // Its words, or room for them, so the page doesn't move when they are begun.
            let room = (self.left + self.width).saturating_sub(left).max(4);
            return self.lines(block, at, left, room, 0, 0, &Look::Under);
        }
        self.out.shown[at] = block.text.clone();
    }

    /// One table: columns as wide as their words want, narrowed fairly when they don't fit.
    fn table(&mut self, blocks: &[Block], rows: Range<usize>) {
        const SPACE: u16 = 2;
        let cells = |block: &Block| -> Vec<(usize, usize, Range<usize>, String)> {
            let list = block
                .props
                .get("table")
                .and_then(|table| table.get("cells"))
                .and_then(Value::as_array);
            let mut out: Vec<_> = list
                .into_iter()
                .flatten()
                .map(|cell| {
                    let end = text::settle(&block.text, number(cell, "end"));
                    let start = text::settle(&block.text, number(cell, "start")).min(end);
                    let align = cell
                        .get("align")
                        .and_then(Value::as_str)
                        .unwrap_or("start")
                        .to_ascii_lowercase();
                    (
                        number(cell, "col"),
                        number(cell, "span").max(1),
                        start..end,
                        align,
                    )
                })
                .collect();
            if out.is_empty() {
                out.push((0, 1, 0..block.text.len(), "start".into()));
            }
            out
        };
        let all: Vec<_> = blocks[rows.clone()].iter().map(cells).collect();
        let columns = all
            .iter()
            .flatten()
            .map(|(col, span, ..)| col + span)
            .max()
            .unwrap_or(1)
            .min(64);
        let mut want = vec![1u16; columns];
        for (row, cells) in all.iter().enumerate() {
            for (col, span, range, _) in cells.iter().filter(|cell| cell.0 < columns) {
                let wide = text::width(&blocks[rows.start + row].text[range.clone()]);
                if *span == 1 {
                    want[*col] = want[*col].max(wide);
                }
            }
        }
        let room = self
            .width
            .saturating_sub(SPACE * (columns as u16 - 1))
            .max(columns as u16);
        let widths = share(&want, room);
        let starts: Vec<u16> = widths
            .iter()
            .scan(0, |x, width| {
                let at = *x;
                *x += width + SPACE;
                Some(at)
            })
            .collect();
        for (nth, cells) in all.iter().enumerate() {
            let at = rows.start + nth;
            let block = &blocks[at];
            let head = block
                .props
                .get("table")
                .and_then(|table| table.get("head"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let shown = Shown {
                text: block.text.clone(),
                parts: vec![(0, From::Text(0))],
            };
            let faces = faces(block);
            let mut made: Vec<Line> = Vec::new();
            for (col, span, range, align) in cells.iter().filter(|cell| cell.0 < columns) {
                let last = (col + span - 1).min(columns - 1);
                let width = starts[last] + widths[last] - starts[*col];
                for (row, line) in text::wrap(&block.text[range.clone()], width, width)
                    .into_iter()
                    .enumerate()
                {
                    let line = range.start + line.start..range.start + line.end;
                    if made.len() <= row {
                        let mut new = Line::new(at, if head { Look::Head } else { Look::Text });
                        (new.start, new.end) = (line.start, line.end);
                        made.push(new);
                    }
                    let words = text::width(block.text[line.clone()].trim_end());
                    let x = starts[*col]
                        + match align.as_str() {
                            "center" => width.saturating_sub(words) / 2,
                            "end" => width.saturating_sub(words),
                            _ => 0,
                        };
                    made[row].start = made[row].start.min(line.start);
                    made[row].end = made[row].end.max(line.end);
                    self.place(&shown, &faces, line, x, &mut made[row]);
                }
            }
            for line in &mut made {
                line.letters
                    .iter_mut()
                    .for_each(|letter| letter.face &= !self::SPACE);
            }
            for line in made {
                self.push(line);
            }
            self.out.shown[at] = shown.text;
            if head {
                self.push(Line::new(at, Look::Hairline));
            }
        }
    }

    /// A table on a page: hairlines between its cells, each of which can be written in.
    fn grid(&mut self, block: &Block, at: usize, left: u16) {
        let room = (self.left + self.width).saturating_sub(left);
        let plan = grid::plan(block, room);
        let aside = self
            .setting
            .writing
            .and_then(|writing| writing.aside.get(&block.id).copied())
            .unwrap_or(0)
            .min(plan.wide.saturating_sub(room));
        let caret = self
            .setting
            .writing
            .filter(|writing| writing.caret.0 == at)
            .map(|writing| writing.caret.1);
        let cells = grid::cells(block);
        let heading = grid::heading(block);
        let shown = Shown::of(block, caret);
        let faces = faces(block);
        let seen = |x: u16| x.checked_sub(aside).filter(|x| *x < room).map(|x| x + left);
        let rule = |first: bool| {
            let mut words = String::new();
            for x in aside..(aside + room).min(plan.wide) {
                let cross = plan.columns[1..].iter().any(|(at, _)| at - 2 == x);
                words.push(if cross { '┼' } else { '─' });
            }
            let mut line = Line::new(at, Look::Blank);
            line.signs.push(Sign {
                x: left,
                text: words,
                tone: Tone::Line,
            });
            // Where there is more to the side.
            for (more, x, mark) in [
                (aside > 0, left, "‹"),
                (plan.wide > aside + room, left + room - 1, "›"),
            ] {
                if more && first {
                    line.signs.push(Sign {
                        x,
                        text: mark.into(),
                        tone: Tone::Accent,
                    });
                }
            }
            line
        };
        let wrapped: Vec<Vec<Vec<Range<usize>>>> = cells
            .iter()
            .map(|row| {
                row.iter()
                    .zip(&plan.columns)
                    .map(|(cell, (_, width))| {
                        let words = &block.text[cell.clone()];
                        text::wrap(words, *width, *width)
                            .into_iter()
                            .map(|line| cell.start + line.start..cell.start + line.end)
                            .collect()
                    })
                    .collect()
            })
            .collect();
        // One line to a row needs no rules to tell the rows apart.
        let tall = wrapped.iter().flatten().any(|cell| cell.len() > 1);
        let math = |line: &Range<usize>| {
            faces[line.clone()]
                .iter()
                .any(|face| face & self::face::MATH != 0)
        };
        for (nth, row) in wrapped.iter().enumerate() {
            let high = row.iter().map(Vec::len).max().unwrap_or(1);
            for part in 0..high {
                let look = if nth == 0 && heading {
                    Look::Head
                } else {
                    Look::Row
                };
                let mut line = Line::new(at, look);
                line.start = usize::MAX;
                for (column, words) in row.iter().enumerate() {
                    let (x, width) = plan.columns[column];
                    if column > 0
                        && let Some(x) = seen(x - 2)
                    {
                        line.signs.push(Sign {
                            x,
                            text: "│".into(),
                            tone: Tone::Line,
                        });
                    }
                    let Some(words) = words.get(part) else {
                        continue;
                    };
                    line.start = line.start.min(words.start);
                    line.end = line.end.max(words.end);
                    let bare = block.text[words.clone()].trim_end_matches('\n');
                    let long = text::width(bare.trim_end()).min(width);
                    let push = match grid::align(block, column) {
                        Some("center") => (width - long) / 2,
                        Some("right") => width - long,
                        _ => 0,
                    };
                    let from = line.letters.len();
                    // Mathematics is shown in place of its source, so the bytes are found again.
                    let range = if math(words) {
                        shown.shown_of(words.start)..shown.shown_of(words.end)
                    } else {
                        let start = shown.shown_of(words.start);
                        start..start + words.len()
                    };
                    self.place(&shown, &faces, range, x + push, &mut line);
                    let mut kept = line.letters.split_off(from);
                    let edge = x + width + 1;
                    kept.retain_mut(|letter| {
                        letter.face &= !SPACE;
                        let fits = letter.x + u16::from(letter.width) <= edge;
                        match seen(letter.x) {
                            Some(x) if fits && x + u16::from(letter.width) <= left + room => {
                                letter.x = x;
                                true
                            }
                            _ => false,
                        }
                    });
                    line.letters.append(&mut kept);
                    let start = x.saturating_sub(1).max(aside);
                    let stop = (x + width + 1).min(aside + room);
                    if start < stop {
                        line.cells.push(Cell {
                            x: start - aside + left,
                            width: stop - start,
                            start: words.start,
                            end: words.end,
                            words: (x + push).clamp(aside, aside + room - 1) - aside + left,
                        });
                    }
                }
                if line.start == usize::MAX {
                    line.start = line.end;
                }
                line.x = line.cells.first().map_or(left, |cell| cell.words);
                self.push(line);
            }
            let last = nth + 1 == wrapped.len();
            if nth == 0 && (heading || (tall && !last)) || (tall && !last) {
                self.push(rule(nth == 0));
            }
        }
        self.out.shown[at] = shown.text;
    }
}

/// What a card says of itself: its mark, and what stands at its end.
fn card_words(block: &Block) -> (&'static str, String) {
    let word = |name: &str| {
        block
            .props
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let size = block.props.get("size").and_then(Value::as_u64);
    let sized = |kind: &str| match size {
        Some(size) => format!("{kind}, {}", crate::room::size(size)),
        None => kind.into(),
    };
    match block.kind.as_str() {
        "video" => ("▶", sized("Video")),
        "audio" => ("♪", sized("Sound")),
        "pdf" => ("▤", sized("PDF")),
        "file" => ("▫", sized("File")),
        "subpage" => ("→", "Page".into()),
        _ => {
            let url = word("url");
            let site = url.split("://").nth(1).unwrap_or(&url);
            let site = site.split('/').next().unwrap_or("");
            ("↗", text::cut(site.trim_start_matches("www."), 28))
        }
    }
}

/// While a line is made: a space hanging at its end.
const SPACE: u16 = 128;

/// Shares `room` between columns wanting `want`: narrow ones get what they ask, the rest is
/// split among the wide.
pub fn share(want: &[u16], room: u16) -> Vec<u16> {
    let mut out = want.to_vec();
    if want.iter().map(|wide| u32::from(*wide)).sum::<u32>() <= u32::from(room) {
        return out;
    }
    let mut open: Vec<usize> = (0..want.len()).collect();
    let mut left = room;
    loop {
        let each = (left / open.len().max(1) as u16).max(1);
        let (fits, wide): (Vec<usize>, Vec<usize>) = open.iter().partition(|at| want[**at] <= each);
        if fits.is_empty() || wide.is_empty() {
            for (nth, at) in open.iter().enumerate() {
                out[*at] =
                    each + u16::from((nth as u16) < left.saturating_sub(each * open.len() as u16));
            }
            return out;
        }
        left = left.saturating_sub(fits.iter().map(|at| want[*at]).sum());
        open = wide;
    }
}

/// Puts a line's right-to-left runs in the order the eye reads them.
fn order(
    line: &mut Line,
    info: &unicode_bidi::BidiInfo,
    para: &unicode_bidi::ParagraphInfo,
    range: &Range<usize>,
    terminal: bool,
) {
    if range.is_empty() || terminal {
        return;
    }
    let (levels, runs) = info.visual_runs(para, range.clone());
    let mut x = line.x;
    let mut out = Vec::with_capacity(line.letters.len());
    // Spaces hanging at the end stay past the edge, whichever way the line runs.
    let (hanging, words): (Vec<Letter>, Vec<Letter>) = line
        .letters
        .iter()
        .partition(|letter| letter.face & SPACE != 0);
    for run in runs {
        let rtl = levels.get(run.start).is_some_and(|level| level.is_rtl());
        let mut some: Vec<Letter> = words
            .iter()
            .filter(|letter| run.contains(&(letter.shown.0 as usize)))
            .copied()
            .collect();
        if rtl {
            some.reverse();
        }
        for mut letter in some {
            letter.x = x;
            if rtl {
                letter.face |= face::MIRROR;
            }
            x += u16::from(letter.width);
            out.push(letter);
        }
    }
    for mut letter in hanging {
        letter.x = x;
        x += u16::from(letter.width);
        out.push(letter);
    }
    line.letters = out;
}

/// A picture's size in cells: as wide as it is, within the room, keeping its shape.
pub fn fit((wide, high): (u32, u32), cols: u16, rows: u16, cell: (u16, u16)) -> (u16, u16) {
    let (cell_w, cell_h) = (f64::from(cell.0.max(1)), f64::from(cell.1.max(1)));
    let (wide, high) = (f64::from(wide.max(1)), f64::from(high.max(1)));
    // A book's pictures are drawn for a page: up to twice their size reads well, more is a blur.
    let scale = (f64::from(cols) * cell_w / wide)
        .min(f64::from(rows) * cell_h / high)
        .min(2.0);
    let cols = (wide * scale / cell_w)
        .round()
        .clamp(1.0, f64::from(cols.max(1)));
    let rows = (high * scale / cell_h)
        .round()
        .clamp(1.0, f64::from(rows.max(1)));
    (cols as u16, rows as u16)
}

impl Flow {
    /// Adds `more` blank lines beside the one at `at`.
    pub fn open_out(&mut self, at: usize, more: usize) {
        let blank = self.lines[at].clone();
        self.lines
            .splice(at..at, std::iter::repeat_n(blank, more))
            .for_each(drop);
        for (row, line) in self.lines.iter_mut().enumerate().skip(at) {
            line.row = row;
        }
        self.rows += more;
        for of in self.of.iter_mut().filter(|of| of.start != usize::MAX) {
            if of.start >= at {
                *of = of.start + more..of.end + more;
            }
        }
    }

    /// A letter's text, with a bracket turned round when it reads from the right.
    pub fn symbol(&self, line: &Line, letter: &Letter) -> &str {
        let text = self.shown.get(line.block).map_or("", |text| {
            &text[letter.shown.0 as usize..letter.shown.1 as usize]
        });
        if letter.face & face::MIRROR != 0 {
            return match text {
                "(" => ")",
                ")" => "(",
                "[" => "]",
                "]" => "[",
                "{" => "}",
                "}" => "{",
                "«" => "»",
                "»" => "«",
                text => text,
            };
        }
        if letter.face & face::NOTE != 0 {
            const SMALL: [&str; 10] = ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"];
            if let Ok(digit) = text.parse::<usize>() {
                return SMALL.get(digit).copied().unwrap_or(text);
            }
        }
        text
    }

    /// The lines standing on some rows, in order.
    pub fn on_rows(&self, rows: Range<usize>) -> impl Iterator<Item = usize> + '_ {
        // Most pages have one line to a row, and then this is all of the search.
        let plain = self.rows == self.lines.len();
        let all = if plain {
            rows.start.min(self.rows)..rows.end.min(self.rows)
        } else {
            0..self.lines.len()
        };
        all.filter(move |nth| rows.contains(&self.lines[*nth].row))
    }

    /// The line on a row, nearest to `x` where columns stand beside each other.
    pub fn line_at(&self, row: usize, x: u16) -> Option<usize> {
        self.on_rows(row..row + 1).min_by_key(|nth| {
            let (left, width) = self.lines[*nth].column;
            if x < left {
                left - x
            } else {
                (x + 1).saturating_sub(left + width)
            }
        })
    }

    /// The line a place is on.
    pub fn line_of(&self, block: usize, at: usize) -> usize {
        let mut best = None;
        for nth in self.of.get(block).cloned().unwrap_or(0..0) {
            let line = &self.lines[nth];
            if line.block != block || line.is_blank() {
                continue;
            }
            let on = if line.cells.is_empty() {
                line.start <= at
            } else {
                line.cells
                    .iter()
                    .any(|cell| (cell.start..=cell.end).contains(&at))
            };
            if best.is_none() || on {
                best = Some(nth);
            }
        }
        best.unwrap_or_else(|| {
            self.lines
                .iter()
                .position(|line| line.block >= block)
                .unwrap_or(self.lines.len().saturating_sub(1))
        })
    }

    /// Splits the lines into pages of `rows`. A heading stays with what follows it, a picture is
    /// never cut, and no page opens with a blank line.
    pub fn pages(&self, rows: usize) -> Vec<Range<usize>> {
        let rows = rows.max(1);
        let mut out = Vec::new();
        let mut start = 0;
        while start < self.lines.len() {
            while start < self.lines.len() && self.lines[start].is_blank() && !out.is_empty() {
                start += 1;
            }
            if start == self.lines.len() {
                break;
            }
            let mut end = (start + rows).min(self.lines.len());
            if end < self.lines.len() {
                let mut full = end;
                if let Look::Picture {
                    row, rows: tall, ..
                } = &self.lines[end].look
                    && *row > 0
                    && usize::from(*tall) <= rows
                {
                    end -= usize::from(*row);
                    if end > start {
                        full = end;
                    }
                }
                loop {
                    let mut last = end;
                    while last > start && self.lines[last - 1].is_blank() {
                        last -= 1;
                    }
                    if last > start && matches!(self.lines[last - 1].look, Look::Heading(_)) {
                        end = last - 1;
                    } else {
                        break;
                    }
                }
                if end <= start {
                    end = full;
                }
            }
            out.push(start..end);
            start = end;
        }
        if out.is_empty() {
            out.push(0..self.lines.len());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn block(kind: &str, text: &str, props: Value) -> Block {
        Block {
            id: format!("{kind}{}", text.len()),
            kind: kind.into(),
            text: text.into(),
            props: props.as_object().cloned().unwrap_or_default(),
            parent: None,
        }
    }

    /// The lines as they'd be seen.
    pub(crate) fn seen(flow: &Flow, width: u16) -> Vec<String> {
        flow.lines
            .iter()
            .map(|line| {
                let mut row = vec![" ".to_string(); usize::from(width) + 8];
                for sign in &line.signs {
                    for (at, c) in sign.text.chars().enumerate() {
                        row[usize::from(sign.x) + at] = c.to_string();
                    }
                }
                for letter in &line.letters {
                    row[usize::from(letter.x)] = flow.symbol(line, letter).to_string();
                    for more in 1..usize::from(letter.width) {
                        row[usize::from(letter.x) + more] = String::new();
                    }
                }
                row.concat().trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn a_table_stands_in_columns() {
        let row = |cells: &[&str], head: bool| {
            let mut at = 0;
            let list: Vec<Value> = cells
                .iter()
                .enumerate()
                .map(|(col, cell)| {
                    let start = at;
                    at += cell.len() + 1;
                    json!({"start": start, "end": start + cell.len(), "col": col, "align": if col == 1 { "end" } else { "start" }})
                })
                .collect();
            block(
                "table_row",
                &cells.join(" "),
                json!({"table": {"table": 0, "columns": 2, "head": head, "cells": list}}),
            )
        };
        let flow = set(
            &[
                row(&["Plate", "Page"], true),
                row(&["A Mad Tea-Party by the river", "84"], false),
            ],
            &Setting::plain(22),
        );
        assert_eq!(
            seen(&flow, 22),
            [
                "Plate             Page",
                "",
                "A Mad Tea-Party     84",
                "by the river"
            ]
        );
        assert_eq!(flow.lines[1].look, Look::Hairline);
    }

    #[test]
    fn lists_nest_and_count() {
        let mut blocks = vec![
            block("number", "one", json!({})),
            block("bullet", "in", json!({})),
            block("number", "two", json!({})),
            block("todo", "done", json!({"checked": true})),
        ];
        blocks[1].parent = Some(blocks[0].id.clone());
        blocks[2].id = "second".into();
        let flow = set(&blocks, &Setting::plain(30));
        assert_eq!(seen(&flow, 30), ["1. one", "   ◦ in", "2. two", "▣ done"]);
    }

    #[test]
    fn readings_are_shown_and_never_counted() {
        let flow = set(
            &[block(
                "paragraph",
                "漢字を読む",
                json!({"ruby": [{"start": 0, "end": 6, "text": "かんじ"}]}),
            )],
            &Setting::plain(40),
        );
        assert_eq!(seen(&flow, 40), ["漢字(かんじ)を読む"]);
        let line = &flow.lines[0];
        assert_eq!((line.start, line.end), (0, 15));
        assert_eq!(line.x_of(6), 12);
        assert_eq!(line.byte_at(12), 6);
    }

    #[test]
    fn right_to_left_reads_from_the_right() {
        let flow = set(
            &[block("paragraph", "אבג (דה)", json!({}))],
            &Setting::plain(12),
        );
        assert_eq!(seen(&flow, 12), ["    (הד) גבא"]);
        assert_eq!(flow.lines[0].x_of(0), 12);
        assert_eq!(flow.lines[0].byte_at(12), 0);
        let kept = set(
            &[block("paragraph", "אבג", json!({}))],
            &Setting {
                terminal_orders: true,
                ..Setting::plain(12)
            },
        );
        assert_eq!(seen(&kept, 12), ["         אבג"]);
    }

    #[test]
    fn pages_keep_headings_and_pictures_whole() {
        let blocks = [
            block("paragraph", "one", json!({})),
            block("paragraph", "two", json!({})),
            block("heading", "Next", json!({})),
            block("paragraph", "three", json!({})),
            block(
                "figure",
                "\u{fffc}",
                json!({"picture": {"file": "a.png", "width": 100, "height": 100}}),
            ),
        ];
        let flow = set(
            &blocks,
            &Setting {
                tallest: 5,
                ..Setting::plain(30)
            },
        );
        let pages = flow.pages(7);
        assert!(
            matches!(flow.lines[pages[1].start].look, Look::Heading(_)),
            "{pages:?}"
        );
        for page in &pages {
            assert!(page.len() <= 7);
            assert!(!flow.lines[page.start].is_blank());
            if let Look::Picture { row, .. } = flow.lines[page.start].look {
                assert_eq!(row, 0);
            }
        }
        assert_eq!(pages.last().unwrap().end, flow.lines.len());
    }

    #[test]
    fn odd_spans_are_let_go() {
        let odd = block(
            "paragraph",
            "é",
            json!({"styles": [{"start": 1, "end": 2, "style": "Bold"}, {"start": 0, "end": 900, "style": "ITALIC"}], "links": 7}),
        );
        assert_eq!(faces(&odd), [face::ITALIC, face::ITALIC]);
    }
}
