//! Writing. The page is the only thing on screen; marks turn into what they mean as they are
//! typed, and it saves by itself. What is on screen is always the newest: Luce is told the
//! difference from what it last had, so nothing typed can be lost on the way.

mod cells;
mod find;
mod hints;
mod media;
mod notes;
mod shape;

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use luce_api::{Block, Code, Edit, Error, Item, Mark, Text};
use ratatui::layout::Rect;
use serde_json::{Value, json};

use crate::field::Field;
use crate::files::Use;
use crate::flow::{self, Flow, Look, Setting, Writing, face};
use crate::grid;
use crate::keys::{self, Act, On};
use crate::markdown;
use crate::moon;
use crate::page::{self, Frame, Pos, Wash};
use crate::pictures::Pictures;
use crate::rich;
use crate::room::{Out, Room};
use crate::sheet::{Sheet, To, follow, row_back};
use crate::shelf::area_mid;
use crate::stage::{Stage, ink, rect, strong};
use crate::sync;
use crate::text;
use crate::worker::Tag;

pub use cells::Table;
pub use media::Source;

/// A pause in typing after which it saves, and the longest it goes without.
const PAUSE: Duration = Duration::from_millis(700);
const LONGEST: Duration = Duration::from_millis(2500);

/// The title's place among the blocks. It is the item's, not the page's.
const TITLE: &str = "\0title";
/// The name of a page not given one.
pub const UNTITLED: &str = "Untitled";

/// What a block can be: name, kind, heading level or how many parts, how to type it, and other
/// words it is looked for by.
pub const KINDS: [(&str, &str, u8, &str, &str); 30] = [
    ("Text", "paragraph", 0, "", "paragraph plain"),
    ("Heading 1", "heading", 1, "#", "h1 title"),
    ("Heading 2", "heading", 2, "##", "h2"),
    ("Heading 3", "heading", 3, "###", "h3"),
    ("Bullet", "bullet", 0, "-", "list"),
    ("Number", "number", 0, "1.", "list ordered"),
    ("To-do", "todo", 0, "[]", "task checkbox list"),
    ("Toggle", "toggle", 0, "", "fold"),
    ("Quote", "quote", 0, ">", "said"),
    ("Callout", "callout", 0, "", "note box"),
    ("Table", "table", 0, "| a | b |", "grid"),
    ("Picture", "image", 0, "", "image photo figure"),
    ("File", "file", 0, "", "attach document"),
    ("Video", "video", 0, "", "film movie"),
    ("Sound", "audio", 0, "", "audio music"),
    ("PDF", "pdf", 0, "", "document"),
    ("Code", "code", 0, "```", "program"),
    ("Equation", "equation", 0, "$$", "maths latex formula"),
    ("Diagram", "diagram", 0, "```mermaid", "chart mermaid"),
    ("Divider", "divider", 0, "---", "line rule"),
    ("Page", "subpage", 0, "[[", "link nested subpage"),
    ("Quote from a book", "highlight", 0, "", "highlight passage"),
    ("Footnote", "footnote", 0, "", "note reference"),
    ("Bookmark", "bookmark", 0, "", "web address link"),
    ("Embed", "embed", 0, "", "web video link"),
    (
        "Contents",
        "contents",
        0,
        "",
        "table of contents toc outline",
    ),
    ("Two columns", "columns", 2, "", "side"),
    ("Three columns", "columns", 3, "", "side"),
    ("Tabs", "tabs", 2, "", "pages"),
    ("Synced block", "synced", 0, "", "same copy"),
];

pub fn new_id() -> String {
    let random = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    format!("{:016x}{:08x}", random(), random() as u32)
}

struct Menu {
    /// Where the `/` is.
    from: Pos,
    at: usize,
    top: usize,
}

pub struct Writer {
    pub item: Item,
    pub blocks: Vec<Block>,
    pub caret: Pos,
    pub anchor: Option<Pos>,
    /// The block that files on their way are to follow.
    landing: Option<String>,
    /// The next link to a page goes into the line, not on one of its own.
    inline: bool,
    /// It was asked for with [[, which the link takes the place of.
    brackets: bool,
    marks: Vec<Mark>,
    /// Highlights waiting for their words to be saved.
    marking: Vec<Value>,
    /// The column up and down keep to.
    goal: Option<u16>,
    /// Styles for the next letters, when they aren't those of the letter before.
    look: Option<u16>,
    folded: HashSet<String>,
    menu: Option<Menu>,
    pub(crate) flow: Flow,
    set_for: Option<(u16, usize, Pos)>,
    /// Where the page stood when it was last drawn.
    frame: Option<Frame>,
    /// How far each wide table is moved to the left.
    aside: HashMap<String, u16>,
    /// Counts changes to the blocks, so the layout knows when it is old.
    turn: usize,
    top: usize,
    follow: bool,
    leaf: Rect,
    /// The letter pressed on.
    drag: Option<(Pos, Pos)>,
    grab: Option<(usize, Option<usize>)>,
    pub ready: bool,
    failed: Option<String>,
    /// Put the caret at the end once the text is here.
    at_end: bool,
    // What Luce has
    base: Vec<Block>,
    version: i64,
    base_title: String,
    sending: Option<Vec<Block>>,
    dirty: bool,
    due: Option<Instant>,
    since: Option<Instant>,
    linking: Option<(usize, Range<usize>)>,
    find: Option<find::Find>,
    /// The next save is a step of its own to undo, not more of the typing before it.
    apart: bool,
    /// Undo (false) and redo asked for while something was still being saved.
    steps: VecDeque<bool>,
    /// The next reading is what an undo left, so the caret goes to what it changed.
    stepped: bool,
}

impl Writer {
    pub fn open(item: Item, at_end: bool, room: &mut Room) -> Self {
        let id = item.id.clone();
        room.ask(Tag::Page(id.clone()), "text.read", json!({"id": id}));
        room.ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id}));
        let name = if item.title == UNTITLED {
            String::new()
        } else {
            item.title.clone()
        };
        let title = Block {
            id: TITLE.into(),
            kind: "title".into(),
            text: name.clone(),
            ..Default::default()
        };
        Self {
            base_title: name,
            item,
            blocks: vec![title],
            caret: (0, 0),
            anchor: None,
            landing: None,
            inline: false,
            brackets: false,
            marks: Vec::new(),
            marking: Vec::new(),
            goal: None,
            look: None,
            folded: HashSet::new(),
            menu: None,
            flow: Flow::default(),
            set_for: None,
            frame: None,
            aside: HashMap::new(),
            turn: 0,
            top: 0,
            follow: true,
            leaf: Rect::default(),
            drag: None,
            grab: None,
            ready: false,
            failed: None,
            at_end,
            base: Vec::new(),
            version: 0,
            sending: None,
            dirty: false,
            due: None,
            since: None,
            linking: None,
            find: None,
            apart: false,
            steps: VecDeque::new(),
            stepped: false,
        }
    }

    // Keeping Luce up to date

    /// The page as Luce has it now. Taken as it is when nothing is waiting here, else made one
    /// with what is.
    pub fn put_page(&mut self, text: Text, room: &mut Room) {
        let first = !self.ready;
        let stepped = std::mem::take(&mut self.stepped);
        if !first && !stepped && self.unsaved() && !same(&self.base, &text.blocks) {
            room.say("This page was changed somewhere else too. Both are kept.");
        }
        let was = stepped.then(|| self.blocks.clone());
        let caret = self.blocks.get(self.caret.0).map(|block| block.id.clone());
        // Put right first, so that what is put right isn't taken for something written here.
        let mut theirs = text.blocks;
        theirs.iter_mut().for_each(as_written);
        let body = if self.dirty || self.sending.is_some() {
            let merged = sync::merge(&self.base, &self.blocks[1..], &theirs, &mut new_id);
            self.due = Some(room.now);
            merged
        } else {
            theirs.clone()
        };
        self.blocks.truncate(1);
        self.blocks.extend(body);
        self.blocks.iter_mut().for_each(grid::mend);
        self.base = theirs;
        self.version = text.version;
        self.sending = None;
        self.ready = true;
        self.fill();
        let at = caret.and_then(|id| self.blocks.iter().position(|block| block.id == id));
        self.caret = match at {
            Some(at) if !first => (at, text::settle(&self.blocks[at].text, self.caret.1)),
            _ if self.at_end => self.end_of(self.blocks.len() - 1),
            _ if first => (if self.blocks[0].text.is_empty() { 0 } else { 1 }, 0),
            _ => self.end_of(self.caret.0.min(self.blocks.len() - 1)),
        };
        if let Some(spot) = was.and_then(|was| changed_at(&was, &self.blocks)) {
            self.caret = (spot.0, text::settle(&self.blocks[spot.0].text, spot.1));
        }
        self.at_end = false;
        self.anchor = None;
        self.menu = None;
        self.one_tab();
        self.stand();
        self.changed();
        self.dirty = self.dirty || self.due.is_some();
    }

    /// A page always has somewhere to write.
    fn fill(&mut self) {
        if self.blocks.len() < 2 {
            self.blocks.push(Block {
                id: new_id(),
                kind: "paragraph".into(),
                ..Default::default()
            });
        }
    }

    fn changed(&mut self) {
        self.turn += 1;
        self.follow = true;
    }

    /// Something was typed or moved.
    fn touch(&mut self, room: &Room) {
        self.whole_again();
        self.number_notes();
        let block = &mut self.blocks[self.caret.0];
        if flow::kind(block) == "figure"
            && let Some(picture) = block
                .props
                .get_mut("picture")
                .and_then(Value::as_object_mut)
        {
            // What it says under a picture is also what it says to those who can't see it.
            picture.insert("alt".into(), json!(block.text));
        }
        self.changed();
        self.dirty = true;
        let since = *self.since.get_or_insert(room.now);
        self.due = Some((room.now + PAUSE).min(since + LONGEST));
    }

    pub fn save(&mut self, room: &mut Room) {
        if !self.ready {
            return;
        }
        if self.blocks[0].text != self.base_title {
            self.base_title = self.blocks[0].text.clone();
            self.item.title = self.base_title.clone();
            let id = self.item.id.clone();
            let title = Some(self.base_title.trim())
                .filter(|title| !title.is_empty())
                .unwrap_or("");
            room.ask(
                Tag::TitleSaved(id.clone()),
                "item.set",
                json!({"id": id, "title": title}),
            );
        }
        if self.sending.is_some() {
            return;
        }
        (self.due, self.since) = (None, None);
        self.dirty = false;
        // The empty line shown on an empty page isn't something written.
        let blank = |block: &Block| block.kind == "paragraph" && block.text.is_empty();
        let bare = self.base.is_empty() && self.blocks.len() == 2 && blank(&self.blocks[1]);
        let mut edits = if bare {
            Vec::new()
        } else {
            sync::edits(&self.base, &self.blocks[1..])
        };
        if std::mem::take(&mut self.apart) {
            for edit in &mut edits {
                if let Edit::Set { id, kind, .. } = edit {
                    let now = self.blocks.iter().find(|block| block.id == *id);
                    *kind = kind.take().or(now.map(|block| block.kind.clone()));
                }
            }
        }
        if edits.is_empty() {
            self.send_marks(room);
            return self.step_back(room);
        }
        self.sending = Some(self.blocks[1..].to_vec());
        let id = self.item.id.clone();
        room.ask(
            Tag::Saved(id.clone()),
            "page.edit",
            json!({"id": id, "version": self.version, "edits": edits}),
        );
    }

    pub fn saved(&mut self, answer: Result<Value, Error>, room: &mut Room) {
        match answer {
            Ok(answer) => {
                self.version = answer
                    .get("version")
                    .and_then(Value::as_i64)
                    .unwrap_or(self.version + 1);
                if let Some(sent) = self.sending.take() {
                    self.base = sent;
                }
                if !self.marks.is_empty() && self.marking.is_empty() {
                    // They moved with their words.
                    self.ask_marks(room);
                }
                if !(self.steps.is_empty() && self.marking.is_empty()) {
                    if self.dirty {
                        self.save(room);
                    } else {
                        self.send_marks(room);
                        self.step_back(room);
                    }
                }
            }
            Err(error) if error.code == Code::Conflict => {
                // Someone else wrote here. Take theirs in, keep mine, and save again.
                self.sending = None;
                self.dirty = true;
                let id = self.item.id.clone();
                room.ask(Tag::Page(id.clone()), "text.read", json!({"id": id}));
            }
            Err(error) => {
                self.sending = None;
                self.dirty = true;
                self.due = Some(room.now + Duration::from_secs(3));
                room.fail(format!("Not saved yet: {} Trying again.", error.message));
            }
        }
    }

    /// Undoes or redoes, once all that was written is with Luce. A step taken before that would
    /// leave the last words standing.
    fn step_back(&mut self, room: &mut Room) {
        if self.sending.is_some() || self.dirty {
            return;
        }
        while let Some(redo) = self.steps.pop_front() {
            let id = self.item.id.clone();
            self.stepped = true;
            room.ask(
                Tag::Stepped {
                    item: id.clone(),
                    redo,
                },
                if redo { "history.redo" } else { "history.undo" },
                json!({"id": id}),
            );
        }
    }

    pub fn fail(&mut self, words: String) {
        if !self.ready {
            self.failed = Some(words);
        }
    }

    /// Luce says the page changed, and not by this hand.
    pub fn knows(&self, version: i64) -> bool {
        version <= self.version || self.sending.is_some()
    }

    pub fn reload(&mut self, room: &mut Room) {
        let id = self.item.id.clone();
        room.ask(Tag::Page(id.clone()), "text.read", json!({"id": id}));
    }

    /// The item as the library has it now: its title may have been changed there.
    pub fn named(&mut self, item: &Item) {
        if self.blocks[0].text == self.base_title
            && item.title != UNTITLED
            && item.title != self.base_title
        {
            self.base_title = item.title.clone();
            self.blocks[0].text = item.title.clone();
            self.caret = (
                self.caret.0,
                text::settle(&self.blocks[self.caret.0].text, self.caret.1),
            );
            self.changed();
        }
        self.item = item.clone();
    }

    /// Nothing to show yet.
    pub fn waiting(&self) -> bool {
        !self.ready && self.failed.is_none()
    }

    /// Nothing is in it, and nothing is on its way.
    pub fn blank(&self) -> bool {
        self.ready
            && !self.unsaved()
            && self.blocks.iter().all(|block| {
                block.text.is_empty() && matches!(block.kind.as_str(), "title" | "paragraph")
            })
    }

    pub fn unsaved(&self) -> bool {
        self.dirty || self.sending.is_some()
    }

    pub fn tick(&mut self, room: &mut Room) {
        if self.sending.is_none() && self.due.is_some_and(|at| at <= room.now) {
            self.save(room);
        }
    }

    pub fn next_wake(&self) -> Option<Instant> {
        self.due.filter(|_| self.sending.is_none())
    }

    // The shape of the page

    fn depth(&self, at: usize) -> usize {
        let mut depth = 0;
        let mut up = self.blocks[at].parent.as_deref();
        while let Some(id) = up
            && let Some(parent) = self.blocks[..at].iter().rfind(|block| block.id == id)
        {
            depth += 1;
            up = parent.parent.as_deref();
        }
        depth
    }

    /// Just past a block and all that is inside it.
    fn end_of_tree(&self, at: usize) -> usize {
        let mut inside: HashSet<&str> = HashSet::from([self.blocks[at].id.as_str()]);
        let mut end = at + 1;
        while end < self.blocks.len()
            && self.blocks[end]
                .parent
                .as_deref()
                .is_some_and(|parent| inside.contains(parent))
        {
            inside.insert(&self.blocks[end].id);
            end += 1;
        }
        end
    }

    fn sibling_before(&self, at: usize) -> Option<usize> {
        let parent = &self.blocks[at].parent;
        (1..at)
            .rev()
            .take_while(|one| parent.as_ref() != Some(&self.blocks[*one].id))
            .find(|one| self.blocks[*one].parent == *parent)
    }

    fn sibling_after(&self, at: usize) -> Option<usize> {
        let next = self.end_of_tree(at);
        (next < self.blocks.len() && self.blocks[next].parent == self.blocks[at].parent)
            .then_some(next)
    }

    /// Where the writing ends: before the footnotes, and from there, after them.
    fn page_end(&self) -> Pos {
        let last = self.blocks.len() - 1;
        let words = self.blocks.iter().rposition(|one| one.kind != "footnote");
        match words.map(|at| self.end_of(at)) {
            Some(end) if end != self.caret && end.0 > 0 => end,
            _ => self.end_of(last),
        }
    }

    fn end_of(&self, block: usize) -> Pos {
        (
            block,
            if self.types(block) {
                self.blocks[block].text.len()
            } else {
                0
            },
        )
    }

    /// Whether words can be typed in it. The rest is stood on, moved and taken out whole.
    fn types(&self, block: usize) -> bool {
        matches!(
            flow::kind(&self.blocks[block]),
            "title"
                | "paragraph"
                | "heading"
                | "quote"
                | "verse"
                | "bullet"
                | "number"
                | "todo"
                | "toggle"
                | "callout"
                | "code"
                | "equation"
                | "diagram"
                | "caption"
                | "figure"
                | "table"
                | "tab"
                | "footnote"
                | "highlight"
        ) || flow::is_card(&self.blocks[block].kind)
    }

    fn is_raw(&self, block: usize) -> bool {
        matches!(
            self.blocks[block].kind.as_str(),
            "code" | "equation" | "diagram"
        )
    }

    fn seen(&self, on: bool, from: usize) -> Option<usize> {
        let hidden = flow::hidden(&self.blocks, Some(&self.folded));
        let shown = |at: &usize| !hidden[*at] && !flow::holds(&self.blocks[*at].kind);
        if on {
            (from + 1..self.blocks.len()).find(shown)
        } else {
            (0..from).rev().find(shown)
        }
    }

    pub fn range(&self) -> Option<(Pos, Pos)> {
        let anchor = self.anchor.filter(|anchor| *anchor != self.caret)?;
        Some((anchor.min(self.caret), anchor.max(self.caret)))
    }

    /// Takes out the selected words. Gives whether there were any.
    fn cut_range(&mut self, room: &Room) -> bool {
        let Some((from, to)) = self.range() else {
            self.anchor = None;
            return false;
        };
        self.anchor = None;
        self.caret = from;
        if from.0 == to.0 {
            cells::remove(&mut self.blocks[from.0], from.1..to.1);
        } else {
            // What can't be cut in two goes when all of it is chosen, and stays when some is.
            let whole = |at: usize| at > 0 && !self.joins(at);
            let (first, last) = (whole(from.0), whole(to.0));
            let first_goes = first && from.1 == 0;
            let last_goes = last && to.1 >= self.end_of(to.0).1;
            let end = self.blocks[from.0].text.len();
            cells::remove(&mut self.blocks[from.0], from.1.min(end)..end);
            let cut = to.1.min(self.blocks[to.0].text.len());
            cells::remove(&mut self.blocks[to.0], 0..cut);
            if from.0 > 0 && !first && !last && self.same_part(from.0, to.0) {
                let last = self.blocks[to.0].clone();
                rich::join(&mut self.blocks[from.0], last);
                self.take_out(from.0 + 1..to.0 + 1);
            } else {
                let start = from.0 + usize::from(!first_goes);
                let stop = to.0 + usize::from(last_goes);
                self.take_out(start..stop);
                if first_goes {
                    // An empty line where it stood, to go on from.
                    let parent = self
                        .blocks
                        .get(from.0)
                        .and_then(|block| block.parent.clone());
                    self.blocks.insert(from.0, shape::plain(parent));
                    self.caret = (from.0, 0);
                }
            }
        }
        self.fill();
        self.touch(room);
        true
    }

    /// Whether its words can go on in another block, and another's in it.
    fn joins(&self, at: usize) -> bool {
        self.types(at)
            && !flow::is_card(&self.blocks[at].kind)
            && !matches!(
                flow::kind(&self.blocks[at]),
                "table" | "figure" | "tab" | "footnote" | "highlight"
            )
    }

    /// In the same column or tab, or both in none.
    fn same_part(&self, one: usize, other: usize) -> bool {
        self.holder(one) == self.holder(other)
    }

    /// Takes one block out whole, and stands where it was.
    fn drop_block(&mut self, at: usize, room: &mut Room) {
        self.save(room);
        self.anchor = None;
        let parent = self.blocks[at].parent.clone();
        let only = self
            .blocks
            .iter()
            .filter(|block| block.parent == parent)
            .count()
            == if parent.is_none() { 2 } else { 1 };
        self.take_out(at..at + 1);
        // The last thing in a page or a column leaves an empty line, not nothing.
        if only {
            self.blocks.insert(at, shape::plain(parent));
        }
        self.fill();
        self.caret = match self.blocks.get(at) {
            Some(_) => (at, 0),
            None => self.end_of(self.blocks.len() - 1),
        };
        self.touch(room);
        self.stand();
    }

    /// Takes out blocks, leaving what was inside them where they were.
    fn take_out(&mut self, range: Range<usize>) {
        let gone: Vec<Block> = self.blocks.drain(range).collect();
        for block in &mut self.blocks {
            while let Some(holder) = gone
                .iter()
                .find(|gone| block.parent.as_ref() == Some(&gone.id))
            {
                block.parent = holder.parent.clone();
            }
        }
        self.blocks = sync::tidy(std::mem::take(&mut self.blocks));
    }

    // Typing

    pub fn put(&mut self, words: &str, room: &mut Room) {
        if !self.ready {
            return;
        }
        self.goal = None;
        if self.range().is_some() {
            self.save(room);
            self.cut_range(room);
        }
        self.anchor = None;
        if !self.types(self.caret.0) {
            self.add_after("paragraph", room);
        }
        // A footnote's number is one letter: nothing goes in the middle of it.
        if let Some((range, _)) = self.note_at(self.caret.0, self.caret.1) {
            self.caret.1 = range.end;
        }
        let (at, spot) = self.caret;
        cells::insert(&mut self.blocks[at], spot, words, self.look);
        self.look = self
            .look
            .filter(|look| rich::look_at(&self.blocks[at], spot + words.len()) != *look);
        // A mark that joins the letter before it is one letter with it.
        let mut to = spot + words.len();
        if text::settle(&self.blocks[at].text, to) != to {
            to = text::after(&self.blocks[at].text, to);
        }
        self.caret.1 = to;
        if words == "/"
            && at > 0
            && !self.is_raw(at)
            && self.blocks[at].text[..spot]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
        {
            self.menu = Some(Menu {
                from: (at, spot),
                at: 0,
                top: 0,
            });
        } else if at > 0 && !self.is_raw(at) {
            self.shortcut(words, room);
            if words == "[" && self.blocks[at].text[..self.caret.1].ends_with("[[") {
                room.wants = Some(Act::PickPage);
            }
        }
        self.touch(room);
    }

    /// Marks that make a block, at its start; then marks around words.
    fn shortcut(&mut self, typed: &str, room: &mut Room) {
        let (at, spot) = self.caret;
        let plain = self.blocks[at].kind == "paragraph";
        let head = self.blocks[at].text[..spot].to_string();
        let made = match (typed, head.as_str()) {
            (" ", "# ") => Some(("heading", 1)),
            (" ", "## ") => Some(("heading", 2)),
            (" ", "### ") => Some(("heading", 3)),
            (" ", "- " | "* " | "+ ") => Some(("bullet", 0)),
            (" ", "[] " | "[ ] " | "[x] ") => Some(("todo", 0)),
            (" ", "> ") => Some(("quote", 0)),
            (" ", number)
                if number.len() <= 5
                    && number.trim_end().strip_suffix('.').is_some_and(|n| {
                        !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                    }) =>
            {
                Some(("number", 0))
            }
            ("`", "```") => Some(("code", 0)),
            ("-", "---") if self.blocks[at].text == "---" => Some(("divider", 0)),
            ("$", "$$") if self.blocks[at].text == "$$" => Some(("equation", 0)),
            _ => None,
        };
        if let Some((kind, level)) = made.filter(|_| plain) {
            rich::remove(&mut self.blocks[at], 0..spot);
            self.caret.1 = 0;
            self.look = None;
            if head == "[x] " {
                self.blocks[at].props.insert("checked".into(), json!(true));
            }
            self.turn_into(at, kind, level);
            if kind == "divider" {
                self.add_after("paragraph", room);
            }
            return;
        }
        if let Some(to) = cells::markdown(&mut self.blocks[at], spot) {
            self.caret.1 = to;
            // What comes next is plain again.
            self.look = Some(0);
        }
    }

    fn turn_into(&mut self, at: usize, kind: &str, level: u8) {
        let block = &mut self.blocks[at];
        if kind == "table" {
            let made = grid::table(
                block.id.clone(),
                vec![vec![String::new(); 3], vec![String::new(); 3]],
            );
            (block.kind, block.text, block.props) = (made.kind, made.text, made.props);
            return;
        }
        block.kind = kind.into();
        if kind == "heading" {
            block.props.insert("level".into(), json!(level));
        }
    }

    /// Adds an empty block after the one the caret is on, and goes there.
    fn add_after(&mut self, kind: &str, room: &Room) {
        let at = self.caret.0;
        let parent = self.blocks[at].parent.clone();
        let spot = if at == 0 { 1 } else { self.end_of_tree(at) };
        self.blocks.insert(
            spot,
            Block {
                id: new_id(),
                kind: kind.into(),
                parent,
                ..Default::default()
            },
        );
        self.caret = (spot, 0);
        self.touch(room);
    }

    /// To the empty line after this block, made if there is none.
    fn below(&mut self, room: &mut Room) {
        match self.sibling_after(self.caret.0).filter(|next| {
            self.blocks[*next].kind == "paragraph" && self.blocks[*next].text.is_empty()
        }) {
            Some(next) => self.go((next, 0), false),
            None => {
                self.save(room);
                self.add_after("paragraph", room);
            }
        }
    }

    fn enter(&mut self, room: &mut Room) {
        if self.range().is_none() && self.in_table() {
            return self.cell_below(room);
        }
        self.save(room);
        self.cut_range(room);
        let (at, spot) = self.caret;
        if self.table_typed(room) {
            return;
        }
        if self.blocks[at].kind == "tab" {
            // Into what the name stands for.
            let inside = shape::plain(Some(self.blocks[at].id.clone()));
            if self.end_of_tree(at) == at + 1 {
                self.blocks.insert(at + 1, inside);
            }
            self.caret = (at + 1, 0);
            return self.touch(room);
        }
        if at == 0 {
            // The rest of a title cut in two begins the page.
            let rest = self.blocks[0].text.split_off(spot);
            if rest.trim().is_empty()
                && self
                    .blocks
                    .get(1)
                    .is_some_and(|block| block.kind == "paragraph" && block.text.is_empty())
            {
                self.caret = (1, 0);
                return self.touch(room);
            }
            self.blocks.insert(
                1,
                Block {
                    id: new_id(),
                    kind: "paragraph".into(),
                    text: rest.trim_start().into(),
                    ..Default::default()
                },
            );
            self.caret = (1, 0);
            return self.touch(room);
        }
        if self.blocks[at].kind == "footnote" && self.follow_note() {
            // Said. Back to the words it is about.
            return;
        }
        if !self.joins(at) || self.blocks[at].kind == "equation" {
            return self.below(room);
        }
        if self.is_raw(at) {
            let text = &self.blocks[at].text;
            if text == "mermaid" && self.blocks[at].kind == "code" {
                // ```mermaid, as Markdown writes a diagram.
                let block = &mut self.blocks[at];
                block.kind = "diagram".into();
                rich::remove(block, 0..spot);
                self.caret.1 = 0;
                return self.touch(room);
            }
            // A second empty line at the end leaves the code.
            if spot == text.len() && text.ends_with('\n') {
                rich::remove(&mut self.blocks[at], spot - 1..spot);
                return self.add_after("paragraph", room);
            }
            rich::insert(&mut self.blocks[at], spot, "\n", Some(0));
            self.caret.1 += 1;
            return self.touch(room);
        }
        let kind = self.blocks[at].kind.clone();
        let list = matches!(kind.as_str(), "bullet" | "number" | "todo");
        if self.blocks[at].text.is_empty() && kind != "paragraph" {
            if self.blocks[at].parent.is_some() && list {
                self.outdent(room)
            } else {
                self.turn_into(at, "paragraph", 0)
            }
            return self.touch(room);
        }
        let next = if list { kind.as_str() } else { "paragraph" };
        if spot == 0 && !self.blocks[at].text.is_empty() {
            // The words keep their block, and all that points to it: the new line goes before.
            let parent = self.blocks[at].parent.clone();
            self.blocks.insert(
                at,
                Block {
                    id: new_id(),
                    kind: next.into(),
                    parent,
                    ..Default::default()
                },
            );
            self.caret = (at + 1, 0);
            return self.touch(room);
        }
        let mut rest = rich::split(&mut self.blocks[at], spot);
        rest.id = new_id();
        rest.kind = next.into();
        for gone in ["checked", "level", "list", "picture", "media"] {
            rest.props.remove(gone);
        }
        // Under an open toggle, or an item with others inside, the new line is the first inside.
        let holds = self.end_of_tree(at) > at + 1;
        let shut = self.folded.contains(&self.blocks[at].id);
        let inside = (kind == "toggle" || holds) && !shut;
        rest.parent = if inside {
            Some(self.blocks[at].id.clone())
        } else {
            self.blocks[at].parent.clone()
        };
        if inside && holds {
            rest.kind = self.blocks[at + 1].kind.clone();
            if !matches!(rest.kind.as_str(), "bullet" | "number" | "todo") {
                rest.kind = "paragraph".into();
            }
        }
        let spot = if inside { at + 1 } else { self.end_of_tree(at) };
        self.blocks.insert(spot, rest);
        self.caret = (spot, 0);
        self.look = None;
        self.touch(room);
    }

    fn backspace(&mut self, word: bool, room: &mut Room) {
        if self.range().is_some() {
            self.save(room);
            self.cut_range(room);
            return;
        }
        let (at, spot) = self.caret;
        let start = cells::around(&self.blocks[at], spot).start;
        if let Some((range, _)) = self.note_at(at, spot) {
            // A footnote's number goes whole. Its note stays while it has words.
            self.save(room);
            cells::remove(&mut self.blocks[at], range.clone());
            self.caret.1 = range.start;
            self.drop_lone_notes();
            return self.touch(room);
        }
        if spot > start {
            let text = &self.blocks[at].text;
            let from = if word {
                text::word_before(text, spot)
            } else {
                text::before(text, spot)
            }
            .max(start);
            cells::remove(&mut self.blocks[at], from..spot);
            self.caret.1 = from;
            return self.touch(room);
        }
        if at == 0 {
            return;
        }
        if self.in_table() {
            return self.cell_back(room);
        }
        self.save(room);
        if self.types(at) && !self.joins(at) {
            // A picture or a file goes when it has no words of its own left.
            if self.blocks[at].text.is_empty() || flow::is_card(&self.blocks[at].kind) {
                self.drop_block(at, room);
            }
            return;
        }
        if !self.types(at) {
            self.take_out(at..at + 1);
            self.fill();
            let before = at - 1;
            self.caret = if before == 0 {
                (1.min(self.blocks.len() - 1), 0)
            } else {
                self.end_of(before)
            };
            return self.touch(room);
        }
        if self.blocks[at].kind != "paragraph" {
            self.turn_into(at, "paragraph", 0);
            return self.touch(room);
        }
        let inside = self
            .up(at)
            .is_some_and(|up| !flow::holds(&self.blocks[up].kind) && self.blocks[up].kind != "tab");
        if inside && self.sibling_after(at).is_none() {
            self.outdent(room);
            return;
        }
        let Some(before) = self.seen(false, at) else {
            return;
        };
        if before > 0 && !self.same_part(before, at) {
            // Out of a column, or back into one: words don't cross over.
            if self.blocks[at].text.is_empty() {
                self.take_out(at..at + 1);
            }
            self.caret = self.end_of(before);
            return self.touch(room);
        }
        if before == 0 {
            // Into the title only when the page would otherwise be left with an empty line.
            if self.blocks[at].text.is_empty() && self.blocks.len() > 2 {
                self.take_out(at..at + 1);
            }
            self.caret = self.end_of(0);
            return self.touch(room);
        }
        if !self.types(before) {
            self.take_out(before..before + 1);
            self.caret = (at - 1, 0);
            return self.touch(room);
        }
        if !self.joins(before) {
            if self.blocks[at].text.is_empty() {
                self.take_out(at..at + 1);
            }
            self.caret = self.end_of(before);
            return self.touch(room);
        }
        let end = self.blocks[before].text.len();
        let block = self.blocks[at].clone();
        rich::join(&mut self.blocks[before], block);
        self.take_out(at..at + 1);
        self.caret = (before, end);
        self.touch(room);
    }

    fn delete(&mut self, room: &mut Room) {
        if self.range().is_some() {
            self.save(room);
            self.cut_range(room);
            return;
        }
        let (at, spot) = self.caret;
        if !self.types(at) {
            return self.backspace(false, room);
        }
        if spot < cells::around(&self.blocks[at], spot).end {
            let end = text::after(&self.blocks[at].text, spot);
            cells::remove(&mut self.blocks[at], spot..end);
            return self.touch(room);
        }
        if at > 0 && !self.joins(at) {
            if self.blocks[at].text.trim().is_empty() {
                self.drop_block(at, room);
            }
            return;
        }
        let Some(next) = self.seen(true, at) else {
            return;
        };
        if at > 0 && !self.same_part(at, next) {
            return;
        }
        if self.types(next) && !self.joins(next) {
            // Seen before it is lost: the next press takes it when it is empty.
            self.go((next, 0), false);
            return;
        }
        self.save(room);
        if self.types(next) && at > 0 {
            let block = self.blocks[next].clone();
            rich::join(&mut self.blocks[at], block);
            self.take_out(next..next + 1);
        } else if at > 0 {
            self.take_out(next..next + 1);
        }
        self.touch(room);
    }

    fn indent(&mut self, room: &mut Room) {
        let at = self.caret.0;
        if at == 0 {
            return;
        }
        if self.in_table() {
            return self.next_cell(true, room);
        }
        if self.is_raw(at) {
            return self.put("    ", room);
        }
        let chosen = self.chosen_blocks();
        let at = chosen.start;
        if self.blocks[at].kind == "tab" {
            return;
        }
        let under = |before: &usize| {
            !flow::holds(&self.blocks[*before].kind)
                && !flow::is_card(&self.blocks[*before].kind)
                && !matches!(
                    flow::kind(&self.blocks[*before]),
                    "figure" | "table" | "divider" | "contents"
                )
                && self.depth(at) < 8
        };
        if let Some(before) = self.sibling_before(at).filter(under) {
            let id = self.blocks[before].id.clone();
            self.folded.remove(&id);
            let old = self.blocks[at].parent.clone();
            for block in &mut self.blocks[chosen] {
                if block.parent == old {
                    block.parent = Some(id.clone());
                }
            }
            self.touch(room);
        }
    }

    /// The block it is right inside.
    fn up(&self, at: usize) -> Option<usize> {
        let id = self.blocks[at].parent.as_deref()?;
        self.blocks[..at].iter().rposition(|block| block.id == id)
    }

    fn outdent(&mut self, room: &mut Room) {
        if self.in_table() {
            return self.next_cell(false, room);
        }
        let chosen = self.chosen_blocks();
        let at = chosen.start;
        if self.blocks[at].kind == "tab"
            || self.up(at).is_some_and(|up| {
                flow::holds(&self.blocks[up].kind) || self.blocks[up].kind == "tab"
            })
        {
            return;
        }
        let Some(parent) = self.blocks[at]
            .parent
            .clone()
            .and_then(|id| self.blocks.iter().position(|block| block.id == id))
        else {
            return;
        };
        let to = self.end_of_tree(parent) - chosen.len();
        let (old, new) = (
            self.blocks[at].parent.clone(),
            self.blocks[parent].parent.clone(),
        );
        for block in &mut self.blocks[chosen.clone()] {
            if block.parent == old {
                block.parent.clone_from(&new);
            }
        }
        self.shift_blocks(chosen, to);
        self.touch(room);
    }

    /// The blocks a move or a copy is about: the chosen ones where they stand side by side, else
    /// the caret's, each with what is inside it.
    fn chosen_blocks(&self) -> Range<usize> {
        let at = self.caret.0;
        if let Some((from, to)) = self.range()
            && from.0 > 0
        {
            let mut end = self.end_of_tree(from.0);
            while end <= to.0 && self.blocks[end].parent == self.blocks[from.0].parent {
                end = self.end_of_tree(end);
            }
            if end > to.0 {
                return from.0..end;
            }
        }
        at..self.end_of_tree(at)
    }

    /// Takes these blocks to where they begin at `to`, and what is chosen in them with them.
    fn shift_blocks(&mut self, from: Range<usize>, to: usize) {
        let tree: Vec<Block> = self.blocks.drain(from.clone()).collect();
        self.blocks.splice(to..to, tree);
        self.choose_moved(&from, to as isize - from.start as isize);
    }

    fn choose_moved(&mut self, was: &Range<usize>, by: isize) {
        self.caret.0 = self.caret.0.saturating_add_signed(by);
        self.anchor = self
            .anchor
            .filter(|anchor| was.contains(&anchor.0))
            .map(|anchor| (anchor.0.saturating_add_signed(by), anchor.1));
    }

    fn move_block(&mut self, on: bool, room: &mut Room) {
        if self.caret.0 == 0 {
            return;
        }
        let chosen = self.chosen_blocks();
        let to = if on {
            let next = chosen.end;
            (next < self.blocks.len()
                && self.blocks[next].parent == self.blocks[chosen.start].parent)
                .then(|| self.end_of_tree(next) - chosen.len())
        } else {
            self.sibling_before(chosen.start)
        };
        let Some(to) = to else { return };
        self.save(room);
        self.shift_blocks(chosen, to);
        self.touch(room);
    }

    /// Puts the block at `from` before the one at `to`, at that one's depth.
    fn carry(&mut self, from: usize, to: usize, room: &mut Room) {
        let end = self.end_of_tree(from);
        if (from..=end).contains(&to) && to != end || from == 0 || to == 0 {
            return;
        }
        self.save(room);
        let parent = self.blocks.get(to).and_then(|block| block.parent.clone());
        let mut tree: Vec<Block> = self.blocks.drain(from..end).collect();
        tree[0].parent = parent;
        let to = if to > from { to - tree.len() } else { to };
        self.blocks.splice(to..to, tree);
        self.blocks = sync::tidy(std::mem::take(&mut self.blocks));
        self.caret = (to, 0);
        self.anchor = None;
        self.touch(room);
    }

    fn duplicate(&mut self, room: &mut Room) {
        if self.caret.0 == 0 {
            return;
        }
        self.save(room);
        let Range { start: at, end } = self.chosen_blocks();
        let mut copy = self.blocks[at..end].to_vec();
        for nth in 0..copy.len() {
            let (old, new) = (copy[nth].id.clone(), new_id());
            copy.iter_mut()
                .filter(|block| block.parent.as_ref() == Some(&old))
                .for_each(|block| block.parent = Some(new.clone()));
            copy[nth].id = new;
        }
        self.blocks.splice(end..end, copy);
        self.choose_moved(&(at..end), (end - at) as isize);
        self.touch(room);
    }

    /// Puts words in as they were handed over: files that are there, a link, cells, Markdown.
    pub fn paste(&mut self, words: &str, room: &mut Room) {
        if !self.ready || self.find_paste(words) || self.paste_files(words, room) {
            return;
        }
        let words = words.replace("\r\n", "\n").replace('\r', "\n");
        // What a terminal can't show has no place in a page.
        let words: String = words
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        let one = words.trim();
        if let Some((from, to)) = self.range()
            && from.0 == to.0
            && from.0 > 0
            && !self.is_raw(from.0)
            && is_url(one)
        {
            self.save(room);
            cells::link(&mut self.blocks[from.0], from.1..to.1, Some(one));
            self.anchor = None;
            return self.touch(room);
        }
        self.save(room);
        self.cut_range(room);
        self.menu = None;
        if self.in_table()
            && let Some(rows) = grid::tabbed(&words)
        {
            let at = self.caret.0;
            let cell = grid::find(&self.blocks[at], self.caret.1);
            cells::fill(&mut self.blocks[at], cell, rows);
            self.caret.1 = grid::range(&self.blocks[at], cell).end;
            return self.touch(room);
        }
        if self.is_raw(self.caret.0) || self.in_table() || !words.trim_end().contains('\n') {
            let at = self.caret.0;
            let words = if at == 0 {
                words.replace('\n', " ")
            } else if self.is_raw(at) {
                words.clone()
            } else {
                words.trim_end_matches('\n').to_string()
            };
            if !self.types(self.caret.0) {
                self.add_after("paragraph", room);
            }
            let (at, spot) = self.caret;
            cells::insert(&mut self.blocks[at], spot, &words, self.look);
            self.caret.1 = spot + words.len();
            if at > 0 && !self.is_raw(at) && is_url(one) {
                let from = spot + words.find(one).unwrap_or(0);
                cells::link(&mut self.blocks[at], from..from + one.len(), Some(one));
            }
            return self.touch(room);
        }
        self.paste_blocks(markdown::blocks(&words), room);
    }

    // Moving

    fn go(&mut self, to: Pos, select: bool) {
        if select {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        // Nothing between the two is nothing chosen. Kept, it would go stale as words change.
        self.anchor = self.anchor.filter(|anchor| *anchor != to);
        self.caret = to;
        self.look = None;
        self.follow = true;
    }

    fn step(&self, on: bool, word: bool) -> Pos {
        let (at, spot) = self.caret;
        let text = &self.blocks[at].text;
        let end = self.end_of(at).1;
        if on && spot < end {
            return (
                at,
                if word {
                    text::word_after(text, spot)
                } else {
                    text::after(text, spot)
                },
            );
        }
        if !on && spot > 0 {
            return (
                at,
                if word {
                    text::word_before(text, spot)
                } else {
                    text::before(text, spot)
                },
            );
        }
        match self.seen(on, at) {
            Some(next) if on => (next, 0),
            Some(before) => self.end_of(before),
            None => self.caret,
        }
    }

    fn line(&self) -> usize {
        self.flow.line_of(self.caret.0, self.caret.1)
    }

    /// The row the caret stands on.
    fn row(&self) -> usize {
        self.flow.lines.get(self.line()).map_or(0, |line| line.row)
    }

    /// Up or down by lines, keeping to the column it began in.
    fn climb(&mut self, lines: isize, select: bool) {
        if self.flow.lines.is_empty() {
            return;
        }
        let from = self.line();
        let goal = self
            .goal
            .unwrap_or_else(|| self.flow.lines[from].x_of(self.caret.1));
        let stands = |nth: usize| {
            !matches!(
                self.flow.lines[nth].look,
                Look::Blank | Look::Hairline | Look::Picture { .. }
            )
        };
        let mut left = lines.unsigned_abs();
        let mut best = from;
        let mut row = self.flow.lines[from].row;
        while left > 0 {
            row = if lines > 0 {
                row + 1
            } else {
                row.wrapping_sub(1)
            };
            if row >= self.flow.rows {
                break;
            }
            // Past the columns beside this one, not into them.
            let (x, wide) = self.flow.lines[best].column;
            let next = self
                .flow
                .on_rows(row..row + 1)
                .filter(|nth| stands(*nth))
                .filter(|nth| {
                    let (other, room) = self.flow.lines[*nth].column;
                    other < x + wide && x < other + room
                })
                .min_by_key(|nth| {
                    let (x, wide) = self.flow.lines[*nth].column;
                    if goal < x {
                        x - goal
                    } else {
                        (goal + 1).saturating_sub(x + wide)
                    }
                });
            if let Some(next) = next {
                best = next;
                left -= 1;
            }
        }
        let line = &self.flow.lines[best];
        let to = if best == from {
            if lines > 0 {
                self.end_of(self.caret.0)
            } else {
                (self.caret.0, 0)
            }
        } else {
            (line.block, self.spot_in(best, goal))
        };
        self.go(to, select);
        self.goal = Some(goal);
    }

    /// Where in a line the caret goes for a column. The end of a line that goes on is before its
    /// last letter, or it would show on the next.
    fn spot_in(&self, nth: usize, x: u16) -> usize {
        let line = &self.flow.lines[nth];
        if !self.types(line.block) {
            return 0;
        }
        let at = line.byte_at(x);
        if let Some(cell) = line.cell_at(x) {
            let whole = cells::around(&self.blocks[line.block], cell.start);
            return if at >= cell.end && cell.end < whole.end {
                text::before(&self.blocks[line.block].text, cell.end).max(cell.start)
            } else {
                at
            };
        }
        let goes_on = self
            .flow
            .lines
            .get(nth + 1)
            .is_some_and(|next| next.block == line.block && next.start == line.end);
        if goes_on && at >= line.end {
            text::before(&self.blocks[line.block].text, line.end)
        } else {
            at
        }
    }

    /// Whether the caret's line is read from right to left.
    fn leftward(&self) -> bool {
        text::reads_left(&self.blocks[self.caret.0].text, self.caret.1)
    }

    fn line_start(&mut self, shift: bool) {
        let line = &self.flow.lines[self.line()];
        let x = line.x_of(self.caret.1);
        let start = line.cell_at(x).map_or(line.start, |cell| cell.start);
        self.go((self.caret.0, start), shift);
    }

    fn line_end(&mut self, shift: bool) {
        let nth = self.line();
        let line = &self.flow.lines[nth];
        let edge = line.cell_at(line.x_of(self.caret.1));
        let end = match edge {
            Some(cell) => cell.end,
            None => line.end,
        };
        let whole = cells::around(&self.blocks[self.caret.0], self.caret.1).end;
        // The end of a line that goes on is before its last letter, or it would show on the next.
        let to = if end < whole {
            text::before(&self.blocks[self.caret.0].text, end)
        } else {
            end
        };
        self.go((self.caret.0, to.max(self.caret.1.min(end))), shift);
    }

    fn backspace_line(&mut self, room: &mut Room) {
        if self.range().is_none() {
            let (from, was) = (self.caret, self.anchor);
            self.line_start(false);
            if self.caret == from {
                self.anchor = was;
                return self.backspace(false, room);
            }
            self.anchor = Some(from);
        }
        self.backspace(false, room);
    }

    /// To the start of the block, then of the one before; or of the next.
    fn block_away(&mut self, on: bool, shift: bool) {
        let (at, spot) = self.caret;
        let to = match self.seen(on, at) {
            _ if !on && spot > 0 => (at, 0),
            Some(next) => (next, 0),
            None => self.end_of(at),
        };
        self.go(to, shift);
    }

    /// The keys that are the page's own before any other meaning: typing, and what is open.
    pub fn takes(&mut self, key: KeyEvent, room: &mut Room) -> bool {
        if self.find.is_some() && !(self.range().is_some() && key.code == KeyCode::Char('k')) {
            let known = keys::find_in(&[On::Finding], key);
            if known == Some(Act::ReplaceAll) {
                let all = self.find.as_ref().is_some_and(|find| find.replacing);
                if all {
                    self.replace(true, room);
                    return true;
                }
            }
            if self.find_key(key, room) {
                return true;
            }
        }
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if self.menu.is_some() && key.code == KeyCode::Esc {
            self.menu = None;
            return true;
        }
        plain && self.key(key, room)
    }

    /// A key that types, moves or cuts. False when it isn't the editor's.
    pub fn key(&mut self, key: KeyEvent, room: &mut Room) -> bool {
        if !self.ready {
            return false;
        }
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let mac = key.modifiers.contains(KeyModifiers::SUPER);
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let far = mac
            || key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL);
        if self.menu.is_some() && self.menu_key(key, room) {
            return true;
        }
        let keep = matches!(
            key.code,
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
        );
        if !keep {
            self.goal = None;
        }
        match key.code {
            KeyCode::Char('j') if control => self.put("\n", room),
            KeyCode::Char('w') if control => self.backspace(true, room),
            KeyCode::Char('u') if control => self.backspace_line(room),
            KeyCode::Char('e') if control => self.line_end(shift),
            // What Alt with an arrow sends on many Macs.
            KeyCode::Char('b' | 'f') if key.modifiers == KeyModifiers::ALT => {
                self.go(self.step(key.code == KeyCode::Char('f'), true), false)
            }
            KeyCode::Backspace if mac => self.backspace_line(room),
            KeyCode::Left if mac => self.line_start(shift),
            KeyCode::Right if mac => self.line_end(shift),
            KeyCode::Up if mac => self.go((0, 0), shift),
            KeyCode::Down if mac => self.go(self.page_end(), shift),
            KeyCode::Up | KeyCode::Down if control => {
                self.block_away(key.code == KeyCode::Down, shift)
            }
            KeyCode::Char(c) if !far => self.put(c.encode_utf8(&mut [0; 4]), room),
            KeyCode::Enter if shift && self.caret.0 > 0 => self.put("\n", room),
            KeyCode::Enter if !far => self.enter(room),
            KeyCode::Backspace => self.backspace(far, room),
            KeyCode::Delete => self.delete(room),
            KeyCode::BackTab => self.outdent(room),
            KeyCode::Tab if shift => self.outdent(room),
            KeyCode::Tab => self.indent(room),
            KeyCode::Left | KeyCode::Right => {
                // On the screen, not in the text: where words go right to left, so do these.
                let on = (key.code == KeyCode::Right) != self.leftward();
                match self.range().filter(|_| !shift) {
                    Some((from, to)) => self.go(if on { to } else { from }, false),
                    None => self.go(self.step(on, far), shift),
                }
            }
            KeyCode::Up => self.climb(-1, shift),
            KeyCode::Down => self.climb(1, shift),
            KeyCode::PageUp => self.climb(-(self.leaf.height as isize - 2).max(1), shift),
            KeyCode::PageDown => self.climb((self.leaf.height as isize - 2).max(1), shift),
            KeyCode::Home if far => self.go((0, 0), shift),
            KeyCode::End if far => self.go(self.page_end(), shift),
            KeyCode::Home => self.line_start(shift),
            KeyCode::End => self.line_end(shift),
            _ => return false,
        }
        true
    }

    // The block menu

    fn menu_rows(&self) -> Vec<(&'static str, &'static str, u8, &'static str)> {
        let Some(menu) = &self.menu else {
            return Vec::new();
        };
        let text = &self.blocks[menu.from.0].text;
        let want = text
            .get(menu.from.1 + 1..self.caret.1)
            .unwrap_or("")
            .to_lowercase();
        let near = |name: &str| {
            let name = name.to_lowercase();
            name.starts_with(&want) || name.split(' ').any(|word| word.starts_with(&want))
        };
        let row = |(name, kind, level, typed, _)| (name, kind, level, typed);
        // By their names first, then by the other words for them.
        let named = KINDS.into_iter().filter(|one| near(one.0)).map(row);
        let other = KINDS
            .into_iter()
            .filter(|one| !near(one.0) && near(one.4))
            .map(row);
        named.chain(other).collect()
    }

    fn menu_key(&mut self, key: KeyEvent, room: &mut Room) -> bool {
        let count = self.menu_rows().len();
        let Some(menu) = &mut self.menu else {
            return false;
        };
        match key.code {
            KeyCode::Up => menu.at = menu.at.checked_sub(1).unwrap_or(count.saturating_sub(1)),
            KeyCode::Down | KeyCode::Tab => {
                menu.at = if menu.at + 1 < count { menu.at + 1 } else { 0 }
            }
            KeyCode::Esc => self.menu = None,
            KeyCode::Enter => {
                let at = menu.at;
                self.pick(at, room);
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) =>
            {
                menu.at = 0;
                let from = menu.from;
                let open = self.menu.take();
                self.put(c.encode_utf8(&mut [0; 4]), room);
                self.menu = open.filter(|_| self.caret.0 == from.0);
                if self.menu_rows().is_empty() {
                    self.menu = None;
                }
            }
            KeyCode::Backspace => {
                let from = menu.from;
                menu.at = 0;
                self.backspace(false, room);
                if self.caret <= from {
                    self.menu = None;
                }
            }
            _ => {
                self.menu = None;
                return false;
            }
        }
        true
    }

    fn pick(&mut self, at: usize, room: &mut Room) {
        let Some((_, kind, level, _)) = self.menu_rows().get(at).copied() else {
            return;
        };
        let Some(menu) = self.menu.take() else { return };
        let block = menu.from.0;
        cells::remove(&mut self.blocks[block], menu.from.1..self.caret.1);
        self.caret = menu.from;
        self.touch(room);
        match kind {
            "image" | "video" | "audio" | "pdf" | "file" => {
                return self.pick_file(Use::Insert, kind, room);
            }
            "bookmark" | "embed" => return self.ask_address(kind, room),
            "subpage" => {
                room.wants = Some(Act::PickPage);
                return;
            }
            "highlight" => {
                room.wants = Some(Act::Quotes);
                return;
            }
            "footnote" => return self.add_note(room),
            "columns" | "tabs" | "synced" => return self.hold(kind, usize::from(level), room),
            _ => {}
        }
        if !self.joins(block) || !self.blocks[block].text.trim().is_empty() {
            self.add_after(kind, room);
        }
        let at = self.caret.0;
        self.caret.1 = 0;
        self.turn_into(at, kind, level);
        if matches!(kind, "divider" | "contents") {
            self.add_after("paragraph", room);
        }
        self.touch(room);
    }

    // What was asked

    fn pieces(&self) -> Vec<(usize, Range<usize>)> {
        let Some((from, to)) = self.range() else {
            return Vec::new();
        };
        (from.0.max(1)..=to.0)
            .filter(|at| self.types(*at))
            .map(|at| {
                let start = if at == from.0 { from.1 } else { 0 };
                let end = if at == to.0 {
                    to.1
                } else {
                    self.blocks[at].text.len()
                };
                (at, start..end)
            })
            .flat_map(|(at, range)| {
                cells::pieces(&self.blocks[at], range)
                    .into_iter()
                    .map(move |range| (at, range))
            })
            .filter(|(_, range)| !range.is_empty())
            .collect()
    }

    fn selected_text(&self) -> String {
        let Some((from, to)) = self.range() else {
            return String::new();
        };
        (from.0..=to.0)
            .map(|at| {
                let text = &self.blocks[at].text;
                let start = if at == from.0 { from.1 } else { 0 };
                let end = if at == to.0 { to.1 } else { text.len() };
                text.get(start..end).unwrap_or("")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn act(&mut self, act: Act, room: &mut Room) -> Option<Act> {
        self.menu = None;
        match act {
            Act::Style(style) => {
                let pieces = self.pieces();
                if pieces.is_empty() {
                    let now = self
                        .look
                        .unwrap_or_else(|| rich::look_at(&self.blocks[self.caret.0], self.caret.1));
                    self.look = Some(now ^ style);
                } else {
                    self.save(room);
                    let on = !pieces
                        .iter()
                        .all(|(at, range)| rich::has(&self.blocks[*at], range.clone(), style));
                    for (at, range) in pieces {
                        rich::style(&mut self.blocks[at], range, style, on);
                    }
                    self.touch(room);
                }
            }
            Act::Link => {
                let (at, spot) = self.caret;
                if self.range().is_none()
                    && let Some(url) = self.blocks[at].props.get("url").and_then(Value::as_str)
                {
                    let field = Field::new(url);
                    self.linking = Some((at, 0..0));
                    room.sheet = Some(Sheet::Write {
                        title: "Its address".into(),
                        hint: String::new(),
                        field,
                        to: To::Link,
                        tall: false,
                    });
                    return None;
                }
                let old = flow::spans(&self.blocks[at], "links")
                    .find(|(range, _)| range.contains(&spot) || range.end == spot);
                let url = old
                    .as_ref()
                    .and_then(|(_, link)| link.get("url")?.as_str())
                    .unwrap_or("")
                    .to_string();
                let range = self
                    .pieces()
                    .into_iter()
                    .next()
                    .or(old.map(|(range, _)| (at, range)));
                let Some(range) = range else {
                    room.say("Select the words to link first.");
                    return None;
                };
                self.linking = Some(range);
                room.sheet = Some(Sheet::Write {
                    title: "Link to".into(),
                    hint: "Leave it empty to unlink.".into(),
                    field: Field::new(url),
                    to: To::Link,
                    tall: false,
                });
            }
            Act::Turn if self.caret.0 > 0 || !self.pieces().is_empty() => {
                room.sheet = Some(self.change_sheet())
            }
            Act::Turn => room.say("The title stays a title."),
            Act::TurnBlock => room.sheet = Some(self.turn_sheet()),
            Act::DropBlock => {
                if self.caret.0 > 0 {
                    self.drop_block(self.caret.0, room);
                }
            }
            Act::Blocks => self.open_blocks(room),
            Act::Below => {
                self.save(room);
                self.add_after("paragraph", room);
            }
            Act::Find => self.open_find(false),
            Act::Swap => self.open_find(true),
            Act::NextHit | Act::PrevHit => self.next_found(act == Act::NextHit),
            Act::ReplaceOne | Act::ReplaceAll => self.replace(act == Act::ReplaceAll, room),
            Act::FindField(second) => self.find_field(second),
            Act::TurnTo(kind, level) => {
                self.save(room);
                let range = self
                    .range()
                    .map_or(self.caret.0..=self.caret.0, |(from, to)| from.0..=to.0);
                for at in range.filter(|at| *at > 0) {
                    if self.joins(at) {
                        self.turn_into(at, kind, level);
                    }
                }
                self.touch(room);
            }
            Act::Table(what) => self.table(what, room),
            Act::Follow => return self.follow_here(room),
            Act::Replace => {
                let block = &self.blocks[self.caret.0];
                let kind = match flow::kind(block) {
                    "figure" => "image",
                    kind => kind,
                }
                .to_string();
                self.pick_file(Use::Replace, &kind, room);
            }
            Act::SaveFile => self.save_file(room),
            Act::Mark(_) | Act::Unmark | Act::Note => self.highlight(&act, room),
            Act::Footnote => self.add_note(room),
            Act::PickPage => {
                let (at, spot) = self.caret;
                self.brackets = self.blocks[at].text[..spot].ends_with("[[");
                self.inline =
                    self.types(self.caret.0) && !self.blocks[self.caret.0].text.is_empty();
                return Some(act);
            }
            Act::Beside => self.beside(room),
            Act::PartGone => self.part_gone(room),
            Act::Unhold => self.unhold(room),
            Act::MoveUp if self.in_table() => self.table(Table::RowUp, room),
            Act::MoveDown if self.in_table() => self.table(Table::RowDown, room),
            Act::MoveUp => self.move_block(false, room),
            Act::MoveDown => self.move_block(true, room),
            Act::Duplicate => self.duplicate(room),
            Act::Tick => self.tick_block(self.caret.0, room),
            Act::Undo | Act::Redo => {
                self.steps.push_back(act == Act::Redo);
                self.save(room);
            }
            Act::Copy | Act::Cut => {
                let words = self.selected_text();
                if words.is_empty() {
                    return (act == Act::Copy).then_some(Act::Quit);
                }
                let blocks = self.selected_blocks();
                room.kept = (!blocks.is_empty()).then(|| (words.clone(), blocks));
                room.out.push(Out::Copy(words));
                if act == Act::Cut {
                    self.save(room);
                    self.cut_range(room);
                } else {
                    room.say("Copied.");
                }
            }
            Act::SelectAll => {
                let at = self.caret.0;
                let near = cells::around(&self.blocks[at], self.caret.1);
                let cell = ((at, near.start), (at, near.end));
                let whole = if self.range().is_some_and(|range| range == cell) {
                    ((at, 0), self.end_of(at))
                } else {
                    cell
                };
                let all = self.range() == Some(whole) || whole.0 == whole.1;
                (self.anchor, self.caret) = if all {
                    (Some((1, 0)), self.end_of(self.blocks.len() - 1))
                } else {
                    (Some(whole.0), whole.1)
                };
            }
            Act::Save => {
                self.save(room);
                room.say("Saved.");
            }
            Act::Close => {
                if self.range().is_some() {
                    self.anchor = None;
                    return None;
                }
                return Some(Act::Library);
            }
            other => return Some(other),
        }
        None
    }

    /// Types the `/` that opens the list of blocks, on a line of its own if there are words.
    fn open_blocks(&mut self, room: &mut Room) {
        let (at, spot) = self.caret;
        let bare = at > 0
            && self.joins(at)
            && !self.is_raw(at)
            && self.blocks[at].text[..spot]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
        self.anchor = None;
        if !bare {
            self.add_after("paragraph", room);
        }
        self.put("/", room);
    }

    pub fn link_to(&mut self, url: &str, room: &Room) {
        let Some((at, range)) = self.linking.take() else {
            return;
        };
        let url = url.trim();
        if range.is_empty()
            && let Some(old) = self
                .blocks
                .get_mut(at)
                .and_then(|block| block.props.get_mut("url"))
        {
            if !url.is_empty() {
                *old = json!(if url.contains("://") {
                    url.to_string()
                } else {
                    format!("https://{url}")
                });
                self.touch(room);
            }
            return;
        }
        if at < self.blocks.len() && range.end <= self.blocks[at].text.len() {
            let full = if url.is_empty()
                || url.contains("://")
                || url.starts_with("mailto:")
                || url.starts_with("luce:")
            {
                url.to_string()
            } else {
                format!("https://{url}")
            };
            rich::link(
                &mut self.blocks[at],
                range,
                Some(full.as_str()).filter(|url| !url.is_empty()),
            );
            self.anchor = None;
            self.touch(room);
        }
    }

    fn tick_block(&mut self, at: usize, room: &Room) {
        let block = &mut self.blocks[at];
        match block.kind.as_str() {
            "todo" => {
                let done = !flow::flag(&block.props, "checked");
                block.props.insert("checked".into(), json!(done));
                self.touch(room);
            }
            "toggle" => {
                let id = block.id.clone();
                if !self.folded.remove(&id) {
                    self.folded.insert(id);
                    if flow::hidden(&self.blocks, Some(&self.folded))[self.caret.0] {
                        self.caret = self.end_of(at);
                    }
                }
                self.changed();
            }
            _ => {}
        }
    }

    // The pointer

    fn pos_at(&self, x: u16, y: u16) -> Option<Pos> {
        let row = self.top + usize::from(y.saturating_sub(self.leaf.y));
        let last = self.flow.rows.checked_sub(1)?;
        if row > last {
            return Some(self.end_of(self.flow.lines.last()?.block));
        }
        let x = x.saturating_sub(self.leaf.x);
        // The nearest above in the same column.
        let nth = (0..=row).rev().find_map(|row| {
            self.flow.line_at(row, x).filter(|nth| {
                let line = &self.flow.lines[*nth];
                !line.is_blank() || !matches!(line.look, Look::Blank | Look::Hairline)
            })
        })?;
        let line = &self.flow.lines[nth];
        Some((line.block, self.spot_in(nth, x)))
    }

    /// After the letter at a place, when the pointer is on it and not beyond the line's end.
    fn past(&self, at: Pos, x: u16) -> Pos {
        let line = &self.flow.lines[self.flow.line_of(at.0, at.1)];
        let on = line
            .letter_at(x.saturating_sub(self.leaf.x))
            .is_some_and(|letter| letter.at as usize == at.1);
        if on {
            (at.0, text::after(&self.blocks[at.0].text, at.1))
        } else {
            at
        }
    }

    /// The block whose handle stands on this row.
    fn handle_at(&self, x: u16, y: u16) -> Option<usize> {
        let row = self.top + usize::from(y.checked_sub(self.leaf.y)?);
        self.flow
            .on_rows(row..row + 1)
            .map(|nth| &self.flow.lines[nth])
            .filter(|line| line.block > 0 && line.look != Look::Blank && line.look != Look::Tab)
            .find(|line| {
                let hand = self.hand(line);
                (hand.saturating_sub(1)..=hand + 1).contains(&x)
            })
            .map(|line| line.block)
    }

    /// Where the handle of a line's block stands: beside its column.
    fn hand(&self, line: &flow::Line) -> u16 {
        if line.column.0 == 0 {
            self.leaf.x.saturating_sub(3)
        } else {
            self.leaf.x + line.column.0 - 2
        }
    }

    pub fn mouse(&mut self, event: MouseEvent, clicks: u8, room: &mut Room) {
        let (x, y) = (event.column, event.row);
        match event.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let last = (self.flow.rows + 3).saturating_sub(usize::from(self.leaf.height));
                self.top = if event.kind == MouseEventKind::ScrollDown {
                    (self.top + 3).min(last)
                } else {
                    self.top.saturating_sub(3)
                };
                self.follow = false;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.menu = None;
                self.goal = None;
                if let Some(block) = self.handle_at(x, y) {
                    self.grab = Some((block, None));
                    return;
                }
                let row = self.top + usize::from(y.saturating_sub(self.leaf.y));
                let nth = self.flow.line_at(row, x.saturating_sub(self.leaf.x));
                if let Some(nth) = nth.filter(|nth| self.on_picture(*nth)) {
                    let block = self.flow.lines[nth].block;
                    self.go(self.end_of(block), false);
                    if clicks == 2 {
                        room.wants = Some(Act::Follow);
                    }
                    return;
                }
                if let Some(to) = nth.and_then(|nth| self.flow.lines[nth].to) {
                    return self.go((to, 0), false);
                }
                if let Some(line) = nth.map(|nth| &self.flow.lines[nth])
                    && x >= self.leaf.x
                    && x - self.leaf.x < line.x
                    && !line.signs.is_empty()
                    && matches!(self.blocks[line.block].kind.as_str(), "todo" | "toggle")
                {
                    let block = line.block;
                    return self.tick_block(block, room);
                }
                let Some(at) = self.pos_at(x, y) else { return };
                if event.modifiers.contains(KeyModifiers::CONTROL)
                    || (clicks == 2 && flow::is_card(&self.blocks[at.0].kind))
                {
                    self.go(at, false);
                    room.wants = Some(Act::Follow);
                    return;
                }
                match clicks {
                    2 if self.types(at.0) => {
                        let word = text::word_at(&self.blocks[at.0].text, at.1);
                        self.anchor = Some((at.0, word.start));
                        self.caret = (at.0, word.end);
                    }
                    3 => {
                        let all = cells::around(&self.blocks[at.0], at.1);
                        self.anchor = Some((at.0, all.start));
                        self.caret = (at.0, all.end.min(self.end_of(at.0).1));
                    }
                    _ => {
                        self.go(at, event.modifiers.contains(KeyModifiers::SHIFT));
                        self.one_tab();
                        self.changed();
                        self.drag = Some((at, self.past(at, x)));
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((block, _)) = self.grab {
                    let row = self.top + usize::from(y.saturating_sub(self.leaf.y));
                    let over = self
                        .flow
                        .line_at(row, x.saturating_sub(self.leaf.x))
                        .map_or(self.blocks.len(), |nth| self.flow.lines[nth].block)
                        .max(1);
                    self.grab = Some((block, Some(over)));
                } else if let (Some(from), Some(at)) = (self.drag, self.pos_at(x, y)) {
                    // Both the first and the last letter are taken, whichever way it goes.
                    if at == from.0 {
                        self.go(at, false);
                    } else if at > from.0 {
                        self.anchor = Some(from.0);
                        self.caret = self.past(at, x);
                    } else {
                        self.anchor = Some(from.1);
                        self.caret = at;
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag = None;
                match self.grab.take() {
                    Some((from, Some(to))) if from != to => self.carry(from, to, room),
                    Some((block, _)) => {
                        self.go((block, 0), false);
                        room.sheet = Some(self.change_sheet());
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    // Drawing

    /// Lays the page out as it is now. Keys can come faster than it is drawn, and those that go
    /// by lines need the lines there are.
    pub fn catch_up(&mut self, room: &Room, pictures: &Pictures) {
        if let Some(frame) = self.frame.filter(|_| self.ready) {
            self.set(frame, room, pictures);
        }
    }

    fn set(&mut self, frame: Frame, room: &Room, pictures: &Pictures) {
        let sizes = pictures.sizes.get(&self.item.id);
        self.slide(frame.measure);
        let caret = self.fine();
        let key = (
            frame.measure,
            self.turn + sizes.map_or(0, |sizes| sizes.len() << 32),
            caret,
        );
        if self.set_for != Some(key) {
            let setting = Setting {
                width: frame.measure,
                air: true,
                tallest: frame.rows.saturating_sub(2).clamp(3, 24),
                cell: room.cell,
                terminal_orders: room.terminal_orders,
                folded: Some(&self.folded),
                sizes,
                writing: Some(Writing {
                    caret,
                    aside: &self.aside,
                }),
            };
            self.flow = flow::set(&self.blocks, &setting);
            self.set_for = Some(key);
        }
    }

    pub fn draw(&mut self, stage: &mut Stage, room: &Room, pictures: &Pictures, ms: u128) {
        let theme = stage.theme;
        let area = stage.area();
        if !self.ready {
            match &self.failed {
                Some(words) => {
                    stage.text_middle(
                        area,
                        area.height / 2 - 1,
                        "This page can’t be opened.",
                        strong(theme.ink),
                    );
                    stage.text_middle(area, area.height / 2 + 1, words, ink(theme.soft));
                }
                None => moon::draw(stage, area_mid(area, 6), moon::breath(ms)),
            }
            return;
        }
        let frame = page::frame(area.width, area.height, room.aim, false);
        self.frame = Some(frame);
        self.set(frame, room, pictures);
        let leaf = rect(
            area.x + frame.left,
            area.y + frame.top,
            frame.measure,
            frame.rows,
        );
        self.leaf = leaf;
        let rows = usize::from(frame.rows);
        let line = self.line();
        let row = self.row();
        if self.follow {
            let near = 2.min(rows / 3);
            if row < self.top + near {
                self.top = row.saturating_sub(near);
            }
            if row + near >= self.top + rows {
                self.top = row + near + 1 - rows;
            }
        }
        self.top = self.top.min(self.flow.rows.saturating_sub(1));
        let lines = self.top..(self.top + rows).min(self.flow.rows);
        let mut washes: Vec<Wash> = self
            .mark_washes()
            .into_iter()
            .map(|(from, to, color)| Wash {
                from,
                to,
                color: theme.mark(&color),
                underline: false,
            })
            .collect();
        if let Some((from, to)) = self.range() {
            washes.push(Wash {
                from,
                to,
                color: theme.select,
                underline: false,
            });
        }
        for (from, to) in self.found_washes(&lines) {
            washes.insert(
                0,
                Wash {
                    from,
                    to,
                    color: theme.glow,
                    underline: false,
                },
            );
        }
        page::draw(
            stage,
            &self.flow,
            lines.clone(),
            (leaf.x, leaf.y),
            leaf.width,
            &washes,
            &self.item.id,
        );
        self.dim_done(stage, &lines, leaf);

        let on_screen = lines.contains(&row);
        let (at, spot) = self.caret;
        let y = leaf.y + row.saturating_sub(self.top) as u16;
        if self.in_table() && self.range().is_none() {
            // The cell being written in stands out a little.
            let here = cells::around(&self.blocks[at], spot);
            for nth in self.flow.on_rows(lines.clone()) {
                let line = &self.flow.lines[nth];
                for cell in line.cells.iter().filter(|cell| {
                    line.block == at && here.start <= cell.start && cell.end <= here.end
                }) {
                    let y = leaf.y + (line.row - lines.start) as u16;
                    stage.wash(rect(leaf.x + cell.x, y, cell.width, 1), theme.sunk);
                }
            }
        }
        if on_screen {
            if self.types(at) {
                let x = leaf.x + self.flow.lines[line].x_of(spot);
                if self.blocks[at].text.is_empty() {
                    let hint = match (at, self.blocks[at].kind.as_str()) {
                        (0, _) => "Untitled",
                        (_, "paragraph") => "Write, or type / for blocks",
                        (_, "image") => "Say what it shows",
                        (_, "equation") => "LaTeX, as in \\frac{a}{b}",
                        (_, "tab") => "Name",
                        _ => "",
                    };
                    stage.text(x, y, hint, ink(theme.faint), leaf.width);
                }
                stage.caret = Some((x.min(area.right() - 1), y));
            } else {
                stage.text(leaf.x.saturating_sub(2), y, "▎", ink(theme.accent), 1);
            }
        }
        if at != 0 && self.blocks[0].text.is_empty() && lines.contains(&0) {
            stage.text(leaf.x, leaf.y, "Untitled", ink(theme.faint), leaf.width);
        }
        self.draw_handle(stage, leaf);
        if let Some((from, to)) = self
            .range()
            .filter(|_| self.drag.is_none() && self.find.is_none() && !self.pieces().is_empty())
        {
            self.draw_tray(stage, leaf, from, to);
        }
        let near = |y: u16| stage.mouse.is_some_and(|(_, at)| at == y);
        if (near(area.y) || near(area.bottom() - 1)) && self.range().is_none() {
            self.draw_bars(stage, area);
        }
        if self.find.is_some() {
            self.draw_find(stage, area);
        } else if room.hints {
            self.draw_hints(stage, area, room);
        }
        if self.menu.is_some() && on_screen {
            self.draw_menu(stage, y);
        }
    }

    /// Done to-dos step back.
    fn dim_done(&self, stage: &mut Stage, lines: &Range<usize>, leaf: Rect) {
        for nth in self.flow.on_rows(lines.clone()) {
            let line = &self.flow.lines[nth];
            let row = line.row - lines.start;
            let block = &self.blocks[line.block];
            if block.kind == "todo" && flow::flag(&block.props, "checked") && line.has_text() {
                let right = (line.column.0 + line.column.1).min(leaf.width);
                let area = rect(leaf.x + line.x, leaf.y + row as u16, right - line.x, 1);
                stage.buf.set_style(area, ink(stage.theme.faint));
            }
        }
    }

    fn draw_handle(&self, stage: &mut Stage, leaf: Rect) {
        let theme = stage.theme;
        if let Some((_, over)) = self.grab {
            if let Some(over) = over {
                let line = self.flow.lines.iter().find(|line| line.block >= over);
                let row = line.map_or(self.flow.rows, |line| line.row);
                let row = row.saturating_sub(self.top).min(usize::from(leaf.height)) as u16;
                let (from, wide) = line.map_or((0, leaf.width), |line| line.column);
                for x in leaf.x + from..leaf.x + (from + wide).min(leaf.width) {
                    stage.put(
                        x,
                        (leaf.y + row).saturating_sub(1),
                        "▁",
                        1,
                        ink(theme.accent),
                    );
                }
            }
            return;
        }
        let Some((x, y)) = stage.mouse.filter(|(x, y)| {
            (leaf.x.saturating_sub(4)..leaf.right()).contains(x)
                && (leaf.y..leaf.bottom()).contains(y)
        }) else {
            return;
        };
        let row = self.top + usize::from(y - leaf.y);
        // A handle belongs to the column to its right.
        let Some(line) = self
            .flow
            .line_at(row, (x + 2).saturating_sub(leaf.x))
            .map(|nth| &self.flow.lines[nth])
            .filter(|line| line.block > 0 && !matches!(line.look, Look::Blank | Look::Tab))
        else {
            return;
        };
        let hand = self.hand(line);
        let first = self
            .flow
            .lines
            .iter()
            .find(|one| one.block == line.block && one.look != Look::Blank)
            .map_or(row, |one| one.row);
        if first < self.top {
            return;
        }
        let row = leaf.y + (first - self.top) as u16;
        let lit = (hand.saturating_sub(1)..=hand + 1).contains(&x) && y == row;
        stage.text(
            hand,
            row,
            "⠿",
            ink(if lit { theme.ink } else { theme.faint }),
            1,
        );
    }

    fn draw_tray(&self, stage: &mut Stage, leaf: Rect, from: Pos, to: Pos) {
        let words = [
            ("Bold", Some(Act::Style(face::BOLD))),
            ("Italic", Some(Act::Style(face::ITALIC))),
            ("Code", Some(Act::Style(face::CODE))),
            ("Strike", Some(Act::Style(face::STRUCK))),
            ("Link", Some(Act::Link)),
            ("Turn into", Some(Act::TurnBlock)),
        ];
        let row = |at: Pos| {
            let line = self.flow.lines[self.flow.line_of(at.0, at.1)].row;
            (self.top..self.top + usize::from(leaf.height))
                .contains(&line)
                .then(|| leaf.y + (line - self.top) as u16)
        };
        let y = match (row(from), row(to)) {
            (Some(y), _) if y > 0 => y - 1,
            (_, Some(y)) => y + 1,
            _ => leaf.y,
        };
        let wide = Stage::tray_width(&words);
        let mut x = leaf.x.min(stage.area().right().saturating_sub(wide));
        stage.tray(x, y, &words);
        // Those the words have already.
        x += 1;
        for (word, act) in &words {
            let area = rect(x, y, text::width(word) + 2, 1);
            if matches!(act, Some(Act::Style(style)) if self.has_style(*style)) {
                stage.buf.set_style(area, strong(stage.theme.accent));
            }
            x = area.right();
        }
    }

    fn draw_bars(&self, stage: &mut Stage, area: Rect) {
        let count = self.word_count();
        let words = format!("{count} word{}", if count == 1 { "" } else { "s" });
        let mut left = vec![("‹ Library", Some(Act::Library)), (words.as_str(), None)];
        left.push((if self.unsaved() { "Saving…" } else { "Saved" }, None));
        if area.width < 76 {
            left.truncate(1);
        }
        stage.tray(area.x + 1, area.y, &left);
        let right = [
            ("Export", Some(Act::Export)),
            ("Commands", Some(Act::Commands)),
            ("Keys", Some(Act::Keys)),
        ];
        stage.tray(area.right() - Stage::tray_width(&right) - 1, area.y, &right);
    }

    fn draw_menu(&mut self, stage: &mut Stage, y: u16) {
        let theme = stage.theme;
        let rows = self.menu_rows();
        let area = stage.area();
        let x = self.leaf.x
            + self.flow.lines[self.flow.line_of(self.caret.0, self.caret.1)]
                .x_of(self.menu.as_ref().map_or(0, |menu| menu.from.1));
        let Some(menu) = &mut self.menu else { return };
        let high = (rows.len() as u16).min(area.height / 2) + 2;
        let y = if y + 1 + high <= area.bottom() {
            y + 1
        } else {
            y.saturating_sub(high)
        };
        let caret = stage.caret;
        let inside = stage.sheet(rect(x.min(area.right() - 30), y, 30, high));
        follow(
            &mut menu.top,
            menu.at,
            usize::from(inside.height),
            rows.len(),
        );
        let shown = usize::from(inside.height);
        for (more, y, sign) in [
            (menu.top > 0, inside.y, "↑"),
            (
                menu.top + shown < rows.len(),
                inside.bottom().saturating_sub(1),
                "↓",
            ),
        ] {
            if more {
                stage.text(inside.right() + 1, y, sign, ink(theme.soft), 1);
            }
        }
        for (nth, (name, _, _, typed)) in rows
            .iter()
            .enumerate()
            .skip(menu.top)
            .take(usize::from(inside.height))
        {
            let row = rect(
                inside.x - 1,
                inside.y + (nth - menu.top) as u16,
                inside.width + 2,
                1,
            );
            row_back(stage, row, nth == menu.at, Act::Menu(nth));
            stage.text(row.x + 1, row.y, name, ink(theme.ink), row.width);
            stage.text_right(row.right() - 1, row.y, typed, ink(theme.faint), 9);
        }
        stage.caret = caret;
    }

    /// Picks from the open block menu by a click.
    pub fn menu_click(&mut self, at: usize, room: &mut Room) {
        self.pick(at, room);
    }
}

pub fn is_url(words: &str) -> bool {
    (words.starts_with("https://") || words.starts_with("http://"))
        && words.len() > 10
        && !words.contains(char::is_whitespace)
}

/// A block as this editor writes it.
fn as_written(block: &mut Block) {
    grid::mend(block);
    // A picture from elsewhere has words of its own. They are written under it here.
    if block.kind == "image"
        && block.text.is_empty()
        && let Some((_, alt, ..)) = flow::picture(block)
    {
        block.text = alt;
    }
}

fn same(one: &[Block], other: &[Block]) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|(one, other)| {
            (&one.id, &one.kind, &one.text, &one.props, &one.parent)
                == (
                    &other.id,
                    &other.kind,
                    &other.text,
                    &other.props,
                    &other.parent,
                )
        })
}

/// Where two states of a page first differ: the end of what the later one has there.
fn changed_at(was: &[Block], now: &[Block]) -> Option<Pos> {
    let first = was
        .iter()
        .zip(now)
        .position(|(one, other)| !same(std::slice::from_ref(one), std::slice::from_ref(other)))
        .unwrap_or(was.len().min(now.len()));
    if first == was.len() && first == now.len() {
        return None;
    }
    let block = now.get(first)?;
    let Some(old) = was.iter().find(|old| old.id == block.id) else {
        return Some((first, block.text.len()));
    };
    let tail = old
        .text
        .chars()
        .rev()
        .zip(block.text.chars().rev())
        .take_while(|(one, other)| one == other)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    let head = old
        .text
        .chars()
        .zip(block.text.chars())
        .take_while(|(one, other)| one == other)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    Some((first, (block.text.len() - tail).max(head)))
}
