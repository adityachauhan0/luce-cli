//! An invented Luce, in memory: a real book, an article, a page or two, and enough of the engine's
//! behaviour to try the app on. Pictures are drawn by code into a folder of their own.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use image::{Rgb, RgbImage};
use luce_api::{
    Block, Caller, Chapter, Code, Edit, Error, Hit, Item, ItemKind, Luce, Mark, News, Place,
    Result, Spot, Step, Text,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::sync;
use crate::text;

/// The time in the invented library: 23 December 2026.
pub const NOW: i64 = 1_798_000_000_000;
const HOUR: i64 = 3_600_000;

#[derive(Clone)]
struct Thing {
    item: Item,
    chapters: Vec<(Chapter, Vec<Block>)>,
    place: Place,
    marks: Vec<Mark>,
    version: i64,
}

#[derive(Default)]
struct State {
    things: Vec<Thing>,
    trash: Vec<Thing>,
    folders: Vec<String>,
    /// Each item's past, and what was undone.
    past: HashMap<String, Vec<(String, Thing)>>,
    future: HashMap<String, Vec<(String, Thing)>>,
    ears: Vec<Sender<News>>,
    count: u64,
    calls: Vec<(String, Value)>,
    broken: Option<Error>,
    lost: Option<(String, u32, Error)>,
    settings: serde_json::Map<String, Value>,
}

pub struct Fake {
    state: Mutex<State>,
    pictures: PathBuf,
}

impl Default for Fake {
    fn default() -> Self {
        Self::new()
    }
}

fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T> {
    serde_json::from_value(args.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|_| Error::new(Code::BadRequest, format!("“{name}” is missing or wrong.")))
}

const FREE: &[(&str, &str, &str, u64, &str)] = &[
    (
        "Frankenstein",
        "Mary Shelley",
        "Horror",
        75_000,
        "A student gives life to what he then can't look at.",
    ),
    (
        "Moby-Dick; or, The Whale",
        "Herman Melville",
        "Adventure",
        211_000,
        "A captain hunts the whale that took his leg.",
    ),
    (
        "The Time Machine",
        "H. G. Wells",
        "Science Fiction",
        32_000,
        "A man goes to the end of the world and is late for dinner.",
    ),
    (
        "The Lost World",
        "Arthur Conan Doyle",
        "Adventure",
        76_000,
        "Four men find what should have died out.",
    ),
    (
        "Dracula",
        "Bram Stoker",
        "Horror",
        161_000,
        "A solicitor visits a client who doesn't show in mirrors.",
    ),
    (
        "The Republic",
        "Plato",
        "Philosophy",
        118_000,
        "What is right, asked until everyone is tired.",
    ),
];
const ABOUT: &str = "It was read by lamplight when it came out, passed from hand to hand, and has not been out of print since. This edition was put together with care from the first printings, and its spelling was brought up to date only where nobody would miss the old one.";

fn lost(what: &str) -> Error {
    Error::new(Code::NotFound, format!("Luce has no {what}."))
}

fn block(id: String, kind: &str, line: &str) -> Block {
    // `_so_` is italic, `[so](url)` a link.
    let mut block = Block {
        id,
        kind: kind.into(),
        text: line.into(),
        ..Default::default()
    };
    let mut at = 0;
    while at < block.text.len() {
        at = text::after(&block.text, at);
        at = crate::rich::markdown(&mut block, at).unwrap_or(at);
    }
    block
}

fn chapters(source: &str, name: &str) -> Vec<(Chapter, Vec<Block>)> {
    let mut out: Vec<(Chapter, Vec<Block>)> = Vec::new();
    let mut count = 0;
    let mut pictures = 0;
    for line in source.lines().filter(|line| !line.trim().is_empty()) {
        if let Some(title) = line.strip_prefix("# ") {
            out.push((
                Chapter {
                    index: out.len() as u32,
                    title: title.into(),
                    depth: 0,
                    section: None,
                    words: 0,
                },
                Vec::new(),
            ));
            count += 1;
            let mut heading = block(format!("{name}{count}"), "heading", title);
            heading.props.insert("level".into(), json!(1));
            out.last_mut().unwrap().1.push(heading);
            continue;
        }
        let Some((chapter, blocks)) = out.last_mut() else {
            continue;
        };
        count += 1;
        let id = format!("{name}{count}");
        let made = match line.split_once(' ') {
            Some(("~", rest)) => block(id, "verse", rest),
            Some((">", rest)) => block(id, "quote", rest),
            Some(("^", rest)) => block(id, "caption", rest),
            Some(("##", rest)) => {
                let mut made = block(id, "heading", rest);
                made.props.insert("level".into(), json!(2));
                made
            }
            Some(("-", rest)) => {
                let mut made = block(id, "paragraph", rest);
                made.props.insert("list".into(), json!({}));
                made
            }
            Some(("$", rest)) => {
                let mut made = Block {
                    id,
                    kind: "paragraph".into(),
                    text: rest.into(),
                    ..Default::default()
                };
                made.props.insert("code".into(), json!(true));
                made
            }
            Some(("|", rest)) => row(
                id,
                rest,
                blocks
                    .last()
                    .is_none_or(|last| !last.props.contains_key("table")),
            ),
            Some(("!", alt)) => {
                pictures += 1;
                let mut made = Block {
                    id,
                    kind: "figure".into(),
                    text: "\u{fffc}".into(),
                    ..Default::default()
                };
                let (wide, high) = if pictures % 2 == 1 {
                    (420, 560)
                } else {
                    (640, 400)
                };
                made.props.insert("picture".into(), json!({"file": format!("p{pictures}.png"), "alt": alt, "width": wide, "height": high}));
                made
            }
            _ => block(id, "paragraph", line),
        };
        chapter.words += text::words(&made.text).count() as u64;
        blocks.push(made);
    }
    out
}

fn row(id: String, line: &str, head: bool) -> Block {
    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    let mut at = 0;
    let list: Vec<Value> = cells
        .iter()
        .enumerate()
        .map(|(col, cell)| {
            let start = at;
            at += cell.len() + 1;
            json!({"start": start, "end": start + cell.len(), "col": col, "align": if col > 0 { "end" } else { "start" }})
        })
        .collect();
    let mut block = Block {
        id,
        kind: "table_row".into(),
        text: cells.join(" "),
        ..Default::default()
    };
    block.props.insert(
        "table".into(),
        json!({"table": 0, "columns": cells.len(), "head": head, "cells": list}),
    );
    block
}

const ESSAY: &str = "# On Keeping a Notebook by the Window
I began keeping a notebook by the window in the winter the clocks stopped. It was a small book, ruled in grey, and I meant only to write down the weather.
## What the weather teaches
The weather is the oldest news there is. _Rain before seven, fine by eleven_, my grandmother said, and was right about as often as [the forecast](https://example.org/forecast).
> The world is always larger than the sentence, and the sentence is all we can carry home.
- Write the hour first, then the light.
- Leave a line empty for whatever you forgot.
- Never tear out a page.
## A year of mornings
| Season | Mornings | Pages
| Winter | 81 | 112
| Spring | 74 | 95
| Summer, when the light came too early for anyone | 52 | 48
I counted them once, with a short program, because I didn’t believe it:
$ let pages: u32 = notebook
$     .iter()
$     .map(|morning| morning.pages)
$     .sum();
日本の随筆には「徒然なるままに」という言葉がある。 The phrase means roughly _in idle hours_, and it is the whole method.
The notebook is full now. I have bought another just like it, and the window is the same window.
";

const POEMS: &str = "# The Lake Isle of Innisfree
~ I will arise and go now, and go to Innisfree,
~ And a small cabin build there, of clay and wattles made;
~ Nine bean-rows will I have there, a hive for the honey-bee,
~ And live alone in the bee-loud glade.
";

impl Fake {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let pictures = std::env::temp_dir().join(format!(
            "luce-tui-fake-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut state = State {
            folders: vec!["Essays".into(), "Novels".into(), "Novels/For winter".into()],
            ..Default::default()
        };
        let item = |id: &str, kind, title: &str, author: &str, folder: &str| Item {
            id: id.into(),
            kind,
            title: title.into(),
            author: Some(author.into()).filter(|author: &String| !author.is_empty()),
            language: Some("en".into()),
            format: match kind {
                ItemKind::Book => Some("epub".into()),
                ItemKind::Article => Some("web".into()),
                ItemKind::Page => None,
            },
            folder: folder.into(),
            tags: Vec::new(),
            words: 0,
            chapters: 0,
            marks: 0,
            has_cover: kind == ItemKind::Book,
            progress: 0.0,
            finished: false,
            added: NOW - 40 * 24 * HOUR,
            changed: NOW - 2 * HOUR,
            opened: None,
            path: format!(
                "/Users/reader/.luce/{}{title}.luce",
                if folder.is_empty() {
                    String::new()
                } else {
                    format!("{folder}/")
                }
            ),
        };
        let alice = chapters(include_str!("alice.txt"), "a");
        let mut one = Thing::new(
            item(
                "alice",
                ItemKind::Book,
                "Alice’s Adventures in Wonderland",
                "Lewis Carroll",
                "Novels",
            ),
            alice,
        );
        one.item.opened = Some(NOW - HOUR);
        one.item.tags = vec!["children".into()];
        let spot = Spot {
            block: one.chapters[0].1[4].id.clone(),
            at: 0,
        };
        one.place = Place {
            chapter: 0,
            spot,
            progress: 0.0,
        };
        one.settle();
        let quote = "Alice was beginning to get very tired";
        let start = one.chapters[0].1[2].clone();
        one.marks.push(Mark {
            id: "m1".into(),
            item: "alice".into(),
            chapter: 0,
            start: Spot {
                block: start.id.clone(),
                at: 0,
            },
            end: Spot {
                block: start.id,
                at: quote.len() as u32,
            },
            color: "moss".into(),
            quote: quote.into(),
            note: "How every good story starts: bored, on a bank, in the heat.".into(),
            created: NOW - HOUR,
            changed: NOW - HOUR,
        });
        one.settle();
        state.things.push(one);

        let mut essay = Thing::new(
            item(
                "essay",
                ItemKind::Article,
                "On Keeping a Notebook by the Window",
                "Mira Lindqvist",
                "Essays",
            ),
            chapters(ESSAY, "e"),
        );
        essay.item.opened = Some(NOW - 26 * HOUR);
        essay.place.progress = 0.3;
        essay.settle();
        state.things.push(essay);

        let page = [
            ("paragraph", "Things to look at again when it is quiet."),
            ("heading", "This week"),
            ("todo", "Finish the caucus-race chapter"),
            ("todo", "Write back to Mira"),
            ("bullet", "Notebooks, _ruled_, not lined"),
            ("bullet", "A lamp for the desk"),
            ("toggle", "For the winter list"),
            ("paragraph", "Walden, then Moby-Dick."),
            (
                "quote",
                "Begin at the beginning, and go on till you come to the end: then stop.",
            ),
        ];
        let mut blocks: Vec<Block> = page
            .iter()
            .enumerate()
            .map(|(at, (kind, line))| block(format!("n{at}"), kind, line))
            .collect();
        blocks[1].props.insert("level".into(), json!(2));
        blocks[2].props.insert("checked".into(), json!(true));
        blocks[5].parent = Some("n4".into());
        blocks[7].parent = Some("n6".into());
        let words = blocks
            .iter()
            .map(|block| text::words(&block.text).count() as u64)
            .sum();
        let chapter = Chapter {
            index: 0,
            title: String::new(),
            depth: 0,
            section: None,
            words,
        };
        let mut notes = Thing::new(
            item("notes", ItemKind::Page, "Winter notes", "", ""),
            vec![(chapter, blocks)],
        );
        notes.item.opened = Some(NOW - 50 * HOUR);
        state.things.push(notes);

        for (id, title, author, folder, progress) in [
            (
                "moby",
                "Moby-Dick; or, The Whale",
                "Herman Melville",
                "Novels/For winter",
                0.43,
            ),
            (
                "walden",
                "Walden",
                "Henry David Thoreau",
                "Novels/For winter",
                0.0,
            ),
            (
                "yellow",
                "The Yellow Wallpaper",
                "Charlotte Perkins Gilman",
                "Novels",
                1.0,
            ),
            ("poems", "Poems", "W. B. Yeats", "", 0.0),
            ("neko", "吾輩は猫である", "夏目漱石", "Novels", 0.12),
        ] {
            let mut book = Thing::new(
                item(id, ItemKind::Book, title, author, folder),
                chapters(POEMS, id),
            );
            book.item.words = 40_000 + title.len() as u64 * 2_000;
            book.item.has_cover = id != "walden";
            book.place.progress = progress;
            book.item.progress = progress;
            book.item.finished = progress == 1.0;
            book.item.opened = (progress > 0.0).then_some(NOW - (100 + title.len() as i64) * HOUR);
            state.things.push(book);
        }
        Self {
            state: Mutex::new(state),
            pictures,
        }
    }

    /// A library with nothing in it, as on the first day.
    pub fn empty() -> Self {
        let new = Self::new();
        *new.state() = State::default();
        new
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|broken| broken.into_inner())
    }

    /// Every command asked so far, for the tests.
    pub fn calls(&self) -> Vec<(String, Value)> {
        self.state().calls.clone()
    }

    /// Fails the next change with this, for the tests.
    pub fn break_next(&self, error: Error) {
        self.state().broken = Some(error);
    }

    /// Makes a chapter unreadable, for the tests.
    pub fn lose_chapter(&self, id: &str, chapter: u32, error: Error) {
        self.state().lost = Some((id.into(), chapter, error));
    }

    /// Writes in a page as somebody else, for the tests.
    pub fn write_elsewhere(&self, id: &str, edits: Vec<Edit>) {
        self.write_as(Caller::Cli, id, edits);
    }

    pub fn write_as(&self, by: Caller, id: &str, edits: Vec<Edit>) {
        let mut state = self.state();
        let State { things, count, .. } = &mut *state;
        let thing = things.iter_mut().find(|thing| thing.item.id == id).unwrap();
        sync::apply(&mut thing.chapters[0].1, edits, &mut || {
            *count += 1;
            format!("x{count}")
        })
        .unwrap();
        thing.version += 1;
        let version = thing.version;
        state.tell_more("text.changed", Some(id), by, json!({"version": version}));
    }

    pub fn blocks(&self, id: &str) -> Vec<Block> {
        self.state()
            .things
            .iter()
            .find(|thing| thing.item.id == id)
            .unwrap()
            .chapters[0]
            .1
            .clone()
    }

    pub fn item(&self, id: &str) -> Option<Item> {
        self.state()
            .things
            .iter()
            .find(|thing| thing.item.id == id)
            .map(|thing| thing.item.clone())
    }

    pub fn marks(&self, id: &str) -> Vec<Mark> {
        self.state()
            .things
            .iter()
            .find(|thing| thing.item.id == id)
            .unwrap()
            .marks
            .clone()
    }

    fn picture(&self, id: &str, name: &str) -> Result<PathBuf> {
        let path = self.pictures.join(format!("{id}-{name}.png"));
        if !path.exists() {
            std::fs::create_dir_all(&self.pictures)
                .map_err(|error| Error::new(Code::Internal, error.to_string()))?;
            let seed = id.bytes().chain(name.bytes()).fold(5u32, |sum, byte| {
                sum.wrapping_mul(33).wrapping_add(byte.into())
            });
            let (wide, high) = if name == "cover" {
                (400, 600)
            } else if name
                .trim_end_matches(".png")
                .ends_with(['1', '3', '5', '7', '9'])
            {
                (420, 560)
            } else {
                (640, 400)
            };
            // Debug builds draw slowly, and the tests need only the shape.
            let part = if cfg!(test) { 8 } else { 1 };
            draw(seed, wide / part, high / part)
                .save(&path)
                .map_err(|error| Error::new(Code::Internal, error.to_string()))?;
        }
        Ok(path)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.pictures);
    }
}

/// Hills under a moon, a different evening for every seed.
fn draw(seed: u32, wide: u32, high: u32) -> RgbImage {
    let part = |shift: u32| (seed >> shift & 0xff) as f32 / 255.0;
    let hue = part(0) * 360.0;
    let color = |l: f32, c: f32, turn: f32| crate::theme::oklch(l, c, hue + turn);
    let (sky, low) = (color(0.34, 0.06, 0.0), color(0.70, 0.08, 40.0));
    let moon = (0.25 + 0.5 * part(8), 0.18 + 0.14 * part(16));
    RgbImage::from_fn(wide, high, |x, y| {
        let (u, v) = (x as f32 / wide as f32, y as f32 / high as f32);
        let mut rgb = crate::theme::over(low, (v * 1.3).min(1.0), sky);
        let far =
            ((u - moon.0).powi(2) + ((v - moon.1) * high as f32 / wide as f32).powi(2)).sqrt();
        if far < 0.09 {
            rgb = crate::theme::oklch(0.94, 0.05, 90.0);
        } else {
            rgb = crate::theme::over([1.0, 0.95, 0.8], (0.22 - far).max(0.0), rgb);
        }
        for hill in 0..4 {
            let n = hill as f32;
            let line = 0.52
                + 0.12 * n
                + 0.05
                    * ((u * (5.0 - n) + part(4 * hill) * 6.0).sin()
                        + 0.5 * (u * 11.0 + n * 2.0).sin());
            if v > line {
                rgb = color(0.44 - 0.08 * n, 0.05, 12.0 * n);
            }
        }
        Rgb(rgb.map(|part| (part.clamp(0.0, 1.0) * 255.0) as u8))
    })
}

impl Thing {
    fn new(item: Item, chapters: Vec<(Chapter, Vec<Block>)>) -> Self {
        let mut new = Self {
            item,
            chapters,
            place: Place::default(),
            marks: Vec::new(),
            version: 1,
        };
        new.settle();
        new
    }

    /// Works out what the item says of itself.
    fn settle(&mut self) {
        for (chapter, blocks) in &mut self.chapters {
            chapter.words = blocks
                .iter()
                .map(|block| text::words(&block.text).count() as u64)
                .sum();
        }
        let all: u64 = self.chapters.iter().map(|(chapter, _)| chapter.words).sum();
        self.item.words = self.item.words.max(all);
        if self.item.kind == ItemKind::Page {
            self.item.words = all;
        }
        self.item.chapters = self.chapters.len() as u32;
        self.item.marks = self.marks.len() as u32;
        self.item.progress = self.place.progress;
    }
}

impl State {
    fn tell(&mut self, what: &str, item: Option<&str>, by: Caller) {
        self.tell_more(what, item, by, Value::Null);
    }

    fn tell_more(&mut self, what: &str, item: Option<&str>, by: Caller, detail: Value) {
        let news = News {
            what: what.into(),
            item: item.map(String::from),
            detail,
            by,
        };
        self.ears.retain(|ear| ear.send(news.clone()).is_ok());
    }

    fn thing(&mut self, id: &str) -> Result<&mut Thing> {
        self.things
            .iter_mut()
            .find(|thing| thing.item.id == id)
            .ok_or_else(|| lost(&format!("item {id}")))
    }

    /// Changes a thing as one step that can be undone.
    fn step<T>(
        &mut self,
        id: &str,
        label: &str,
        change: impl FnOnce(&mut Thing) -> Result<T>,
    ) -> Result<T> {
        let thing = self.thing(id)?;
        let old = thing.clone();
        let done = match change(thing) {
            Ok(done) => done,
            Err(error) => {
                *thing = old;
                return Err(error);
            }
        };
        thing.settle();
        self.past
            .entry(id.into())
            .or_default()
            .push((label.into(), old));
        self.future.remove(id);
        Ok(done)
    }

    fn new_id(&mut self) -> String {
        self.count += 1;
        format!("id{}", self.count)
    }

    fn import(&mut self, args: &Value, source: &str) -> Result<Value> {
        let name = source.rsplit('/').next().unwrap_or(source);
        let title = name
            .rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .to_string();
        let how: String = arg(args, "on_duplicate").unwrap_or("ask".into());
        if source.contains("broken") {
            return Err(Error::new(
                Code::Unreadable,
                "This file is damaged and can’t be read.",
            ));
        }
        if let Some(old) = self
            .things
            .iter()
            .find(|thing| thing.item.title == title)
            .map(|thing| thing.item.clone())
        {
            match how.as_str() {
                "ask" => {
                    return Err(
                        Error::new(Code::Duplicate, "This is already in your library.")
                            .with(json!({"existing": old})),
                    );
                }
                "open" => return Ok(json!({"item": old, "already": true})),
                "replace" => {
                    let at = self
                        .things
                        .iter()
                        .position(|thing| thing.item.id == old.id)
                        .unwrap();
                    let old = self.things.remove(at);
                    self.trash.push(old);
                }
                _ => {}
            }
        }
        let id = self.new_id();
        let url = source.starts_with("http");
        let mut item = self.things[if url { 1 } else { 0 }].item.clone();
        (item.id, item.title, item.author, item.folder) = (
            id.clone(),
            title.clone(),
            None,
            arg(args, "folder").unwrap_or_default(),
        );
        (
            item.words,
            item.added,
            item.opened,
            item.finished,
            item.tags,
        ) = (0, NOW, None, false, Vec::new());
        let source =
            format!("# {title}\nThis came in just now.\nIt has two paragraphs and no more.\n");
        let thing = Thing::new(item, chapters(&source, &id));
        let item = thing.item.clone();
        self.things.push(thing);
        self.tell("item.added", Some(&id), Caller::Terminal);
        Ok(json!({"item": item, "already": false}))
    }

    fn search(&self, query: &str, only: Option<&str>, limit: usize) -> Vec<Hit> {
        let mut out = Vec::new();
        for thing in self
            .things
            .iter()
            .filter(|thing| only.is_none_or(|id| id == thing.item.id))
        {
            let hit = |what: &str, chapter: &Chapter, block: Option<&Block>, text: &str| {
                let at = crate::reader::matches(text, query).into_iter().next()?;
                let from = text::settle(text, at.start.saturating_sub(60));
                let to = text::settle(text, (at.end + 80).min(text.len()));
                Some(Hit {
                    item: thing.item.id.clone(),
                    title: thing.item.title.clone(),
                    what: what.into(),
                    chapter: chapter.index,
                    chapter_title: chapter.title.clone(),
                    block: block.map(|block| block.id.clone()),
                    snippet: format!(
                        "{}\u{2}{}\u{3}{}",
                        &text[from..at.start],
                        &text[at.clone()],
                        &text[at.end..to]
                    ),
                })
            };
            if let Some((chapter, _)) = thing.chapters.first() {
                out.extend(hit("title", chapter, None, &thing.item.title));
            }
            for (chapter, blocks) in &thing.chapters {
                out.extend(
                    blocks
                        .iter()
                        .filter_map(|block| hit("text", chapter, Some(block), &block.text)),
                );
            }
            for mark in &thing.marks {
                if let Some((chapter, blocks)) = thing.chapters.get(mark.chapter as usize) {
                    let block = blocks.iter().find(|block| block.id == mark.start.block);
                    out.extend(hit("note", chapter, block, &mark.note));
                }
            }
        }
        out.truncate(limit);
        out
    }
}

/// The words between two places.
fn quote(blocks: &[Block], start: &Spot, end: &Spot) -> Result<String> {
    let find = |spot: &Spot| {
        blocks
            .iter()
            .position(|block| block.id == spot.block)
            .ok_or_else(|| lost("such place"))
    };
    let (from, to) = (find(start)?, find(end)?);
    let parts = (from..=to).map(|at| {
        let text = &blocks[at].text;
        let a = if at == from { start.at as usize } else { 0 };
        let b = if at == to {
            end.at as usize
        } else {
            text.len()
        };
        text.get(a..b)
            .ok_or_else(|| Error::new(Code::BadRequest, "That place is inside a letter."))
    });
    Ok(parts.collect::<Result<Vec<_>>>()?.join("\n"))
}

impl Luce for Fake {
    fn call(&self, command: &str, args: Value) -> Result<Value> {
        let mut guard = self.state();
        let state = &mut *guard;
        state.calls.push((command.into(), args.clone()));
        let id: String = arg(&args, "id").unwrap_or_default();
        let changes = !matches!(
            command,
            "library.list"
                | "library.folders"
                | "library.trash"
                | "item.get"
                | "item.file"
                | "text.contents"
                | "text.read"
                | "place.get"
                | "mark.list"
                | "search"
        );
        if changes && let Some(error) = state.broken.take() {
            return Err(error);
        }
        let me = Caller::Terminal;
        match command {
            "library.list" => Ok(json!(
                state
                    .things
                    .iter()
                    .map(|thing| &thing.item)
                    .collect::<Vec<_>>()
            )),
            "library.trash" => Ok(json!(
                state
                    .trash
                    .iter()
                    .map(|thing| &thing.item)
                    .collect::<Vec<_>>()
            )),
            "library.folders" => {
                state.folders.sort();
                state.folders.dedup();
                Ok(json!(state.folders))
            }
            "library.empty_trash" => {
                let moved = state.trash.len();
                state.trash.clear();
                Ok(json!({"moved": moved}))
            }
            "folder.create" => {
                let path: String = arg(&args, "path")?;
                state.folders.push(path.clone());
                state.tell("folder.changed", None, me);
                Ok(json!({"path": path}))
            }
            "folder.move" => {
                let (from, to): (String, String) = (arg(&args, "path")?, arg(&args, "to")?);
                let moved = |path: &str| {
                    path.strip_prefix(&from)
                        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                        .map(|rest| format!("{to}{rest}"))
                };
                state
                    .folders
                    .iter_mut()
                    .for_each(|path| *path = moved(path).unwrap_or(path.clone()));
                state.things.iter_mut().for_each(|thing| {
                    thing.item.folder =
                        moved(&thing.item.folder).unwrap_or(thing.item.folder.clone())
                });
                state.tell("folder.changed", None, me);
                Ok(json!({"path": to}))
            }
            "folder.delete" => {
                let path: String = arg(&args, "path")?;
                if state.things.iter().any(|thing| thing.item.folder == path)
                    || state
                        .folders
                        .iter()
                        .any(|one| one.starts_with(&format!("{path}/")))
                {
                    return Err(Error::new(Code::BadRequest, "That folder isn’t empty."));
                }
                state.folders.retain(|one| *one != path);
                state.tell("folder.changed", None, me);
                Ok(json!({}))
            }
            "item.get" => Ok(json!(state.thing(&id)?.item)),
            "item.set" => {
                let item = state.step(&id, "Changed its details", |thing| {
                    if let Ok(title) = arg(&args, "title") {
                        thing.item.title = title;
                    }
                    if let Ok(author) = arg::<String>(&args, "author") {
                        thing.item.author = Some(author).filter(|author| !author.is_empty());
                    }
                    if let Ok(tags) = arg(&args, "tags") {
                        thing.item.tags = tags;
                    }
                    if let Ok(finished) = arg(&args, "finished") {
                        thing.item.finished = finished;
                    }
                    Ok(thing.item.clone())
                })?;
                state.tell("item.changed", Some(&id), me);
                Ok(json!(item))
            }
            "item.move" => {
                let folder: String = arg(&args, "folder")?;
                let item = state.thing(&id).map(|thing| {
                    thing.item.folder = folder.clone();
                    thing.item.clone()
                })?;
                if !folder.is_empty() {
                    state.folders.push(folder);
                }
                state.tell("item.changed", Some(&id), me);
                Ok(json!(item))
            }
            "item.delete" => {
                let at = state
                    .things
                    .iter()
                    .position(|thing| thing.item.id == id)
                    .ok_or_else(|| lost("such item"))?;
                let thing = state.things.remove(at);
                state.trash.push(thing);
                state.tell("item.trashed", Some(&id), me);
                Ok(json!({}))
            }
            "item.restore" => {
                let at = state
                    .trash
                    .iter()
                    .position(|thing| thing.item.id == id)
                    .ok_or_else(|| lost("such item in the trash"))?;
                let thing = state.trash.remove(at);
                let item = thing.item.clone();
                state.things.push(thing);
                state.tell("item.restored", Some(&id), me);
                Ok(json!(item))
            }
            "item.file" => {
                state.thing(&id)?;
                drop(guard);
                Ok(json!({"path": self.picture(&id, &arg::<String>(&args, "name")?)?}))
            }
            "settings.get" => Ok(Value::Object(state.settings.clone())),
            "settings.set" => {
                let changes: serde_json::Map<String, Value> = arg(&args, "changes")?;
                for (name, value) in &changes {
                    if value.is_null() {
                        state.settings.remove(name);
                    } else {
                        state.settings.insert(name.clone(), value.clone());
                    }
                }
                state.tell_more("settings.changed", None, me, json!(changes));
                Ok(Value::Object(state.settings.clone()))
            }
            "page.attach" => {
                let path = PathBuf::from(arg::<String>(&args, "path")?);
                state.thing(&id)?;
                state.count += 1;
                let count = state.count;
                drop(guard);
                let bad = |error: std::io::Error| Error::new(Code::BadRequest, error.to_string());
                let data = std::fs::read(&path).map_err(bad)?;
                let end = path.extension().unwrap_or_default().to_string_lossy();
                let picture = image::load_from_memory(&data).ok();
                let kind = match end.as_ref() {
                    _ if picture.is_some() => "image",
                    "mp4" => "video",
                    "mp3" => "audio",
                    "pdf" => "pdf",
                    _ => "file",
                };
                let file = format!("kept{count}.{end}");
                std::fs::create_dir_all(&self.pictures).map_err(bad)?;
                // By the name `picture` looks for.
                std::fs::write(self.pictures.join(format!("{id}-{file}.png")), &data)
                    .map_err(bad)?;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let mut out = json!({"file": file, "kind": kind, "name": name, "size": data.len()});
                if let Some(picture) = picture {
                    out["width"] = json!(picture.width());
                    out["height"] = json!(picture.height());
                }
                Ok(out)
            }
            "item.export" => {
                let thing = state.thing(&id)?;
                let text = thing
                    .chapters
                    .iter()
                    .flat_map(|(_, blocks)| blocks)
                    .map(|block| block.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                match arg::<String>(&args, "to") {
                    Ok(to) => {
                        std::fs::write(&to, text).map_err(|error| {
                            Error::new(Code::Internal, format!("Can’t write {to}: {error}"))
                        })?;
                        Ok(json!({"path": to}))
                    }
                    Err(_) => Ok(json!({"text": text})),
                }
            }
            "import.file" | "import.url" => {
                let source: String = arg(
                    &args,
                    if command == "import.url" {
                        "url"
                    } else {
                        "path"
                    },
                )?;
                if source.contains("slow") {
                    drop(guard);
                    std::thread::sleep(Duration::from_millis(300));
                    guard = self.state();
                }
                guard.import(&args, &source)
            }
            "books.search" => {
                let query: String = arg(&args, "query").unwrap_or_default();
                let query = query.to_lowercase();
                let books: Vec<Value> = FREE
                    .iter()
                    .map(|(title, author, kind, words, short)| {
                        let here = state.things.iter().find(|one| one.item.title == *title);
                        json!({
                            "id": title.to_lowercase().replace(' ', "-"), "title": title, "author": author,
                            "short": short, "about": format!("{short} {}", ABOUT), "kinds": ["Fiction", kind],
                            "words": words, "ease": 72.5, "page": "https://example.org",
                            "item": here.map(|one| one.item.id.clone()),
                        })
                    })
                    .filter(|book| book.to_string().to_lowercase().contains(&query))
                    .collect();
                Ok(json!({"of": books.len(), "books": books}))
            }
            "books.get" => {
                let book: String = arg(&args, "book")?;
                let title = FREE
                    .iter()
                    .map(|book| book.0)
                    .find(|title| title.to_lowercase().replace(' ', "-") == book)
                    .ok_or_else(|| lost("such free book"))?;
                if title.starts_with("The Lost") {
                    let words = format!("“{title}” couldn't be fetched. Is this computer online?");
                    return Err(Error::new(Code::Unreadable, words));
                }
                guard.import(&json!({"on_duplicate": "open"}), &format!("{title}.epub"))
            }
            "text.contents" => Ok(json!(
                state
                    .thing(&id)?
                    .chapters
                    .iter()
                    .map(|(chapter, _)| chapter)
                    .collect::<Vec<_>>()
            )),
            "text.read" => {
                if let Some((item, chapter, error)) = &state.lost
                    && *item == id
                    && args["chapter"] == json!(chapter)
                {
                    return Err(error.clone());
                }
                let thing = state.thing(&id)?;
                let chapter: u32 = arg(&args, "chapter").unwrap_or(thing.place.chapter);
                let (one, blocks) = thing
                    .chapters
                    .get(chapter as usize)
                    .ok_or_else(|| lost("such chapter"))?;
                Ok(json!(Text {
                    item: id,
                    chapter: one.clone(),
                    of: thing.chapters.len() as u32,
                    blocks: blocks.clone(),
                    version: thing.version
                }))
            }
            "place.get" => Ok(json!(state.thing(&id)?.place)),
            "place.set" => {
                let (chapter, spot): (u32, Spot) = (arg(&args, "chapter")?, arg(&args, "spot")?);
                let thing = state.thing(&id)?;
                let before: u64 = thing.chapters[..chapter as usize]
                    .iter()
                    .map(|(chapter, _)| chapter.words)
                    .sum();
                let (one, blocks) = &thing.chapters[chapter as usize];
                let at = blocks
                    .iter()
                    .position(|block| block.id == spot.block)
                    .ok_or_else(|| lost("such place"))?;
                let all: u64 = thing
                    .chapters
                    .iter()
                    .map(|(chapter, _)| chapter.words)
                    .sum();
                let progress = (before as f64 + one.words as f64 * at as f64 / blocks.len() as f64)
                    / all.max(1) as f64;
                thing.place = Place {
                    chapter,
                    spot,
                    progress,
                };
                thing.item.opened = Some(NOW);
                thing.item.progress = progress;
                let place = thing.place.clone();
                state.tell("place.moved", Some(&id), me);
                Ok(json!(place))
            }
            "mark.list" if id.is_empty() => {
                let marks = state.things.iter().flat_map(|thing| &thing.marks);
                Ok(json!(marks.collect::<Vec<_>>()))
            }
            "mark.list" => Ok(json!(state.thing(&id)?.marks)),
            "mark.add" => {
                let (start, end): (Spot, Spot) = (arg(&args, "start")?, arg(&args, "end")?);
                let new = state.new_id();
                let mark = state.step(&id, "Highlighted some words", |thing| {
                    let chapter = thing
                        .chapters
                        .iter()
                        .find(|(_, blocks)| blocks.iter().any(|block| block.id == start.block))
                        .ok_or_else(|| lost("such place"))?;
                    let mark = Mark {
                        id: new,
                        item: thing.item.id.clone(),
                        chapter: chapter.0.index,
                        quote: quote(&chapter.1, &start, &end)?,
                        start,
                        end,
                        color: arg(&args, "color").unwrap_or("lamp".into()),
                        note: arg(&args, "note").unwrap_or_default(),
                        created: NOW,
                        changed: NOW,
                    };
                    thing.marks.push(mark.clone());
                    Ok(mark)
                })?;
                state.tell("mark.added", Some(&id), me);
                Ok(json!(mark))
            }
            "mark.set" | "mark.delete" => {
                let which: String = arg(&args, "mark")?;
                let gone = command == "mark.delete";
                state.step(
                    &id,
                    if gone {
                        "Removed a highlight"
                    } else {
                        "Changed a highlight"
                    },
                    |thing| {
                        let at = thing
                            .marks
                            .iter()
                            .position(|mark| mark.id == which)
                            .ok_or_else(|| lost("such highlight"))?;
                        if gone {
                            thing.marks.remove(at);
                            return Ok(());
                        }
                        if let Ok(color) = arg(&args, "color") {
                            thing.marks[at].color = color;
                        }
                        if let Ok(note) = arg(&args, "note") {
                            thing.marks[at].note = note;
                        }
                        Ok(())
                    },
                )?;
                state.tell("mark.changed", Some(&id), me);
                Ok(json!({}))
            }
            "page.create" => {
                let id = state.new_id();
                let markdown: String = arg(&args, "markdown").unwrap_or_default();
                let blocks = if markdown.is_empty() {
                    Vec::new()
                } else {
                    vec![block(state.new_id(), "paragraph", &markdown)]
                };
                let mut item = state.things[2].item.clone();
                (item.id, item.title, item.folder) = (
                    id.clone(),
                    arg(&args, "title").unwrap_or_default(),
                    arg(&args, "folder").unwrap_or_default(),
                );
                (item.added, item.opened) = (NOW, Some(NOW));
                let chapter = Chapter {
                    index: 0,
                    title: String::new(),
                    depth: 0,
                    section: None,
                    words: 0,
                };
                let thing = Thing::new(item, vec![(chapter, blocks)]);
                let item = thing.item.clone();
                state.things.push(thing);
                state.tell("item.added", Some(&id), me);
                Ok(json!(item))
            }
            "page.edit" => {
                let (version, edits): (i64, Vec<Edit>) =
                    (arg(&args, "version")?, arg(&args, "edits")?);
                let mut count = state.count;
                let answer = state.step(&id, "Wrote", |thing| {
                    if thing.version != version {
                        return Err(Error::new(Code::Conflict, "The page changed since."));
                    }
                    let ids = sync::apply(&mut thing.chapters[0].1, edits, &mut || {
                        count += 1;
                        format!("id{count}")
                    })
                    .map_err(|error| Error::new(Code::BadRequest, error))?;
                    thing.version += 1;
                    Ok(json!({"version": thing.version, "ids": ids}))
                })?;
                state.count = count;
                state.tell_more(
                    "text.changed",
                    Some(&id),
                    me,
                    json!({"version": answer["version"]}),
                );
                Ok(answer)
            }
            "search" => {
                let query: String = arg(&args, "query")?;
                let only: Option<String> = arg(&args, "item").ok();
                Ok(json!(state.search(
                    &query,
                    only.as_deref(),
                    arg(&args, "limit").unwrap_or(50)
                )))
            }
            "history.undo" | "history.redo" => {
                let redo = command == "history.redo";
                let from = if redo {
                    &mut state.future
                } else {
                    &mut state.past
                };
                let (label, then) = from
                    .get_mut(&id)
                    .and_then(Vec::pop)
                    .ok_or_else(|| lost("step to take back"))?;
                let thing = state
                    .things
                    .iter_mut()
                    .find(|thing| thing.item.id == id)
                    .ok_or_else(|| lost("such item"))?;
                let version = thing.version + 1;
                let now = std::mem::replace(thing, Thing { version, ..then });
                let to = if redo {
                    &mut state.past
                } else {
                    &mut state.future
                };
                to.entry(id.clone()).or_default().push((label.clone(), now));
                state.tell("text.changed", Some(&id), me);
                Ok(json!(Step {
                    id: 1,
                    at: NOW,
                    label,
                    undone: !redo
                }))
            }
            other => Err(Error::new(
                Code::BadRequest,
                format!("Luce has no command “{other}”."),
            )),
        }
    }

    fn listen(&self) -> Result<Receiver<News>> {
        let (send, news) = channel();
        self.state().ears.push(send);
        Ok(news)
    }
}
