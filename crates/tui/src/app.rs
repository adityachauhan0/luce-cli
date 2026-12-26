//! The whole app, apart from the terminal: what happens comes in as a [`Msg`], what is seen goes
//! out as cells. Nothing here waits for anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use luce_api::{Code, Error, Item, ItemKind, Luce, Mark, News, Result};
use ratatui::Frame;
use ratatui_image::picker::Picker;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::bar::{self, Bar, Scope};
use crate::field::Field;
use crate::files::{self, Files, Use};
use crate::free::Free;
use crate::kept::Kept;
use crate::keys::{self, Act, On};
use crate::page::AIM;
use crate::pictures::Pictures;
use crate::reader::Reader;
use crate::room::{Clip, Out, Room};
use crate::sheet::{self, Export, Pick, Row, Sheet, To};
use crate::shelf::{FILTERS, SORTS, Shelf};
use crate::stage::{Hot, Stage, ink, rect, strong};
use crate::text;
use crate::theme::{Theme, to_256};
use crate::worker::{Calls, Lane, Msg, Tag};
use crate::writer::{self, Source, Writer};

/// Below this a page can't be read, so it isn't tried.
pub const LEAST_SIZE: (u16, u16) = (60, 16);

pub enum Screen {
    Home,
    Library,
    Trash,
    /// What it shows is `App.free`, kept for coming back to.
    Free,
    Reader(Box<Reader>),
    Writer(Box<Writer>),
}

/// What the terminal can do.
pub struct Terminal {
    pub picker: Picker,
    pub dark: bool,
    pub truecolor: bool,
    /// It puts right-to-left letters in order itself.
    pub orders: bool,
    pub can: keys::Can,
    pub clip: Clip,
}

pub struct App {
    pub room: Room,
    pub shelf: Shelf,
    pub screen: Screen,
    pub bar: Option<Bar>,
    pub theme: Theme,
    truecolor: bool,
    pictures: Pictures,
    hots: Vec<Hot>,
    mouse: Option<(u16, u16)>,
    /// The last press: where, when, and how many in a row.
    press: Option<((u16, u16), Instant, u8)>,
    /// The press was for a button, so the drag and the release aren't for the page.
    held: bool,
    size: (u16, u16),
    began: Instant,
    /// The moon is on screen, breathing.
    pub moving: bool,
    /// How the person likes it, as Luce last kept it.
    kept: Kept,
    /// Day or night was chosen here, not taken from the terminal.
    chosen: bool,
    /// What was typed while the clipboard is being read for a paste, to come after it.
    behind: Option<Vec<Event>>,
    /// A new page is on its way.
    making: bool,
    pub free: Free,
    /// The page last begun here, until it is left.
    fresh: Option<String>,
    /// What was typed before the page it is for was open.
    early: Vec<Event>,
    /// The list is old. Read it again then.
    stale: Option<Instant>,
    /// Pages left while still being saved.
    closing: Vec<Writer>,
    quitting: Option<Instant>,
    pub done: bool,
}

impl App {
    pub fn new(
        luce: &Arc<dyn Luce>,
        back: &Sender<Msg>,
        terminal: Terminal,
        now: Instant,
        wall: i64,
    ) -> Self {
        let pictures = Pictures::new(terminal.picker);
        let mut room = Room {
            calls: Calls::new(luce, back),
            now,
            wall,
            out: Vec::new(),
            toast: None,
            sheet: None,
            aim: AIM,
            air: false,
            cell: pictures.cell(),
            terminal_orders: terminal.orders,
            can: terminal.can,
            hints: true,
            clip: terminal.clip,
            kept: None,
            folders: Vec::new(),
            wants: None,
        };
        let mut shelf = Shelf::default();
        // Before the first drawing, so it doesn't begin in the wrong light.
        let kept = Kept::read(&**luce);
        kept.put(&mut room, &mut shelf);
        shelf.refresh(&mut room);
        Self {
            room,
            shelf,
            screen: Screen::Home,
            bar: None,
            theme: Theme::of(kept.dark.unwrap_or(terminal.dark)),
            kept,
            chosen: false,
            behind: None,
            making: false,
            fresh: None,
            free: Free::default(),
            early: Vec::new(),
            truecolor: terminal.truecolor,
            pictures,
            hots: Vec::new(),
            mouse: None,
            press: None,
            held: false,
            size: (0, 0),
            began: now,
            moving: false,
            stale: None,
            closing: Vec::new(),
            quitting: None,
            done: false,
        }
    }

    fn on(&self) -> On {
        match &self.screen {
            Screen::Home => On::Home,
            Screen::Library => On::Library,
            Screen::Trash => On::Trash,
            Screen::Free => On::Free,
            Screen::Reader(reader) if reader.select.is_some() => On::Select,
            Screen::Reader(_) => On::Reader,
            Screen::Writer(_) => On::Writer,
        }
    }

    /// What Rename, Export and the rest are about.
    fn current(&self) -> Option<Item> {
        match &self.screen {
            Screen::Home => self
                .shelf
                .unfinished()
                .get(self.shelf.home_at)
                .map(|item| (*item).clone()),
            Screen::Library => self.shelf.selected().cloned(),
            Screen::Trash => self.shelf.thrown().cloned(),
            Screen::Free => None,
            Screen::Reader(reader) => Some(reader.item.clone()),
            Screen::Writer(writer) => Some(writer.item.clone()),
        }
    }

    // What happens

    pub fn handle(&mut self, msg: Msg) {
        self.room.calls.answered(&msg);
        match msg {
            Msg::Input(event) => self.input(event),
            Msg::Answer(tag, answer) => self.answer(tag, answer),
            Msg::Picture(key, drawn) => drop(self.pictures.take(key, drawn)),
            Msg::News(news) => self.news(&news),
            Msg::Copied(pasted, copied) => {
                match &mut self.screen {
                    Screen::Writer(writer) if self.room.sheet.is_none() && self.bar.is_none() => {
                        writer.paste_all(pasted, *copied, &mut self.room)
                    }
                    _ => self.paste(&pasted.unwrap_or(copied.text)),
                }
                for event in self.behind.take().unwrap_or_default() {
                    self.input(event);
                }
            }
            Msg::Folder(folder, read) => {
                if let Some(Sheet::Files(files)) = &mut self.room.sheet {
                    let did = files.put(&folder, read);
                    self.sheet_did(did);
                }
            }
            Msg::Lost => self.quit(),
        }
        if !self.early.is_empty() && !self.opening() {
            for event in std::mem::take(&mut self.early) {
                self.input(event);
            }
        }
        if let Some(act) = self.room.wants.take() {
            self.act(act);
        }
        if let Some(Sheet::Files(files)) = &mut self.room.sheet
            && let Some(folder) = files.wants.take()
        {
            self.room.calls.run(Lane::Look, move |_| {
                let read = files::read(&folder);
                Msg::Folder(folder, read)
            });
        }
        self.remember();
    }

    /// Whether a page to write in is on its way.
    fn opening(&self) -> bool {
        self.making || matches!(&self.screen, Screen::Writer(writer) if writer.waiting())
    }

    /// Asks the clipboard for more than the words a terminal gives, before pasting them.
    fn ask_clip(&mut self, pasted: Option<String>) {
        self.behind = Some(Vec::new());
        let clip = self.room.clip.clone();
        self.room.calls.run(Lane::Look, move |_| {
            let copied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| clip()));
            Msg::Copied(pasted, Box::new(copied.unwrap_or_default()))
        });
    }

    /// Keeps how the person likes it, once it is no longer as it was kept.
    fn remember(&mut self) {
        let dark = (self.chosen || self.kept.dark.is_some()).then_some(self.theme.dark);
        let now = Kept::of(dark, &self.room, &self.shelf);
        if now != self.kept {
            self.room.ask(
                Tag::Quiet,
                "settings.set",
                json!({"changes": {"terminal": now.write()}}),
            );
            self.kept = now;
        }
    }

    fn input(&mut self, event: Event) {
        if let Some(behind) = &mut self.behind
            && matches!(event, Event::Key(_) | Event::Paste(_))
        {
            return behind.push(event);
        }
        let leaves = |key: &KeyEvent| {
            key.code == KeyCode::Esc && self.early.is_empty()
                || key.code == KeyCode::Char('q') && key.modifiers.contains(KeyModifiers::CONTROL)
        };
        let words = match &event {
            Event::Key(key) => key.kind != KeyEventKind::Release && !leaves(key),
            Event::Paste(_) => true,
            _ => false,
        };
        if words && self.opening() {
            return self.early.push(event);
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            Event::Paste(words) => match &self.screen {
                Screen::Writer(writer)
                    if self.room.sheet.is_none() && self.bar.is_none() && writer.may_be_more() =>
                {
                    self.ask_clip(Some(words))
                }
                _ => self.paste(&words),
            },
            Event::Mouse(mouse) => self.pointer(mouse),
            Event::Resize(..) => self.mouse = None,
            Event::FocusLost => self.mouse = None,
            _ => {}
        }
    }

    fn too_small(&self) -> bool {
        self.size.0 < LEAST_SIZE.0 || self.size.1 < LEAST_SIZE.1
    }

    fn key(&mut self, key: KeyEvent) {
        let control =
            |c| key.code == KeyCode::Char(c) && key.modifiers.contains(KeyModifiers::CONTROL);
        if control('q') || (self.too_small() && (control('c') || key.code == KeyCode::Esc)) {
            return self.act(Act::Quit);
        }
        if self.too_small() {
            return;
        }
        if let Some(sheet) = &mut self.room.sheet {
            if control('c') {
                self.room.sheet = None;
                return;
            }
            let did = sheet.key(key);
            return self.sheet_did(did);
        }
        if let Some(bar) = &mut self.bar {
            if control('c') || control('k') {
                self.bar = None;
                return;
            }
            let did = bar.key(key, &mut self.room, &self.shelf.items);
            return self.bar_did(did);
        }
        let on = self.on();
        if let Screen::Writer(writer) = &mut self.screen {
            if writer.takes(key, &mut self.room) {
                return;
            }
            match keys::find_in(&writer.places(), key) {
                Some(act) => self.act(act),
                None => {
                    if !matches!(key.code, KeyCode::Char(_)) || !key.modifiers.is_empty() {
                        writer.catch_up(&self.room, &self.pictures);
                    }
                    writer.key(key, &mut self.room);
                }
            }
            return;
        }
        if let Screen::Free = self.screen {
            // With nothing typed, sideways goes from kind to kind as it does in the library.
            let empty = self.free.field.text.is_empty();
            match key.code {
                KeyCode::Left if empty => return self.act(Act::NextKind(false)),
                KeyCode::Right if empty => return,
                KeyCode::Esc if !empty => return self.free.find("", &mut self.room),
                _ => {}
            }
            if key.code != KeyCode::Tab && self.free.key(key, &mut self.room) {
                return;
            }
        }
        if let Some(act) = keys::find(on, key) {
            return self.act(act);
        }
        // Writing needs no asking: what is typed on Home is a page's first words.
        if on == On::Home
            && matches!(key.code, KeyCode::Char(_))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            self.act(Act::NewPage);
            self.early.push(Event::Key(key));
        }
    }

    fn paste(&mut self, words: &str) {
        if let Some(sheet) = &mut self.room.sheet {
            let did = sheet.paste(words);
            return self.sheet_did(did);
        }
        if let Some(bar) = &mut self.bar {
            return bar.paste(words, &mut self.room);
        }
        match &mut self.screen {
            Screen::Writer(writer) => writer.paste(words, &mut self.room),
            // A file dropped on a terminal arrives as its path.
            _ => match dropped(words) {
                Some(sources) => sources
                    .into_iter()
                    .for_each(|source| self.import(source, "ask")),
                None if matches!(self.screen, Screen::Free) => {
                    self.free.field.paste(words);
                    self.free.typed(&mut self.room);
                }
                None if matches!(self.screen, Screen::Home) => {
                    self.act(Act::NewPage);
                    self.early.push(Event::Paste(words.into()));
                }
                None => self.room.say("That isn’t a file or a link."),
            },
        }
    }

    fn pointer(&mut self, event: MouseEvent) {
        let at = (event.column, event.row);
        self.mouse = Some(at);
        if self.too_small() {
            return;
        }
        let over = self.room.sheet.is_some() || self.bar.is_some();
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let again = self.press.is_some_and(|(where_, when, _)| {
                    where_ == at && self.room.now - when < Duration::from_millis(400)
                });
                let count = if again {
                    self.press.map_or(1, |press| press.2 % 3 + 1)
                } else {
                    1
                };
                self.press = Some((at, self.room.now, count));
                let act = self
                    .hots
                    .iter()
                    .rev()
                    .find(|hot| hot.area.contains(at.into()))
                    .map(|hot| hot.act.clone());
                self.held = act.is_some() || over;
                if let Some(act) = act {
                    return self.act(act);
                }
            }
            MouseEventKind::Drag(_) | MouseEventKind::Up(_) if self.held => return,
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let down = event.kind == MouseEventKind::ScrollDown;
                if let Some(sheet) = &mut self.room.sheet {
                    return sheet.scroll(down);
                }
                if let Some(bar) = &mut self.bar {
                    return bar.scroll(down, &self.shelf.items);
                }
                if matches!(self.screen, Screen::Library | Screen::Trash | Screen::Free) {
                    return self.act(if down { Act::Down } else { Act::Up });
                }
            }
            _ => {}
        }
        if over {
            return;
        }
        let clicks = self.press.map_or(1, |press| press.2);
        match &mut self.screen {
            Screen::Reader(reader) => reader.mouse(event, clicks, &mut self.room),
            Screen::Writer(writer) => {
                writer.catch_up(&self.room, &self.pictures);
                writer.mouse(event, clicks, &mut self.room);
            }
            _ => {}
        }
    }

    fn sheet_did(&mut self, did: sheet::Did) {
        match did {
            sheet::Did::Nothing => {}
            sheet::Did::Close => self.room.sheet = None,
            sheet::Did::Act(act) => {
                self.room.sheet = None;
                self.act(act);
            }
            sheet::Did::Wrote(to, words) => {
                self.room.sheet = None;
                self.wrote(to, words.trim());
            }
            sheet::Did::Files(what, paths) => {
                self.room.sheet = None;
                if let Some(folder) = paths.first().and_then(|path| Path::new(path).parent())
                    && folder.is_dir()
                {
                    let folder = folder.to_path_buf();
                    self.room.folders.retain(|one| *one != folder);
                    self.room.folders.insert(0, folder);
                    self.room.folders.truncate(3);
                }
                match (what, &mut self.screen) {
                    (Use::Insert | Use::Replace, Screen::Writer(writer)) => {
                        let sources = paths.into_iter().map(Source::Path).collect();
                        writer.bring(sources, what, &mut self.room);
                    }
                    _ => paths.into_iter().for_each(|path| self.import(path, "ask")),
                }
            }
            sheet::Did::Export {
                item,
                format,
                marks,
                to,
            } => {
                let to = to.map(|to| whole_path(&to));
                if to.as_ref().is_some_and(|to| to.exists()) {
                    return self
                        .room
                        .fail("There already is a file by that name. Try another.");
                }
                self.room.sheet = None;
                let copy = to.is_none();
                self.room.say(if copy { "Copying…" } else { "Exporting…" });
                self.room.calls.ask(
                    Lane::Slow,
                    Tag::Exported { copy },
                    "item.export",
                    json!({"id": item, "format": format, "marks": marks, "to": to}),
                );
            }
        }
    }

    fn bar_did(&mut self, did: bar::Did) {
        match did {
            bar::Did::Nothing => {}
            bar::Did::Close => self.bar = None,
            bar::Did::Act(Act::Hit(at)) => {
                let Some(bar) = self.bar.take() else { return };
                let Some(hit) = bar.hits.get(at).cloned() else {
                    return;
                };
                let here =
                    matches!(&self.screen, Screen::Reader(reader) if reader.item.id == hit.item);
                if !here {
                    self.open(&hit.item, Some((hit.chapter, hit.block.clone())));
                }
                // The words found stay lit, and n goes on through them.
                if let Screen::Reader(reader) = &mut self.screen {
                    let mine: Vec<_> = bar
                        .hits
                        .into_iter()
                        .filter(|one| one.item == hit.item && one.what != "title")
                        .collect();
                    let at = mine.iter().position(|one| *one == hit).unwrap_or(0);
                    reader.take_hits(bar.hits_for, mine, at, &mut self.room);
                }
            }
            bar::Did::Act(act) => {
                self.bar = None;
                self.act(act);
            }
        }
    }

    // What is asked

    pub fn act(&mut self, act: Act) {
        if let Some(sheet) = &mut self.room.sheet {
            match act {
                Act::Row(at) if at == usize::MAX => return,
                Act::Row(at) => {
                    let did = sheet.row(at);
                    return self.sheet_did(did);
                }
                Act::Close => {
                    self.room.sheet = None;
                    return;
                }
                _ => self.room.sheet = None,
            }
        }
        if let Some(bar) = &mut self.bar {
            match act {
                Act::Row(at) if at == usize::MAX => return,
                Act::Row(at) => {
                    let did = bar.row(at, &self.shelf.items);
                    return self.bar_did(did);
                }
                Act::Close => {
                    self.bar = None;
                    return;
                }
                _ => self.bar = None,
            }
        }
        if let Act::Press(name) = act {
            return self.key(keys::press(name));
        }
        if act == Act::Paste && matches!(self.screen, Screen::Writer(_)) {
            return self.ask_clip(None);
        }
        let act = match &mut self.screen {
            Screen::Reader(reader) => reader.act(act, &mut self.room),
            Screen::Writer(writer) => match act {
                Act::Menu(at) => {
                    writer.menu_click(at, &mut self.room);
                    None
                }
                act => {
                    writer.catch_up(&self.room, &self.pictures);
                    writer.act(act, &mut self.room)
                }
            },
            Screen::Home => self.home_act(act),
            Screen::Library | Screen::Trash => self.library_act(act),
            Screen::Free => self.free_act(act),
        };
        if let Some(act) = act {
            self.any_act(act);
        }
    }

    fn home_act(&mut self, act: Act) -> Option<Act> {
        match act {
            Act::Up => self.shelf.home_at = self.shelf.home_at.saturating_sub(1),
            Act::Down => {
                self.shelf.home_at =
                    (self.shelf.home_at + 1).min(self.shelf.unfinished().len().saturating_sub(1))
            }
            Act::Enter => return self.current().map(|item| Act::Open(item.id)),
            other => return Some(other),
        }
        None
    }

    fn free_act(&mut self, act: Act) -> Option<Act> {
        match act {
            Act::Up | Act::Down | Act::PageUp | Act::PageDown => self.free.moved(&act),
            Act::NextKind(on) => return Some(Act::Filter(if on { 0 } else { FILTERS.len() - 1 })),
            Act::FreeAt(at) if at != self.free.at => self.free.at = at,
            Act::FreeKind(kind) => {
                let again = self.free.field.text == kind;
                self.free
                    .find(if again { "" } else { kind }, &mut self.room);
            }
            // The hint that says to type.
            Act::Close => {}
            Act::Enter | Act::FreeAt(_) => {
                let book = self.free.chosen()?.clone();
                if let Some(item) = book.item {
                    return Some(Act::Open(item));
                }
                if !self.free.coming.contains(&book.id) {
                    self.free.coming.push(book.id.clone());
                    self.room
                        .say(format!("Fetching “{}”…", text::cut(&book.title, 40)));
                    let args = json!({"book": book.id});
                    self.room
                        .calls
                        .ask(Lane::Slow, Tag::Got(book.id), "books.get", args);
                }
            }
            other => return Some(other),
        }
        None
    }

    fn library_act(&mut self, act: Act) -> Option<Act> {
        let in_trash = matches!(self.screen, Screen::Trash);
        // Past the last of your own kinds are the books that could be.
        let last = self.shelf.filter + 1 == FILTERS.len();
        match act {
            Act::Right if !in_trash && last && !self.shelf.grid && !self.shelf.on_folders => {
                return Some(Act::FreeBooks);
            }
            Act::NextKind(true) if last => return Some(Act::FreeBooks),
            Act::NextKind(false) if self.shelf.filter == 0 => return Some(Act::FreeBooks),
            _ => {}
        }
        let count = if in_trash {
            self.shelf.trash.len()
        } else {
            self.shelf.shown().len()
        };
        match act {
            Act::Up
            | Act::Down
            | Act::Left
            | Act::Right
            | Act::PageUp
            | Act::PageDown
            | Act::First
            | Act::Last => self.shelf.moved(&act, count, in_trash),
            Act::Enter if self.shelf.on_folders => {
                let folder = self.shelf.folder_under();
                self.shelf.show_folder(folder);
                self.shelf.on_folders = false;
            }
            Act::Enter => return self.shelf.selected().map(|item| Act::Open(item.id.clone())),
            Act::Filter(filter) => {
                self.shelf.filter = filter;
                self.shelf.at = 0;
            }
            Act::NextKind(on) => self.shelf.next_kind(on),
            Act::Folder(folder) => {
                self.shelf.show_folder(folder);
                self.shelf.on_folders = false;
            }
            Act::Folders => {
                if self.shelf.folders.is_empty() {
                    self.room
                        .say_with("No folders yet.", "New folder", Act::NewFolder);
                } else {
                    self.shelf.on_folders = !self.shelf.on_folders;
                }
            }
            Act::Grid => self.shelf.grid = !self.shelf.grid,
            Act::Sort => {
                let rows = SORTS
                    .iter()
                    .enumerate()
                    .map(|(at, name)| Row {
                        key: None,
                        words: (*name).into(),
                        note: String::new(),
                        act: Act::SortBy(at),
                        on: at == self.shelf.sort,
                    })
                    .collect();
                self.room.sheet = Some(Pick::sheet("Sort by", rows));
            }
            Act::SortBy(sort) => {
                self.shelf.sort = sort;
                self.shelf.at = 0;
            }
            Act::Home if self.shelf.on_folders => self.shelf.on_folders = false,
            Act::Restore => {
                if let Some(item) = self.shelf.thrown() {
                    return Some(Act::RestoreId(item.id.clone()));
                }
            }
            other => return Some(other),
        }
        None
    }

    fn any_act(&mut self, act: Act) {
        let item = self.current();
        let folder = if matches!(self.screen, Screen::Library) {
            self.shelf.folder.clone().unwrap_or_default()
        } else {
            String::new()
        };
        let needs = |item: Option<Item>, room: &mut Room| {
            if item.is_none() {
                room.say("Choose something first.");
            }
            item
        };
        let write = |title: &str, hint: &str, text: &str, to| Sheet::Write {
            title: title.into(),
            hint: hint.into(),
            field: Field::new(text),
            to,
            tall: false,
        };
        match act {
            Act::Home => self.leave_to(Screen::Home),
            Act::Library => self.leave_to(Screen::Library),
            Act::Filter(filter) => {
                self.leave_to(Screen::Library);
                self.shelf.filter = filter;
                (self.shelf.at, self.shelf.on_folders) = (0, false);
            }
            Act::FreeBooks => {
                self.leave_to(Screen::Free);
                self.free.refresh(&mut self.room);
            }
            Act::Trash => {
                self.leave_to(Screen::Trash);
                self.shelf.at = 0;
                self.shelf.on_folders = false;
                self.room.ask(Tag::Trash, "library.trash", json!({}));
            }
            Act::Commands => self.bar = Some(Bar::new(Scope::All, self.on())),
            Act::Search => self.bar = Some(Bar::new(Scope::Words, self.on())),
            Act::Find => {
                if let Some(item) = item {
                    self.bar = Some(Bar::new(Scope::Here(item.id), self.on()));
                }
            }
            Act::Keys => {
                self.room.sheet = Some(Sheet::Keys {
                    on: self.on(),
                    top: 0,
                })
            }
            Act::Theme => {
                self.theme = Theme::of(!self.theme.dark);
                self.chosen = true;
            }
            Act::Hints => {
                self.room.hints = !self.room.hints;
                self.room.say_with(
                    if self.room.hints {
                        "The hints are back."
                    } else {
                        "The hints are hidden. Ctrl-G still lists every key."
                    },
                    "Undo",
                    Act::Hints,
                );
            }
            Act::OpenAt(id, chapter, block) => self.open(&id, Some((chapter, block))),
            Act::Show(path) => self.room.out.push(Out::Show(path)),
            Act::PickPage => {
                // Pages made since the list was last read are wanted here too.
                if self.stale.take().is_some() {
                    self.shelf.refresh(&mut self.room);
                }
                let rows = self.page_rows();
                self.room.sheet = Some(Pick::sheet("Link to", rows));
            }
            Act::PutPage(id, title) => {
                if let Screen::Writer(writer) = &mut self.screen {
                    writer.put_page_link(&id, &title, &mut self.room);
                }
            }
            Act::NewSub(title) => {
                if let Some(item) = item {
                    self.room.ask(
                        Tag::SubMade(item.id),
                        "page.create",
                        json!({"folder": item.folder, "title": title}),
                    );
                }
            }
            Act::Quotes => self
                .room
                .ask(Tag::Quotes, "mark.list", json!({"limit": 500})),
            Act::PutQuote(mark, title) => {
                if let Screen::Writer(writer) = &mut self.screen {
                    writer.put_quote(&mark, &title, &mut self.room);
                }
            }
            Act::Quit => self.quit(),
            Act::Open(id) => self.open(&id, None),
            Act::NewPage => {
                self.making = true;
                self.room.ask(
                    Tag::Made { write: true },
                    "page.create",
                    json!({"folder": folder}),
                );
            }
            Act::Add => {
                let files = Files::open(Use::Add, "book", &self.room.folders);
                self.room.sheet = Some(Sheet::Files(Box::new(files)));
            }
            Act::Import { source, duplicate } => self.import(source, duplicate),
            Act::Details => {
                if let Some(item) = needs(item, &mut self.room) {
                    self.room.sheet = Some(Sheet::Details(Box::new(item)));
                }
            }
            Act::Rename => {
                if let Some(item) = needs(item, &mut self.room) {
                    self.room.sheet = Some(write("Rename", "", &item.title, To::Rename(item.id)));
                }
            }
            Act::Author => {
                if let Some(item) = needs(item, &mut self.room) {
                    self.room.sheet = Some(write(
                        "Written by",
                        "",
                        item.author.as_deref().unwrap_or(""),
                        To::Author(item.id),
                    ));
                }
            }
            Act::Tags => {
                if let Some(item) = needs(item, &mut self.room) {
                    self.room.sheet = Some(write(
                        "Tags",
                        "With commas between.",
                        &item.tags.join(", "),
                        To::Tags(item.id),
                    ));
                }
            }
            Act::Move => {
                if let Some(item) = needs(item, &mut self.room) {
                    let row = |words: &str, act, on| Row {
                        key: None,
                        words: words.into(),
                        note: String::new(),
                        act,
                        on,
                    };
                    let mut rows = vec![row(
                        "No folder",
                        Act::MoveTo(String::new()),
                        item.folder.is_empty(),
                    )];
                    rows.extend(self.shelf.folders.iter().map(|folder| {
                        row(folder, Act::MoveTo(folder.clone()), item.folder == *folder)
                    }));
                    rows.push(row(
                        "New folder…",
                        Act::NewFolderFor(item.id.clone()),
                        false,
                    ));
                    self.room.sheet = Some(Pick::sheet("Move to", rows));
                }
            }
            Act::MoveTo(folder) => {
                if let Some(item) = item {
                    let words = if folder.is_empty() {
                        "Moved out of its folder.".into()
                    } else {
                        format!("Moved to {folder}.")
                    };
                    self.room.ask(
                        Tag::Say { words, undo: None },
                        "item.move",
                        json!({"id": item.id, "folder": folder}),
                    );
                }
            }
            Act::Export => {
                if let Some(item) = needs(item, &mut self.room) {
                    let name: String = item
                        .title
                        .chars()
                        .map(|c| {
                            if matches!(c, '/' | ':' | '\\' | '\0') {
                                '-'
                            } else {
                                c
                            }
                        })
                        .collect();
                    let name = name.trim_matches(['.', ' ']);
                    let to = Field::new(format!(
                        "~/Downloads/{}.md",
                        if name.is_empty() { "Untitled" } else { name }
                    ));
                    let mut export = Export {
                        item,
                        format: 0,
                        marks: true,
                        to,
                        on: 0,
                    };
                    export.set(0);
                    self.room.sheet = Some(Sheet::Export(Box::new(export)));
                }
            }
            Act::Finished => {
                if let Some(item) = needs(item, &mut self.room) {
                    let to = !item.finished;
                    if let Screen::Reader(reader) = &mut self.screen {
                        reader.item.finished = to;
                    }
                    let words = if to {
                        "Marked as finished."
                    } else {
                        "Marked as not finished."
                    };
                    self.room.ask(
                        Tag::Say {
                            words: words.into(),
                            undo: None,
                        },
                        "item.set",
                        json!({"id": item.id, "finished": to}),
                    );
                }
            }
            Act::Delete => {
                if let Some(item) = needs(item, &mut self.room) {
                    if matches!(self.screen, Screen::Reader(_) | Screen::Writer(_)) {
                        self.leave_to(Screen::Library);
                    }
                    let words = format!("“{}” is in the trash.", text::cut(&item.title, 32));
                    self.room.ask(
                        Tag::Say {
                            words,
                            undo: Some(item.id.clone()),
                        },
                        "item.delete",
                        json!({"id": item.id}),
                    );
                }
            }
            Act::RestoreId(id) => {
                self.shelf.wanted = Some(id.clone());
                self.room.ask(
                    Tag::Say {
                        words: "Put back.".into(),
                        undo: None,
                    },
                    "item.restore",
                    json!({"id": id}),
                );
                self.room.ask(Tag::Trash, "library.trash", json!({}));
            }
            Act::Undo => match self.room.toast.as_ref().and_then(|toast| toast.act.clone()) {
                Some((_, act @ Act::RestoreId(_))) => self.any_act(act),
                _ => self
                    .room
                    .say("Nothing to bring back. The trash has what you deleted."),
            },
            Act::EmptyTrash => {
                let count = self.shelf.trash.len();
                if count > 0 {
                    self.room.sheet = Some(Sheet::Ask {
                        title: "Empty the trash?".into(),
                        words: format!(
                            "{count} thing{} will move to this computer’s own Trash.",
                            if count == 1 { "" } else { "s" }
                        ),
                        choices: vec![
                            ("Keep them".into(), Act::Close),
                            ("Empty".into(), Act::EmptyTrashNow),
                        ],
                        at: 0,
                    });
                }
            }
            Act::EmptyTrashNow => {
                self.room.ask(
                    Tag::Say {
                        words: "The trash is empty.".into(),
                        undo: None,
                    },
                    "library.empty_trash",
                    json!({}),
                );
                self.room.ask(Tag::Trash, "library.trash", json!({}));
            }
            Act::NewFolder | Act::NewFolderFor(_) => {
                let to = if let Act::NewFolderFor(id) = act {
                    To::NewFolderFor(id)
                } else {
                    To::NewFolder
                };
                let start = if folder.is_empty() {
                    String::new()
                } else {
                    format!("{folder}/")
                };
                let mut sheet = write("New folder", "A / puts it inside another.", &start, to);
                if let Sheet::Write { field, .. } = &mut sheet {
                    field.all = false;
                }
                self.room.sheet = Some(sheet);
            }
            Act::RenameFolder => match self.this_folder() {
                Some(folder) => {
                    self.room.sheet = Some(write(
                        "Rename or move this folder",
                        "A / puts it inside another.",
                        &folder,
                        To::MoveFolder(folder.clone()),
                    ))
                }
                None => self.room.say("Choose a folder first."),
            },
            Act::DeleteFolder => match self.this_folder() {
                Some(folder) => {
                    let words = format!("The folder {folder} is gone.");
                    self.shelf.show_folder(None);
                    self.room.ask(
                        Tag::Say { words, undo: None },
                        "folder.delete",
                        json!({"path": folder}),
                    );
                }
                None => self.room.say("Choose a folder first."),
            },
            _ => {}
        }
    }

    fn this_folder(&self) -> Option<String> {
        if self.shelf.on_folders {
            self.shelf.folder_under()
        } else {
            self.shelf.folder.clone()
        }
    }

    fn wrote(&mut self, to: To, words: &str) {
        match to {
            To::Rename(id) if !words.is_empty() => self.room.ask(
                Tag::Say {
                    words: "Renamed.".into(),
                    undo: None,
                },
                "item.set",
                json!({"id": id, "title": words}),
            ),
            To::Rename(_) => self.room.say("It needs a name."),
            To::Author(id) => self.room.ask(
                Tag::Say {
                    words: "Changed.".into(),
                    undo: None,
                },
                "item.set",
                json!({"id": id, "author": words}),
            ),
            To::Tags(id) => {
                let tags: Vec<&str> = words
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .collect();
                self.room.ask(
                    Tag::Say {
                        words: "Tagged.".into(),
                        undo: None,
                    },
                    "item.set",
                    json!({"id": id, "tags": tags}),
                );
            }
            To::NewFolder | To::NewFolderFor(_) if words.trim_matches('/').is_empty() => {}
            To::NewFolder => {
                let path = words.trim_matches('/');
                self.room.ask(
                    Tag::Say {
                        words: format!("Made the folder {path}."),
                        undo: None,
                    },
                    "folder.create",
                    json!({"path": path}),
                );
            }
            To::NewFolderFor(id) => {
                let path = words.trim_matches('/');
                self.room
                    .ask(Tag::Quiet, "folder.create", json!({"path": path}));
                self.room.ask(
                    Tag::Say {
                        words: format!("Moved to {path}."),
                        undo: None,
                    },
                    "item.move",
                    json!({"id": id, "folder": path}),
                );
            }
            To::MoveFolder(from) => {
                let path = words.trim_matches('/');
                if !path.is_empty() && path != from {
                    if self.shelf.folder.as_ref() == Some(&from) {
                        self.shelf.folder = Some(path.to_string());
                    }
                    self.room.ask(
                        Tag::Say {
                            words: format!("The folder is now {path}."),
                            undo: None,
                        },
                        "folder.move",
                        json!({"path": from, "to": path}),
                    );
                }
            }
            To::Note { item, mark } => self.room.ask(
                Tag::MarkMade(item.clone()),
                "mark.set",
                json!({"id": item, "mark": mark, "note": words}),
            ),
            To::NewNote { start, end, .. } if matches!(self.screen, Screen::Writer(_)) => {
                if let Screen::Writer(writer) = &mut self.screen {
                    writer.anchor = None;
                    writer.mark(start, end, 0, words, &mut self.room);
                }
            }
            To::NewNote { item, start, end } => {
                self.room.ask(
                    Tag::MarkMade(item.clone()),
                    "mark.add",
                    json!({"id": item, "start": start, "end": end, "color": "lamp", "note": words}),
                );
            }
            To::Link => {
                if let Screen::Writer(writer) = &mut self.screen {
                    writer.link_to(words, &self.room);
                }
            }
            To::Address(kind) => {
                if let Screen::Writer(writer) = &mut self.screen {
                    writer.put_address(kind, words, &mut self.room);
                }
            }
            To::SaveFile(file) => {
                if let Screen::Writer(writer) = &mut self.screen
                    && !words.is_empty()
                {
                    writer.save_file_to(file, whole_path(words), &mut self.room);
                }
            }
        }
    }

    fn import(&mut self, source: String, duplicate: &'static str) {
        let folder = if matches!(self.screen, Screen::Library) {
            self.shelf.folder.clone().unwrap_or_default()
        } else {
            String::new()
        };
        let url = source.starts_with("http://") || source.starts_with("https://");
        let (command, mut args) = if url {
            ("import.url", json!({"url": source}))
        } else {
            ("import.file", json!({"path": whole_path(&source)}))
        };
        args["on_duplicate"] = json!(duplicate);
        if !folder.is_empty() {
            args["folder"] = json!(folder);
        }
        self.room.say("Adding…");
        self.room.calls.ask(
            Lane::Slow,
            Tag::Imported {
                command,
                source,
                folder,
            },
            command,
            args,
        );
    }

    fn open(&mut self, id: &str, at: Option<(u32, Option<String>)>) {
        let item = match self.current().filter(|item| item.id == id) {
            Some(item) => Some(item),
            None => self.shelf.items.iter().find(|item| item.id == id).cloned(),
        };
        match item {
            Some(item) => self.open_item(item, at, false),
            None => {
                let (chapter, block) =
                    at.map_or((None, None), |(chapter, block)| (Some(chapter), block));
                self.room
                    .ask(Tag::Open { chapter, block }, "item.get", json!({"id": id}));
            }
        }
    }

    fn open_item(&mut self, item: Item, at: Option<(u32, Option<String>)>, at_end: bool) {
        self.leave_to(Screen::Library);
        self.screen = if item.kind == ItemKind::Page {
            // Left a moment ago and still being saved: go on with that one.
            match self
                .closing
                .iter()
                .position(|writer| writer.item.id == item.id)
            {
                Some(at) => Screen::Writer(Box::new(self.closing.remove(at))),
                None => Screen::Writer(Box::new(Writer::open(item, at_end, &mut self.room))),
            }
        } else {
            Screen::Reader(Box::new(Reader::open(item, at, &mut self.room)))
        };
    }

    fn leave_to(&mut self, screen: Screen) {
        match std::mem::replace(&mut self.screen, screen) {
            Screen::Reader(mut reader) => {
                reader.save_now(&mut self.room);
                self.stale = Some(self.room.now);
            }
            Screen::Writer(mut writer) => {
                writer.save(&mut self.room);
                drop_blank(&mut self.fresh, &writer, &mut self.room);
                self.stale = Some(self.room.now);
                if writer.unsaved() {
                    self.closing.push(*writer);
                }
            }
            _ => {}
        }
        if self.stale.is_some() && matches!(self.screen, Screen::Home | Screen::Library) {
            self.stale = Some(self.room.now);
        }
    }

    fn quit(&mut self) {
        if self.quitting.is_some() {
            self.done = true;
            return;
        }
        match &mut self.screen {
            Screen::Reader(reader) => reader.save_now(&mut self.room),
            Screen::Writer(writer) => {
                writer.save(&mut self.room);
                drop_blank(&mut self.fresh, writer, &mut self.room);
            }
            _ => {}
        }
        self.quitting = Some(self.room.now + Duration::from_secs(4));
    }

    fn unsaved(&self) -> bool {
        self.closing.iter().any(|writer| writer.unsaved())
            || matches!(&self.screen, Screen::Writer(writer) if writer.unsaved())
    }

    // What comes back

    fn answer(&mut self, tag: Tag, answer: Result<Value>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => return self.refused(tag, error),
        };
        let room = &mut self.room;
        match tag {
            Tag::Items => {
                if let Some(items) = read::<Vec<Item>>(answer, room) {
                    let items: Vec<Item> = items.into_iter().map(titled).collect();
                    match &mut self.screen {
                        Screen::Reader(reader) => {
                            if let Some(item) = items.iter().find(|item| item.id == reader.item.id)
                            {
                                reader.item = item.clone();
                            }
                        }
                        Screen::Writer(writer) => {
                            if let Some(item) = items.iter().find(|item| item.id == writer.item.id)
                            {
                                writer.named(item);
                            }
                        }
                        _ => {}
                    }
                    self.shelf.put_items(items, room);
                    let rows = self.page_rows();
                    if let Some(Sheet::Pick(pick)) = &mut self.room.sheet
                        && pick
                            .rows
                            .iter()
                            .any(|row| matches!(row.act, Act::NewSub(_)))
                    {
                        pick.rows = rows;
                    }
                }
            }
            Tag::Folders => self.shelf.folders = read(answer, room).unwrap_or_default(),
            Tag::Trash => {
                let trash: Vec<Item> = read(answer, room).unwrap_or_default();
                self.shelf.trash = trash.into_iter().map(titled).collect();
                self.shelf.trash_loaded = true;
            }
            Tag::Open { chapter, block } => {
                if let Some(item) = read(answer, room) {
                    self.open_item(titled(item), chapter.map(|chapter| (chapter, block)), false);
                }
            }
            Tag::Stopped(id) => {
                if let Some(place) = read::<luce_api::Place>(answer, room) {
                    let args = json!({"id": id, "chapter": place.chapter});
                    room.ask(Tag::StoppedText(id, place), "text.read", args);
                }
            }
            Tag::StoppedText(id, place) => {
                if let Some(text) = read(answer, room) {
                    self.shelf.put_stopped(&id, &place, &text);
                }
            }
            Tag::Free(asked) => self.free.put(asked, &answer),
            Tag::Got(book) => {
                self.free.coming.retain(|one| *one != book);
                let item = answer.get("item").cloned().unwrap_or(Value::Null);
                let Some(item) = read::<Item>(item, room).map(titled) else {
                    return;
                };
                self.stale = Some(self.room.now);
                self.shelf.wanted = Some(item.id.clone());
                // Whoever went on to something else meanwhile isn't taken away from it.
                let waits = matches!(self.screen, Screen::Free)
                    && self.room.sheet.is_none()
                    && self.bar.is_none()
                    && self.free.chosen().is_some_and(|one| one.id == book);
                if waits {
                    self.room.toast = None;
                    return self.open_item(item, None, false);
                }
                if matches!(self.screen, Screen::Free) {
                    self.free.refresh(&mut self.room);
                }
                let words = format!("Added “{}”.", text::cut(&item.title, 40));
                self.room.say_with(words, "Open", Act::Open(item.id));
            }
            Tag::Contents(id) => self.reader(&id, |reader, room| {
                reader.put_contents(read(answer, room).unwrap_or_default())
            }),
            Tag::Text(id, _) => self.reader(&id, |reader, room| {
                if let Some(text) = read(answer, room) {
                    reader.put_text(text, room);
                }
            }),
            Tag::Place(id) => self.reader(&id, |reader, room| {
                let place = read(answer, room).unwrap_or_default();
                reader.put_place(place, room);
            }),
            Tag::Marks(id) => {
                let marks: Vec<Mark> = read(answer, room).unwrap_or_default();
                if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &id) {
                    return writer.put_marks(marks);
                }
                self.reader(&id, |reader, _| reader.put_marks(marks));
            }
            Tag::MarkMade(id) => room.ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id})),
            Tag::Attached { page, what } => {
                if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &page) {
                    writer.attached(&answer, what, room);
                }
            }
            Tag::Shown { name, kind } => {
                let Some(path) = answer.get("path").and_then(Value::as_str) else {
                    return;
                };
                room.toast = None;
                if matches!(kind.as_str(), "image" | "video" | "audio" | "pdf") {
                    return room.out.push(Out::Show(path.into()));
                }
                // It could be a program, and opening it would run it.
                room.sheet = Some(Sheet::Ask {
                    title: format!("Open {}?", text::cut(&name, 40)),
                    words: "It opens in the program this computer has for such files. Only open what you trust.".into(),
                    choices: vec![
                        ("Open".into(), Act::Show(path.into())),
                        ("Save a copy".into(), Act::SaveFile),
                        ("Never mind".into(), Act::Close),
                    ],
                    at: 0,
                });
            }
            Tag::Quotes => {
                let marks: Vec<Mark> = read(answer, room).unwrap_or_default();
                let rows: Vec<Row> = marks
                    .into_iter()
                    .filter_map(|mark| {
                        let item = self.shelf.items.iter().find(|item| item.id == mark.item)?;
                        let words = mark.quote.split_whitespace().collect::<Vec<_>>().join(" ");
                        Some(Row {
                            key: None,
                            words: text::cut(&words, 44),
                            note: text::cut(&item.title, 16),
                            act: Act::PutQuote(Box::new(mark), item.title.clone()),
                            on: false,
                        })
                    })
                    .collect();
                if rows.is_empty() {
                    room.say("Nothing is highlighted in your books yet.");
                } else {
                    room.sheet = Some(Pick::sheet("Quote from a book", rows));
                }
            }
            Tag::SubMade(page) => {
                if let Some(item) = read::<Item>(answer, room)
                    && let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &page)
                {
                    writer.sub_made(&item, room);
                }
            }
            Tag::Found(asked) => {
                let mut hits: Vec<luce_api::Hit> = read(answer, room).unwrap_or_default();
                for hit in hits.iter_mut().filter(|hit| hit.title.trim().is_empty()) {
                    hit.title = writer::UNTITLED.into();
                }
                if let Some(bar) = &mut self.bar {
                    bar.found(asked, hits);
                }
            }
            Tag::Page(id) => {
                if let Some(text) = read(answer, room)
                    && let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &id)
                {
                    writer.put_page(text, room);
                }
            }
            Tag::Saved(id) => {
                if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &id) {
                    writer.saved(Ok(answer), room);
                }
            }
            Tag::Stepped { item, redo } => {
                let label = answer
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("the last change")
                    .to_string();
                room.say(format!(
                    "{}: {label}",
                    if redo { "Redone" } else { "Undone" }
                ));
                self.again(&item);
            }
            Tag::Made { .. } => {
                self.making = false;
                if let Some(item) = read::<Item>(answer, room) {
                    let written = item.words > 0;
                    self.fresh = Some(item.id.clone());
                    self.open_item(titled(item), None, written);
                }
            }
            Tag::Imported { .. } => {
                let already = answer
                    .get("already")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(item) = answer
                    .get("item")
                    .and_then(|item| serde_json::from_value::<Item>(item.clone()).ok())
                {
                    self.pictures.forget(&item.id);
                    self.shelf.wanted = Some(item.id.clone());
                    let title = text::cut(&item.title, 40);
                    let words = if already {
                        format!("“{title}” was here already.")
                    } else {
                        format!("Added “{title}”.")
                    };
                    self.room.say_with(words, "Open", Act::Open(item.id));
                }
                self.stale = Some(self.room.now);
            }
            Tag::Exported { copy } => {
                if copy {
                    let words = answer
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    room.out.push(Out::Copy(words));
                    room.say("Copied.");
                } else {
                    let path = answer
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("the file you named");
                    room.say(format!("Saved to {path}"));
                }
            }
            Tag::Say { words, undo } => {
                match undo {
                    Some(id) => room.say_with(words, "Undo", Act::RestoreId(id)),
                    None => room.say(words),
                }
                self.stale = Some(self.room.now);
            }
            Tag::TitleSaved(_) | Tag::Quiet => {}
        }
    }

    fn refused(&mut self, tag: Tag, error: Error) {
        if matches!(tag, Tag::Made { .. }) {
            self.making = false;
            // Meant for a page there won't be. They'd be commands here.
            self.early.clear();
        }
        match tag {
            Tag::Imported { source, .. } if error.code == Code::Duplicate => {
                let existing = error.detail.get("existing").cloned().unwrap_or(Value::Null);
                let id = existing
                    .get("id")
                    .and_then(Value::as_str)
                    .or(existing.as_str())
                    .unwrap_or("")
                    .to_string();
                let title = existing
                    .get("title")
                    .and_then(Value::as_str)
                    .map(String::from);
                let title = title
                    .or_else(|| {
                        self.shelf
                            .items
                            .iter()
                            .find(|item| item.id == id)
                            .map(|item| item.title.clone())
                    })
                    .unwrap_or("This".into());
                let again = |duplicate| Act::Import {
                    source: source.clone(),
                    duplicate,
                };
                self.room.toast = None;
                self.room.sheet = Some(Sheet::Ask {
                    title: "You already have this".into(),
                    words: format!(
                        "“{title}” is in your library. Replace puts the old one and its highlights in the trash."
                    ),
                    choices: vec![
                        ("Open mine".into(), Act::Open(id)),
                        ("Keep both".into(), again("keep_both")),
                        ("Replace".into(), again("replace")),
                    ],
                    at: 0,
                });
            }
            Tag::Saved(id) => {
                if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &id) {
                    writer.saved(Err(error), &mut self.room);
                }
            }
            Tag::Page(id) => {
                if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, &id) {
                    writer.fail(error.message);
                }
            }
            Tag::Text(id, chapter) => self.reader(&id, |reader, _| {
                if chapter == reader.chapter {
                    reader.fail(error.message);
                }
            }),
            Tag::Place(id) => self.reader(&id, |reader, room| {
                reader.put_place(luce_api::Place::default(), room)
            }),
            Tag::Stepped { redo, .. }
                if matches!(error.code, Code::NotFound | Code::BadRequest) =>
            {
                self.room.say(if redo {
                    "Nothing to redo."
                } else {
                    "Nothing to undo."
                })
            }
            // Home and search do without, rather than complain at every letter.
            Tag::Stopped(_) | Tag::StoppedText(..) => {}
            Tag::Found(asked) => {
                if let Some(bar) = &mut self.bar {
                    bar.found(asked, Vec::new());
                }
            }
            Tag::Free(_) => {
                self.free.fail();
                self.room.fail(error.message);
            }
            Tag::Got(book) => {
                self.free.coming.retain(|one| *one != book);
                self.room.fail(error.message);
            }
            Tag::Items => {
                self.shelf.loaded = true;
                self.room.fail(error.message);
            }
            Tag::MarkMade(id) => {
                self.room.fail(error.message);
                self.room
                    .ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id}));
            }
            _ => self.room.fail(error.message),
        }
    }

    fn reader(&mut self, id: &str, with: impl FnOnce(&mut Reader, &mut Room)) {
        if let Screen::Reader(reader) = &mut self.screen
            && reader.item.id == id
        {
            with(reader, &mut self.room);
        }
    }

    /// Reads an open item's words or marks again.
    fn again(&mut self, id: &str) {
        self.reader(id, |_, room| {
            room.ask(Tag::Marks(id.into()), "mark.list", json!({"id": id}))
        });
        if let Some(writer) = find_writer(&mut self.screen, &mut self.closing, id) {
            writer.reload(&mut self.room);
            writer.ask_marks(&mut self.room);
        }
        self.stale = Some(self.room.now);
    }

    /// Whether the page being written has these words already, or is about to hear so.
    fn knows(&self, detail: &Value) -> bool {
        match (&self.screen, detail.get("version").and_then(Value::as_i64)) {
            (Screen::Writer(writer), Some(version)) => writer.knows(version),
            _ => false,
        }
    }

    /// Everything a page can link to.
    fn page_rows(&self) -> Vec<Row> {
        let here = match &self.screen {
            Screen::Writer(writer) => writer.item.id.as_str(),
            _ => "",
        };
        let new = Row {
            key: None,
            words: "A new page".into(),
            note: String::new(),
            act: Act::NewSub(String::new()),
            on: false,
        };
        let items = self.shelf.items.iter().filter(|item| item.id != here);
        std::iter::once(new)
            .chain(items.map(|item| {
                Row {
                    key: None,
                    words: item.title.clone(),
                    note: item
                        .author
                        .clone()
                        .unwrap_or_else(|| sheet::kind_name(item).into()),
                    act: Act::PutPage(item.id.clone(), item.title.clone()),
                    on: false,
                }
            }))
            .collect()
    }

    fn news(&mut self, news: &News) {
        let open = match &self.screen {
            Screen::Reader(reader) => Some(reader.item.id.clone()),
            Screen::Writer(writer) => Some(writer.item.id.clone()),
            _ => None,
        };
        let here = news.item.is_some() && news.item == open;
        match news.what.as_str() {
            "import.progress" => {
                if self.room.calls.waiting(Lane::Slow) > 0 {
                    let part = |name| news.detail.get(name).and_then(Value::as_u64).unwrap_or(0);
                    // One of one is no news.
                    let far = match (part("done"), part("of")) {
                        (done, of) if of > 1 => format!(" {}%", (done * 100 / of).min(100)),
                        _ => String::new(),
                    };
                    let words = match news.detail.get("doing").and_then(Value::as_str) {
                        Some("model") => "Fetching what reads scanned pages, this once…",
                        Some("pages") => "Reading the scanned pages…",
                        Some("fetching") => {
                            let name = news.detail.get("name").and_then(Value::as_str);
                            let name = text::cut(name.unwrap_or_default(), 40);
                            let size = crate::room::size(part("done"));
                            self.room.say(format!("Fetching “{name}”… {size}"));
                            return;
                        }
                        _ => "Adding…",
                    };
                    self.room.say(format!("{words}{far}"));
                }
                return;
            }
            // My own saves come back as news too, and are known by their version.
            "text.changed" if here && self.knows(&news.detail) => {}
            // News was lost, so anything may have happened. What is open is read again as well.
            "missed" => self.again(&open.unwrap_or_default()),
            "text.changed" | "file.reloaded" if here => {
                if news.what == "file.reloaded" {
                    self.room
                        .say("This changed outside Luce, and was read again.");
                }
                self.again(&open.unwrap_or_default());
            }
            what if what.starts_with("mark.") && here => {
                let id = open.unwrap_or_default();
                self.room
                    .ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id}));
            }
            "settings.changed" => {
                if let Some(theirs) = news.detail.get("terminal") {
                    let theirs = Kept::from(theirs);
                    if theirs != self.kept {
                        theirs.put(&mut self.room, &mut self.shelf);
                        if let Some(dark) = theirs.dark {
                            self.theme = Theme::of(dark);
                        }
                        self.kept = theirs;
                    }
                }
                return;
            }
            "item.trashed" | "item.gone" if here => {
                self.leave_to(Screen::Library);
                self.room.say("What you had open was deleted.");
            }
            _ => {}
        }
        // Many at once, as an import of a folder makes, are one reading of the list.
        self.stale
            .get_or_insert(self.room.now + Duration::from_millis(150));
    }

    // Time

    pub fn tick(&mut self, now: Instant, wall: i64) {
        self.room.now = now;
        self.room.wall = wall;
        let hovered = self.mouse.is_some_and(|(_, y)| y + 2 == self.size.1);
        if self
            .room
            .toast
            .as_ref()
            .is_some_and(|toast| toast.until <= now)
            && !hovered
        {
            self.room.toast = None;
        }
        match &mut self.screen {
            Screen::Reader(reader) => reader.tick(&mut self.room),
            Screen::Writer(writer) => writer.tick(&mut self.room),
            _ => {}
        }
        for writer in &mut self.closing {
            writer.tick(&mut self.room);
        }
        self.closing.retain(|writer| writer.unsaved());
        // Read again only where it is seen. Coming back to the library asks for it.
        if self.stale.is_some_and(|at| at <= now)
            && matches!(self.screen, Screen::Home | Screen::Library)
        {
            self.stale = None;
            self.shelf.refresh(&mut self.room);
        }
        if let Some(until) = self.quitting {
            if !self.unsaved() && self.room.calls.waiting(Lane::Main) == 0 {
                self.done = true;
            } else if until <= now {
                if self.unsaved() {
                    self.room.sheet = Some(Sheet::Ask {
                        title: "Your last words aren’t saved".into(),
                        words: "Luce isn’t answering. Quitting now would lose what you typed since the last save.".into(),
                        choices: vec![("Stay".into(), Act::Close), ("Quit anyway".into(), Act::Quit)],
                        at: 0,
                    });
                } else {
                    self.done = true;
                }
                self.quitting = Some(now + Duration::from_secs(3600));
            }
        }
    }

    /// When something is next due, if nothing happens first.
    pub fn next_wake(&self) -> Option<Instant> {
        let screen = match &self.screen {
            Screen::Reader(reader) => reader.next_wake(),
            Screen::Writer(writer) => writer.next_wake(),
            _ => None,
        };
        let closing = self
            .closing
            .iter()
            .filter_map(|writer| writer.next_wake())
            .min();
        let moon = self
            .moving
            .then(|| self.room.now + Duration::from_millis(80));
        let stale = self
            .stale
            .filter(|_| matches!(self.screen, Screen::Home | Screen::Library));
        let look = match &self.room.sheet {
            Some(Sheet::Files(files)) if files.resting() => {
                Some(self.room.now + Duration::from_millis(files::REST as u64))
            }
            _ => None,
        };
        [
            look,
            screen,
            closing,
            moon,
            stale,
            self.room.toast.as_ref().map(|toast| toast.until),
            self.quitting,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    // Drawing

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        self.size = (area.width, area.height);
        let ms = (self.room.now - self.began).as_millis();
        let mut stage = Stage {
            buf: frame.buffer_mut(),
            theme: self.theme,
            mouse: self.mouse,
            hots: Vec::new(),
            pictures: Vec::new(),
            over: Vec::new(),
            caret: None,
        };
        stage.fill(area, self.theme.paper);
        self.moving = false;
        if area.width < LEAST_SIZE.0 || area.height < LEAST_SIZE.1 {
            let y = area.height.saturating_sub(3) / 2;
            stage.text_middle(
                area,
                y,
                "Luce needs a little more room.",
                strong(self.theme.ink),
            );
            let words = format!(
                "{} by {} at least. This is {} by {}.",
                LEAST_SIZE.0, LEAST_SIZE.1, area.width, area.height
            );
            stage.text_middle(area, y + 2, &words, ink(self.theme.soft));
            self.hots.clear();
            return;
        }
        match &mut self.screen {
            Screen::Home => {
                self.moving = !self.shelf.loaded;
                self.shelf.draw_home(&mut stage, &self.room, ms);
            }
            Screen::Library | Screen::Trash => {
                let in_trash = matches!(self.screen, Screen::Trash);
                self.moving = if in_trash {
                    !self.shelf.trash_loaded
                } else {
                    !self.shelf.loaded
                };
                self.shelf
                    .draw_library(&mut stage, &self.room, in_trash, ms);
            }
            Screen::Free => self.free.draw(&mut stage, &self.room, ms),
            Screen::Reader(reader) => {
                reader.draw(&mut stage, &mut self.room, &self.pictures, ms);
                self.moving = reader.waiting();
            }
            Screen::Writer(writer) => {
                writer.draw(&mut stage, &self.room, &self.pictures, ms);
                self.moving = writer.waiting();
            }
        }
        if let Some(bar) = &mut self.bar {
            bar.draw(&mut stage, &self.shelf.items);
        }
        if let Some(sheet) = &mut self.room.sheet {
            sheet.draw(&mut stage, self.room.wall);
        }
        if let Some(toast) = &self.room.toast {
            let words = text::cut(&toast.words, area.width.saturating_sub(24));
            let mut parts = vec![(words.as_str(), None)];
            if let Some((name, act)) = &toast.act {
                parts.push((name, Some(act.clone())));
            }
            let wide = Stage::tray_width(&parts);
            let (x, y) = ((area.width - wide) / 2, area.bottom() - 2);
            stage.tray(x, y, &parts);
            let color = if toast.bad {
                self.theme.danger
            } else {
                self.theme.ink
            };
            stage
                .buf
                .set_style(rect(x + 1, y, text::width(&words) + 2, 1), ink(color));
            if toast.act.is_some() {
                let from = x + 1 + text::width(&words) + 2;
                stage.buf.set_style(
                    rect(from, y, x + wide - 1 - from, 1),
                    ink(self.theme.accent),
                );
            }
        }
        self.pictures.draw(&mut stage, &mut self.room.calls);
        let caret = stage.caret;
        self.hots = stage.hots;
        if !self.truecolor {
            to_256(frame.buffer_mut());
        }
        if let Some(caret) = caret {
            frame.set_cursor_position(caret);
        }
    }

    pub fn is_kitty(&self) -> bool {
        self.pictures.is_kitty()
    }
}

/// A page just begun and left without a word isn't kept.
fn drop_blank(fresh: &mut Option<String>, writer: &Writer, room: &mut Room) {
    if fresh.take_if(|id| *id == writer.item.id).is_some() && writer.blank() {
        room.ask(Tag::Quiet, "item.delete", json!({"id": writer.item.id}));
    }
}

fn find_writer<'a>(
    screen: &'a mut Screen,
    closing: &'a mut [Writer],
    id: &str,
) -> Option<&'a mut Writer> {
    if let Screen::Writer(writer) = screen
        && writer.item.id == id
    {
        return Some(writer);
    }
    closing.iter_mut().find(|writer| writer.item.id == id)
}

/// A page needs no title. It is listed as one without.
fn titled(mut item: Item) -> Item {
    if item.title.trim().is_empty() {
        item.title = writer::UNTITLED.into();
    }
    item
}

fn read<T: DeserializeOwned>(answer: Value, room: &mut Room) -> Option<T> {
    serde_json::from_value(answer)
        .map_err(|error| room.fail(format!("Luce answered oddly: {error}")))
        .ok()
}

/// A path as the engine needs it: from the root, as it may run somewhere else.
pub fn whole_path(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => files::home().join(rest),
        None => std::path::absolute(path).unwrap_or_else(|_| path.into()),
    }
}

/// What was dropped or pasted, when it is files or links and nothing else. Terminals quote a
/// dropped path in their own ways: `'/a b'`, `/a\ b`, `file:///a%20b`.
pub fn dropped(words: &str) -> Option<Vec<String>> {
    let words = words.trim();
    if writer::is_url(words) {
        return Some(vec![words.into()]);
    }
    let mut out: Vec<String> = Vec::new();
    let mut now = String::new();
    let mut quote = None;
    let mut letters = words.chars();
    while let Some(c) = letters.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\'' | '"', None) => quote = Some(c),
            ('\\', None) if !cfg!(windows) => now.extend(letters.next()),
            (c, None) if c.is_whitespace() => {
                if !now.is_empty() {
                    out.push(std::mem::take(&mut now));
                }
            }
            (c, _) => now.push(c),
        }
    }
    if !now.is_empty() {
        out.push(now);
    }
    let is_path = |path: &str| {
        path.starts_with('/') || path.starts_with("~/") || path.get(1..3) == Some(":\\")
    };
    for one in &mut out {
        if let Some(path) = one.strip_prefix("file://") {
            *one = unescape(path);
        }
    }
    // A path with bare spaces in it, pasted as it is.
    if is_path(words)
        && !out.iter().all(|one| is_path(one) || writer::is_url(one))
        && !words.contains('\n')
    {
        return Some(vec![words.into()]);
    }
    (!out.is_empty()
        && out
            .iter()
            .all(|one| (is_path(one) && one.len() > 2) || writer::is_url(one)))
    .then_some(out)
}

/// `%20` and the like.
pub fn unescape(path: &str) -> String {
    let bytes = path.as_bytes();
    let digit = |at: usize| {
        bytes
            .get(at)
            .and_then(|byte| char::from(*byte).to_digit(16))
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match (bytes[at], digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::dropped;

    #[test]
    fn dropped_files_are_known_however_quoted() {
        let one = |words| dropped(words).map(|all| all.join("|"));
        assert_eq!(one("/books/a\\ b.epub "), Some("/books/a b.epub".into()));
        assert_eq!(
            one("'/books/a b.epub' '/c.pdf'"),
            Some("/books/a b.epub|/c.pdf".into())
        );
        assert_eq!(
            one("file:///books/a%20b.epub"),
            Some("/books/a b.epub".into())
        );
        assert_eq!(one("/books/a b.epub"), Some("/books/a b.epub".into()));
        assert_eq!(
            one("https://example.org/essay"),
            Some("https://example.org/essay".into())
        );
        assert_eq!(one("just some words"), None);
        assert_eq!(one("/"), None);
        assert_eq!(one(""), None);
    }
}
