//! The command bar: go, find, do. The same bar is the search, and the find in a book.

use crossterm::event::{KeyCode, KeyEvent};
use luce_api::{Hit, Item};
use serde_json::json;

use crate::field::Field;
use crate::keys::{self, Act, On};
use crate::room::Room;
use crate::sheet::{follow, kind_name, row_back};
use crate::stage::{Stage, ink, rect};
use crate::text;
use crate::worker::{Lane, Tag};

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    /// Commands, titles and words.
    All,
    /// Titles and words.
    Words,
    /// Words in one item.
    Here(String),
}

pub struct Bar {
    pub scope: Scope,
    pub field: Field,
    pub at: usize,
    top: usize,
    on: On,
    /// Which search the hits are for, so a late answer to an old one is let go.
    asked: u64,
    pub hits: Vec<Hit>,
    pub hits_for: String,
    waiting: bool,
}

struct Row {
    group: &'static str,
    words: String,
    note: String,
    act: Act,
    /// A writer's words, with the match between U+0002 and U+0003.
    said: bool,
}

pub enum Did {
    Nothing,
    Close,
    Act(Act),
}

impl Bar {
    pub fn new(scope: Scope, on: On) -> Self {
        Self {
            scope,
            field: Field::default(),
            at: 0,
            top: 0,
            on,
            asked: 0,
            hits: Vec::new(),
            hits_for: String::new(),
            waiting: false,
        }
    }

    pub fn key(&mut self, key: KeyEvent, room: &mut Room, items: &[Item]) -> Did {
        let rows = self.rows(items);
        match key.code {
            KeyCode::Esc => return Did::Close,
            KeyCode::Up => {
                self.at = self
                    .at
                    .checked_sub(1)
                    .unwrap_or(rows.len().saturating_sub(1))
            }
            KeyCode::Down | KeyCode::Tab => {
                self.at = if self.at + 1 < rows.len() {
                    self.at + 1
                } else {
                    0
                }
            }
            KeyCode::PageUp => self.at = self.at.saturating_sub(8),
            KeyCode::PageDown => self.at = (self.at + 8).min(rows.len().saturating_sub(1)),
            KeyCode::Enter => {
                return rows
                    .into_iter()
                    .nth(self.at)
                    .map_or(Did::Nothing, |row| Did::Act(row.act));
            }
            _ => {
                let before = self.field.text.clone();
                self.field.key(key);
                if before != self.field.text {
                    self.typed(room);
                }
            }
        }
        Did::Nothing
    }

    pub fn paste(&mut self, words: &str, room: &mut Room) {
        self.field.paste(words);
        self.typed(room);
    }

    pub fn row(&self, at: usize, items: &[Item]) -> Did {
        self.rows(items)
            .into_iter()
            .nth(at)
            .map_or(Did::Nothing, |row| Did::Act(row.act))
    }

    pub fn scroll(&mut self, down: bool, items: &[Item]) {
        let count = self.rows(items).len();
        self.at = if down {
            (self.at + 3).min(count.saturating_sub(1))
        } else {
            self.at.saturating_sub(3)
        };
    }

    fn typed(&mut self, room: &mut Room) {
        self.at = 0;
        self.asked += 1;
        let query = self.field.text.trim().to_string();
        if query.chars().count() < 2 && !query.chars().any(|c| c as u32 > 0x2e80) {
            self.hits.clear();
            self.waiting = false;
            return;
        }
        self.waiting = true;
        let args = match &self.scope {
            Scope::Here(item) => json!({"query": query, "item": item, "limit": 200}),
            _ => json!({"query": query, "limit": 40}),
        };
        room.calls
            .ask(Lane::Look, Tag::Found(self.asked), "search", args);
    }

    pub fn found(&mut self, asked: u64, hits: Vec<Hit>) {
        if asked == self.asked {
            self.waiting = false;
            self.hits = hits;
            self.hits_for = self.field.text.trim().to_string();
        }
    }

    fn rows(&self, items: &[Item]) -> Vec<Row> {
        let query = self.field.text.trim().to_lowercase();
        let mut out = Vec::new();
        if self.scope == Scope::All {
            let mut some: Vec<(u8, Row)> = keys::TABLE
                .iter()
                .filter(|entry| entry.bar && (entry.on == self.on || entry.on == On::Any))
                .filter_map(|entry| {
                    let row = Row {
                        group: "Do",
                        words: entry.name.into(),
                        note: keys::first(entry),
                        act: entry.act.clone(),
                        said: false,
                    };
                    Some((near(entry.name, &query)?, row))
                })
                .collect();
            some.sort_by_key(|(far, _)| *far);
            out.extend(some.into_iter().map(|(_, row)| row));
        }
        if !matches!(self.scope, Scope::Here(_)) {
            let mut some: Vec<(u8, &Item)> = items
                .iter()
                .filter_map(|item| {
                    let by = item
                        .author
                        .as_deref()
                        .and_then(|author| near(author, &query))
                        .map(|far| far + 3);
                    Some((near(&item.title, &query).into_iter().chain(by).min()?, item))
                })
                .collect();
            some.sort_by_key(|(far, _)| *far);
            let room = if query.is_empty() { 5 } else { 8 };
            let rows = some.into_iter().take(room).map(|(_, item)| Row {
                group: "Go",
                words: item.title.clone(),
                note: item
                    .author
                    .clone()
                    .unwrap_or_else(|| kind_name(item).into()),
                act: Act::Open(item.id.clone()),
                said: false,
            });
            // With nothing typed, what you were reading comes first; the commands come second.
            let at = if query.is_empty() || out.len() > 3 {
                0
            } else {
                out.len()
            };
            out.splice(at..at, rows);
        }
        if !query.is_empty() {
            for (nth, hit) in self
                .hits
                .iter()
                .enumerate()
                .filter(|(_, hit)| hit.what != "title")
            {
                let here = matches!(self.scope, Scope::Here(_));
                let place = if here || hit.title.is_empty() {
                    hit.chapter_title.clone()
                } else {
                    hit.title.clone()
                };
                out.push(Row {
                    group: match hit.what.as_str() {
                        "mark" => "Highlights",
                        "note" => "Notes",
                        _ => "In the text",
                    },
                    words: hit.snippet.clone(),
                    note: place,
                    act: Act::Hit(nth),
                    said: true,
                });
            }
        }
        out
    }

    pub fn draw(&mut self, stage: &mut Stage, items: &[Item]) {
        let theme = stage.theme;
        let area = stage.area();
        stage.hots.clear();
        stage.hot(area, Act::Close);
        let rows = self.rows(items);
        self.at = self.at.min(rows.len().saturating_sub(1));
        let width = 76.min(area.width - 4);
        let top = area.height / 8;
        let most = (area.height - top).saturating_sub(5).min(20);
        // Each group has its name on a line of its own.
        let mut lines: Vec<(Option<usize>, &str)> = Vec::new();
        let mut group = "";
        for (nth, row) in rows.iter().enumerate() {
            if row.group != group {
                group = row.group;
                if !lines.is_empty() {
                    lines.push((None, ""));
                }
                lines.push((None, group));
            }
            lines.push((Some(nth), ""));
        }
        let height = (lines.len() as u16).clamp(1, most);
        let inside = stage.sheet(rect((area.width - width) / 2, top, width, height + 4));
        stage.hot(inside, Act::Row(usize::MAX));
        let hint = match self.scope {
            Scope::All => "Go, find or do",
            Scope::Words => "Search your books, articles and pages",
            Scope::Here(_) => "Find in this",
        };
        stage.well(rect(inside.x, inside.y, inside.width, 1));
        self.field.draw(
            stage,
            rect(inside.x + 1, inside.y, inside.width - 2, 1),
            hint,
        );
        let list = rect(
            inside.x,
            inside.y + 2,
            inside.width,
            inside.height.saturating_sub(2),
        );
        if rows.is_empty() {
            let words = match (self.field.text.trim().is_empty(), self.waiting) {
                (true, _) => "Type a word or two.",
                (_, true) => "Looking…",
                _ => "Nothing found. Fewer words may find more.",
            };
            stage.text(list.x + 1, list.y, words, ink(theme.soft), list.width);
            return;
        }
        let shown = usize::from(list.height);
        let on = lines
            .iter()
            .position(|line| line.0 == Some(self.at))
            .unwrap_or(0);
        follow(&mut self.top, on, shown, lines.len());
        if on <= 2 {
            self.top = 0;
        }
        for (nth, (row, name)) in lines.iter().enumerate().skip(self.top).take(shown) {
            let y = list.y + (nth - self.top) as u16;
            let Some(at) = row else {
                stage.text(list.x + 1, y, name, ink(theme.faint), list.width);
                continue;
            };
            let row = &rows[*at];
            let area = rect(list.x, y, list.width, 1);
            row_back(stage, area, *at == self.at, Act::Row(*at));
            let note = text::cut(&row.note, area.width / 3);
            let room = area.width.saturating_sub(text::width(&note) + 5);
            stage.text_right(area.right() - 1, y, &note, ink(theme.faint), area.width / 3);
            if row.said {
                snippet(stage, area.x + 1, y, &row.words, room);
            } else {
                stage.text(area.x + 1, y, &row.words, ink(theme.ink), room);
            }
        }
    }
}

/// Words around a match, which is underlined in the lamp's colour and kept in sight.
fn snippet(stage: &mut Stage, x: u16, y: u16, words: &str, room: u16) {
    let theme = stage.theme;
    let plain = |part: &str| part.replace(['\n', '\t'], " ");
    let (before, rest) = words.split_once('\u{2}').unwrap_or((words, ""));
    let (found, after) = rest.split_once('\u{3}').unwrap_or((rest, ""));
    let (before, found, after) = (
        plain(before),
        plain(found),
        plain(after).replace(['\u{2}', '\u{3}'], ""),
    );
    let space = room.saturating_sub(text::width(&found)).max(room / 3) / 2;
    let mut from = 0;
    if !found.is_empty() {
        while text::width(&before[from..]) > space {
            from = text::after(&before, from);
        }
    }
    let end = x + room;
    let mut at = x;
    if from > 0 {
        at = stage.text(at, y, "…", ink(theme.faint), room);
        from = before[from..]
            .find(' ')
            .map_or(from, |space| from + space + 1);
    }
    at = stage.text(at, y, &before[from..], ink(theme.soft), end - at);
    let lit = ink(theme.accent).add_modifier(ratatui::style::Modifier::UNDERLINED);
    at = stage.text(at, y, &found, lit, end.saturating_sub(at));
    stage.text(at, y, &after, ink(theme.soft), end.saturating_sub(at));
}

/// How near a name is to what was typed: 0 starts with it, more is further, `None` isn't it.
fn near(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name.starts_with(query) {
        return Some(0);
    }
    if name
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        return Some(1);
    }
    if query.split_whitespace().all(|part| name.contains(part)) {
        return Some(2);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::near;

    #[test]
    fn nearer_names_come_first() {
        assert_eq!(near("Day or night", "day"), Some(0));
        assert_eq!(near("Day or night", "nig"), Some(1));
        assert_eq!(near("Day or night", "ght day"), Some(2));
        assert_eq!(near("Day or night", "moon"), None);
        assert_eq!(near("Anything", ""), Some(0));
    }
}
