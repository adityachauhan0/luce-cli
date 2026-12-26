//! Free books: classics anyone may have. Typing searches, Enter fetches one and opens it.

use crossterm::event::KeyEvent;
use luce_api::FreeBook;
use ratatui::layout::Rect;
use serde_json::{Value, json};

use crate::field::Field;
use crate::foot;
use crate::keys::{Act, On};
use crate::moon;
use crate::room::{Room, minutes};
use crate::sheet::{follow, row_back};
use crate::shelf::{area_mid, bound, painted, tabs};
use crate::stage::{Stage, ink, rect, strong};
use crate::text;
use crate::worker::{Lane, Tag};

/// Its place after the library's own kinds.
pub const TAB: usize = 4;

/// Enough to go through by hand. Whoever wants more types a word.
const MOST: usize = 400;

/// What is typed to see one kind of book, on the row below the search.
const KINDS: [&str; 9] = [
    "Adventure",
    "Mystery",
    "Science Fiction",
    "Horror",
    "Fantasy",
    "Philosophy",
    "Poetry",
    "Comedy",
    "Shorts",
];

#[derive(Default)]
pub struct Free {
    pub field: Field,
    pub books: Vec<FreeBook>,
    of: usize,
    pub at: usize,
    top: usize,
    page: usize,
    asked: u64,
    loaded: bool,
    /// Those being fetched.
    pub coming: Vec<String>,
}

impl Free {
    /// Looks again: at first, and when something was added or thrown away.
    pub fn refresh(&mut self, room: &mut Room) {
        self.asked += 1;
        room.calls.ask(
            Lane::Look,
            Tag::Free(self.asked),
            "books.search",
            json!({"query": self.field.text.trim(), "limit": MOST}),
        );
    }

    pub fn put(&mut self, asked: u64, answer: &Value) {
        if asked != self.asked {
            return;
        }
        let read = |name| answer.get(name).cloned().unwrap_or(Value::Null);
        self.books = serde_json::from_value(read("books")).unwrap_or_default();
        self.of = read("of").as_u64().unwrap_or(0) as usize;
        self.loaded = true;
        self.at = self.at.min(self.books.len().saturating_sub(1));
    }

    pub fn fail(&mut self) {
        self.loaded = true;
    }

    pub fn chosen(&self) -> Option<&FreeBook> {
        self.books.get(self.at)
    }

    /// True when the key was typing.
    pub fn key(&mut self, key: KeyEvent, room: &mut Room) -> bool {
        let before = self.field.text.clone();
        let took = self.field.key(key);
        if before != self.field.text {
            self.typed(room);
        }
        took
    }

    pub fn typed(&mut self, room: &mut Room) {
        (self.at, self.top) = (0, 0);
        self.refresh(room);
    }

    pub fn find(&mut self, words: &str, room: &mut Room) {
        self.field = Field::default();
        self.field.put(words);
        self.typed(room);
    }

    pub fn moved(&mut self, act: &Act) {
        let last = self.books.len().saturating_sub(1);
        self.at = match act {
            Act::Up => self.at.saturating_sub(1),
            Act::Down => (self.at + 1).min(last),
            Act::PageUp => self.at.saturating_sub(self.page.max(1)),
            Act::PageDown => (self.at + self.page.max(1)).min(last),
            _ => self.at,
        };
    }

    pub fn draw(&mut self, stage: &mut Stage, room: &Room, ms: u128) {
        let theme = stage.theme;
        let area = stage.area();
        let inside = rect(area.x + 3, area.y + 1, area.width - 6, area.height - 3);
        tabs(stage, inside.x, inside.y, TAB);
        let width = inside.width.min(120);
        let well = rect(inside.x, inside.y + 2, width.min(64), 1);
        stage.well(well);
        self.field.draw(
            stage,
            rect(well.x + 1, well.y, well.width - 2, 1),
            "Title, writer or kind",
        );
        let count = match (self.of, self.field.text.trim().is_empty()) {
            _ if !self.loaded => String::new(),
            (of, true) => format!("{} free classics", thousands(of)),
            (1, _) => "1 book".into(),
            (of, _) => format!("{} books", thousands(of)),
        };
        stage.text(
            well.right() + 3,
            well.y,
            &count,
            ink(theme.faint),
            inside.right().saturating_sub(well.right() + 3),
        );
        let mut top = well.y + 2;
        if area.height >= 24 {
            let mut x = inside.x;
            let typed = self.field.text.trim().to_lowercase();
            for kind in KINDS {
                let wide = text::width(kind);
                if x + wide > inside.right() {
                    break;
                }
                let over = stage.hot(
                    rect(x.saturating_sub(1), top, wide + 2, 1),
                    Act::FreeKind(kind),
                );
                let on = typed == kind.to_lowercase();
                let color = if on {
                    theme.accent
                } else if over {
                    theme.ink
                } else {
                    theme.faint
                };
                stage.text(x, top, kind, ink(color), wide);
                x += wide + 3;
            }
            top += 2;
        }
        let list = rect(
            inside.x,
            top,
            width,
            (area.bottom() - 2).saturating_sub(top),
        );
        if !self.loaded {
            moon::draw(stage, area_mid(area, 6), moon::breath(ms));
        } else if self.books.is_empty() {
            stage.text(
                list.x,
                list.y + 1,
                "No free book like that.",
                strong(theme.ink),
                list.width,
            );
            let words = "Fewer words may find more. These are books whose copyright has ended, so mostly from before 1931.";
            stage.paragraph(
                rect(list.x, list.y + 3, list.width.min(60), 3),
                words,
                ink(theme.soft),
            );
        } else {
            let beside = if area.width >= 100 {
                (list.width * 9 / 20).min(52)
            } else {
                0
            };
            let gap = if beside > 0 { 4 } else { 0 };
            self.draw_list(
                stage,
                rect(list.x, list.y, list.width - beside - gap, list.height),
            );
            if beside > 0 {
                self.draw_book(
                    stage,
                    rect(list.right() - beside, list.y, beside, list.height),
                );
            }
        }
        if room.toast.is_none() {
            let hint = |act, name| foot::hint(&[On::Free], act, name, &room.can);
            let have = self.chosen().is_some_and(|book| book.item.is_some());
            let mut hints = vec![
                hint(Act::Enter, if have { "Open" } else { "Add and open" }),
                foot::by("↑ ↓", "Choose", Act::Down),
                foot::by("A–Z", "Search", Act::Close),
                hint(Act::NextKind(true), "Library"),
                hint(Act::Keys, "All keys"),
            ];
            if self.books.is_empty() {
                hints.drain(..2);
            }
            let foot = rect(area.x + 3, area.y, area.width - 6, area.height - 1);
            foot::draw(stage, foot, hints, false);
        }
    }

    fn draw_list(&mut self, stage: &mut Stage, area: Rect) {
        let theme = stage.theme;
        let (tall, pitch) = (2, 3);
        self.page = usize::from((area.height + 1) / pitch).max(1);
        follow(&mut self.top, self.at, self.page, self.books.len());
        let shown = self.books.iter().enumerate().skip(self.top);
        for (nth, book) in shown.take(self.page) {
            let y = area.y + (nth - self.top) as u16 * pitch;
            let back = rect(area.x.saturating_sub(2), y, area.width + 3, tall);
            row_back(stage, back, nth == self.at, Act::FreeAt(nth));
            let (far, color) = if self.coming.contains(&book.id) {
                ("Coming…".into(), theme.accent)
            } else if book.item.is_some() {
                ("In your library".into(), theme.accent)
            } else {
                (minutes(book.words), theme.faint)
            };
            let right = area.right() - 1;
            stage.text_right(right, y, &far, ink(color), 16);
            let room = right.saturating_sub(area.x + text::width(&far) + 2);
            stage.text(area.x, y, &book.title, strong(theme.ink), room);
            let end = stage.text(
                area.x,
                y + 1,
                &book.author,
                ink(theme.soft),
                (right - area.x) * 3 / 5,
            );
            stage.text(
                end + 2,
                y + 1,
                &book.short,
                ink(theme.faint),
                right.saturating_sub(end + 2),
            );
        }
    }

    /// The one chosen, told in full.
    fn draw_book(&self, stage: &mut Stage, area: Rect) {
        let theme = stage.theme;
        let Some(book) = self.chosen() else { return };
        let mut y = area.y;
        if area.height >= 20 {
            bound(stage, rect(area.x, y, 14, 8), &book.title);
            if let Some(item) = &book.item {
                painted(stage, rect(area.x, y, 14, 8), item);
            }
            y += 9;
        }
        let bottom = area.bottom();
        y += stage.paragraph(
            rect(area.x, y, area.width, 2),
            &book.title,
            strong(theme.ink),
        );
        let mut by = book.author.clone();
        if let Some(translator) = &book.translator {
            by = format!("{by}, translated by {translator}");
        }
        y += stage.paragraph(rect(area.x, y, area.width, 2), &by, ink(theme.soft));
        let ease = match book.ease {
            ease if ease >= 80.0 => "very easy to read",
            ease if ease >= 70.0 => "easy to read",
            ease if ease >= 55.0 => "takes some care",
            _ => "hard going",
        };
        let kinds = book.kinds.join(", ");
        let facts = format!("{kinds} · {} · {ease}", minutes(book.words));
        y += stage.paragraph(rect(area.x, y, area.width, 2), &facts, ink(theme.faint)) + 1;
        let foot = bottom.saturating_sub(3);
        let room = rect(area.x, y, area.width, foot.saturating_sub(y + 1));
        if room.height > 0 {
            stage.paragraph(room, &book.about, ink(theme.soft));
        }
        if foot > y {
            let words = "From Standard Ebooks, free to keep. Out of copyright in the United States; elsewhere, check.";
            stage.paragraph(rect(area.x, foot, area.width, 2), words, ink(theme.faint));
        }
    }
}

fn thousands(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{},{:03}", n / 1000, n % 1000)
    }
}
