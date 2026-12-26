//! Random commands against a simple model that keeps everything in memory. Whatever happens, in
//! whatever order, Luce must say what the model says.
//!
//! The seed is printed when it fails: `LUCE_SEED=7 cargo test -p luce-core --test random`.
//! `LUCE_SECONDS=600` looks longer.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use luce_api::*;
use luce_core::connect;
use serde_json::{Value, json};

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.roll(from.len())]
    }

    fn text(&mut self) -> String {
        let words = [
            "sea",
            "é",
            "猫",
            "名前",
            "👩‍👩‍👧",
            "a",
            "\n",
            " ",
            "e\u{301}",
            "white",
            "whale",
            "\"",
            "'",
            "%",
            "\u{200f}",
            "*",
        ];
        (0..self.roll(7)).map(|_| *self.pick(&words)).collect()
    }

    /// A place between two letters.
    fn place(&mut self, text: &str) -> usize {
        text.floor_char_boundary(self.roll(text.len() + 1))
    }
}

/// What can be undone in a page.
#[derive(Clone, Debug, PartialEq, Default)]
struct Page {
    title: String,
    tags: Vec<String>,
    /// In reading order.
    blocks: Vec<Block>,
    /// By id: color, note, quote.
    marks: BTreeMap<String, (String, String, String)>,
}

impl Page {
    fn at(&self, id: &str) -> usize {
        self.blocks.iter().position(|block| block.id == id).unwrap()
    }

    /// Just past a block and all that is inside it.
    fn end(&self, at: usize) -> usize {
        let mut inside = vec![self.blocks[at].id.clone()];
        let mut end = at + 1;
        while let Some(block) = self.blocks.get(end)
            && block
                .parent
                .as_ref()
                .is_some_and(|parent| inside.contains(parent))
        {
            inside.push(block.id.clone());
            end += 1;
        }
        end
    }

    /// Where a block goes that comes after `after`, or first inside `parent`.
    fn spot(&self, parent: Option<&str>, after: Option<&str>) -> usize {
        match (after, parent) {
            (Some(after), _) => self.end(self.at(after)),
            (None, Some(parent)) => self.at(parent) + 1,
            (None, None) => 0,
        }
    }
}

#[derive(Clone, Default)]
struct Known {
    now: Page,
    before: Vec<Page>,
    after: Vec<Page>,
    folder: String,
    trashed: bool,
    finished: bool,
}

impl Known {
    fn step(&mut self, next: Page) {
        if next != self.now {
            self.before.push(std::mem::replace(&mut self.now, next));
            self.after.clear();
        }
    }
}

struct World {
    home: std::path::PathBuf,
    luce: Arc<dyn Luce>,
    known: BTreeMap<String, Known>,
    dice: Dice,
    log: Vec<String>,
}

impl World {
    fn call(&mut self, command: &str, args: Value) -> Result<Value> {
        self.log.push(format!("{command} {args}"));
        let answer = self.luce.call(command, args);
        if let Err(error) = &answer {
            self.log.push(format!("    {error:?}"));
            assert_ne!(error.code, Code::Internal, "{error:?}");
        }
        answer
    }

    fn get<T: serde::de::DeserializeOwned>(&mut self, command: &str, args: Value) -> T {
        serde_json::from_value(self.call(command, args).unwrap()).unwrap()
    }

    fn some_block(&mut self, page: &Page) -> Option<Block> {
        (!page.blocks.is_empty()).then(|| self.dice.pick(&page.blocks).clone())
    }

    fn act(&mut self) {
        let ids: Vec<String> = self.known.keys().cloned().collect();
        if ids.is_empty() || (ids.len() < 12 && self.dice.roll(40) == 0) {
            let title = self.dice.text().trim().replace('\n', " ");
            let folder = self.dice.pick(&["", "A", "A/B", "猫"]).to_string();
            let item: Item = self.get("page.create", json!({ "title": title, "folder": folder, "markdown": "one\n\n- two\n    - three" }));
            let text: Text = self.get("text.read", json!({ "id": item.id }));
            let now = Page {
                title,
                blocks: text.blocks,
                ..Page::default()
            };
            self.known.insert(
                item.id,
                Known {
                    now,
                    folder,
                    ..Known::default()
                },
            );
            return;
        }
        let id = self.dice.pick(&ids).clone();
        let known = self.known[&id].clone();
        if known.trashed {
            if self.dice.roll(3) == 0 {
                self.get::<Item>("item.restore", json!({ "id": id }));
                self.known.get_mut(&id).unwrap().trashed = false;
            } else {
                assert_eq!(
                    self.call("text.read", json!({ "id": id }))
                        .unwrap_err()
                        .code,
                    Code::NotFound
                );
            }
            return;
        }
        let mut next = known.now.clone();
        match self.dice.roll(24) {
            0..=9 => return self.edit(&id, next),
            10..=12 => {
                let Some(block) = self.some_block(&next) else {
                    return;
                };
                let (a, b) = (self.dice.place(&block.text), self.dice.place(&block.text));
                let (start, end) = (a.min(b), a.max(b));
                let args = json!({ "id": id, "start": { "block": block.id, "at": start }, "end": { "block": block.id, "at": end }, "note": self.dice.text() });
                if start == end {
                    assert!(self.call("mark.add", args).is_err());
                    return;
                }
                let mark: Mark = self.get("mark.add", args);
                assert_eq!(mark.quote, block.text[start..end]);
                next.marks
                    .insert(mark.id, (mark.color, mark.note, mark.quote));
            }
            13 | 14 => {
                let marks: Vec<String> = next.marks.keys().cloned().collect();
                if marks.is_empty() {
                    return;
                }
                let mark = self.dice.pick(&marks).clone();
                if self.dice.roll(2) == 0 {
                    self.call("mark.delete", json!({ "id": id, "mark": mark }))
                        .unwrap();
                    next.marks.remove(&mark);
                } else {
                    // Always another colour: a note alone could join the step before.
                    let old = next.marks[&mark].0.clone();
                    let color = *["moss", "rain"]
                        .iter()
                        .find(|color| **color != old)
                        .unwrap();
                    let steps = self
                        .get::<Vec<Step>>("history.list", json!({ "id": id, "limit": 100000 }))
                        .len();
                    self.call(
                        "mark.set",
                        json!({ "id": id, "mark": mark, "color": color }),
                    )
                    .unwrap();
                    next.marks.get_mut(&mark).unwrap().0 = color.into();
                    let joined = self
                        .get::<Vec<Step>>("history.list", json!({ "id": id, "limit": 100000 }))
                        .len()
                        == steps
                        && known.after.is_empty();
                    if joined {
                        self.known.get_mut(&id).unwrap().now = next;
                        return;
                    }
                }
            }
            15 => {
                next.title = self.dice.text().trim().to_string();
                self.get::<Item>("item.set", json!({ "id": id, "title": next.title }));
            }
            16 => {
                next.tags = vec!["猫".into(), format!("t{}", self.dice.roll(5))];
                self.get::<Item>("item.set", json!({ "id": id, "tags": next.tags }));
            }
            17..=19 => {
                let redo = self.dice.roll(3) == 0;
                let done = self.call(
                    if redo { "history.redo" } else { "history.undo" },
                    json!({ "id": id }),
                );
                let known = self.known.get_mut(&id).unwrap();
                let (from, to) = if redo {
                    (&mut known.after, &mut known.before)
                } else {
                    (&mut known.before, &mut known.after)
                };
                match from.pop() {
                    Some(page) => {
                        done.unwrap();
                        to.push(std::mem::replace(&mut known.now, page));
                    }
                    None => assert_eq!(done.unwrap_err().code, Code::NotFound),
                }
                return;
            }
            20 => {
                self.call("item.delete", json!({ "id": id })).unwrap();
                self.known.get_mut(&id).unwrap().trashed = true;
                return;
            }
            21 => {
                let folder = self.dice.pick(&["", "A", "A/B", "C"]).to_string();
                self.get::<Item>("item.move", json!({ "id": id, "folder": folder }));
                self.known.get_mut(&id).unwrap().folder = folder;
                return;
            }
            22 => return self.meddle(&id),
            _ => {
                // Everybody leaves, and comes back; sometimes the index is lost meanwhile.
                self.log.push("closed and opened".into());
                self.luce = Arc::new(Nobody);
                if self.dice.roll(3) == 0 {
                    std::fs::remove_file(self.home.join(".index/library.db")).unwrap();
                }
                self.luce = connect(&self.home, Caller::Terminal, false).unwrap();
                return;
            }
        }
        self.known.get_mut(&id).unwrap().step(next);
    }

    /// Something else moves or copies a file while Luce is open.
    fn meddle(&mut self, id: &str) {
        let item: Item = self.get("item.get", json!({ "id": id }));
        let to = self
            .home
            .join(format!("outside {}.luce", self.dice.roll(1 << 30)));
        self.log
            .push(format!("outside: {} -> {}", item.path, to.display()));
        if self.dice.roll(2) == 0 {
            std::fs::rename(&item.path, &to).unwrap();
            // Whoever opens it next finds it, with no one watching the folder.
            self.get::<Text>("text.read", json!({ "id": id }));
            self.known.get_mut(id).unwrap().folder = String::new();
        } else if self.known.len() < 14 {
            std::fs::copy(&item.path, &to).unwrap();
            self.call("library.rebuild", json!({})).unwrap();
            let items: Vec<Item> = self.get("library.list", json!({}));
            let new = items
                .into_iter()
                .find(|item| !self.known.contains_key(&item.id))
                .unwrap();
            assert_eq!(new.path, to.to_string_lossy());
            let copy = Known {
                folder: String::new(),
                ..self.known[id].clone()
            };
            self.known.insert(new.id, copy);
        }
    }

    /// One to three edits at once, one of them maybe wrong.
    fn edit(&mut self, id: &str, mut next: Page) {
        let version = self.get::<Text>("text.read", json!({ "id": id })).version;
        let mut edits = Vec::new();
        for _ in 0..=self.dice.roll(3) {
            let block = self.some_block(&next);
            match (self.dice.roll(5), block) {
                (0, _) | (_, None) => {
                    let after = self.some_block(&next).filter(|_| self.dice.roll(5) > 0);
                    let parent = match &after {
                        Some(after) => after.parent.clone(),
                        None => self
                            .some_block(&next)
                            .filter(|_| self.dice.roll(2) == 0)
                            .map(|block| block.id),
                    };
                    let new = Block {
                        id: format!("n{}", self.dice.roll(1 << 40)),
                        kind: "bullet".into(),
                        text: self.dice.text(),
                        parent,
                        ..Block::default()
                    };
                    let after = after.map(|after| after.id);
                    next.blocks.insert(
                        next.spot(new.parent.as_deref(), after.as_deref()),
                        new.clone(),
                    );
                    edits.push(json!({ "do": "insert", "after": after, "block": new }));
                }
                (1, Some(block)) => {
                    let at = next.at(&block.id);
                    next.blocks.drain(at..next.end(at));
                    edits.push(json!({ "do": "remove", "id": block.id }));
                }
                (2, Some(block)) => {
                    let after = self.some_block(&next).filter(|after| after.id != block.id);
                    let parent = after.as_ref().and_then(|after| after.parent.clone());
                    let at = next.at(&block.id);
                    let end = next.end(at);
                    let inside = parent.as_ref().is_some_and(|parent| {
                        next.blocks[at..end].iter().any(|block| block.id == *parent)
                    });
                    edits.push(json!({ "do": "move", "id": block.id, "parent": parent, "after": after.as_ref().map(|after| &after.id) }));
                    if inside {
                        let error = self
                            .call(
                                "page.edit",
                                json!({ "id": id, "version": version, "edits": edits }),
                            )
                            .unwrap_err();
                        assert_eq!(error.code, Code::BadRequest);
                        return;
                    }
                    let mut moving: Vec<Block> = next.blocks.drain(at..end).collect();
                    moving[0].parent = parent.clone();
                    let spot = next.spot(parent.as_deref(), after.map(|after| after.id).as_deref());
                    next.blocks.splice(spot..spot, moving);
                }
                (3, Some(block)) => {
                    let kind = *self.dice.pick(&["todo", "heading", "from-a-plugin"]);
                    let at = next.at(&block.id);
                    next.blocks[at].kind = kind.into();
                    next.blocks[at].props.insert("checked".into(), json!(true));
                    next.blocks[at].props.remove("level");
                    edits.push(json!({ "do": "set", "id": block.id, "kind": kind, "props": { "checked": true, "level": null } }));
                }
                (_, Some(block)) => {
                    let at = next.at(&block.id);
                    let (a, b) = (self.dice.place(&block.text), self.dice.place(&block.text));
                    next.blocks[at]
                        .text
                        .replace_range(a.min(b)..a.max(b), &self.dice.text());
                    // With its kind, so it is never taken for typing and joined to the step before.
                    edits.push(json!({ "do": "set", "id": block.id, "kind": block.kind, "text": next.blocks[at].text }));
                }
            }
        }
        if self.dice.roll(8) == 0 {
            edits.push(json!({ "do": "remove", "id": "nowhere" }));
            assert_eq!(
                self.call(
                    "page.edit",
                    json!({ "id": id, "version": version, "edits": edits })
                )
                .unwrap_err()
                .code,
                Code::NotFound
            );
            return;
        }
        if next.blocks != self.known[id].now.blocks {
            assert_eq!(
                self.call(
                    "page.edit",
                    json!({ "id": id, "version": version - 1, "edits": edits })
                )
                .unwrap_err()
                .code,
                Code::Conflict
            );
        }
        let done = self
            .call(
                "page.edit",
                json!({ "id": id, "version": version, "edits": edits }),
            )
            .unwrap();
        let known = self.known.get_mut(id).unwrap();
        // Moving a block to where it already is reads the same, and is still a step.
        if done["version"] != version {
            known.before.push(std::mem::replace(&mut known.now, next));
            known.after.clear();
        } else {
            assert_eq!(known.now, next);
        }
    }

    fn check(&mut self, id: &str) {
        let known = self.known[id].clone();
        let item: Item = self.get("item.get", json!({ "id": id }));
        assert_eq!(
            (&item.title, &item.tags, item.finished),
            (&known.now.title, &known.now.tags, known.finished)
        );
        if known.trashed {
            return;
        }
        assert_eq!(item.folder, known.folder);
        assert!(Path::new(&item.path).exists());
        let text: Text = self.get("text.read", json!({ "id": id }));
        assert_eq!(text.blocks, known.now.blocks);
        let words: u64 = known
            .now
            .blocks
            .iter()
            .map(|block| luce_core::file::words(&block.text))
            .sum();
        assert_eq!((item.words, text.chapter.words), (words, words));
        let marks: Vec<Mark> = self.get("mark.list", json!({ "id": id }));
        assert_eq!(item.marks as usize, known.now.marks.len());
        for mark in marks {
            assert_eq!(
                known.now.marks[&mark.id],
                (mark.color, mark.note, mark.quote)
            );
            // Its words may be gone, but it always points between letters.
            if let Some(block) = text
                .blocks
                .iter()
                .find(|block| block.id == mark.start.block)
            {
                assert!(
                    block
                        .text
                        .get(mark.start.at as usize..mark.end.at as usize)
                        .is_some(),
                    "{:?} in {:?}",
                    (mark.start, mark.end),
                    block.text
                );
            }
        }
    }

    fn check_all(&mut self) {
        for id in self.known.keys().cloned().collect::<Vec<_>>() {
            self.check(&id);
        }
        let list: Vec<Item> = self.get("library.list", json!({}));
        let trash: Vec<Item> = self.get("library.trash", json!({}));
        let trashed = self.known.values().filter(|known| known.trashed).count();
        assert_eq!(
            (list.len(), trash.len()),
            (self.known.len() - trashed, trashed)
        );
        // Search knows every word there is, and none that is gone.
        for word in ["whale", "名前"] {
            let mut found: Vec<String> = self
                .get::<Vec<Hit>>("search", json!({ "query": word, "limit": 1000 }))
                .into_iter()
                .filter(|hit| hit.what == "text")
                .filter_map(|hit| hit.block)
                .collect();
            // Search takes é for e.
            let has = |text: &str| {
                let text = &text.replace('é', "e").replace('\u{301}', "");
                if word == "whale" {
                    text.split(|c: char| !c.is_alphanumeric())
                        .any(|part| part.starts_with(word))
                } else {
                    text.contains(word)
                }
            };
            let mut there: Vec<String> = self
                .known
                .values()
                .filter(|known| !known.trashed)
                .flat_map(|known| &known.now.blocks)
                .filter(|block| has(&block.text))
                .map(|block| block.id.clone())
                .collect();
            found.sort();
            there.sort();
            assert_eq!(found, there, "search for {word}");
        }
    }
}

/// Stands in while the library is closed.
struct Nobody;

impl Luce for Nobody {
    fn call(&self, _: &str, _: Value) -> Result<Value> {
        unreachable!()
    }
    fn listen(&self) -> Result<std::sync::mpsc::Receiver<News>> {
        unreachable!()
    }
}

static FAILED: AtomicBool = AtomicBool::new(false);

fn life(seed: u64, until: Instant) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let luce = connect(&home, Caller::Terminal, false).unwrap();
    let mut world = World {
        home,
        luce,
        known: BTreeMap::new(),
        dice: Dice(seed),
        log: Vec::new(),
    };
    let mut done = 0;
    let lived = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        while done < 400 && Instant::now() < until && !FAILED.load(Relaxed) {
            world.act();
            done += 1;
            if done % 5 == 0 {
                world.check_all();
            }
        }
        world.check_all();
    }));
    if let Err(panic) = lived {
        FAILED.store(true, Relaxed);
        let last = world.log.len().saturating_sub(30);
        eprintln!(
            "LUCE_SEED={seed}, after {done} acts:\n{}",
            world.log[last..].join("\n")
        );
        std::panic::resume_unwind(panic);
    }
    done
}

#[test]
fn luce_says_what_the_model_says() {
    let number = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
    };
    let until = Instant::now() + Duration::from_secs(number("LUCE_SECONDS").unwrap_or(15));
    if let Some(seed) = number("LUCE_SEED") {
        life(seed, until);
        return;
    }
    // Always the same lives, as many as there is time for.
    let next = AtomicU64::new(0);
    let acts: usize = std::thread::scope(|scope| {
        let lives: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut acts = 0;
                    while Instant::now() < until && !FAILED.load(Relaxed) {
                        acts += life(next.fetch_add(1, Relaxed), until);
                    }
                    acts
                })
            })
            .collect();
        lives.into_iter().map(|life| life.join().unwrap()).sum()
    });
    eprintln!("{acts} acts in {} lives", next.into_inner());
    assert!(acts > 100);
}
