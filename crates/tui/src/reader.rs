//! Reading. At rest there is the text, a small page number and the line of keys, which can be
//! hidden; everything else comes when it is asked for and goes again.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use luce_api::{Block, Chapter, Hit, Item, ItemKind, Mark, Place, Spot, Text};
use ratatui::layout::Rect;
use serde_json::{Value, json};

use crate::flow::{self, Flow, Setting};
use crate::foot::{self, Hint};
use crate::keys::{Act, On};
use crate::moon;
use crate::page::{self, Frame, LEAST, MOST, Pos, Wash};
use crate::pictures::Pictures;
use crate::room::{Out, PACE, Room, minutes};
use crate::sheet::{Sheet, To, follow, row_back};
use crate::shelf::area_mid;
use crate::stage::{Stage, ink, rect, strong};
use crate::text;
use crate::theme::MARKS;
use crate::worker::Tag;

/// How long a place is held before it is saved, so leafing through doesn't save every page.
const SETTLE: Duration = Duration::from_millis(400);
/// How long the bars stay after they were called.
const LINGER: Duration = Duration::from_millis(3500);

/// Where to stand once a chapter's text is here.
#[derive(Debug, Clone, PartialEq)]
enum Want {
    Spot(Spot),
    /// The first of these words in a block.
    Words(String, String),
    Start,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Letter,
    Word,
    Sentence,
    Paragraph,
}

/// Words picked out. It runs from the earlier of its two ends to the later.
#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    fixed: (Pos, Pos),
    moving: (Pos, Pos),
    unit: Unit,
    /// The plain arrows take in more.
    grow: bool,
    /// The highlight it stands on.
    pub mark: Option<String>,
}

impl Select {
    pub fn range(&self) -> (Pos, Pos) {
        (
            self.fixed.0.min(self.moving.0),
            self.fixed.1.max(self.moving.1),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Contents,
    Notes,
}

struct Found {
    query: String,
    hits: Vec<Hit>,
    at: usize,
}

/// A note the book refers to, shown where you are.
struct Aside {
    chapter: u32,
    block: Value,
    words: Option<String>,
}

pub struct Reader {
    pub item: Item,
    contents: Vec<Chapter>,
    texts: HashMap<u32, Text>,
    pub chapter: u32,
    /// The chapter's blocks as shown: its opening, then its text.
    blocks: Vec<Block>,
    flow: Flow,
    pages: Vec<Range<usize>>,
    /// What the layout was made for.
    set_for: Option<(u32, u16, u16, bool, usize)>,
    pub page: usize,
    /// The first line on screen, for what scrolls.
    top: usize,
    want: Option<Want>,
    /// The first words on the page. A new layout comes back to them.
    pub here: Spot,
    save_at: Option<Instant>,
    marks: Vec<Mark>,
    pub select: Option<Select>,
    /// The letter pressed on, and whether the mouse has moved since.
    drag: Option<((Pos, Pos), bool)>,
    /// When the wheel last moved.
    rolled: Option<Instant>,
    panel: Option<Panel>,
    panel_at: usize,
    panel_top: usize,
    bars_until: Option<Instant>,
    found: Option<Found>,
    link: Option<usize>,
    before: Vec<(u32, Spot)>,
    aside: Option<Aside>,
    pub ended: bool,
    frame: Option<Frame>,
    /// What is on screen: where each column is, and its lines.
    leaves: Vec<(Rect, Range<usize>)>,
    failed: Option<String>,
}

impl Reader {
    pub fn open(item: Item, at: Option<(u32, Option<String>)>, room: &mut Room) -> Self {
        let id = item.id.clone();
        room.ask(
            Tag::Contents(id.clone()),
            "text.contents",
            json!({"id": id}),
        );
        room.ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id}));
        let mut new = Self {
            item,
            contents: Vec::new(),
            texts: HashMap::new(),
            chapter: 0,
            blocks: Vec::new(),
            flow: Flow::default(),
            pages: Vec::new(),
            set_for: None,
            page: 0,
            top: 0,
            want: None,
            here: Spot::default(),
            save_at: None,
            marks: Vec::new(),
            select: None,
            drag: None,
            rolled: None,
            panel: None,
            panel_at: 0,
            panel_top: 0,
            bars_until: Some(room.now + LINGER),
            found: None,
            link: None,
            before: Vec::new(),
            aside: None,
            ended: false,
            frame: None,
            leaves: Vec::new(),
            failed: None,
        };
        match at {
            Some((chapter, block)) => new.go(
                chapter,
                block.map_or(Want::Start, |block| Want::Spot(Spot { block, at: 0 })),
                room,
            ),
            None => room.ask(Tag::Place(id.clone()), "place.get", json!({"id": id})),
        }
        new
    }

    /// An article scrolls, a book turns pages.
    fn scrolls(&self) -> bool {
        self.item.kind == ItemKind::Article
    }

    fn fetch(&mut self, chapter: u32, room: &mut Room) {
        let id = self.item.id.clone();
        room.ask(
            Tag::Text(id.clone(), chapter),
            "text.read",
            json!({"id": id, "chapter": chapter}),
        );
    }

    fn go(&mut self, chapter: u32, want: Want, room: &mut Room) {
        self.ended = false;
        self.link = None;
        self.aside = None;
        self.select = None;
        self.want = Some(want);
        if self.chapter != chapter || self.blocks.is_empty() {
            self.chapter = chapter;
            self.set_for = None;
            self.blocks.clear();
            if self.texts.contains_key(&chapter) {
                self.show(room)
            } else {
                self.fetch(chapter, room)
            }
        }
        self.save_at = Some(room.now + SETTLE);
    }

    pub fn put_place(&mut self, place: Place, room: &mut Room) {
        let want = if place.spot.block.is_empty() {
            Want::Start
        } else {
            Want::Spot(place.spot)
        };
        self.go(place.chapter, want, room);
        self.save_at = None;
    }

    pub fn put_contents(&mut self, contents: Vec<Chapter>) {
        self.contents = contents;
    }

    pub fn put_marks(&mut self, marks: Vec<Mark>) {
        let order: HashMap<&str, usize> = self
            .blocks
            .iter()
            .enumerate()
            .map(|(at, block)| (block.id.as_str(), at))
            .collect();
        let mut marks = marks;
        marks.sort_by_key(|mark| {
            (
                mark.chapter,
                order.get(mark.start.block.as_str()).copied(),
                mark.start.at,
            )
        });
        self.marks = marks;
        self.panel_at = self
            .panel_at
            .min(self.marks.len().saturating_sub(1).max(self.contents.len()));
    }

    pub fn put_text(&mut self, text: Text, room: &mut Room) {
        let chapter = text.chapter.index;
        self.texts.insert(chapter, text);
        if let Some(aside) = &mut self.aside
            && aside.chapter == chapter
            && aside.words.is_none()
        {
            aside.words = Some(words_of(&self.texts[&chapter], &aside.block));
        }
        if chapter == self.chapter && self.blocks.is_empty() {
            self.show(room);
        }
    }

    pub fn fail(&mut self, words: String) {
        if self.blocks.is_empty() {
            self.failed = Some(words);
        }
    }

    /// Lays the chapter out as it opens, and has the next one brought.
    fn show(&mut self, room: &mut Room) {
        let Some(text) = self.texts.get(&self.chapter) else {
            return;
        };
        let of = text.of;
        let mut blocks = text.blocks.clone();
        let line = |kind: &str, text: String| Block {
            kind: kind.into(),
            text,
            ..Default::default()
        };
        let title = if self.scrolls() {
            self.item.title.clone()
        } else {
            text.chapter.title.clone()
        };
        if !named(&mut blocks, &title) && !title.is_empty() {
            blocks.insert(0, line("title", title));
        }
        if let Some(section) = &text.chapter.section {
            blocks.insert(0, line("caption", section.clone()));
        }
        if self.scrolls() {
            let by = self
                .item
                .author
                .iter()
                .cloned()
                .chain([minutes(self.item.words)])
                .collect::<Vec<_>>()
                .join(" · ");
            blocks.insert(1.min(blocks.len()), line("caption", by));
        }
        self.blocks = blocks;
        self.failed = None;
        self.set_for = None;
        let next = self.chapter + 1;
        if next < of && !self.texts.contains_key(&next) {
            self.fetch(next, room);
        }
        // A long book's other chapters can be brought again.
        let near = self.chapter.saturating_sub(2)..=self.chapter + 2;
        self.texts.retain(|chapter, _| near.contains(chapter));
    }

    fn of(&self) -> u32 {
        self.texts
            .get(&self.chapter)
            .map_or(self.item.chapters.max(1), |text| text.of)
    }

    // The layout

    fn set(&mut self, frame: Frame, room: &Room, pictures: &Pictures) {
        let sizes = pictures.sizes.get(&self.item.id);
        let rows = if self.scrolls() {
            frame.rows.min(30)
        } else {
            frame.rows
        };
        let air = room.air || self.scrolls();
        let key = (
            self.chapter,
            frame.measure,
            rows,
            air,
            sizes.map_or(0, HashMap::len),
        );
        if self.set_for == Some(key) && self.want.is_none() {
            return;
        }
        if self.set_for != Some(key) {
            let setting = Setting {
                writing: None,
                width: frame.measure,
                air,
                tallest: rows.saturating_sub(6).max(3),
                cell: room.cell,
                terminal_orders: room.terminal_orders,
                folded: None,
                sizes,
            };
            self.flow = flow::set(&self.blocks, &setting);
            self.open_out(frame.rows);
            self.pages = self.flow.pages(usize::from(frame.rows));
            self.set_for = Some(key);
        }
        let want = self
            .want
            .take()
            .unwrap_or_else(|| Want::Spot(self.here.clone()));
        let want = match want {
            Want::Words(block, query) => {
                let one = self.blocks.iter().find(|one| one.id == block);
                let at = one.and_then(|one| matches(&one.text, &query).first().map(|at| at.start));
                Want::Spot(Spot {
                    block,
                    at: at.unwrap_or(0) as u32,
                })
            }
            want => want,
        };
        let line = match &want {
            Want::Start | Want::Words(..) => 0,
            Want::End => self.flow.lines.len().saturating_sub(1),
            Want::Spot(spot) => self
                .blocks
                .iter()
                .position(|block| block.id == spot.block && !block.id.is_empty())
                .map_or(0, |block| self.flow.line_of(block, spot.at as usize)),
        };
        self.show_line(line, frame);
        // The place asked for, not where its page begins: a window made narrow and wide again
        // comes back to it.
        if let Want::Spot(spot) = &want
            && self.blocks.iter().any(|block| block.id == spot.block)
        {
            self.here = spot.clone();
        }
        if want == Want::End && self.scrolls() {
            self.top = self
                .flow
                .lines
                .len()
                .saturating_sub(usize::from(frame.rows));
        }
    }

    /// Air under a chapter's title.
    fn open_out(&mut self, rows: u16) {
        if rows < 16 || self.scrolls() {
            return;
        }
        if let Some(last) = self
            .flow
            .lines
            .iter()
            .rposition(|line| line.look == flow::Look::Title)
            && self
                .flow
                .lines
                .get(last + 1)
                .is_some_and(|line| line.is_blank())
        {
            self.flow.open_out(last + 1, 2);
        }
    }

    fn show_line(&mut self, line: usize, frame: Frame) {
        let page = self
            .pages
            .iter()
            .position(|page| page.contains(&line))
            .unwrap_or(self.pages.len().saturating_sub(1));
        self.page = page - page % usize::from(frame.columns);
        // A line's own block opens the screen, with its blank line left out.
        self.top = line.min(self.last_top(frame));
        self.remember();
    }

    fn last_top(&self, frame: Frame) -> usize {
        self.flow
            .lines
            .len()
            .saturating_sub(usize::from(frame.rows))
    }

    fn on_screen(&self) -> Range<usize> {
        let Some(frame) = self.frame else { return 0..0 };
        if self.scrolls() {
            return self.top..(self.top + usize::from(frame.rows)).min(self.flow.lines.len());
        }
        let last = (self.page + usize::from(frame.columns)).min(self.pages.len());
        match (self.pages.get(self.page), self.pages[..last].last()) {
            (Some(first), Some(last)) => first.start..last.end,
            _ => 0..0,
        }
    }

    fn remember(&mut self) {
        let start = if self.scrolls() {
            self.top
        } else {
            self.pages.get(self.page).map_or(0, |page| page.start)
        };
        let line = self.flow.lines[start.min(self.flow.lines.len())..]
            .iter()
            .find(|line| !line.is_blank() && !self.blocks[line.block].id.is_empty());
        if let Some(line) = line {
            self.here = Spot {
                block: self.blocks[line.block].id.clone(),
                at: line.start as u32,
            };
        }
    }

    // Moving

    fn turn(&mut self, on: bool, room: &mut Room) {
        let Some(frame) = self.frame else { return };
        self.link = None;
        self.aside = None;
        if self.ended {
            self.ended = on;
            return;
        }
        let more = if self.scrolls() {
            let step = usize::from(frame.rows).saturating_sub(2).max(1);
            let last = self.last_top(frame);
            let old = self.top;
            self.top = if on {
                (self.top + step).min(last)
            } else {
                self.top.saturating_sub(step)
            };
            old != self.top
        } else {
            let step = usize::from(frame.columns);
            let to = if on {
                Some(self.page + step).filter(|page| *page < self.pages.len())
            } else {
                self.page.checked_sub(step)
            };
            if let Some(to) = to {
                self.page = to;
            }
            to.is_some()
        };
        if more {
            self.moved(room);
        } else if on && self.chapter + 1 < self.of() {
            self.go(self.chapter + 1, Want::Start, room);
        } else if on {
            self.finish(room);
        } else if self.chapter > 0 {
            self.go(self.chapter - 1, Want::End, room);
        }
    }

    fn scroll(&mut self, lines: isize, room: &mut Room) {
        let Some(frame) = self.frame else { return };
        let old = self.top;
        self.top = self
            .top
            .saturating_add_signed(lines)
            .min(self.last_top(frame));
        if self.top == old {
            self.turn(lines > 0, room);
        } else {
            self.moved(room);
        }
    }

    fn moved(&mut self, room: &mut Room) {
        self.remember();
        self.save_at = Some(room.now + SETTLE);
    }

    fn finish(&mut self, room: &mut Room) {
        self.ended = true;
        self.select = None;
        self.save_now(room);
        if !self.item.finished {
            self.item.finished = true;
            room.ask(
                Tag::Quiet,
                "item.set",
                json!({"id": self.item.id, "finished": true}),
            );
        }
    }

    pub fn tick(&mut self, room: &mut Room) {
        if self.save_at.is_some_and(|at| at <= room.now) {
            self.save_now(room);
        }
    }

    pub fn next_wake(&self) -> Option<Instant> {
        [self.save_at, self.bars_until].into_iter().flatten().min()
    }

    pub fn save_now(&mut self, room: &mut Room) {
        if self.save_at.take().is_some() && !self.here.block.is_empty() {
            room.ask(
                Tag::Quiet,
                "place.set",
                json!({"id": self.item.id, "chapter": self.chapter, "spot": self.here}),
            );
        }
    }

    fn show_pos(&mut self, at: Pos, room: &mut Room) {
        let line = self.flow.line_of(at.0, at.1);
        if !self.on_screen().contains(&line)
            && let Some(frame) = self.frame
        {
            if self.scrolls() {
                self.top = if line < self.top {
                    line
                } else {
                    (line + 1).saturating_sub(usize::from(frame.rows))
                };
                self.remember();
            } else {
                self.show_line(line, frame);
            }
            self.save_at = Some(room.now + SETTLE);
        }
    }

    // Selecting

    fn speaks(&self, block: usize) -> bool {
        self.blocks.get(block).is_some_and(|block| {
            !block.id.is_empty()
                && !block.text.trim().is_empty()
                && !matches!(flow::kind(block), "figure" | "divider")
        })
    }

    fn units(&self, block: usize, unit: Unit) -> Vec<Range<usize>> {
        let text = &self.blocks[block].text;
        match unit {
            Unit::Letter => {
                let mut at = 0;
                std::iter::from_fn(|| {
                    let start = at;
                    at = text::after(text, at);
                    (start < text.len()).then_some(start..at)
                })
                .collect()
            }
            Unit::Word => {
                let words: Vec<_> = text::words(text).collect();
                if words.is_empty() {
                    vec![0..text.len()]
                } else {
                    words
                }
            }
            Unit::Sentence => text::sentences(text),
            Unit::Paragraph => vec![0..text.trim_end().len()],
        }
    }

    fn unit_at(&self, (block, at): Pos, unit: Unit) -> (Pos, Pos) {
        let units = self.units(block, unit);
        let one = units
            .iter()
            .find(|one| one.end > at)
            .or(units.last())
            .cloned()
            .unwrap_or(0..0);
        ((block, one.start), (block, one.end))
    }

    fn next_unit(&self, (from, to): (Pos, Pos), unit: Unit, on: bool) -> Option<(Pos, Pos)> {
        let (block, units) = (from.0, self.units(from.0, unit));
        let near = if on {
            units.iter().find(|one| one.start >= to.1)
        } else {
            units.iter().rfind(|one| one.end <= from.1)
        };
        if let Some(one) = near {
            return Some(((block, one.start), (block, one.end)));
        }
        let mut others: Box<dyn Iterator<Item = usize>> = if on {
            Box::new(block + 1..self.blocks.len())
        } else {
            Box::new((0..block).rev())
        };
        let block = others.find(|block| self.speaks(*block))?;
        let units = self.units(block, unit);
        let one = if on { units.first() } else { units.last() }?;
        Some(((block, one.start), (block, one.end)))
    }

    fn start_select(&mut self) {
        let screen = self.on_screen();
        let line = self.flow.lines[screen.clone()]
            .iter()
            .find(|line| line.has_text() && self.speaks(line.block));
        let Some(line) = line else { return };
        let mut one = self.unit_at((line.block, line.start), Unit::Word);
        if one.0.1 < line.start {
            one = self.next_unit(one, Unit::Word, true).unwrap_or(one);
        }
        // After a search, at what was found.
        if self.found.is_some()
            && let Some(block) = self.blocks.iter().position(|one| one.id == self.here.block)
            && (screen.contains(&self.flow.line_of(block, self.here.at as usize)))
        {
            one = self.unit_at((block, self.here.at as usize), Unit::Word);
        }
        self.link = None;
        self.aside = None;
        self.select = Some(Select {
            fixed: one,
            moving: one,
            unit: Unit::Word,
            grow: false,
            mark: None,
        });
        self.on_mark();
    }

    /// Notes which highlight the selection lies in.
    fn on_mark(&mut self) {
        let Some(select) = &self.select else { return };
        let (from, to) = select.range();
        let mark = self
            .mark_ranges()
            .find(|(_, start, end)| *start <= from && to <= *end)
            .map(|(mark, ..)| mark.id.clone());
        if let Some(select) = &mut self.select {
            select.mark = mark;
        }
    }

    fn move_select(&mut self, act: &Act, room: &mut Room) {
        let Some(select) = self.select.clone() else {
            return;
        };
        let grow = select.grow
            || matches!(
                act,
                Act::GrowLeft | Act::GrowRight | Act::GrowUp | Act::GrowDown
            );
        let moving = match act {
            Act::Right | Act::GrowRight => self.next_unit(select.moving, select.unit, true),
            Act::Left | Act::GrowLeft => self.next_unit(select.moving, select.unit, false),
            _ => {
                let down = matches!(act, Act::Down | Act::GrowDown);
                let from = self.flow.line_of(select.moving.0.0, select.moving.0.1);
                let x = self.flow.lines[from].x_of(select.moving.0.1);
                let fits = |nth: &usize| {
                    self.flow.lines[*nth].has_text() && self.speaks(self.flow.lines[*nth].block)
                };
                let to = if down {
                    (from + 1..self.flow.lines.len()).find(fits)
                } else {
                    (0..from).rev().find(fits)
                };
                to.map(|nth| {
                    let line = &self.flow.lines[nth];
                    self.unit_at(
                        (
                            line.block,
                            line.byte_at(x).min(
                                text::before(&self.blocks[line.block].text, line.end)
                                    .max(line.start),
                            ),
                        ),
                        select.unit,
                    )
                })
            }
        };
        let Some(moving) = moving else { return };
        let fixed = if grow { select.fixed } else { moving };
        self.select = Some(Select {
            fixed,
            moving,
            mark: None,
            ..select
        });
        self.show_pos(
            if moving.0 < fixed.0 {
                moving.0
            } else {
                moving.1
            },
            room,
        );
        self.on_mark();
    }

    fn by_unit(&mut self, unit: Unit) {
        let Some(select) = self.select.clone() else {
            return;
        };
        let (from, to) = select.range();
        let first = self.unit_at(from, unit);
        let last = if to.1 > 0 {
            self.unit_at((to.0, text::before(&self.blocks[to.0].text, to.1)), unit)
        } else {
            first
        };
        let (fixed, moving) = if select.grow {
            (first, last)
        } else {
            (first, first)
        };
        self.select = Some(Select {
            fixed,
            moving,
            unit,
            ..select
        });
        self.on_mark();
    }

    fn selected_text(&self) -> String {
        let Some(select) = &self.select else {
            return String::new();
        };
        let (from, to) = select.range();
        let part = |block: usize| {
            let text = &self.blocks[block].text;
            let start = if block == from.0 { from.1 } else { 0 };
            let end = if block == to.0 { to.1 } else { text.len() };
            text[start..end].to_string()
        };
        (from.0..=to.0)
            .filter(|block| self.speaks(*block))
            .map(part)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn spots(&self) -> Option<(Spot, Spot)> {
        let (from, to) = self.select.as_ref()?.range();
        let spot = |(block, at): Pos| Spot {
            block: self.blocks[block].id.clone(),
            at: at as u32,
        };
        Some((spot(from), spot(to)))
    }

    /// This chapter's highlights, as places on the page.
    fn mark_ranges(&self) -> impl Iterator<Item = (&Mark, Pos, Pos)> {
        let find = |spot: &Spot| self.blocks.iter().position(|block| block.id == spot.block);
        self.marks
            .iter()
            .filter(|mark| mark.chapter == self.chapter)
            .filter_map(move |mark| {
                Some((
                    mark,
                    (find(&mark.start)?, mark.start.at as usize),
                    (find(&mark.end)?, mark.end.at as usize),
                ))
            })
    }

    // Links

    fn links_here(&self) -> Vec<(Pos, Pos, Value)> {
        let screen = self.on_screen();
        let lines = &self.flow.lines[screen];
        let mut out = Vec::new();
        let blocks: std::collections::BTreeSet<usize> =
            lines.iter().map(|line| line.block).collect();
        for block in blocks {
            for (range, link) in flow::spans(&self.blocks[block], "links") {
                if lines.iter().any(|line| {
                    line.block == block
                        && line.has_text()
                        && (line.start..line.end).contains(&range.start)
                }) {
                    out.push(((block, range.start), (block, range.end), link.clone()));
                }
            }
        }
        out
    }

    fn follow(&mut self, link: &Value, room: &mut Room) {
        if let Some(url) = link.get("url").and_then(Value::as_str) {
            room.out.push(Out::Browse(url.into()));
            return;
        }
        let Some(chapter) = link.get("chapter").and_then(Value::as_u64) else {
            return;
        };
        let chapter = chapter as u32;
        let block = link.get("block").cloned().unwrap_or(Value::Null);
        if link.get("note").and_then(Value::as_bool).unwrap_or(false) {
            let words = self.texts.get(&chapter).map(|text| words_of(text, &block));
            if words.is_none() {
                self.fetch(chapter, room);
            }
            self.aside = Some(Aside {
                chapter,
                block,
                words,
            });
            return;
        }
        self.before.push((self.chapter, self.here.clone()));
        let id = match (&block, self.texts.get(&chapter)) {
            (Value::String(id), _) => Some(id.clone()),
            (Value::Number(at), Some(text)) => at
                .as_u64()
                .and_then(|at| text.blocks.get(at as usize))
                .map(|block| block.id.clone()),
            _ => None,
        };
        self.go(
            chapter,
            id.map_or(Want::Start, |block| Want::Spot(Spot { block, at: 0 })),
            room,
        );
        room.say_with("Followed a link.", "Go back", Act::GoBack);
    }

    // What was asked

    pub fn take_hits(&mut self, query: String, hits: Vec<Hit>, at: usize, room: &mut Room) {
        let hits: Vec<Hit> = hits
            .into_iter()
            .filter(|hit| hit.item == self.item.id && hit.what != "title")
            .collect();
        self.found = Some(Found {
            query,
            at: at.min(hits.len().saturating_sub(1)),
            hits,
        });
        self.show_hit(room);
    }

    fn show_hit(&mut self, room: &mut Room) {
        let Some(found) = &self.found else { return };
        let Some(hit) = found.hits.get(found.at) else {
            return;
        };
        let words = format!("{} of {}", found.at + 1, found.hits.len());
        let (chapter, block, query) = (hit.chapter, hit.block.clone(), found.query.clone());
        self.go(chapter, Want::Start, room);
        if let Some(block) = block {
            self.want = Some(Want::Words(block, query.clone()));
        }
        room.say(format!(
            "{words} for “{query}”. n for the next, Shift-N for the one before."
        ));
    }

    /// Does what was asked. Gives back what isn't the reader's to do.
    pub fn act(&mut self, act: Act, room: &mut Room) -> Option<Act> {
        if self.panel.is_some()
            && matches!(
                act,
                Act::Up | Act::Down | Act::Enter | Act::Unmark | Act::Note
            )
        {
            self.in_panel(&act, room);
            return None;
        }
        match act {
            Act::Next => self.turn(true, room),
            Act::Prev => self.turn(false, room),
            Act::Down
            | Act::Up
            | Act::Left
            | Act::Right
            | Act::GrowLeft
            | Act::GrowRight
            | Act::GrowUp
            | Act::GrowDown
                if self.select.is_some() =>
            {
                self.move_select(&act, room)
            }
            Act::Down if self.scrolls() => self.scroll(1, room),
            Act::Up if self.scrolls() => self.scroll(-1, room),
            Act::Down => self.turn(true, room),
            Act::Up => self.turn(false, room),
            Act::NextChapter if self.chapter + 1 < self.of() => {
                self.go(self.chapter + 1, Want::Start, room)
            }
            Act::PrevChapter if self.chapter > 0 => self.go(self.chapter - 1, Want::Start, room),
            Act::NextChapter => room.say("This is the last chapter."),
            Act::PrevChapter => room.say("This is the first chapter."),
            Act::ChapterStart => self.go(self.chapter, Want::Start, room),
            Act::ChapterEnd => self.go(self.chapter, Want::End, room),
            Act::Chapter(chapter) => {
                self.go(chapter, Want::Start, room);
                self.close_floating();
            }
            Act::MarkAt(at) => {
                if let Some(mark) = self.marks.get(at) {
                    let (chapter, spot) = (mark.chapter, mark.start.clone());
                    self.panel_at = at;
                    self.go(chapter, Want::Spot(spot), room);
                    self.close_floating();
                }
            }
            Act::Contents => self.toggle(Panel::Contents),
            Act::Notes => self.toggle(Panel::Notes),
            Act::NextHit | Act::PrevHit => {
                let on = act == Act::NextHit;
                match &mut self.found {
                    Some(found) if !found.hits.is_empty() => {
                        let count = found.hits.len();
                        found.at = if on {
                            (found.at + 1) % count
                        } else {
                            (found.at + count - 1) % count
                        };
                        self.show_hit(room);
                    }
                    _ => return Some(Act::Find),
                }
            }
            Act::Links => {
                let count = self.links_here().len();
                self.aside = None;
                self.link = if count == 0 {
                    None
                } else {
                    Some(self.link.map_or(0, |at| (at + 1) % count))
                };
                if count == 0 {
                    room.say("No links on this page.");
                }
            }
            Act::Enter if self.ended => return Some(Act::Library),
            Act::Enter => {
                if let Some((.., link)) = self
                    .link
                    .and_then(|at| self.links_here().into_iter().nth(at))
                {
                    self.follow(&link, room);
                }
            }
            Act::GoBack => match self.before.pop() {
                Some((chapter, spot)) => self.go(chapter, Want::Spot(spot), room),
                None => room.say("No link was followed."),
            },
            Act::Bars => {
                self.bars_until = if self.bars(room) {
                    None
                } else {
                    Some(room.now + LINGER * 2)
                }
            }
            Act::Wider | Act::Narrower => {
                room.aim = if act == Act::Wider {
                    (room.aim + 2).min(MOST)
                } else {
                    room.aim.saturating_sub(2).max(LEAST)
                };
                room.say(format!("Lines of up to {} letters.", room.aim));
            }
            Act::Air => room.air = !room.air,
            Act::Select => self.start_select(),
            Act::ByLetter => self.by_unit(Unit::Letter),
            Act::ByWord => self.by_unit(Unit::Word),
            Act::BySentence => self.by_unit(Unit::Sentence),
            Act::ByParagraph => self.by_unit(Unit::Paragraph),
            Act::Grow => {
                if let Some(select) = &mut self.select {
                    select.grow = !select.grow;
                    let words = if select.grow {
                        "The arrows now take in more."
                    } else {
                        "The arrows now move."
                    };
                    room.say(words);
                }
            }
            Act::Mark(color) => self.highlight(MARKS[color.min(3)], room),
            Act::Unmark => match self.select.take().and_then(|select| select.mark) {
                Some(mark) => self.unmark(&mark, room),
                None => room.say("There is no highlight here."),
            },
            Act::Note => self.note(room),
            Act::Copy => {
                let words = self.selected_text();
                if !words.is_empty() {
                    room.out.push(Out::Copy(words));
                    room.say("Copied.");
                }
                self.select = None;
            }
            Act::Undo | Act::Redo => {
                let redo = act == Act::Redo;
                let id = self.item.id.clone();
                room.ask(
                    Tag::Stepped {
                        item: id.clone(),
                        redo,
                    },
                    if redo { "history.redo" } else { "history.undo" },
                    json!({"id": id}),
                );
            }
            Act::Close => {
                if self.select.take().is_some()
                    || self.aside.take().is_some()
                    || self.link.take().is_some()
                    || self.panel.take().is_some()
                    || self.found.take().is_some()
                {
                    return None;
                }
                return Some(Act::Library);
            }
            other => return Some(other),
        }
        None
    }

    fn highlight(&mut self, color: &str, room: &mut Room) {
        let id = self.item.id.clone();
        let Some(select) = &self.select else { return };
        if let Some(mark) = select.mark.clone() {
            room.ask(
                Tag::MarkMade(id.clone()),
                "mark.set",
                json!({"id": id, "mark": mark, "color": color}),
            );
        } else if let Some((start, end)) = self.spots() {
            room.ask(
                Tag::MarkMade(id.clone()),
                "mark.add",
                json!({"id": id, "start": start, "end": end, "color": color}),
            );
        }
        self.select = None;
    }

    fn unmark(&mut self, mark: &str, room: &mut Room) {
        let id = self.item.id.clone();
        room.ask(
            Tag::MarkMade(id.clone()),
            "mark.delete",
            json!({"id": id, "mark": mark}),
        );
        room.say_with("Highlight removed.", "Undo", Act::Undo);
    }

    fn note(&mut self, room: &mut Room) {
        let Some(select) = &self.select else { return };
        let item = self.item.id.clone();
        let old = select
            .mark
            .as_ref()
            .and_then(|id| self.marks.iter().find(|mark| mark.id == *id));
        let (to, words) = match (old, self.spots()) {
            (Some(mark), _) => (
                To::Note {
                    item,
                    mark: mark.id.clone(),
                },
                mark.note.clone(),
            ),
            (None, Some((start, end))) => (To::NewNote { item, start, end }, String::new()),
            _ => return,
        };
        self.select = None;
        room.sheet = Some(note_sheet(to, words));
    }

    fn toggle(&mut self, panel: Panel) {
        if self.panel == Some(panel) {
            self.panel = None;
            return;
        }
        self.panel = Some(panel);
        self.panel_at = match panel {
            Panel::Contents => self
                .contents
                .iter()
                .position(|chapter| chapter.index == self.chapter)
                .unwrap_or(0),
            Panel::Notes => self
                .marks
                .iter()
                .position(|mark| mark.chapter >= self.chapter)
                .unwrap_or(0),
        };
        self.panel_top = 0;
    }

    /// A panel over the page has done its work once it took you somewhere.
    fn close_floating(&mut self) {
        if self
            .frame
            .is_none_or(|_| self.leaves.first().is_some_and(|(area, _)| area.x < 30))
        {
            self.panel = None;
        }
    }

    fn in_panel(&mut self, act: &Act, room: &mut Room) {
        let notes = self.panel == Some(Panel::Notes);
        let count = if notes {
            self.marks.len()
        } else {
            self.contents.len()
        };
        match act {
            Act::Up => self.panel_at = self.panel_at.saturating_sub(1),
            Act::Down => self.panel_at = (self.panel_at + 1).min(count.saturating_sub(1)),
            Act::Enter if notes => drop(self.act(Act::MarkAt(self.panel_at), room)),
            Act::Enter => {
                if let Some(chapter) = self.contents.get(self.panel_at) {
                    drop(self.act(Act::Chapter(chapter.index), room));
                }
            }
            Act::Unmark if notes => {
                if let Some(mark) = self.marks.get(self.panel_at).map(|mark| mark.id.clone()) {
                    self.unmark(&mark, room);
                }
            }
            Act::Note if notes => {
                if let Some(mark) = self.marks.get(self.panel_at) {
                    room.sheet = Some(note_sheet(
                        To::Note {
                            item: self.item.id.clone(),
                            mark: mark.id.clone(),
                        },
                        mark.note.clone(),
                    ));
                }
            }
            _ => {}
        }
    }

    /// Nothing to show yet.
    pub fn waiting(&self) -> bool {
        self.blocks.is_empty() && self.failed.is_none()
    }

    // The pointer

    fn pos_at(&self, x: u16, y: u16) -> Option<Pos> {
        let (area, lines) = self.leaves.iter().min_by_key(|(area, _)| {
            if x < area.x {
                area.x - x
            } else {
                x.saturating_sub(area.right())
            }
        })?;
        let row = usize::from(y.saturating_sub(area.y));
        let lines = &self.flow.lines[lines.clone()];
        let near = |line: &&flow::Line| line.has_text() && self.speaks(line.block);
        let line = lines[..(row + 1).min(lines.len())]
            .iter()
            .rev()
            .find(near)
            .or(lines.iter().find(near))?;
        Some((line.block, line.byte_at(x.saturating_sub(area.x))))
    }

    /// The very letter under the pointer.
    fn letter_at(&self, x: u16, y: u16) -> Option<Pos> {
        let (area, lines) = self
            .leaves
            .iter()
            .find(|(area, _)| area.contains((x, y).into()))?;
        let line = self.flow.lines[lines.clone()].get(usize::from(y - area.y))?;
        line.letter_at(x - area.x)
            .map(|letter| (line.block, letter.at as usize))
    }

    /// The letter under the pointer as a stretch, so dragging takes the first and the last one
    /// too, whichever way it goes. Past a line's end it is a place with nothing in it.
    fn stretch_at(&self, x: u16, y: u16) -> Option<(Pos, Pos)> {
        match self.letter_at(x, y) {
            Some(at) if self.speaks(at.0) => {
                Some((at, (at.0, text::after(&self.blocks[at.0].text, at.1))))
            }
            _ => self.pos_at(x, y).map(|at| (at, at)),
        }
    }

    pub fn mouse(&mut self, event: MouseEvent, clicks: u8, room: &mut Room) {
        let (x, y) = (event.column, event.row);
        match event.kind {
            MouseEventKind::ScrollDown if self.scrolls() && self.panel.is_none() => {
                self.scroll(3, room)
            }
            MouseEventKind::ScrollUp if self.scrolls() && self.panel.is_none() => {
                self.scroll(-3, room)
            }
            MouseEventKind::ScrollDown if self.panel.is_some() => {
                (0..3).for_each(|_| self.in_panel(&Act::Down, room))
            }
            MouseEventKind::ScrollUp if self.panel.is_some() => {
                (0..3).for_each(|_| self.in_panel(&Act::Up, room))
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                // One push of the fingers is a stream of these, and one page.
                let still = self
                    .rolled
                    .is_none_or(|then| room.now - then > Duration::from_millis(180));
                self.rolled = Some(room.now);
                if still {
                    self.turn(event.kind == MouseEventKind::ScrollDown, room);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.aside = None;
                let Some(at) = self.pos_at(x, y) else { return };
                if event.modifiers.contains(KeyModifiers::SHIFT)
                    && let Some(select) = &mut self.select
                {
                    select.moving = (at, at);
                    return;
                }
                let Some(stretch) = self.stretch_at(x, y) else {
                    return;
                };
                self.drag = Some((stretch, false));
                if clicks >= 2 {
                    let unit = if clicks == 2 {
                        Unit::Word
                    } else {
                        Unit::Paragraph
                    };
                    let one = self.unit_at(at, unit);
                    self.select = Some(Select {
                        fixed: one,
                        moving: one,
                        unit,
                        grow: false,
                        mark: None,
                    });
                    self.drag = Some((stretch, true));
                    self.on_mark();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let (Some((from, moved)), Some(to)) = (self.drag, self.stretch_at(x, y)) else {
                    return;
                };
                if to == from && !moved {
                    return;
                }
                let first = !moved;
                self.drag = Some((from, true));
                let unit = self
                    .select
                    .as_ref()
                    .filter(|_| !first)
                    .map_or(Unit::Letter, |select| select.unit);
                if unit == Unit::Letter {
                    self.select = Some(Select {
                        fixed: from,
                        moving: to,
                        unit,
                        grow: false,
                        mark: None,
                    });
                } else if let Some(select) = self.select.clone() {
                    self.select = Some(Select {
                        moving: self.unit_at(to.0, unit),
                        mark: None,
                        ..select
                    });
                }
            }
            MouseEventKind::Up(MouseButton::Left) => match self.drag.take() {
                Some((_, true)) => {
                    if self
                        .select
                        .as_ref()
                        .is_some_and(|select| select.range().0 == select.range().1)
                    {
                        self.select = None;
                    }
                    self.on_mark();
                }
                Some((_, false)) => self.click(x, y, room),
                None => {}
            },
            _ => {}
        }
    }

    fn click(&mut self, x: u16, y: u16, room: &mut Room) {
        if self.select.take().is_some() {
            return;
        }
        if let Some(at) = self.letter_at(x, y) {
            if let Some((.., link)) = self
                .links_here()
                .into_iter()
                .find(|(from, to, _)| *from <= at && at < *to)
            {
                self.follow(&link, room);
                return;
            }
            let mark = self
                .mark_ranges()
                .find(|(_, from, to)| *from <= at && at < *to)
                .map(|(mark, from, to)| (mark.id.clone(), from, to));
            if let Some((mark, from, to)) = mark {
                self.select = Some(Select {
                    fixed: (from, to),
                    moving: (from, to),
                    unit: Unit::Word,
                    grow: false,
                    mark: Some(mark),
                });
            }
        }
        // Nothing else: a press that meant to choose words must never turn the page.
    }

    // Drawing

    fn bars(&self, room: &Room) -> bool {
        self.bars_until.is_some_and(|until| until > room.now)
    }

    pub fn draw(&mut self, stage: &mut Stage, room: &mut Room, pictures: &Pictures, ms: u128) {
        let theme = stage.theme;
        let whole = stage.area();
        if self.bars_until.is_some_and(|until| until <= room.now) {
            self.bars_until = None;
        }
        // A panel takes its room first. If the page couldn't hold a good line then, it floats.
        const PANEL: u16 = 36;
        let mut area = whole;
        let docked = self.panel.is_some() && whole.width >= PANEL + LEAST + 8;
        if docked {
            area.width -= PANEL;
            if self.panel == Some(Panel::Contents) {
                area.x += PANEL;
            }
        }
        let frame = page::frame(area.width, area.height, room.aim, !self.scrolls());
        self.leaves.clear();
        if self.blocks.is_empty() {
            match &self.failed {
                Some(words) => {
                    let area = crate::stage::middle(area, 56, 6);
                    stage.text(
                        area.x,
                        area.y,
                        "This can’t be opened.",
                        strong(theme.ink),
                        area.width,
                    );
                    stage.paragraph(
                        rect(area.x, area.y + 2, area.width, 3),
                        words,
                        ink(theme.soft),
                    );
                }
                None => moon::draw(stage, area_mid(area, 6), moon::breath(ms)),
            }
            self.draw_trays(stage, area, 0.0, room.hints);
            return;
        }
        // Another shape of page: come back to the same words.
        if self.frame != Some(frame) && self.want.is_none() {
            self.want = Some(Want::Spot(self.here.clone()));
        }
        self.frame = Some(frame);
        self.set(frame, room, pictures);
        if self.ended {
            self.draw_end(stage, area);
            return;
        }
        let washes = self.washes(stage);
        let screen = self.on_screen();
        let columns: Vec<Range<usize>> = if self.scrolls() {
            vec![screen.clone()]
        } else {
            self.pages[self.page..]
                .iter()
                .take(usize::from(frame.columns))
                .cloned()
                .collect()
        };
        for (nth, lines) in columns.into_iter().enumerate() {
            let x = area.x + frame.left + nth as u16 * (frame.measure + frame.gutter);
            let y = area.y + frame.top;
            page::draw(
                stage,
                &self.flow,
                lines.clone(),
                (x, y),
                frame.measure,
                &washes,
                &self.item.id,
            );
            self.dots(stage, &lines, x, y);
            // In a small window the hints have the only line there is.
            if !self.scrolls() && (area.height >= 20 || !room.hints) {
                let number = (self.page + nth + 1).to_string();
                let foot = area.bottom() - if area.height < 20 { 1 } else { 2 };
                stage.text_middle(
                    rect(x, foot, frame.measure, 1),
                    foot,
                    &number,
                    ink(theme.faint),
                );
            }
            self.leaves
                .push((rect(x, y, frame.measure, frame.rows), lines));
        }
        let through = self.through();
        if self.panel.is_none() || docked {
            let near = |y: u16| stage.mouse.is_some_and(|(_, at)| at == y);
            let edge = near(whole.y) || near(whole.bottom() - 1);
            if (self.bars(room) || edge) && self.select.is_none() {
                self.draw_trays(stage, area, through, room.hints);
            }
        }
        if room.hints {
            let foot = rect(area.x + 3, area.y, area.width - 6, area.height);
            foot::draw(stage, foot, self.hints(room), false);
        }
        if let Some(select) = &self.select {
            self.draw_selection_tray(stage, select.clone(), area);
        }
        self.draw_aside(stage, area);
        if self.panel.is_some() {
            let wide = if docked {
                PANEL
            } else {
                42.min(whole.width - 4)
            };
            let x = if self.panel == Some(Panel::Contents) {
                whole.x + 1
            } else {
                whole.right() - wide
            };
            self.draw_panel(stage, rect(x, whole.y, wide - 1, whole.height));
        }
    }

    fn hints(&self, room: &Room) -> Vec<Hint> {
        let on = if self.select.is_some() {
            On::Select
        } else {
            On::Reader
        };
        let hint = |act, name| foot::hint(&[on], act, name, &room.can);
        if let Some(select) = &self.select {
            let mut out = vec![
                foot::by("← →", "Move", Act::Right),
                foot::by("Shift-→", "Take in more", Act::GrowRight),
                foot::by("1 2 3 4", "Highlight", Act::Mark(0)),
                hint(Act::Note, "Note"),
                hint(Act::Copy, "Copy"),
            ];
            if select.mark.is_some() {
                out.insert(0, hint(Act::Unmark, "Remove"));
            }
            out.extend([
                hint(Act::BySentence, "Sentence"),
                hint(Act::ByParagraph, "Paragraph"),
                hint(Act::Close, "Done"),
                hint(Act::Keys, "All keys"),
            ]);
            return out;
        }
        if self.panel.is_some() {
            return vec![
                foot::by("↑ ↓", "Choose", Act::Down),
                hint(Act::Enter, "Go there"),
                hint(Act::Close, "Close"),
                hint(Act::Keys, "All keys"),
            ];
        }
        let mut out = vec![
            foot::by("← →", "Turn", Act::Next),
            hint(Act::Select, "Highlight"),
            hint(Act::Contents, "Contents"),
            hint(Act::Notes, "Notes"),
            hint(Act::Find, "Find"),
            hint(Act::Close, "Library"),
            foot::by("- =", "Width", Act::Wider),
            hint(Act::Theme, "Day or night"),
            hint(Act::Keys, "All keys"),
        ];
        if !self.before.is_empty() {
            out.insert(1, hint(Act::GoBack, "Back"));
        }
        out
    }

    /// How far through the whole, 0 to 1, by words.
    fn through(&self) -> f64 {
        let before: u64 = self
            .contents
            .iter()
            .filter(|chapter| chapter.index < self.chapter)
            .map(|chapter| chapter.words)
            .sum();
        let all: u64 = self.contents.iter().map(|chapter| chapter.words).sum();
        let here = self
            .contents
            .iter()
            .find(|chapter| chapter.index == self.chapter)
            .map_or(0, |chapter| chapter.words);
        if all == 0 {
            return self.item.progress;
        }
        (before as f64 + here as f64 * self.through_chapter()) / all as f64
    }

    fn through_chapter(&self) -> f64 {
        let screen = self.on_screen();
        let end = self.flow.lines.len();
        if screen.end >= end {
            1.0
        } else {
            screen.start as f64 / end.max(1) as f64
        }
    }

    fn washes(&self, stage: &Stage) -> Vec<Wash> {
        let theme = stage.theme;
        let mut out: Vec<Wash> = self
            .mark_ranges()
            .map(|(mark, from, to)| Wash {
                from,
                to,
                color: theme.mark(&mark.color),
                underline: false,
            })
            .collect();
        if let Some(found) = &self.found {
            let current = found
                .hits
                .get(found.at)
                .and_then(|hit| hit.block.as_deref());
            let blocks: std::collections::BTreeSet<usize> = self.flow.lines[self.on_screen()]
                .iter()
                .map(|line| line.block)
                .collect();
            for block in blocks {
                let color = if current == Some(self.blocks[block].id.as_str()) {
                    theme.select
                } else {
                    theme.glow
                };
                for one in matches(&self.blocks[block].text, &found.query) {
                    out.push(Wash {
                        from: (block, one.start),
                        to: (block, one.end),
                        color,
                        underline: false,
                    });
                }
            }
        }
        if let Some((from, to, _)) = self
            .link
            .and_then(|at| self.links_here().into_iter().nth(at))
        {
            out.push(Wash {
                from,
                to,
                color: theme.select,
                underline: false,
            });
        }
        if let Some(select) = &self.select {
            let (from, to) = select.range();
            out.push(Wash {
                from,
                to,
                color: theme.select,
                underline: false,
            });
        }
        out
    }

    /// A dot beside a line whose highlight has a note.
    fn dots(&self, stage: &mut Stage, lines: &Range<usize>, x: u16, y: u16) {
        for (mark, from, to) in self
            .mark_ranges()
            .filter(|(mark, ..)| !mark.note.is_empty())
        {
            let line = self.flow.line_of(from.0, from.1);
            if lines.contains(&line) {
                let y = y + (line - lines.start) as u16;
                let spot = rect(x.saturating_sub(3), y, 3, 1);
                stage.text(x.saturating_sub(2), y, "●", ink(stage.theme.accent), 1);
                if stage.under(spot) {
                    let area = rect(x, y + 1, 44, 8);
                    let words = mark.note.clone();
                    self.pop(stage, area, &words);
                }
                let at = self
                    .marks
                    .iter()
                    .position(|one| one.id == mark.id)
                    .unwrap_or(0);
                stage.hot(spot, Act::MarkAt(at));
                let _ = to;
            }
        }
    }

    fn pop(&self, stage: &mut Stage, near: Rect, words: &str) {
        let width = 48.min(stage.area().width - 4);
        let high = (text::wrap(words, width - 4, width - 4).len() as u16).min(8);
        let y = if near.y + high + 2 <= stage.area().bottom() {
            near.y
        } else {
            near.y.saturating_sub(high + 3)
        };
        let x = near.x.min(stage.area().right() - width);
        let inside = stage.sheet(rect(x, y, width, high + 2));
        stage.paragraph(inside, words, ink(stage.theme.ink));
    }

    fn draw_aside(&self, stage: &mut Stage, area: Rect) {
        let Some(aside) = &self.aside else { return };
        let words = aside.words.as_deref().unwrap_or("Looking for the note…");
        let width = 64.min(area.width - 4);
        let high = (text::wrap(words, width - 4, width - 4).len() as u16).min(area.height / 2);
        let inside = stage.sheet(rect(
            area.x + (area.width - width) / 2,
            area.bottom() - high - 3,
            width,
            high + 2,
        ));
        stage.paragraph(inside, words, ink(stage.theme.ink));
    }

    fn draw_trays(&self, stage: &mut Stage, area: Rect, through: f64, hints: bool) {
        let theme = stage.theme;
        let y = area.y;
        stage.tray(area.x + 1, y, &[("‹ Library", Some(Act::Library))]);
        let right = [
            ("Find", Some(Act::Find)),
            ("Contents", Some(Act::Contents)),
            ("Notes", Some(Act::Notes)),
            ("?", Some(Act::Keys)),
        ];
        let wide = Stage::tray_width(&right);
        stage.tray(area.right() - wide - 1, y, &right);
        let room = area.width.saturating_sub(2 * wide + 6);
        if room >= 12 {
            let title = text::cut(&self.item.title, room - 4);
            let words = [(title.as_str(), None)];
            let wide = Stage::tray_width(&words);
            stage.tray(area.x + (area.width - wide) / 2, y, &words);
        }
        let Some(chapter) = self
            .contents
            .iter()
            .find(|chapter| chapter.index == self.chapter)
        else {
            return;
        };
        let left = (chapter.words as f64 * (1.0 - self.through_chapter())) as u64;
        let left = if self.scrolls() {
            format!("{} left", minutes(left))
        } else {
            format!("{} left in this chapter", minutes(left.max(PACE / 2)))
        };
        let far = format!("{:.0}%", through * 100.0);
        let width = 72.min(area.width - 4);
        let foot = rect(
            area.x + (area.width - width) / 2,
            area.bottom() - if hints { 2 } else { 1 },
            width,
            1,
        );
        stage.fill(foot, theme.raised);
        stage.over.push(foot);
        let end = stage.text(foot.x + 2, foot.y, &far, ink(theme.ink), 5);
        let from = stage.text_right(foot.right() - 2, foot.y, &left, ink(theme.soft), 34);
        let groove = rect(end + 2, foot.y, from.saturating_sub(end + 4), 1);
        stage.groove(groove, through);
        // A press on the line goes to the chapter there.
        let all: u64 = self
            .contents
            .iter()
            .map(|chapter| chapter.words)
            .sum::<u64>()
            .max(1);
        let mut sum = 0;
        for chapter in &self.contents {
            let start = groove.x + (u64::from(groove.width) * sum / all) as u16;
            sum += chapter.words;
            let end = groove.x + (u64::from(groove.width) * sum / all) as u16;
            stage.hot(
                rect(start, foot.y, end.max(start + 1) - start, 1),
                Act::Chapter(chapter.index),
            );
            if start > groove.x && self.contents.len() <= usize::from(groove.width) / 3 {
                stage.put(
                    start,
                    foot.y,
                    "┴",
                    1,
                    ink(theme.line_strong).bg(theme.raised),
                );
            }
        }
        let at = groove.x + (f64::from(groove.width.saturating_sub(1)) * through).round() as u16;
        stage.put(
            at.min(groove.right().saturating_sub(1)),
            foot.y,
            "●",
            1,
            ink(theme.accent).bg(theme.raised),
        );
    }

    fn draw_selection_tray(&self, stage: &mut Stage, select: Select, area: Rect) {
        let on_mark = select.mark.is_some();
        let mut words: Vec<(&str, Option<Act>)> = vec![
            ("1", Some(Act::Mark(0))),
            ("2", Some(Act::Mark(1))),
            ("3", Some(Act::Mark(2))),
            ("4", Some(Act::Mark(3))),
            ("n Note", Some(Act::Note)),
            ("y Copy", Some(Act::Copy)),
        ];
        if on_mark {
            words.push(("x Remove", Some(Act::Unmark)));
        }
        let wide = Stage::tray_width(&words);
        let (from, to) = select.range();
        let row = |at: Pos| {
            let line = self.flow.line_of(at.0, at.1);
            self.leaves
                .iter()
                .find(|(_, lines)| lines.contains(&line))
                .map(|(area, lines)| (area.x, area.y + (line - lines.start) as u16))
        };
        // Just above the words, else just below, never over them.
        let (x, y) = match (row(from), row(to)) {
            (Some((x, y)), _) if y > area.y => (x, y - 1),
            (_, Some((x, y))) if y + 1 < area.bottom() => (x, y + 1),
            (Some((x, _)), _) => (x, area.bottom() - 1),
            _ => (area.x + 2, area.bottom() - 1),
        };
        let x = x.min(area.right().saturating_sub(wide));
        stage.tray(x, y, &words);
        for nth in 0..4 {
            let color = stage.theme.marks[nth as usize];
            stage.wash(rect(x + 1 + nth * 3, y, 3, 1), color);
        }
        let current = select
            .mark
            .and_then(|id| self.marks.iter().find(|mark| mark.id == id))
            .filter(|mark| !mark.note.is_empty());
        if let Some(mark) = current {
            let near = rect(x, row(to).map_or(y, |(_, y)| y) + 1, 44, 8);
            self.pop(stage, near, &mark.note);
        }
    }

    fn draw_panel(&mut self, stage: &mut Stage, area: Rect) {
        let theme = stage.theme;
        let inside = stage.sheet(area);
        stage.hot(area, Act::Row(usize::MAX));
        let contents = self.panel == Some(Panel::Contents);
        stage.text(
            inside.x,
            inside.y,
            if contents {
                "Contents"
            } else {
                "Highlights and notes"
            },
            strong(theme.ink),
            inside.width,
        );
        stage.text_right(inside.right(), inside.y, "×", ink(theme.faint), 1);
        stage.hot(
            rect(inside.right() - 2, inside.y, 3, 1),
            if contents { Act::Contents } else { Act::Notes },
        );
        let list = rect(
            inside.x,
            inside.y + 2,
            inside.width,
            inside.height.saturating_sub(2),
        );
        if contents {
            let rows = usize::from(list.height);
            follow(
                &mut self.panel_top,
                self.panel_at,
                rows,
                self.contents.len(),
            );
            for (nth, chapter) in self
                .contents
                .iter()
                .enumerate()
                .skip(self.panel_top)
                .take(rows)
            {
                let y = list.y + (nth - self.panel_top) as u16;
                row_back(
                    stage,
                    rect(list.x - 1, y, list.width + 2, 1),
                    nth == self.panel_at,
                    Act::Chapter(chapter.index),
                );
                let x = list.x + u16::from(chapter.depth.min(4)) * 2;
                let style = if chapter.index == self.chapter {
                    strong(theme.ink)
                } else {
                    ink(theme.soft)
                };
                stage.text(x, y, &chapter.title, style, list.right().saturating_sub(x));
            }
            return;
        }
        if self.marks.is_empty() {
            stage.paragraph(
                list,
                "Nothing marked yet. Drag over some words, or press v.",
                ink(theme.soft),
            );
            return;
        }
        self.panel_at = self.panel_at.min(self.marks.len() - 1);
        // Each takes the lines it needs, so the first shown is found by adding up from the end.
        let high = |mark: &Mark| {
            let quote = text::wrap(&mark.quote, list.width - 2, list.width - 2)
                .len()
                .min(3);
            let note = if mark.note.is_empty() {
                0
            } else {
                text::wrap(&mark.note, list.width - 2, list.width - 2)
                    .len()
                    .min(4)
            };
            (quote + note + 1) as u16
        };
        self.panel_top = self.panel_top.min(self.panel_at);
        while self.marks[self.panel_top..=self.panel_at]
            .iter()
            .map(high)
            .sum::<u16>()
            > list.height + 1
            && self.panel_top < self.panel_at
        {
            self.panel_top += 1;
        }
        let mut y = list.y;
        for (nth, mark) in self.marks.iter().enumerate().skip(self.panel_top) {
            let tall = high(mark);
            if y + tall - 1 > list.bottom() {
                break;
            }
            row_back(
                stage,
                rect(list.x - 1, y, list.width + 2, tall - 1),
                nth == self.panel_at,
                Act::MarkAt(nth),
            );
            let quote = stage.paragraph(
                rect(list.x + 1, y, list.width - 2, 3),
                &mark.quote,
                ink(theme.ink),
            );
            for row in 0..quote {
                stage.put(list.x - 1, y + row, "▌", 1, ink(theme.mark(&mark.color)));
            }
            if !mark.note.is_empty() {
                stage.paragraph(
                    rect(list.x + 1, y + quote, list.width - 2, 4),
                    &mark.note,
                    ink(theme.soft),
                );
            }
            y += tall;
        }
    }

    fn draw_end(&self, stage: &mut Stage, area: Rect) {
        let theme = stage.theme;
        let rows = (area.height / 2).clamp(5, 12);
        let top = area.y + area.height.saturating_sub(rows + 7) / 2;
        moon::full(stage, rect(area.x, top, area.width, rows));
        let y = top + rows + 1;
        stage.text_middle(
            area,
            y,
            &format!("You finished {}.", self.item.title),
            strong(theme.ink),
        );
        let words = match self.marks.len() {
            0 => "Nothing marked along the way.".into(),
            1 => "You marked one passage.".into(),
            n => format!("You marked {n} passages."),
        };
        stage.text_middle(area, y + 2, &words, ink(theme.soft));
        let hint = "Enter  Library";
        let x = area.x + (area.width - text::width(hint)) / 2;
        stage.text(x, y + 4, hint, ink(theme.faint), 20);
        stage.hot(rect(x, y + 4, text::width(hint), 1), Act::Library);
    }
}

pub fn note_sheet(to: To, words: String) -> Sheet {
    let mut field = crate::field::Field::new(words);
    field.all = false;
    Sheet::Write {
        title: "Note".into(),
        hint: "Enter saves. Alt-Enter for a new line.".into(),
        field,
        to,
        tall: true,
    }
}

/// What a note says: the block it points to, by id or by count.
fn words_of(text: &Text, block: &Value) -> String {
    let at = match block {
        Value::String(id) => text.blocks.iter().position(|block| block.id == *id),
        other => other.as_u64().map(|at| at as usize),
    };
    text.blocks[at.unwrap_or(0).min(text.blocks.len())..]
        .iter()
        .find(|block| !block.text.trim().is_empty())
        .map_or("The book doesn’t have this note.".into(), |block| {
            block.text.clone()
        })
}

/// Every place some words stand, whatever their capitals.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let want: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if want.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    for (start, _) in text.char_indices() {
        if out.last().is_some_and(|last| start < last.end) {
            continue;
        }
        let mut left = want.iter();
        let mut end = None;
        'letters: for (at, c) in text[start..].char_indices() {
            for c in c.to_lowercase() {
                match left.next() {
                    Some(want) if *want == c => {}
                    Some(_) => break 'letters,
                    None => break,
                }
            }
            if left.len() == 0 {
                end = Some(start + at + c.len_utf8());
                break;
            }
        }
        if let Some(end) = end {
            out.push(start..end);
        }
    }
    out
}

/// Whether a chapter says its own name, as most do, often on two lines: “II”, “The Pool of Tears”.
/// Those lines become its title.
fn named(blocks: &mut [Block], title: &str) -> bool {
    let plain = |text: &str| {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let most = match blocks.first() {
        Some(first) if flow::kind(first) == "heading" => blocks.len().min(3),
        _ => 0,
    };
    let said = (1..=most).find(|n| {
        let words: String = blocks[..*n].iter().map(|block| &*block.text).collect();
        plain(&words) == plain(title)
    });
    for block in &mut blocks[..said.unwrap_or(0)] {
        block.kind = "title".into();
    }
    said.is_some()
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn finding_minds_no_capitals() {
        assert_eq!(matches("Alice, ALICE and alic", "alice"), [0..5, 7..12]);
        assert_eq!(matches("Straße İstanbul", "straß"), [0..6]);
        assert!(matches("a", "").is_empty());
    }

    #[test]
    fn a_chapter_is_named_once() {
        use super::{Block, named};
        let kinds = |words: [(&str, &str); 3], title: &str| {
            let mut blocks = words.map(|(kind, text)| Block {
                kind: kind.into(),
                text: text.into(),
                ..Default::default()
            });
            let said = named(&mut blocks, title);
            (said, blocks.map(|block| block.kind).join(" "))
        };
        let alice = [
            ("heading", "II"),
            // Often a paragraph, under the number.
            ("paragraph", "The Pool of Tears"),
            ("paragraph", "“Curiouser!”"),
        ];
        assert_eq!(
            kinds(alice, "II: The Pool of Tears"),
            (true, "title title paragraph".into())
        );
        assert_eq!(
            kinds(alice, "ii"),
            (true, "title paragraph paragraph".into())
        );
        assert_eq!(
            kinds(alice, "The Pool"),
            (false, "heading paragraph paragraph".into())
        );
    }
}
