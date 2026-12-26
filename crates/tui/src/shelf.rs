//! Home and the library: what you have, and getting to it.

use luce_api::{Item, ItemKind, Place, Text};
use ratatui::layout::Rect;
use serde_json::json;

use crate::flow;
use crate::foot;
use crate::keys::{Act, On};
use crate::moon;
use crate::pictures::Key;
use crate::room::{Room, minutes};
use crate::sheet::{follow, kind_name, row_back};
use crate::stage::{Stage, ink, italic, rect, strong};
use crate::text;
use crate::theme::{mix, oklch, solid};
use crate::worker::Tag;

pub const FILTERS: [&str; 4] = ["All", "Books", "Articles", "Writing"];
pub const SORTS: [&str; 4] = ["Latest opened", "Latest added", "Title", "Writer"];

#[derive(Default)]
pub struct Shelf {
    pub items: Vec<Item>,
    pub loaded: bool,
    pub folders: Vec<String>,
    pub trash: Vec<Item>,
    pub trash_loaded: bool,
    pub filter: usize,
    pub folder: Option<String>,
    pub sort: usize,
    pub grid: bool,
    pub at: usize,
    top: usize,
    pub on_folders: bool,
    folder_at: usize,
    folder_top: usize,
    across: usize,
    page: usize,
    // Home
    pub home_at: usize,
    /// To be chosen when the list next comes.
    pub wanted: Option<String>,
    /// The sentence you stopped at, and in what.
    pub stopped: Option<(String, String)>,
}

impl Shelf {
    pub fn refresh(&self, room: &mut Room) {
        room.ask(Tag::Items, "library.list", json!({}));
        room.ask(Tag::Folders, "library.folders", json!({}));
    }

    pub fn put_items(&mut self, items: Vec<Item>, room: &mut Room) {
        // What just came, or came back, is what you'd do something with next.
        let new = self
            .wanted
            .take()
            .filter(|id| items.iter().any(|item| item.id == *id));
        let on = new.or(self.selected().map(|item| item.id.clone()));
        self.items = items;
        self.loaded = true;
        if let Some(at) = on.and_then(|id| self.shown().iter().position(|item| item.id == id)) {
            self.at = at;
        }
        self.at = self.at.min(self.shown().len().saturating_sub(1));
        self.home_at = self.home_at.min(self.unfinished().len().saturating_sub(1));
        self.find_stopped(room);
    }

    /// Fetches the sentence Home shows, when it isn't the one it has.
    pub fn find_stopped(&mut self, room: &mut Room) {
        let Some(id) = self.unfinished().first().map(|item| item.id.clone()) else {
            return;
        };
        room.ask(Tag::Stopped(id.clone()), "place.get", json!({"id": id}));
    }

    pub fn put_stopped(&mut self, id: &str, place: &Place, chapter: &Text) {
        let at = chapter
            .blocks
            .iter()
            .position(|block| block.id == place.spot.block)
            .unwrap_or(0);
        let words = chapter.blocks[at.min(chapter.blocks.len())..]
            .iter()
            .enumerate()
            .find_map(|(nth, block)| {
                if !matches!(flow::kind(block), "paragraph" | "quote" | "verse")
                    || block.text.trim().is_empty()
                {
                    return None;
                }
                let from = if nth == 0 {
                    text::settle(&block.text, place.spot.at as usize)
                } else {
                    0
                };
                let all = text::sentences(&block.text);
                // The page began here, maybe in the middle of a sentence: the first whole one.
                let sentence = all.iter().find(|one| one.start >= from).or(all.last())?;
                Some(block.text[sentence.clone()].to_string())
            });
        if let Some(words) = words {
            self.stopped = Some((id.into(), words));
        }
    }

    /// What you are in the middle of, latest first.
    pub fn unfinished(&self) -> Vec<&Item> {
        let mut out: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| item.opened.is_some() && !item.finished)
            .collect();
        out.sort_by_key(|item| std::cmp::Reverse(item.opened));
        out.truncate(4);
        out
    }

    pub fn shown(&self) -> Vec<&Item> {
        let mut out: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| match self.filter {
                1 => item.kind == ItemKind::Book,
                2 => item.kind == ItemKind::Article,
                3 => item.kind == ItemKind::Page,
                _ => true,
            })
            .filter(|item| match &self.folder {
                Some(folder) => {
                    item.folder == *folder
                        || item
                            .folder
                            .strip_prefix(folder.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                }
                None => true,
            })
            .collect();
        let title = |item: &Item| {
            let title = item.title.to_lowercase();
            ["the ", "a ", "an "]
                .iter()
                .find_map(|word| title.strip_prefix(word))
                .unwrap_or(&title)
                .to_string()
        };
        match self.sort {
            1 => out.sort_by_key(|item| std::cmp::Reverse(item.added)),
            2 => out.sort_by_cached_key(|item| title(item)),
            3 => out.sort_by_cached_key(|item| {
                (
                    item.author.is_none(),
                    item.author.as_deref().unwrap_or("").to_lowercase(),
                    title(item),
                )
            }),
            _ => out.sort_by_key(|item| std::cmp::Reverse((item.opened, item.added))),
        }
        out
    }

    pub fn selected(&self) -> Option<&Item> {
        self.shown().get(self.at).copied()
    }

    pub fn thrown(&self) -> Option<&Item> {
        self.trash.get(self.at)
    }

    /// All, books, articles, writing, and round again.
    pub fn next_kind(&mut self, on: bool) {
        let count = FILTERS.len();
        self.filter = (self.filter + if on { 1 } else { count - 1 }) % count;
        (self.at, self.top, self.on_folders) = (0, 0, false);
    }

    pub fn moved(&mut self, act: &Act, count: usize, in_trash: bool) {
        let last = count.saturating_sub(1);
        let across = if self.grid { self.across.max(1) } else { 1 };
        if self.on_folders {
            let last = self.folders.len();
            match act {
                Act::Up => self.folder_at = self.folder_at.saturating_sub(1),
                Act::Down => self.folder_at = (self.folder_at + 1).min(last),
                Act::First | Act::PageUp => self.folder_at = 0,
                Act::Last | Act::PageDown => self.folder_at = last,
                Act::Right => self.on_folders = false,
                _ => {}
            }
            return;
        }
        self.at = match act {
            Act::Up => self.at.checked_sub(across).unwrap_or(self.at),
            Act::Down => {
                if self.at + across <= last {
                    self.at + across
                } else {
                    self.at
                }
            }
            // Among covers they go from one to the next; in a list, from one kind to the next.
            Act::Left if self.grid && count > 0 && !in_trash => self.at.saturating_sub(1),
            Act::Right if self.grid && count > 0 && !in_trash => (self.at + 1).min(last),
            Act::Left if in_trash => self.at,
            Act::Right if in_trash => self.at,
            Act::Left if self.filter == 0 => {
                self.on_folders = !self.folders.is_empty();
                self.at
            }
            Act::Left => {
                self.next_kind(false);
                0
            }
            Act::Right if self.filter + 1 < FILTERS.len() => {
                self.next_kind(true);
                0
            }
            Act::PageUp => self.at.saturating_sub(self.page.max(1) * across),
            Act::PageDown => (self.at + self.page.max(1) * across).min(last),
            Act::First => 0,
            Act::Last => last,
            _ => self.at,
        };
    }

    pub fn folder_under(&self) -> Option<String> {
        self.folder_at
            .checked_sub(1)
            .and_then(|at| self.folders.get(at))
            .cloned()
    }

    pub fn show_folder(&mut self, folder: Option<String>) {
        self.folder_at = folder
            .as_ref()
            .and_then(|folder| self.folders.iter().position(|one| one == folder))
            .map_or(0, |at| at + 1);
        self.folder = folder;
        (self.at, self.top) = (0, 0);
    }

    // Home

    pub fn draw_home(&mut self, stage: &mut Stage, room: &Room, ms: u128) {
        let theme = stage.theme;
        let area = stage.area();
        if !self.loaded {
            moon::draw(stage, area_mid(area, 6), moon::breath(ms));
            return;
        }
        let width = 66.min(area.width - 8);
        let left = area.x + (area.width - width) / 2;
        let open = self.unfinished();
        let (first, rest) = (open.first(), open.get(1..).unwrap_or(&[]));
        let tall = 14 + rest.len() as u16 * 2;
        let mut y = area.y + (area.height.saturating_sub(tall + 2) / 3).max(1);
        let mut row = 0;
        if let Some(item) = first {
            let cover_wide = if width >= 56 && area.height >= 22 {
                12
            } else {
                0
            };
            let room = if cover_wide > 0 {
                width - cover_wide - 4
            } else {
                width
            };
            let high = if cover_wide > 0 { 9 } else { 6 };
            let spot = rect(left - 2, y - 1, width + 4, high + 1);
            stage.hot(spot, Act::Open(item.id.clone()));
            stage.text(left, y, "Continue", ink(theme.faint), room);
            if self.home_at == 0 {
                stage.text(left - 2, y, "▎", ink(theme.accent), 1);
            }
            let sentence = self
                .stopped
                .as_ref()
                .filter(|(id, _)| *id == item.id)
                .map_or("", |(_, words)| words);
            let words = if sentence.is_empty() {
                &item.title
            } else {
                sentence
            };
            let used = stage.paragraph(rect(left, y + 2, room, high - 4), words, strong(theme.ink));
            let mut by = item.title.clone();
            if let Some(author) = &item.author {
                by = format!("{by} · {author}");
            }
            let at = format!("{:.0}%", item.progress * 100.0);
            let end = stage.text(left, y + 3 + used, &by, ink(theme.soft), room - 5);
            if item.kind != ItemKind::Page {
                stage.text(end + 2, y + 3 + used, &at, ink(theme.faint), 4);
            }
            if cover_wide > 0 {
                cover(
                    stage,
                    rect(left + width - cover_wide, y, cover_wide, 8),
                    item,
                );
            }
            y += high + 1;
            row += 1;
        } else {
            stage.text(left, y, "Nothing open yet.", strong(theme.ink), width);
            let words = if self.items.is_empty() {
                "Drop a book on this window, or find a free one below."
            } else {
                "Press Tab for your library."
            };
            stage.text(left, y + 2, words, ink(theme.soft), width);
            y += 5;
        }
        for item in rest {
            let area = rect(left - 2, y, width + 4, 1);
            stage.hot(area, Act::Open(item.id.clone()));
            if self.home_at == row {
                stage.text(left - 2, y, "▎", ink(theme.accent), 1);
            }
            let end = stage.text(left, y, &item.title, ink(theme.ink), width * 3 / 5);
            let by = item
                .author
                .clone()
                .unwrap_or_else(|| kind_name(item).into());
            stage.text(
                end + 2,
                y,
                &by,
                ink(theme.faint),
                (left + width).saturating_sub(end + 8),
            );
            if item.kind != ItemKind::Page {
                stage.text_right(
                    left + width,
                    y,
                    &format!("{:.0}%", item.progress * 100.0),
                    ink(theme.faint),
                    4,
                );
            }
            y += if area.height > 20 { 2 } else { 1 };
            row += 1;
        }
        y += 1;
        let line = rect(left, y.min(stage.area().bottom() - 6), width, 1);
        let over = stage.hot(rect(left - 2, line.y, width + 4, 1), Act::NewPage);
        let color = if over { theme.ink } else { theme.soft };
        let end = stage.text(left, line.y, "Start writing", ink(color), width);
        let words = "just type, and it is a new page";
        stage.text(end + 2, line.y, words, ink(theme.faint), width - 16);
        let line = rect(left, line.y + 2, width, 1);
        if line.y + 2 < stage.area().bottom() {
            let over = stage.hot(rect(left - 2, line.y, width + 4, 1), Act::FreeBooks);
            let color = if over { theme.ink } else { theme.soft };
            let end = stage.text(left, line.y, "Find a free book", ink(color), width);
            let words = "1,500 classics, yours to keep";
            stage.text(end + 2, line.y, words, ink(theme.faint), width - 18);
        }
        let hint = |act, name| foot::hint(&[On::Home], act, name, &room.can);
        let mut hints = Vec::new();
        if row > 0 {
            hints.push(hint(Act::Enter, "Open"));
        }
        if row > 1 {
            hints.push(foot::by("↑ ↓", "Choose", Act::Down));
        }
        hints.extend([
            hint(Act::Library, "Library"),
            hint(Act::FreeBooks, "Free books"),
            hint(Act::NewPage, "New page"),
            hint(Act::Search, "Search"),
            hint(Act::Commands, "Commands"),
            hint(Act::Keys, "All keys"),
        ]);
        let across = area.width - 6;
        let foot = rect(area.x + 3, area.y, across, area.height - 1);
        foot::draw(stage, foot, hints, false);
    }

    // Library

    pub fn draw_library(&mut self, stage: &mut Stage, room: &Room, in_trash: bool, ms: u128) {
        let theme = stage.theme;
        let area = stage.area();
        let folders_wide =
            if !in_trash && (area.width >= 96 && !self.folders.is_empty() || self.on_folders) {
                24
            } else {
                0
            };
        let left = area.x + 3 + folders_wide;
        let width = (area.right() - 3).saturating_sub(left).min(110);
        self.head(
            stage,
            rect(area.x + 3, area.y + 1, area.width - 6, 1),
            in_trash,
        );
        let mut list = rect(left, area.y + 3, width, area.height.saturating_sub(6));
        let ready = if in_trash {
            self.trash_loaded
        } else {
            self.loaded
        };
        if !ready {
            moon::draw(stage, area_mid(area, 6), moon::breath(ms));
            return;
        }
        if folders_wide > 0 {
            self.draw_folders(
                stage,
                rect(area.x + 3, list.y, folders_wide - 3, list.height),
            );
        }
        let items: Vec<Item> = if in_trash {
            self.trash.clone()
        } else {
            self.shown().into_iter().cloned().collect()
        };
        self.at = self.at.min(items.len().saturating_sub(1));
        let count = match items.len() {
            1 => "1 thing".into(),
            n => format!("{n} things"),
        };
        let coming = room.calls.waiting(crate::worker::Lane::Slow) > 0;
        let words = if coming { "Adding…".into() } else { count };
        // New things begin here, whatever is shown. Too small a window has it in the hints alone.
        if !in_trash && area.height >= 24 {
            let mut x = list.x;
            for (nth, (key, name, act)) in [
                ("n", "New page", Act::NewPage),
                ("a", "Add a book or article", Act::Add),
                ("5", "Find a free book", Act::FreeBooks),
            ]
            .into_iter()
            .enumerate()
            {
                let wide = text::width(name) + 5;
                if nth > 0 && x + wide + 14 > list.right() {
                    break;
                }
                let over = stage.hot(rect(x.saturating_sub(1), list.y, wide + 2, 1), act);
                let color = if over { theme.ink } else { theme.soft };
                let end = stage.text(x, list.y, "+", ink(theme.accent), 1);
                let end = stage.text(end + 1, list.y, name, ink(color), wide);
                stage.text(end + 2, list.y, key, ink(theme.faint), 1);
                x += wide + 4;
            }
            stage.text_right(list.right() - 1, list.y, &words, ink(theme.faint), 12);
            (list.y, list.height) = (list.y + 2, list.height - 2);
        }
        if items.is_empty() {
            let (one, two) = match (in_trash, self.items.is_empty()) {
                (true, _) => ("The trash is empty.", ""),
                (_, true) => (
                    "Nothing here yet.",
                    "Drop a book or paste a link on this window. Or press 5 for free books.",
                ),
                _ if self.filter == 3 => ("Nothing written here yet.", "Press n to start a page."),
                _ => ("Nothing of that kind here.", "Press 1 to see everything."),
            };
            stage.text(list.x, list.y + 1, one, strong(theme.ink), list.width);
            stage.text(list.x, list.y + 3, two, ink(theme.soft), list.width);
        } else if self.grid && !in_trash {
            self.draw_grid(stage, list, &items);
        } else {
            self.draw_list(stage, list, &items, in_trash);
        }
        if room.toast.is_none() {
            let place = if in_trash { On::Trash } else { On::Library };
            let hint = |act, name| foot::hint(&[place], act, name, &room.can);
            let hints = if in_trash {
                vec![
                    hint(Act::Restore, "Put back"),
                    foot::by("↑ ↓", "Choose", Act::Down),
                    hint(Act::Library, "Library"),
                    hint(Act::Keys, "All keys"),
                ]
            } else {
                vec![
                    if self.grid {
                        foot::by("Tab", "Books, articles, writing", Act::NextKind(true))
                    } else {
                        foot::by("← →", "Books, articles, writing", Act::NextKind(true))
                    },
                    hint(Act::Enter, "Open"),
                    hint(Act::NewPage, "New page"),
                    hint(Act::Add, "Add"),
                    hint(Act::Search, "Search"),
                    hint(Act::Folders, "Folders"),
                    hint(Act::Move, "Move"),
                    hint(Act::Rename, "Rename"),
                    hint(Act::Delete, "Delete"),
                    hint(Act::Keys, "All keys"),
                ]
            };
            let foot = rect(area.x + 3, area.y, area.width - 6, area.height - 1);
            foot::draw(stage, foot, hints, false);
        }
    }

    fn head(&self, stage: &mut Stage, area: Rect, in_trash: bool) {
        let theme = stage.theme;
        let y = area.y;
        let mut x = area.x;
        if in_trash {
            stage.text(x, y, "Trash", strong(theme.ink), 20);
            if !self.trash.is_empty() {
                crate::sheet::button(
                    stage,
                    area.right() - 17,
                    y,
                    "Empty the trash",
                    false,
                    Act::EmptyTrash,
                );
            }
            return;
        }
        x = tabs(stage, x, y, self.filter);
        if let Some(folder) = &self.folder {
            let end = stage.text(
                x + 1,
                y,
                &format!("in {folder}"),
                ink(theme.faint),
                24.min(area.right().saturating_sub(x + 12)),
            );
            stage.hot(rect(x + 1, y, end - x, 1), Act::Folder(None));
            x = end + 2;
        }
        let mut right = area.right();
        for (name, act) in [
            (if self.grid { "List" } else { "Covers" }, Act::Grid),
            (SORTS[self.sort], Act::Sort),
        ] {
            let wide = text::width(name) + 2;
            // S sorts all the same.
            if right < x + wide {
                break;
            }
            right -= wide;
            let spot = rect(right, y, wide, 1);
            row_back(stage, spot, false, act);
            stage.text(right + 1, y, name, ink(theme.soft), wide);
            right -= 1;
        }
    }

    fn draw_folders(&mut self, stage: &mut Stage, area: Rect) {
        let theme = stage.theme;
        let count = self.folders.len() + 1;
        self.folder_at = self.folder_at.min(count - 1);
        follow(
            &mut self.folder_top,
            self.folder_at,
            usize::from(area.height),
            count,
        );
        for nth in self.folder_top..count.min(self.folder_top + usize::from(area.height)) {
            let y = area.y + (nth - self.folder_top) as u16;
            let folder = nth.checked_sub(1).map(|at| self.folders[at].clone());
            let (depth, name) = match &folder {
                Some(path) => (
                    path.matches('/').count() as u16,
                    path.rsplit('/').next().unwrap_or(path).to_string(),
                ),
                None => (0, "Everything".into()),
            };
            let now = folder == self.folder;
            row_back(
                stage,
                rect(area.x - 1, y, area.width, 1),
                self.on_folders && nth == self.folder_at,
                Act::Folder(folder),
            );
            let x = area.x + (depth * 2).min(area.width / 2);
            stage.text(
                x,
                y,
                &name,
                if now {
                    strong(theme.ink)
                } else {
                    ink(theme.soft)
                },
                (area.right() - 1).saturating_sub(x),
            );
        }
    }

    fn draw_list(&mut self, stage: &mut Stage, area: Rect, items: &[Item], in_trash: bool) {
        let theme = stage.theme;
        let roomy = stage.area().height >= 24;
        let (tall, pitch) = if roomy { (3, 4) } else { (2, 3) };
        self.page = usize::from((area.height + 1) / pitch).max(1);
        follow(&mut self.top, self.at, self.page, items.len());
        for (nth, item) in items.iter().enumerate().skip(self.top).take(self.page) {
            let y = area.y + (nth - self.top) as u16 * pitch;
            let act = if in_trash {
                Act::RestoreId(item.id.clone())
            } else {
                Act::Open(item.id.clone())
            };
            let back = rect(area.x.saturating_sub(2), y, area.width + 3, tall);
            row_back(stage, back, nth == self.at && !self.on_folders, act);
            let mut x = area.x;
            if roomy {
                if item.kind == ItemKind::Book {
                    cover(stage, rect(x, y, 4, 3), item);
                } else {
                    let sign = if item.kind == ItemKind::Page {
                        "✎"
                    } else {
                        "¶"
                    };
                    stage.text(x + 1, y, sign, ink(theme.faint), 2);
                }
                x += 6;
            }
            let far = match item {
                _ if in_trash => String::new(),
                item if item.kind == ItemKind::Page => String::new(),
                item if item.finished => "Finished".into(),
                item if item.opened.is_none() && item.progress == 0.0 => "New".into(),
                item => format!("{:.0}%", item.progress * 100.0),
            };
            let right = area.right() - 1;
            stage.text_right(right, y, &far, ink(theme.soft), 8);
            stage.text(
                x,
                y,
                &item.title,
                strong(theme.ink),
                right.saturating_sub(x + 10),
            );
            let by = item
                .author
                .clone()
                .unwrap_or_else(|| kind_name(item).into());
            let end = stage.text(x, y + 1, &by, ink(theme.soft), (right - x) * 3 / 5);
            if !item.folder.is_empty() && self.folder.as_ref() != Some(&item.folder) {
                stage.text(
                    end + 2,
                    y + 1,
                    &item.folder,
                    ink(theme.faint),
                    right.saturating_sub(end + 2),
                );
            }
            if roomy {
                let mut words = minutes(item.words);
                if item.kind != ItemKind::Page && !item.finished && item.progress > 0.0 {
                    let left = (item.words as f64 * (1.0 - item.progress)) as u64;
                    words = format!("{} left", minutes(left));
                }
                if item.marks > 0 {
                    words = format!(
                        "{words} · {} highlight{}",
                        item.marks,
                        if item.marks == 1 { "" } else { "s" }
                    );
                }
                for tag in &item.tags {
                    words = format!("{words} · {tag}");
                }
                stage.text(x, y + 2, &words, ink(theme.faint), right - x);
            }
        }
    }

    fn draw_grid(&mut self, stage: &mut Stage, area: Rect, items: &[Item]) {
        let theme = stage.theme;
        let (wide, high) = if area.height >= 2 * 13 - 1 && area.width >= 60 {
            (14, 10)
        } else {
            (8, 6)
        };
        let (step_x, step_y) = (wide + 4, high + 4);
        self.across = usize::from((area.width + 4) / step_x).max(1);
        self.page = usize::from((area.height + 1) / step_y).max(1);
        let rows = items.len().div_ceil(self.across);
        let mut top = self.top.min(rows);
        follow(&mut top, self.at / self.across, self.page, rows);
        self.top = top;
        for (nth, item) in items
            .iter()
            .enumerate()
            .skip(self.top * self.across)
            .take(self.page * self.across)
        {
            let x = area.x + (nth % self.across) as u16 * step_x;
            let y = area.y + (nth / self.across - self.top) as u16 * step_y;
            let on = nth == self.at && !self.on_folders;
            row_back(
                stage,
                rect(x - 1, y, wide + 2, high + 3),
                on,
                Act::Open(item.id.clone()),
            );
            cover(stage, rect(x, y, wide, high), item);
            stage.text(
                x,
                y + high,
                &item.title,
                if on {
                    strong(theme.ink)
                } else {
                    ink(theme.ink)
                },
                wide,
            );
            let by = item
                .author
                .clone()
                .unwrap_or_else(|| kind_name(item).into());
            stage.text(x, y + high + 1, &by, ink(theme.faint), wide);
            if item.kind != ItemKind::Page && item.progress > 0.0 {
                let words = if item.finished {
                    "Finished".into()
                } else {
                    format!("{:.0}%", item.progress * 100.0)
                };
                stage.text(x, y + high + 2, &words, ink(theme.soft), wide);
            }
        }
    }
}

/// The kinds of things there are, and which is shown. Free books come last: they aren't yours yet.
pub fn tabs(stage: &mut Stage, mut x: u16, y: u16, on: usize) -> u16 {
    let theme = stage.theme;
    let all = FILTERS.iter().enumerate();
    let all = all.map(|(nth, name)| (*name, Act::Filter(nth)));
    for (nth, (name, act)) in all.chain([("Free books", Act::FreeBooks)]).enumerate() {
        let tab = rect(x.saturating_sub(1), y, text::width(name) + 2, 1);
        row_back(stage, tab, nth == on, act);
        let color = if nth == on { theme.ink } else { theme.soft };
        stage.text(x, y, name, ink(color), 12);
        x += text::width(name) + 3;
    }
    x
}

pub fn area_mid(area: Rect, rows: u16) -> Rect {
    crate::stage::middle(area, rows * 2, rows)
}

/// A cover. With no picture, or until it comes, the book is bound in cloth: a hinge, a lit top,
/// and its name in foil, or one stamp when there is no room for a name.
pub fn cover(stage: &mut Stage, area: Rect, item: &Item) {
    bound(stage, area, &item.title);
    if item.has_cover {
        painted(stage, area, &item.id);
    }
}

/// An item's own cover, once it is read.
pub fn painted(stage: &mut Stage, area: Rect, item: &str) {
    stage.pictures.push((
        area,
        0,
        Key {
            item: item.into(),
            file: "cover".into(),
            cols: area.width,
            rows: area.height,
            fill: true,
        },
        stage.over.len(),
    ));
}

/// The cloth binding, by its title alone.
pub fn bound(stage: &mut Stage, area: Rect, title: &str) {
    let seed = title.bytes().fold(7u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let theme = stage.theme;
    let cloth = solid(oklch(0.40, 0.045, (seed % 360) as f32));
    stage.fill(area, cloth);
    stage.wash(
        rect(area.x, area.y, 1, area.height),
        mix(solid([0.0; 3]), 0.30, cloth),
    );
    let edge = mix(solid([1.0; 3]), 0.22, cloth);
    for x in area.left() + 1..area.right() {
        stage.put(x, area.y, "▔", 1, ink(edge));
    }
    const STAMPS: [&str; 6] = ["❖", "✦", "☽", "✶", "◈", "❧"];
    let stamp = STAMPS[(seed / 360) as usize % STAMPS.len()];
    let middle = area.y + area.height / 2;
    if area.width < 8 {
        stage.text(area.x + area.width / 2, middle, stamp, ink(theme.foil), 1);
    } else {
        // A long name gets the margins too, before it is broken in two.
        let longest = title.split_whitespace().map(text::width).max();
        let margin = u16::from(longest.unwrap_or(0) + 3 <= area.width);
        let within = rect(
            area.x + 1 + margin,
            area.y + 1,
            area.width - 1 - 2 * margin,
            area.height.saturating_sub(3).max(1),
        );
        stage.paragraph(within, title, italic(theme.foil));
        stage.text(
            area.x + area.width / 2,
            area.bottom() - 2,
            stamp,
            ink(theme.foil),
            1,
        );
    }
}
