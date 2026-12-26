//! What a page holds besides words: pictures, files, links to other pages, passages from books.
//! Bringing them in, from the picker, the clipboard or a drop; opening them; saving them out.

use std::path::{Path, PathBuf};

use luce_api::{Block, Code, Error, Item, Luce, Mark, Result};
use serde_json::{Map, Value, json};

use super::{Writer, new_id, shape};
use crate::clip::{Copied, Passing};
use crate::field::Field;
use crate::files::{Files, Use};
use crate::flow;
use crate::keys::Act;
use crate::room::{Out, Room};
use crate::sheet::{Sheet, To};
use crate::worker::{Lane, Msg, Tag};
use crate::{clip, html, rich};

/// Where a file to be put into a page comes from.
pub enum Source {
    Path(String),
    /// A picture that is in no file.
    Bytes(Vec<u8>, &'static str),
}

fn odd(error: &std::io::Error) -> Error {
    Error::new(Code::Internal, error.to_string())
}

/// Gives a file to Luce, first made into something every Luce can show.
fn attach(luce: &dyn Luce, page: &str, source: Source) -> Result<Value> {
    let give = |path: &Path| luce.call("page.attach", json!({"id": page, "path": path}));
    match source {
        Source::Bytes(bytes, end) => {
            let passing = Passing::new(&bytes, end).map_err(|error| odd(&error))?;
            give(&passing.path)
        }
        Source::Path(path) => match clip::known_picture(Path::new(&path)) {
            Some(passing) => give(&passing.path),
            None => give(Path::new(&path)),
        },
    }
}

/// The name a file had, from what a block says of it.
fn name_of(block: &Block, file: &str) -> String {
    let end = file.rsplit_once('.').map_or("", |(_, end)| end);
    let name = block
        .props
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = if name.is_empty() {
        let words: String = block.text.chars().take(60).collect();
        let words = if words.trim().is_empty() {
            "Picture"
        } else {
            words.trim()
        };
        format!("{words}.{end}")
    } else {
        name
    };
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    clean.trim_start_matches('.').to_string()
}

/// A copy of a page's file by its own name, for another program to open. What that program does
/// to it never touches the page.
fn copy_out(luce: &dyn Luce, item: &str, file: &str, name: &str) -> Result<Value> {
    let from = inside(luce, item, file)?;
    let stem = file.split('.').next().unwrap_or(file);
    let folder = std::env::temp_dir().join("luce-open").join(stem);
    let to = folder.join(name);
    let size = |path: &Path| std::fs::metadata(path).map(|about| about.len()).ok();
    if size(&to).is_none() || size(&to) != size(&from) {
        std::fs::create_dir_all(&folder).map_err(|error| odd(&error))?;
        std::fs::copy(&from, &to).map_err(|error| odd(&error))?;
    }
    Ok(json!({"path": to}))
}

fn inside(luce: &dyn Luce, item: &str, file: &str) -> Result<PathBuf> {
    let answer = luce.call("item.file", json!({"id": item, "name": file}))?;
    let path = answer.get("path").and_then(Value::as_str);
    path.map(PathBuf::from)
        .ok_or_else(|| Error::new(Code::NotFound, "The file isn’t in this page."))
}

/// Writes a page's file where it is wanted. Never over something else.
fn save_out(luce: &dyn Luce, item: &str, file: &str, to: &Path) -> Result<Value> {
    let from = inside(luce, item, file)?;
    let mut from = std::fs::File::open(from).map_err(|error| odd(&error))?;
    let mut new = std::fs::File::create_new(to).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => Error::new(
            Code::BadRequest,
            "There already is a file by that name. Try another.",
        ),
        std::io::ErrorKind::NotFound => {
            Error::new(Code::BadRequest, "There is no such folder to save in.")
        }
        _ => odd(&error),
    })?;
    std::io::copy(&mut from, &mut new).map_err(|error| odd(&error))?;
    Ok(json!({"path": to}))
}

impl Writer {
    /// The picker, to put a file in or in place of this one.
    pub(super) fn pick_file(&mut self, what: Use, kind: &str, room: &mut Room) {
        self.landing = Some(self.blocks[self.caret.0].id.clone());
        room.sheet = Some(Sheet::Files(Box::new(Files::open(
            what,
            kind,
            &room.folders,
        ))));
    }

    /// Brings files in, one after another, where the caret is now.
    pub fn bring(&mut self, sources: Vec<Source>, what: Use, room: &mut Room) {
        if what == Use::Insert || self.landing.is_none() {
            self.landing = Some(self.blocks[self.caret.0].id.clone());
        }
        room.say(if sources.len() == 1 {
            "Bringing it in…".to_string()
        } else {
            format!("Bringing {} files in…", sources.len())
        });
        for source in sources {
            let page = self.item.id.clone();
            room.calls.run(Lane::Slow, move |luce| {
                let answer = attach(luce, &page, source);
                Msg::Answer(Tag::Attached { page, what }, answer)
            });
        }
    }

    /// A file is in the page's keeping: shows it.
    pub fn attached(&mut self, answer: &Value, what: Use, room: &mut Room) {
        room.toast = None;
        let word = |name: &str| answer.get(name).and_then(Value::as_str).unwrap_or("");
        let (file, kind, name) = (word("file"), word("kind"), word("name"));
        self.save(room);
        let at = self
            .landing
            .as_ref()
            .and_then(|id| self.blocks.iter().position(|block| block.id == *id))
            .unwrap_or(self.caret.0);
        let here = at == self.caret.0;
        if what == Use::Replace && at > 0 && self.blocks[at].kind != "paragraph" {
            let block = &mut self.blocks[at];
            let caption = if flow::kind(block) == "figure" && kind == "image" {
                block.text.clone()
            } else if kind == "image" {
                String::new()
            } else {
                name.into()
            };
            if caption != block.text {
                block.props.remove("styles");
                block.props.remove("links");
            }
            for old in ["picture", "file", "name", "size", "url"] {
                block.props.remove(old);
            }
            (block.kind, block.text) = (kind.into(), caption);
            put_file(block, answer, file, kind, name);
            self.caret.1 = self.caret.1.min(self.end_of(self.caret.0).1);
        } else {
            let mut block = shape::plain(None);
            block.kind = kind.into();
            if kind != "image" {
                block.text = name.into();
            }
            put_file(&mut block, answer, file, kind, name);
            let to = self.put_block(at, block);
            self.landing = Some(self.blocks[to].id.clone());
            if here {
                self.anchor = None;
                self.caret = (to, 0);
            }
        }
        self.apart = true;
        self.touch(room);
    }

    /// Puts a whole block in after another, or in its place when that is an empty line. There is
    /// always a line below to go on in. Gives where it stands.
    pub(super) fn put_block(&mut self, at: usize, mut block: Block) -> usize {
        let empty = at > 0
            && self.blocks[at].kind == "paragraph"
            && self.blocks[at].text.is_empty()
            && self.end_of_tree(at) == at + 1;
        block.parent = self.blocks[at].parent.clone();
        let to = if empty {
            at
        } else if at == 0 {
            1
        } else {
            self.end_of_tree(at)
        };
        let parent = block.parent.clone();
        let was = self.caret.0;
        self.blocks.splice(to..to + usize::from(empty), [block]);
        if to <= was && !empty {
            self.caret.0 += 1;
        }
        if self.sibling_after(to).is_none() {
            self.blocks.insert(to + 1, shape::plain(parent));
            if to < was {
                self.caret.0 += 1;
            }
        }
        to
    }

    /// Puts a block in where the caret is, and stands on it.
    pub(super) fn put_here(&mut self, block: Block, room: &mut Room) {
        self.save(room);
        self.anchor = None;
        let to = self.put_block(self.caret.0, block);
        self.caret = self.end_of(to);
        self.touch(room);
    }

    /// An address, as a block of its own.
    pub fn put_address(&mut self, kind: &str, url: &str, room: &mut Room) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        let url = if url.contains("://") {
            url.to_string()
        } else {
            format!("https://{url}")
        };
        let mut block = shape::plain(None);
        block.kind = kind.into();
        block.text = url
            .split_once("://")
            .map_or(url.as_str(), |(_, rest)| rest)
            .trim_end_matches('/')
            .into();
        block.props.insert("url".into(), json!(url));
        self.put_here(block, room);
    }

    pub(super) fn ask_address(&mut self, kind: &'static str, room: &mut Room) {
        room.sheet = Some(Sheet::Write {
            title: "Its address".into(),
            hint: String::new(),
            field: Field::default(),
            to: To::Address(kind),
            tall: false,
        });
    }

    /// Links to another page or book: words in the line, or a line of its own.
    pub fn put_page_link(&mut self, item: &str, title: &str, room: &mut Room) {
        let at = self.caret.0;
        if !std::mem::take(&mut self.inline) || at == 0 || !self.types(at) || self.is_raw(at) {
            let mut block = shape::plain(None);
            block.kind = "subpage".into();
            block.text = title.into();
            block.props.insert("item".into(), json!(item));
            return self.put_here(block, room);
        }
        self.save(room);
        if self.cut_range(room) {
            self.brackets = false;
        }
        let (at, spot) = self.caret;
        // Words may have come after the [[ while a new page was being made.
        let asked = std::mem::take(&mut self.brackets)
            .then(|| self.blocks[at].text[..spot].rfind("[["))
            .flatten();
        let (from, after) = match asked {
            Some(from) => {
                super::cells::remove(&mut self.blocks[at], from..from + 2);
                (from, spot - from - 2)
            }
            None => (self.caret.1, 0),
        };
        let url = format!("luce:{item}");
        super::cells::insert(&mut self.blocks[at], from, title, Some(0));
        super::cells::link(&mut self.blocks[at], from..from + title.len(), Some(&url));
        self.caret = (at, from + title.len() + after);
        self.look = Some(0);
        self.touch(room);
    }

    /// A page made to go inside this one.
    pub fn sub_made(&mut self, item: &Item, room: &mut Room) {
        let title = match item.title.trim() {
            "" => super::UNTITLED,
            title => title,
        };
        self.put_page_link(&item.id, title, room);
        room.say_with("There is a new page.", "Open", Act::Open(item.id.clone()));
    }

    /// A passage highlighted in a book, with the way back to it.
    pub fn put_quote(&mut self, mark: &Mark, title: &str, room: &mut Room) {
        let mut block = shape::plain(None);
        block.kind = "highlight".into();
        block.text.clone_from(&mark.quote);
        for (name, value) in [
            ("source", json!(title)),
            ("item", json!(mark.item)),
            ("mark", json!(mark.id)),
            ("chapter", json!(mark.chapter)),
            ("block", json!(mark.start.block)),
        ] {
            block.props.insert(name.into(), value);
        }
        self.put_here(block, room);
    }

    /// Opens what the caret is on.
    pub(super) fn follow_here(&mut self, room: &mut Room) -> Option<Act> {
        if self.follow_note() {
            return None;
        }
        let block = &self.blocks[self.caret.0];
        let word = |name: &str| block.props.get(name).and_then(Value::as_str);
        if block.kind == "highlight"
            && let Some(item) = word("item")
        {
            let chapter = block.props.get("chapter").and_then(Value::as_u64);
            return Some(Act::OpenAt(
                item.into(),
                chapter.unwrap_or(0) as u32,
                word("block").map(String::from),
            ));
        }
        if let Some((file, name)) = self.file_here() {
            let (item, kind) = (self.item.id.clone(), block.kind.clone());
            room.say("Opening…");
            room.calls.run(Lane::Slow, move |luce| {
                let answer = copy_out(luce, &item, &file, &name);
                Msg::Answer(Tag::Shown { name, kind }, answer)
            });
            return None;
        }
        match self.link_here() {
            Some(url) => match url.strip_prefix("luce:") {
                Some(item) => return Some(Act::Open(item.into())),
                None => room.out.push(Out::Browse(url)),
            },
            None => room.say("Put the caret on a link, a page or a file first."),
        }
        None
    }

    /// The file a block stands for, and the name it had.
    fn file_here(&self) -> Option<(String, String)> {
        let block = &self.blocks[self.caret.0];
        let file = match flow::picture(block) {
            Some((file, ..)) => file,
            None => block.props.get("file")?.as_str()?.to_string(),
        };
        let name = name_of(block, &file);
        (!file.is_empty()).then_some((file, name))
    }

    pub(super) fn save_file(&mut self, room: &mut Room) {
        let Some((file, name)) = self.file_here() else {
            return room.say("Put the caret on a picture or a file first.");
        };
        room.sheet = Some(Sheet::Write {
            title: "Save a copy as".into(),
            hint: String::new(),
            field: Field::new(format!("~/Downloads/{name}")),
            to: To::SaveFile(file),
            tall: false,
        });
    }

    pub fn save_file_to(&mut self, file: String, to: PathBuf, room: &mut Room) {
        let item = self.item.id.clone();
        room.say("Saving…");
        room.calls.run(Lane::Slow, move |luce| {
            let answer = save_out(luce, &item, &file, &to);
            Msg::Answer(Tag::Exported { copy: false }, answer)
        });
    }

    // Pasting

    /// Whether the clipboard may hold more for this place than words.
    pub fn may_be_more(&self) -> bool {
        self.ready && self.find.is_none() && !self.is_raw(self.caret.0)
    }

    /// What was pasted, now that the clipboard says what more it holds than words. `pasted` is
    /// what the terminal handed over, if it was the terminal that pasted.
    pub fn paste_all(&mut self, pasted: Option<String>, copied: Copied, room: &mut Room) {
        let clean = |words: &str| {
            words
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .trim()
                .to_string()
        };
        let said = pasted.as_deref().map(clean).unwrap_or_default();
        // Another computer's clipboard, or an older one, says nothing about these words.
        let same = pasted.is_none() || said.is_empty() || clean(&copied.text) == said;
        let raw = self.is_raw(self.caret.0);
        if same && !raw {
            let files: Vec<Source> = copied
                .files
                .iter()
                .filter(|path| path.is_file())
                .map(|path| Source::Path(path.to_string_lossy().into_owned()))
                .collect();
            if !files.is_empty() {
                return self.bring(files, Use::Insert, room);
            }
            if copied.text.trim().is_empty()
                && let Some((bytes, end)) = copied.picture
            {
                return self.bring(vec![Source::Bytes(bytes, end)], Use::Insert, room);
            }
            let words = clean(&copied.text);
            if let Some((mine, blocks)) = &room.kept
                && !words.is_empty()
                && clean(mine) == words
                && !self.in_table()
            {
                let blocks = blocks.clone();
                return self.paste_blocks(blocks, room);
            }
            if let Some(html) = &copied.html
                && !self.in_table()
                && let Some(blocks) = html::blocks(html)
            {
                return self.paste_blocks(blocks, room);
            }
        }
        match pasted {
            Some(words) => self.paste(&words, room),
            None if copied.text.is_empty() => room.say("There is nothing to paste."),
            None => self.paste(&copied.text, room),
        }
    }

    /// Whether these pasted words are files that are there, which then go into the page.
    pub(super) fn paste_files(&mut self, words: &str, room: &mut Room) -> bool {
        if self.is_raw(self.caret.0) || self.find.is_some() {
            return false;
        }
        let Some(paths) = crate::app::dropped(words) else {
            return false;
        };
        let paths: Vec<PathBuf> = paths
            .iter()
            .map(|path| crate::app::whole_path(path))
            .collect();
        if !paths.iter().all(|path| path.is_file()) {
            return false;
        }
        let sources = paths
            .into_iter()
            .map(|path| Source::Path(path.to_string_lossy().into_owned()))
            .collect();
        self.bring(sources, Use::Insert, room);
        true
    }

    /// Puts blocks in at the caret. The first goes on in the line it is pasted into, and what
    /// stood after the caret goes on after the last.
    pub(super) fn paste_blocks(&mut self, mut made: Vec<Block>, room: &mut Room) {
        if made.is_empty() {
            return;
        }
        self.save(room);
        self.cut_range(room);
        self.menu = None;
        // New names, so a block pasted twice is two.
        let names: std::collections::HashMap<String, String> = made
            .iter()
            .map(|block| (block.id.clone(), new_id()))
            .collect();
        for block in &mut made {
            block.id = names[&block.id].clone();
            block.parent = block.parent.take().and_then(|id| names.get(&id).cloned());
        }
        if self.caret.0 == 0 && made.len() == 1 && self.joins_kind(&made[0]) {
            let words = made[0].text.replace('\n', " ");
            return self.put(&words, room);
        }
        if self.caret.0 == 0 || !self.joins(self.caret.0) || self.is_raw(self.caret.0) {
            self.add_after("paragraph", room);
        }
        let (at, spot) = self.caret;
        let rest = rich::split(&mut self.blocks[at], spot);
        let parent = self.blocks[at].parent.clone();
        let id = self.blocks[at].id.clone();
        let empty = self.blocks[at].text.is_empty();
        let whole = empty && self.blocks[at].kind == "paragraph" && rest.text.is_empty();
        if whole || (empty && made.len() > 1) || made[0].kind == "paragraph" && self.joins(at) {
            let first = made.remove(0);
            for block in &mut made {
                if block.parent.as_ref() == Some(&first.id) {
                    block.parent = Some(id.clone());
                }
            }
            let block = &mut self.blocks[at];
            if first.kind == "paragraph" {
                rich::join(block, first);
            } else {
                (block.kind, block.text, block.props) = (first.kind, first.text, first.props);
            }
        }
        let count = made.len();
        for block in &mut made {
            if block.parent.is_none() {
                block.parent.clone_from(&parent);
            }
        }
        // Those that belong inside the first come before what was inside it already.
        let to = if made
            .first()
            .is_some_and(|one| one.parent.as_ref() == Some(&id))
        {
            at + 1
        } else {
            self.end_of_tree(at)
        };
        self.blocks.splice(to..to, made);
        let last = if count == 0 { at } else { to + count - 1 };
        self.caret = self.end_of(last);
        if !rest.text.is_empty() {
            if self.joins(last) && !self.is_raw(last) {
                rich::join(&mut self.blocks[last], rest);
            } else {
                let kind = if rest.kind == "heading" {
                    "paragraph".into()
                } else {
                    rest.kind.clone()
                };
                let to = self.end_of_tree(last);
                self.blocks.insert(
                    to,
                    Block {
                        id: new_id(),
                        kind,
                        parent,
                        ..rest
                    },
                );
            }
        } else if !self.joins(last) && self.sibling_after(last).is_none() {
            // Somewhere to go on after a table or a picture.
            let to = self.end_of_tree(last);
            let below = shape::plain(self.blocks[last].parent.clone());
            self.blocks.insert(to, below);
        }
        self.apart = true;
        self.touch(room);
        self.stand();
    }

    fn joins_kind(&self, block: &Block) -> bool {
        matches!(
            block.kind.as_str(),
            "paragraph" | "heading" | "quote" | "bullet" | "number" | "todo"
        )
    }

    /// The chosen words as blocks, so what is copied here can be pasted here as it was.
    pub(super) fn selected_blocks(&self) -> Vec<Block> {
        let Some((from, to)) = self.range() else {
            return Vec::new();
        };
        if from.0 == to.0 && !self.joins(from.0) {
            return Vec::new();
        }
        let mut out: Vec<Block> = Vec::new();
        for at in from.0..=to.0 {
            let whole = &self.blocks[at];
            let start = if at == from.0 { from.1 } else { 0 };
            let end = if at == to.0 { to.1 } else { whole.text.len() };
            let mut block = if self.joins(at) {
                let mut block = rich::slice(whole, start.min(end)..end);
                for (name, value) in &whole.props {
                    if !matches!(name.as_str(), "styles" | "links") {
                        block.props.insert(name.clone(), value.clone());
                    }
                }
                block
            } else if at == 0 {
                rich::slice(whole, start.min(end)..end)
            } else {
                whole.clone()
            };
            block.id.clone_from(&whole.id);
            block.parent.clone_from(&whole.parent);
            block.kind.clone_from(&whole.kind);
            // Some of a line is words. A whole line is what it is.
            if at == 0 || (at == from.0 && (start > 0 || from.0 == to.0) && self.joins(at)) {
                block.kind = "paragraph".into();
                block.props.remove("level");
            }
            out.push(block);
        }
        out
    }

    /// Where a picture is on the page, for a click on it.
    pub(super) fn on_picture(&self, nth: usize) -> bool {
        matches!(self.flow.lines[nth].look, flow::Look::Picture { .. })
    }
}

fn put_file(block: &mut Block, answer: &Value, file: &str, kind: &str, name: &str) {
    if kind == "image" {
        let mut picture = Map::new();
        picture.insert("file".into(), json!(file));
        picture.insert("alt".into(), json!(block.text));
        for side in ["width", "height"] {
            if let Some(size) = answer.get(side).filter(|size| size.is_number()) {
                picture.insert(side.into(), size.clone());
            }
        }
        block.props.insert("picture".into(), Value::Object(picture));
        block.props.insert("name".into(), json!(name));
    } else {
        block.props.insert("file".into(), json!(file));
        block.props.insert("name".into(), json!(name));
        if let Some(size) = answer.get("size") {
            block.props.insert("size".into(), size.clone());
        }
    }
}
