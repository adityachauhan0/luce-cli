//! What opens over a screen: a question, a box to type in, a list to pick from, the keys. One at
//! a time, closed by Escape or a click outside.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use luce_api::{Item, ItemKind, Spot};
use ratatui::layout::Rect;

use crate::field::Field;
use crate::files::{Files, Use};
use crate::keys::{self, Act, On};
use crate::room::ago;
use crate::stage::{Stage, ink, middle, rect, strong};
use crate::text;

#[derive(Clone)]
pub struct Row {
    /// Picks it at once, in a list with letters.
    pub key: Option<char>,
    pub words: String,
    pub note: String,
    pub act: Act,
    /// The one that is so now.
    pub on: bool,
}

pub struct Pick {
    pub title: String,
    pub rows: Vec<Row>,
    pub at: usize,
    pub top: usize,
    pub filter: Field,
    /// Its rows have letters, so typing picks rather than filters.
    pub letters: bool,
    /// Opens here rather than in the middle.
    pub by: Option<(u16, u16)>,
}

/// What typed words are for.
#[derive(Debug, Clone, PartialEq)]
pub enum To {
    Rename(String),
    Author(String),
    Tags(String),
    NewFolder,
    /// A new folder for this item.
    NewFolderFor(String),
    MoveFolder(String),
    /// A note on a highlight that is there.
    Note {
        item: String,
        mark: String,
    },
    /// A note on words not highlighted yet.
    NewNote {
        item: String,
        start: Spot,
        end: Spot,
    },
    Link,
    /// The address of a block of this kind.
    Address(&'static str),
    /// Where to put a copy of this file of the page.
    SaveFile(String),
}

pub struct Export {
    pub item: Item,
    pub format: usize,
    pub marks: bool,
    pub to: Field,
    /// The line the keys are on.
    pub on: usize,
}

pub const FORMATS: [(&str, &str, &str); 4] = [
    ("markdown", "Markdown", "md"),
    ("html", "HTML", "html"),
    ("text", "Plain text", "txt"),
    ("original", "The original file", ""),
];

pub enum Sheet {
    Keys {
        on: On,
        top: usize,
    },
    Ask {
        title: String,
        words: String,
        choices: Vec<(String, Act)>,
        at: usize,
    },
    Write {
        title: String,
        hint: String,
        field: Field,
        to: To,
        tall: bool,
    },
    Pick(Pick),
    Files(Box<Files>),
    Export(Box<Export>),
    Details(Box<Item>),
}

/// What a key or a click did to a sheet.
pub enum Did {
    Nothing,
    Close,
    /// Close, then do this.
    Act(Act),
    Wrote(To, String),
    /// These files, by path or address, for this.
    Files(Use, Vec<String>),
    /// Write it to a file, or copy it.
    Export {
        item: String,
        format: &'static str,
        marks: bool,
        to: Option<String>,
    },
}

impl Pick {
    pub fn sheet(title: &str, rows: Vec<Row>) -> Sheet {
        let at = rows.iter().position(|row| row.on).unwrap_or(0);
        Sheet::Pick(Self {
            title: title.into(),
            rows,
            at,
            top: 0,
            filter: Field::default(),
            letters: false,
            by: None,
        })
    }

    fn shown(&self) -> Vec<Row> {
        let want = self.filter.text.trim().to_lowercase();
        if want.is_empty() {
            return self.rows.clone();
        }
        let mut shown: Vec<Row> = self
            .rows
            .iter()
            .filter(|row| !matches!(row.act, Act::NewSub(_)))
            .filter(|row| row.words.to_lowercase().contains(&want))
            .cloned()
            .collect();
        // What isn't there can be made, by the name just typed.
        if let Some(new) = self
            .rows
            .iter()
            .find(|row| matches!(row.act, Act::NewSub(_)))
        {
            let name = self.filter.text.trim();
            shown.push(Row {
                words: format!("New page “{name}”"),
                act: Act::NewSub(name.into()),
                ..new.clone()
            });
        }
        shown
    }
}

impl Sheet {
    pub fn key(&mut self, key: KeyEvent) -> Did {
        if key.code == KeyCode::Esc {
            return Did::Close;
        }
        match self {
            Self::Keys { top, .. } => {
                match key.code {
                    KeyCode::Down | KeyCode::Char('j') => *top += 1,
                    KeyCode::Up | KeyCode::Char('k') => *top = top.saturating_sub(1),
                    KeyCode::PageDown | KeyCode::Char(' ') => *top += 10,
                    KeyCode::PageUp => *top = top.saturating_sub(10),
                    _ => return Did::Close,
                }
                Did::Nothing
            }
            Self::Ask { choices, at, .. } => {
                match key.code {
                    KeyCode::Left | KeyCode::Up | KeyCode::BackTab => {
                        *at = at.checked_sub(1).unwrap_or(choices.len() - 1)
                    }
                    KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                        *at = (*at + 1) % choices.len()
                    }
                    KeyCode::Enter => return Did::Act(choices[*at].1.clone()),
                    KeyCode::Char(c) => {
                        let same =
                            |name: &str| name.to_lowercase().starts_with(c.to_ascii_lowercase());
                        if let Some((_, act)) = choices.iter().find(|(name, _)| same(name)) {
                            return Did::Act(act.clone());
                        }
                    }
                    _ => {}
                }
                Did::Nothing
            }
            Self::Write {
                field, to, tall, ..
            } => {
                if key.code == KeyCode::Enter {
                    if *tall
                        && key.modifiers.intersects(
                            KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                        )
                    {
                        field.put("\n");
                        return Did::Nothing;
                    }
                    return Did::Wrote(to.clone(), field.text.clone());
                }
                field.key(key);
                Did::Nothing
            }
            Self::Pick(pick) => {
                let count = pick.shown().len();
                match key.code {
                    KeyCode::Up => {
                        pick.at = pick.at.checked_sub(1).unwrap_or(count.saturating_sub(1))
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        pick.at = if pick.at + 1 < count { pick.at + 1 } else { 0 }
                    }
                    KeyCode::Home => pick.at = 0,
                    KeyCode::End => pick.at = count.saturating_sub(1),
                    KeyCode::PageUp => pick.at = pick.at.saturating_sub(8),
                    KeyCode::PageDown => pick.at = (pick.at + 8).min(count.saturating_sub(1)),
                    KeyCode::Enter => {
                        return pick
                            .shown()
                            .get(pick.at)
                            .map_or(Did::Nothing, |row| Did::Act(row.act.clone()));
                    }
                    KeyCode::Char(c) if pick.letters => {
                        let c = c.to_ascii_lowercase();
                        let row = pick.rows.iter().find(|row| row.key == Some(c));
                        return row.map_or(Did::Nothing, |row| Did::Act(row.act.clone()));
                    }
                    _ if pick.letters => {}
                    _ => {
                        let before = pick.filter.text.clone();
                        pick.filter.key(key);
                        if pick.filter.text != before {
                            pick.at = 0;
                        }
                    }
                }
                Did::Nothing
            }
            Self::Files(files) => files.key(key),
            Self::Export(export) => export.key(key),
            Self::Details(_) => match key.code {
                KeyCode::Enter => Did::Close,
                _ => keys::find(On::Library, key)
                    .filter(|act| {
                        matches!(
                            act,
                            Act::Rename
                                | Act::Author
                                | Act::Tags
                                | Act::Move
                                | Act::Export
                                | Act::Delete
                                | Act::Finished
                        )
                    })
                    .map_or(Did::Nothing, Did::Act),
            },
        }
    }

    pub fn paste(&mut self, words: &str) -> Did {
        match self {
            Self::Files(files) => return files.paste(words),
            Self::Write {
                field, tall: true, ..
            } => field.put(&words.replace("\r\n", "\n").replace('\r', "\n")),
            Self::Write { field, .. } => field.paste(words),
            Self::Pick(pick) if !pick.letters => pick.filter.paste(words),
            Self::Export(export) if export.on == 2 => export.to.paste(words),
            _ => {}
        }
        Did::Nothing
    }

    pub fn scroll(&mut self, down: bool) {
        let step = |at: usize| if down { at + 3 } else { at.saturating_sub(3) };
        match self {
            Self::Keys { top, .. } => *top = step(*top),
            Self::Files(files) => files.scroll(down),
            Self::Pick(pick) => pick.at = step(pick.at).min(pick.shown().len().saturating_sub(1)),
            _ => {}
        }
    }

    /// The nth thing in it was clicked.
    pub fn row(&mut self, at: usize) -> Did {
        match self {
            Self::Ask { choices, .. } => choices
                .get(at)
                .map_or(Did::Nothing, |(_, act)| Did::Act(act.clone())),
            Self::Pick(pick) => pick
                .shown()
                .get(at)
                .map_or(Did::Nothing, |row| Did::Act(row.act.clone())),
            Self::Write { field, to, .. } => Did::Wrote(to.clone(), field.text.clone()),
            Self::Files(files) => files.row(at),
            Self::Export(export) => export.row(at),
            _ => Did::Close,
        }
    }

    pub fn draw(&mut self, stage: &mut Stage, wall: i64) {
        let theme = stage.theme;
        let area = stage.area();
        // Under everything the sheet puts there: a click outside closes it.
        stage.hots.clear();
        stage.hot(area, Act::Close);
        stage.caret = None;
        match self {
            Self::Keys { on, top } => draw_keys(stage, *on, top),
            Self::Ask {
                title,
                words,
                choices,
                at,
            } => {
                let width = 58.min(area.width - 4);
                let lines = text::wrap(words, width - 4, width - 4).len() as u16;
                let inside = stage.sheet(middle(area, width, lines + 7));
                stage.hot(inside, Act::Row(usize::MAX));
                stage.text(inside.x, inside.y, title, strong(theme.ink), inside.width);
                stage.paragraph(
                    rect(inside.x, inside.y + 2, inside.width, lines),
                    words,
                    ink(theme.soft),
                );
                let y = inside.bottom() - 1;
                let mut x = inside.x;
                for (nth, (name, _)) in choices.iter().enumerate() {
                    x = button(stage, x, y, name, nth == *at, Act::Row(nth)) + 1;
                }
            }
            Self::Write {
                title,
                hint,
                field,
                tall,
                ..
            } => {
                let width = 64.min(area.width - 4);
                let rows = if *tall { 6 } else { 1 };
                let inside = stage.sheet(middle(area, width, rows + 7));
                stage.hot(inside, Act::Row(usize::MAX));
                stage.text(inside.x, inside.y, title, strong(theme.ink), inside.width);
                let well = rect(inside.x, inside.y + 2, inside.width, rows);
                stage.well(well);
                let within = rect(well.x + 1, well.y, well.width - 2, well.height);
                if *tall {
                    field.draw_tall(stage, within, "Write a note")
                } else {
                    field.draw(stage, within, "")
                }
                stage.text(
                    inside.x,
                    inside.bottom() - 1,
                    hint,
                    ink(theme.faint),
                    inside.width - 10,
                );
                let name = "Save";
                button(
                    stage,
                    inside.right() - text::width(name) - 2,
                    inside.bottom() - 1,
                    name,
                    true,
                    Act::Row(0),
                );
            }
            Self::Pick(pick) => pick.draw(stage),
            Self::Files(files) => files.draw(stage, wall),
            Self::Export(export) => export.draw(stage),
            Self::Details(item) => draw_details(stage, item, wall),
        }
    }
}

/// A button. The main one, or the one the keys are on, is lit.
pub fn button(stage: &mut Stage, x: u16, y: u16, name: &str, lit: bool, act: Act) -> u16 {
    let theme = stage.theme;
    let area = rect(x, y, text::width(name) + 2, 1);
    let over = stage.hot(area, act);
    let (back, front) = if lit {
        (theme.accent, theme.accent_ink)
    } else if over {
        (theme.press, theme.ink)
    } else {
        (theme.hover, theme.ink)
    };
    stage.fill(area, back);
    stage.text(x + 1, y, name, ink(front), area.width);
    area.right()
}

/// The row a list is on: pressed in, never coloured.
pub fn row_back(stage: &mut Stage, area: Rect, at: bool, act: Act) {
    let theme = stage.theme;
    let over = stage.hot(area, act);
    if at {
        stage.fill(area, theme.press);
    } else if over {
        stage.fill(area, theme.hover);
    }
}

/// Moves a list so the row it is on can be seen.
pub fn follow(top: &mut usize, at: usize, rows: usize, count: usize) {
    if at < *top {
        *top = at;
    }
    if at >= *top + rows {
        *top = at + 1 - rows;
    }
    *top = (*top).min(count.saturating_sub(rows));
}

impl Pick {
    fn draw(&mut self, stage: &mut Stage) {
        let theme = stage.theme;
        let area = stage.area();
        let count = self.shown().len();
        self.at = self.at.min(count.saturating_sub(1));
        let want = self
            .rows
            .iter()
            .map(|row| text::width(&row.words) + text::width(&row.note) + 6)
            .max()
            .unwrap_or(0);
        let width = want
            .max(text::width(&self.title) + 4)
            // Room for the name of a page that isn't there yet.
            .max(
                if self
                    .rows
                    .iter()
                    .any(|row| matches!(row.act, Act::NewSub(_)))
                {
                    48
                } else {
                    28
                },
            )
            .min(64)
            .min(area.width - 4)
            + 4;
        let head = 2;
        let height = (self.rows.len() as u16)
            .clamp(1, 24)
            .min(area.height.saturating_sub(4 + head))
            + 2
            + head;
        let place = match self.by {
            Some((x, y)) => {
                let x = x.min(area.right().saturating_sub(width));
                let y = if y + 1 + height <= area.bottom() {
                    y + 1
                } else {
                    y.saturating_sub(height)
                };
                rect(x, y, width, height)
            }
            None => middle(area, width, height),
        };
        let inside = stage.sheet(place);
        stage.hot(inside, Act::Row(usize::MAX));
        if self.filter.text.is_empty() {
            stage.text(
                inside.x + 1,
                inside.y,
                &self.title,
                strong(theme.ink),
                inside.width,
            );
            stage.caret = None;
        } else {
            self.filter
                .draw(stage, rect(inside.x + 1, inside.y, inside.width - 1, 1), "");
        }
        let rows = usize::from(inside.height - head);
        follow(&mut self.top, self.at, rows, count);
        if count == 0 {
            stage.text(
                inside.x + 1,
                inside.y + head,
                "Nothing by that name.",
                ink(theme.soft),
                inside.width,
            );
        }
        // More above or below than there is room for.
        for (more, y, sign) in [
            (self.top > 0, inside.y + head - 1, "↑"),
            (self.top + rows < count, inside.bottom(), "↓"),
        ] {
            if more {
                let style = ink(theme.faint).bg(if sign == "↑" {
                    theme.raised
                } else {
                    theme.paper
                });
                stage.text(inside.right() - 1, y, sign, style, 1);
            }
        }
        for (nth, row) in self
            .shown()
            .into_iter()
            .enumerate()
            .skip(self.top)
            .take(rows)
        {
            let y = inside.y + head + (nth - self.top) as u16;
            let area = rect(inside.x, y, inside.width, 1);
            row_back(stage, area, nth == self.at, Act::Row(nth));
            if let Some(key) = row.key {
                let key = key.to_uppercase().to_string();
                stage.text(area.x + 1, y, &key, ink(theme.soft), 1);
                if row.on {
                    let x = area.x + 4 + text::width(&row.words);
                    stage.text(x, y, "✓", ink(theme.accent), 1);
                }
            } else if row.on {
                stage.text(area.x + 1, y, "✓", ink(theme.accent), 1);
            }
            let note = text::width(&row.note);
            stage.text(
                area.x + 3,
                y,
                &row.words,
                ink(theme.ink),
                area.width.saturating_sub(note + 5),
            );
            stage.text_right(area.right() - 1, y, &row.note, ink(theme.faint), note);
        }
    }
}

impl Export {
    fn key(&mut self, key: KeyEvent) -> Did {
        match key.code {
            KeyCode::Up | KeyCode::BackTab => self.on = self.on.checked_sub(1).unwrap_or(4),
            KeyCode::Down | KeyCode::Tab => self.on = (self.on + 1) % 5,
            KeyCode::Enter => return self.done(self.on == 4),
            KeyCode::Left if self.on == 0 => {
                self.set((self.format + FORMATS.len() - 1) % FORMATS.len())
            }
            KeyCode::Right if self.on == 0 => self.set((self.format + 1) % FORMATS.len()),
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.on == 1 => {
                self.marks = !self.marks
            }
            _ if self.on == 2 => drop(self.to.key(key)),
            _ => {}
        }
        Did::Nothing
    }

    fn row(&mut self, at: usize) -> Did {
        match at {
            0..4 => self.set(at),
            10 => self.marks = !self.marks,
            11 => self.on = 2,
            12 => return self.done(false),
            13 => return self.done(true),
            _ => {}
        }
        Did::Nothing
    }

    fn done(&self, copy: bool) -> Did {
        let to = self.to.text.trim();
        if !copy && to.is_empty() {
            return Did::Nothing;
        }
        Did::Export {
            item: self.item.id.clone(),
            format: FORMATS[self.format].0,
            marks: self.marks,
            to: (!copy).then(|| to.to_string()),
        }
    }

    pub fn set(&mut self, format: usize) {
        self.format = format;
        let end = match FORMATS[format].2 {
            "" => self.item.format.clone().unwrap_or_default(),
            end => end.into(),
        };
        let stem = match self.to.text.rsplit_once('.') {
            Some((stem, end)) if !end.contains('/') => stem.to_string(),
            _ => self.to.text.clone(),
        };
        self.to.text = format!("{stem}.{end}");
        self.to.at = self.to.text.len();
        self.to.all = false;
    }

    fn draw(&mut self, stage: &mut Stage) {
        let theme = stage.theme;
        let inside = stage.sheet(middle(stage.area(), 66, 13));
        stage.hot(inside, Act::Row(usize::MAX));
        let title = format!("Export “{}”", self.item.title);
        stage.text(inside.x, inside.y, &title, strong(theme.ink), inside.width);
        let label = |on: bool| if on { ink(theme.ink) } else { ink(theme.soft) };
        let mut x = inside.x;
        let y = inside.y + 2;
        for (nth, (_, name, _)) in FORMATS.iter().enumerate() {
            let area = rect(x, y, text::width(name) + 2, 1);
            if area.right() > inside.right() {
                break;
            }
            let over = stage.hot(area, Act::Row(nth));
            if nth == self.format {
                stage.fill(
                    area,
                    if self.on == 0 {
                        theme.accent
                    } else {
                        theme.press
                    },
                );
            } else if over {
                stage.fill(area, theme.hover);
            }
            let lit = nth == self.format && self.on == 0;
            stage.text(
                x + 1,
                y,
                name,
                ink(if lit { theme.accent_ink } else { theme.ink }),
                area.width,
            );
            x = area.right();
        }
        let y = y + 2;
        let area = rect(inside.x, y, inside.width, 1);
        row_back(stage, area, self.on == 1, Act::Row(10));
        let sign = if self.marks { "▣" } else { "▢" };
        stage.text(
            inside.x + 1,
            y,
            sign,
            ink(if self.marks {
                theme.accent
            } else {
                theme.faint
            }),
            2,
        );
        stage.text(
            inside.x + 3,
            y,
            "With highlights and notes",
            label(self.on == 1),
            inside.width,
        );
        let y = y + 2;
        stage.text(inside.x, y, "To", label(self.on == 2), 3);
        let well = rect(inside.x + 3, y, inside.width - 3, 1);
        stage.well(well);
        stage.hot(well, Act::Row(11));
        self.to.draw(
            stage,
            rect(well.x + 1, y, well.width - 2, 1),
            "Where to save it",
        );
        if self.on != 2 {
            stage.caret = None;
        }
        let y = inside.bottom() - 1;
        let x = button(
            stage,
            inside.x,
            y,
            "Save the file",
            self.on != 4,
            Act::Row(12),
        );
        button(
            stage,
            x + 1,
            y,
            "Copy it instead",
            self.on == 4,
            Act::Row(13),
        );
    }
}

fn draw_keys(stage: &mut Stage, on: On, top: &mut usize) {
    let theme = stage.theme;
    let area = stage.area();
    let title = |on: On| match on {
        On::Any => "Anywhere",
        On::Home => "Home",
        On::Library => "Library",
        On::Trash => "Trash",
        On::Free => "Free books",
        On::Reader => "Reading",
        On::Select => "Selecting",
        On::Writer => "Writing",
        On::Words => "With words chosen",
        On::Table => "In a table",
        On::Finding => "Finding",
    };
    // The place you are in comes first, then what goes with it.
    let mut order = vec![on];
    if on == On::Reader {
        order.push(On::Select);
    }
    if on == On::Writer {
        order.extend([On::Words, On::Finding]);
    }
    order.push(On::Any);
    let mut lines: Vec<Option<(String, String)>> = Vec::new();
    for on in order {
        lines.push(Some((String::new(), title(on).into())));
        for entry in keys::TABLE
            .iter()
            .filter(|entry| entry.on == on && !entry.keys.is_empty())
        {
            let keys = entry
                .keys
                .split(' ')
                .take(2)
                .map(keys::pretty)
                .collect::<Vec<_>>()
                .join("  ");
            lines.push(Some((keys, entry.name.into())));
        }
        if on == On::Words {
            lines.push(None);
            lines.push(Some((String::new(), "As you type".into())));
            lines.extend(
                keys::WRITING
                    .iter()
                    .map(|(keys, name)| Some((keys.to_string(), name.to_string()))),
            );
        }
        lines.push(None);
    }
    lines.pop();
    let wide = 32 + 22;
    let columns = if area.width >= 2 * wide + 12 { 2 } else { 1 };
    let height = area
        .height
        .saturating_sub(2)
        .min((lines.len() as u16).div_ceil(columns) + 4);
    let inside = stage.sheet(middle(area, columns * wide + 6, height));
    stage.hot(inside, Act::Row(usize::MAX));
    let rows = usize::from(inside.height);
    let mut per = lines
        .len()
        .div_ceil(usize::from(columns))
        .max(rows.min(lines.len()));
    // No heading alone at the foot of a column.
    while per < lines.len()
        && lines[per - 1]
            .as_ref()
            .is_some_and(|(keys, _)| keys.is_empty())
    {
        lines.insert(per - 1, None);
        per = per.max(lines.len().div_ceil(usize::from(columns)));
    }
    *top = (*top).min(per.saturating_sub(rows));
    for (nth, line) in lines.iter().enumerate() {
        let (column, row) = ((nth / per) as u16, nth % per);
        let Some((keys, name)) = line else { continue };
        if row < *top || row >= *top + rows {
            continue;
        }
        let (x, y) = (
            inside.x + column * (wide + 1),
            inside.y + (row - *top) as u16,
        );
        if keys.is_empty() {
            stage.text(x, y, name, strong(theme.ink), wide);
        } else {
            stage.text(x, y, keys, ink(theme.accent), 17);
            stage.text(x + 18, y, name, ink(theme.soft), wide - 19);
        }
    }
    if per > rows {
        let word = if *top + rows < per {
            "↓ more"
        } else {
            "↑ more"
        };
        stage.text_right(
            inside.right(),
            inside.bottom() - 1,
            word,
            ink(theme.faint),
            6,
        );
    }
}

pub fn kind_name(item: &Item) -> &'static str {
    match item.kind {
        ItemKind::Book => "Book",
        ItemKind::Article => "Article",
        ItemKind::Page => "Page",
    }
}

fn draw_details(stage: &mut Stage, item: &Item, wall: i64) {
    let theme = stage.theme;
    let area = stage.area();
    let format = item
        .format
        .as_deref()
        .map(|format| format!(" · {format}"))
        .unwrap_or_default();
    let mut rows = vec![("Kind", format!("{}{format}", kind_name(item)))];
    if let Some(author) = &item.author {
        rows.push(("By", author.clone()));
    }
    rows.push((
        "Length",
        format!("{} words, {}", item.words, crate::room::minutes(item.words)),
    ));
    if item.kind != ItemKind::Page {
        let far = if item.finished {
            "Finished".into()
        } else {
            format!("{:.0}%", item.progress * 100.0)
        };
        rows.push(("Read", far));
        rows.push(("Highlights", item.marks.to_string()));
    }
    if !item.tags.is_empty() {
        rows.push(("Tags", item.tags.join(", ")));
    }
    rows.push((
        "Folder",
        if item.folder.is_empty() {
            "None".into()
        } else {
            item.folder.clone()
        },
    ));
    rows.push(("Added", ago(wall, item.added)));
    if let Some(opened) = item.opened {
        rows.push(("Opened", ago(wall, opened)));
    }
    rows.push(("File", item.path.clone()));
    let inside = stage.sheet(middle(area, 66, rows.len() as u16 + 7));
    stage.hot(inside, Act::Row(usize::MAX));
    let cover = item.kind == ItemKind::Book && inside.width >= 50;
    let left = if cover { inside.x + 14 } else { inside.x };
    if cover {
        crate::shelf::cover(
            stage,
            rect(inside.x, inside.y, 12, 9.min(inside.height)),
            item,
        );
    }
    let room = inside.right() - left;
    stage.text(left, inside.y, &item.title, strong(theme.ink), room);
    for (nth, (name, words)) in rows.iter().enumerate() {
        let y = inside.y + 2 + nth as u16;
        if y + 1 >= inside.bottom() {
            break;
        }
        stage.text(left, y, name, ink(theme.faint), 11);
        // A path says most at its end.
        let words = if text::width(words) > room - 12 && *name == "File" {
            let mut from = words.len();
            while from > 0 && text::width(&words[from..]) < room - 14 {
                from = text::before(words, from);
            }
            format!("…{}", &words[from..])
        } else {
            words.clone()
        };
        stage.text(left + 12, y, &words, ink(theme.soft), room - 12);
    }
    let y = inside.bottom() - 1;
    let mut x = left;
    for (name, act) in [
        ("r Rename", Act::Rename),
        ("m Move", Act::Move),
        ("e Export", Act::Export),
        ("x Delete", Act::Delete),
    ] {
        x = button(stage, x, y, name, false, act) + 1;
    }
}
