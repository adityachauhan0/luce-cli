//! Choosing a file: folders, typing to narrow or to give a path, the places people keep things,
//! and what a picture looks like before it is taken.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::field::Field;
use crate::keys::Act;
use crate::pictures::{Key, OUTSIDE};
use crate::room::{ago, size};
use crate::sheet::{Did, follow, row_back};
use crate::stage::{Stage, ink, middle, rect, strong};
use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Put into the page.
    Insert,
    /// In place of the picture or file the caret is on.
    Replace,
    /// Into the library.
    Add,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// Milliseconds since 1970.
    pub changed: i64,
}

pub struct Files {
    pub what: Use,
    pub folder: PathBuf,
    entries: Vec<Entry>,
    waiting: bool,
    /// Why the folder can't be shown.
    trouble: Option<String>,
    filter: Field,
    at: usize,
    top: usize,
    /// Shows everything: what is hidden, and what isn't of the kind wanted.
    hidden: bool,
    kind: &'static [&'static str],
    title: &'static str,
    places: Vec<(String, PathBuf)>,
    /// Asked for but not yet read.
    pub wants: Option<PathBuf>,
    /// The name to stand on once a folder is read: the one just come out of.
    from: Option<String>,
    /// When the row was moved to. A picture is only looked at once the keys rest.
    moved: Option<i64>,
    fresh: bool,
    /// Enter was pressed before the folder was read.
    eager: bool,
}

/// How long the keys rest before a picture is opened to be shown.
pub const REST: i64 = 120;

#[cfg(test)]
pub fn home() -> PathBuf {
    crate::tests::home()
}

#[cfg(not(test))]
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

const PICTURES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif",
];

/// How the names of what is wanted end. None at all is anything.
fn endings(kind: &str) -> &'static [&'static str] {
    match kind {
        "image" => PICTURES,
        "video" => &["mp4", "mov", "webm", "m4v", "mkv"],
        "audio" => &["mp3", "m4a", "wav", "flac", "ogg", "aac", "opus"],
        "pdf" => &["pdf"],
        "book" => &[
            "epub", "pdf", "txt", "md", "markdown", "mobi", "azw", "prc", "pdb", "azw3", "kfx",
            "kfx-zip",
        ],
        _ => &[],
    }
}

fn ends(name: &str, endings: &[&str]) -> bool {
    let end = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    endings.is_empty() || endings.contains(&end.as_str())
}

pub fn is_picture(name: &str) -> bool {
    ends(name, PICTURES)
}

/// What a folder has in it: folders, then files, by name as people sort them.
pub fn read(folder: &Path) -> Result<Vec<Entry>, String> {
    let list = std::fs::read_dir(folder).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "This terminal isn’t allowed to look in here.".to_string()
        }
        std::io::ErrorKind::NotFound => "There is no such folder.".into(),
        _ => format!("This folder can’t be read: {error}"),
    })?;
    let mut out: Vec<Entry> = list
        .flatten()
        .filter_map(|one| {
            // Through a link, to what it stands for.
            let about = std::fs::metadata(one.path()).ok()?;
            Some(Entry {
                name: one.file_name().to_string_lossy().into_owned(),
                folder: about.is_dir(),
                size: about.len(),
                changed: about
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_millis() as i64),
            })
        })
        .collect();
    out.sort_by(|one, other| {
        other
            .folder
            .cmp(&one.folder)
            .then_with(|| order(&one.name, &other.name))
    });
    Ok(out)
}

/// `page 2` before `page 10`, whatever the case.
fn order(one: &str, other: &str) -> std::cmp::Ordering {
    let parts = |name: &str| {
        let mut out: Vec<(u128, String)> = Vec::new();
        for c in name.to_lowercase().chars() {
            match (c.to_digit(10), out.last_mut()) {
                (Some(digit), Some((number, words))) if words.is_empty() => {
                    *number = number.saturating_mul(10).saturating_add(digit.into());
                }
                (Some(digit), _) => out.push((digit.into(), String::new())),
                (None, Some((0, words))) if !words.is_empty() => words.push(c),
                (None, _) => out.push((0, c.into())),
            }
        }
        out
    };
    parts(one).cmp(&parts(other)).then_with(|| one.cmp(other))
}

impl Files {
    pub fn open(what: Use, kind: &str, recent: &[PathBuf]) -> Self {
        let home = home();
        let mut places = Vec::new();
        for folder in recent {
            let name = folder.file_name().unwrap_or(folder.as_os_str());
            places.push((name.to_string_lossy().into_owned(), folder.clone()));
        }
        for name in ["Downloads", "Desktop", "Documents", "Pictures"] {
            let path = home.join(name);
            if path.is_dir() && !places.iter().any(|(_, one)| *one == path) {
                places.push((name.into(), path));
            }
        }
        places.push(("Home".into(), home.clone()));
        let folder = places[0].1.clone();
        Self {
            what,
            folder: folder.clone(),
            entries: Vec::new(),
            waiting: true,
            trouble: None,
            filter: Field::default(),
            at: 0,
            top: 0,
            hidden: false,
            kind: endings(kind),
            title: match (what, kind) {
                (Use::Add, _) => "Add a book or an article",
                (Use::Replace, _) => "Put this in its place",
                (_, "image") => "Put a picture in",
                (_, "video") => "Put a video in",
                (_, "audio") => "Put a sound in",
                (_, "pdf") => "Put a PDF in",
                _ => "Put a file in",
            },
            places,
            wants: Some(folder),
            from: None,
            moved: None,
            fresh: true,
            eager: false,
        }
    }

    pub fn put(&mut self, folder: &Path, read: Result<Vec<Entry>, String>) -> Did {
        if folder != self.folder {
            return Did::Nothing;
        }
        self.waiting = false;
        self.trouble = None;
        match read {
            Ok(entries) => self.entries = entries,
            Err(trouble) => {
                self.entries.clear();
                self.trouble = Some(trouble);
            }
        }
        self.at = self
            .from
            .take()
            .and_then(|name| self.shown().iter().position(|one| one.name == name))
            .unwrap_or(0);
        self.fresh = true;
        if std::mem::take(&mut self.eager) {
            return self.take();
        }
        Did::Nothing
    }

    fn go(&mut self, folder: PathBuf) {
        self.from = (self.folder.parent() == Some(&folder))
            .then(|| self.folder.file_name())
            .flatten()
            .map(|name| name.to_string_lossy().into_owned());
        if folder != self.folder {
            self.entries.clear();
        }
        self.folder = folder.clone();
        self.waiting = true;
        self.wants = Some(folder);
        (self.at, self.top) = (0, 0);
        self.fresh = true;
    }

    /// A path being typed, and what it leaves to narrow by.
    fn path(&self) -> Option<PathBuf> {
        let words = self.filter.text.trim();
        if let Some(rest) = words.strip_prefix("~/") {
            return Some(home().join(rest));
        }
        if words == "~" {
            return Some(home());
        }
        let path = Path::new(words);
        path.is_absolute().then(|| path.to_path_buf())
    }

    fn shown(&self) -> Vec<&Entry> {
        let want = match self.path() {
            Some(path) if !self.filter.text.ends_with(std::path::MAIN_SEPARATOR) => path
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
            Some(_) => String::new(),
            None => self.filter.text.trim().to_lowercase(),
        };
        let mut out: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|one| self.hidden || want.starts_with('.') || !one.name.starts_with('.'))
            .filter(|one| self.hidden || one.folder || ends(&one.name, self.kind))
            .filter(|one| {
                let name = one.name.to_lowercase();
                want.split_whitespace().all(|word| name.contains(word))
            })
            .collect();
        if !want.is_empty() {
            // What begins so comes first.
            out.sort_by_key(|one| !one.name.to_lowercase().starts_with(&want));
        }
        out
    }

    /// Typing a path goes along with it, folder by folder.
    fn along(&mut self) {
        (self.at, self.top) = (0, 0);
        self.fresh = true;
        let Some(path) = self.path() else { return };
        let folder = if self.filter.text.ends_with(std::path::MAIN_SEPARATOR) {
            path
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        };
        if folder != self.folder {
            self.go(folder);
        }
    }

    fn take(&mut self) -> Did {
        let words = self.filter.text.trim().to_string();
        if self.what == Use::Add && crate::writer::is_url(&words) {
            return Did::Files(self.what, vec![words]);
        }
        if self.waiting {
            self.eager = true;
            return Did::Nothing;
        }
        let entry = self.shown().get(self.at).map(|one| (*one).clone());
        let typed = self.path();
        let path = match (&entry, typed) {
            // Exactly what was typed goes before the first that is like it.
            (_, Some(path)) if path.is_file() => path,
            (Some(entry), _) => self.folder.join(&entry.name),
            (None, Some(path)) => path,
            (None, None) => return Did::Nothing,
        };
        if entry.as_ref().is_some_and(|entry| entry.folder) || path.is_dir() {
            self.filter = Field::default();
            self.go(path);
            return Did::Nothing;
        }
        Did::Files(self.what, vec![path.to_string_lossy().into_owned()])
    }

    fn up(&mut self) {
        if let Some(parent) = self.folder.parent().map(Path::to_path_buf) {
            self.filter = Field::default();
            self.go(parent);
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Did {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let count = self.shown().len();
        let page = 10;
        let was = self.at;
        match key.code {
            KeyCode::Up => self.at = self.at.checked_sub(1).unwrap_or(count.saturating_sub(1)),
            KeyCode::Down => self.at = if self.at + 1 < count { self.at + 1 } else { 0 },
            KeyCode::PageUp => self.at = self.at.saturating_sub(page),
            KeyCode::PageDown => self.at = (self.at + page).min(count.saturating_sub(1)),
            KeyCode::Enter => return self.take(),
            KeyCode::Tab | KeyCode::BackTab => {
                let now = self.places.iter().position(|(_, one)| *one == self.folder);
                let all = self.places.len();
                let next = match (now, key.code == KeyCode::Tab) {
                    (Some(now), true) => (now + 1) % all,
                    (Some(now), false) => (now + all - 1) % all,
                    (None, _) => 0,
                };
                self.place(next);
            }
            KeyCode::Char('t') if control => {
                self.hidden = !self.hidden;
                (self.at, self.top) = (0, 0);
            }
            KeyCode::Backspace | KeyCode::Left if self.filter.text.is_empty() => self.up(),
            KeyCode::Right if self.filter.text.is_empty() => {
                if self.shown().get(self.at).is_some_and(|one| one.folder) {
                    return self.take();
                }
            }
            _ => {
                let before = self.filter.text.clone();
                self.filter.key(key);
                if self.filter.text != before {
                    self.along();
                }
            }
        }
        self.fresh |= was != self.at;
        Did::Nothing
    }

    pub fn paste(&mut self, words: &str) -> Did {
        // Dropped on the window: that is the choice made.
        if let Some(files) = crate::app::dropped(words)
            && files.iter().all(|one| {
                Path::new(one).is_file() || (self.what == Use::Add && crate::writer::is_url(one))
            })
        {
            return Did::Files(self.what, files);
        }
        self.filter.paste(words);
        self.along();
        Did::Nothing
    }

    pub fn scroll(&mut self, down: bool) {
        let last = self.shown().len().saturating_sub(1);
        self.at = if down {
            (self.at + 3).min(last)
        } else {
            self.at.saturating_sub(3)
        };
        self.fresh = true;
    }

    fn place(&mut self, nth: usize) {
        if let Some((_, folder)) = self.places.get(nth).cloned() {
            self.filter = Field::default();
            self.go(folder);
        }
    }

    /// A click: on a place, on the way up, on a row. A row clicked twice is taken.
    pub fn row(&mut self, at: usize) -> Did {
        match at {
            UP => self.up(),
            HIDDEN => {
                self.hidden = !self.hidden;
                (self.at, self.top) = (0, 0);
            }
            TAKE => return self.take(),
            at if at >= PLACES => self.place(at - PLACES),
            at => {
                let folder = self.shown().get(at).is_some_and(|one| one.folder);
                if at == self.at || folder {
                    self.at = at;
                    return self.take();
                }
                self.at = at;
                self.fresh = true;
            }
        }
        Did::Nothing
    }

    /// Whether a picture waits to be looked at.
    pub fn resting(&self) -> bool {
        self.fresh || self.moved.is_some()
    }

    pub fn draw(&mut self, stage: &mut Stage, wall: i64) {
        let theme = stage.theme;
        let area = stage.area();
        if std::mem::take(&mut self.fresh) {
            self.moved = Some(wall);
        }
        let width = area.width.saturating_sub(4).min(104);
        let height = area.height.saturating_sub(2).min(30);
        let inside = stage.sheet(middle(area, width, height));
        stage.hot(inside, Act::Row(usize::MAX));
        stage.text(
            inside.x,
            inside.y,
            self.title,
            strong(theme.ink),
            inside.width,
        );
        let place = shorten(&self.folder);
        let long = text::width(&place).min(inside.width / 2);
        let spot = rect(inside.right() - long - 2, inside.y, long + 2, 1);
        if stage.hot(spot, Act::Row(UP)) {
            stage.fill(spot, theme.hover);
        }
        stage.text_right(spot.right() - 1, inside.y, &place, ink(theme.soft), long);

        let well = rect(inside.x, inside.y + 2, inside.width, 1);
        stage.well(well);
        let hint = if self.what == Use::Add {
            "Type to narrow, or a path, or a web address"
        } else {
            "Type to narrow, or a path"
        };
        self.filter
            .draw(stage, rect(well.x + 1, well.y, well.width - 2, 1), hint);

        // The places, then the list, then what the chosen one looks like.
        let rows = inside.height.saturating_sub(6);
        let y = inside.y + 4;
        let side = if inside.width >= 60 { 16 } else { 0 };
        let look = if inside.width >= 80 { 34 } else { 0 };
        if side > 0 {
            for (nth, (name, folder)) in self
                .places
                .clone()
                .iter()
                .enumerate()
                .take(usize::from(rows))
            {
                let row = rect(inside.x, y + nth as u16, side - 2, 1);
                let here = *folder == self.folder;
                row_back(stage, row, here, Act::Row(PLACES + nth));
                let color = if here { theme.ink } else { theme.soft };
                stage.text(row.x + 1, row.y, name, ink(color), row.width - 2);
            }
        }
        let list = rect(
            inside.x + side,
            y,
            inside.width - side - if look > 0 { look + 2 } else { 0 },
            rows,
        );
        let shown: Vec<Entry> = self.shown().into_iter().cloned().collect();
        self.at = self.at.min(shown.len().saturating_sub(1));
        follow(&mut self.top, self.at, usize::from(rows), shown.len());
        if shown.is_empty() {
            let words = match (&self.trouble, self.waiting) {
                (Some(trouble), _) => trouble.as_str(),
                (None, true) => "Looking…",
                _ if self.entries.is_empty() => "Nothing in here.",
                _ if self.filter.text.trim().is_empty() => {
                    "Nothing here to take. Ctrl-T shows everything."
                }
                _ => "Nothing by that name.",
            };
            stage.paragraph(
                rect(list.x + 1, list.y, list.width - 2, rows.min(4)),
                words,
                ink(theme.soft),
            );
        }
        for (nth, one) in shown
            .iter()
            .enumerate()
            .skip(self.top)
            .take(usize::from(rows))
        {
            let row = rect(list.x, y + (nth - self.top) as u16, list.width, 1);
            row_back(stage, row, nth == self.at, Act::Row(nth));
            let note = if one.folder {
                "›".into()
            } else {
                size(one.size)
            };
            let long = text::width(&note);
            let color = if one.folder { theme.ink } else { theme.soft };
            let color = if nth == self.at { theme.ink } else { color };
            stage.text(
                row.x + 1,
                row.y,
                &one.name,
                ink(color),
                row.width.saturating_sub(long + 4),
            );
            stage.text_right(row.right() - 1, row.y, &note, ink(theme.faint), long);
        }
        if look > 0
            && let Some(one) = shown.get(self.at)
        {
            let beside = rect(list.right() + 2, y, look, rows);
            self.draw_look(stage, beside, one, wall);
        }
        self.draw_foot(stage, inside);
    }

    fn draw_look(&mut self, stage: &mut Stage, area: Rect, one: &Entry, wall: i64) {
        let theme = stage.theme;
        let foot = area.bottom().saturating_sub(3);
        let rests = self.moved.is_some_and(|at| wall - at >= REST);
        if rests {
            self.moved = None;
        }
        if is_picture(&one.name) && self.moved.is_none() {
            let room = rect(area.x, area.y, area.width, area.height.saturating_sub(4));
            if room.height > 1 {
                let key = Key {
                    item: OUTSIDE.into(),
                    file: self.folder.join(&one.name).to_string_lossy().into_owned(),
                    cols: room.width,
                    rows: room.height,
                    fill: false,
                };
                let under = stage.over.len();
                stage.pictures.push((room, 0, key, under));
            }
        }
        stage.text(area.x, foot, &one.name, ink(theme.ink), area.width);
        let about = if one.folder {
            "Folder".into()
        } else {
            size(one.size)
        };
        stage.text(area.x, foot + 1, &about, ink(theme.soft), area.width);
        let when = format!("Changed {}", ago(wall, one.changed));
        stage.text(area.x, foot + 2, &when, ink(theme.faint), area.width);
    }

    fn draw_foot(&self, stage: &mut Stage, inside: Rect) {
        let theme = stage.theme;
        let y = inside.bottom() - 1;
        let hidden = if self.hidden {
            "Show less"
        } else {
            "Show everything"
        };
        let hints = [
            ("Enter", "Take it", Act::Row(TAKE)),
            ("←", "Folder above", Act::Row(UP)),
            ("Tab", "Next place", Act::Press("tab")),
            ("Ctrl-T", hidden, Act::Row(HIDDEN)),
            ("Esc", "Never mind", Act::Close),
        ];
        let mut x = inside.x;
        for (key, name, act) in hints {
            let wide = text::width(key) + text::width(name) + 1;
            if x + wide > inside.right() {
                break;
            }
            let spot = rect(x, y, wide, 1);
            if stage.hot(spot, act) {
                stage.fill(spot, theme.hover);
            }
            let to = stage.text(x, y, key, ink(theme.soft), wide);
            stage.text(to + 1, y, name, ink(theme.faint), wide);
            x += wide + 3;
        }
    }
}

const PLACES: usize = 1 << 32;
const UP: usize = usize::MAX - 1;
const HIDDEN: usize = usize::MAX - 2;
const TAKE: usize = usize::MAX - 3;

/// A path from the home folder.
pub fn shorten(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_in_the_order_people_count() {
        let mut names = ["page 10", "Page 2", "cover", "page 1", "Zed", "alpha"];
        names.sort_by(|one, other| order(one, other));
        assert_eq!(
            names,
            ["alpha", "cover", "page 1", "Page 2", "page 10", "Zed"]
        );
    }
}
