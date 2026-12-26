//! Words being typed in a box: a search, a name, a note.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::stage::{Stage, ink};
use crate::text;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Field {
    pub text: String,
    pub at: usize,
    /// All of it is picked, so the next letter replaces it.
    pub all: bool,
}

impl Field {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            at: text.len(),
            all: !text.is_empty(),
            text,
        }
    }

    pub fn put(&mut self, words: &str) {
        if self.all {
            self.text.clear();
            self.at = 0;
        }
        self.all = false;
        self.text.insert_str(self.at, words);
        self.at += words.len();
        // A mark that joins the letter before it.
        if text::settle(&self.text, self.at) != self.at {
            self.at = text::after(&self.text, self.at);
        }
    }

    /// Pasted words, on one line.
    pub fn paste(&mut self, words: &str) {
        self.put(
            &words
                .trim_end_matches(['\r', '\n'])
                .replace("\r\n", " ")
                .replace(['\r', '\n'], " "),
        );
    }

    /// True when the key was for the field.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let word = key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL);
        let clear = |field: &mut Self| {
            if field.all {
                field.text.clear();
                field.at = 0;
                field.all = false;
                return true;
            }
            false
        };
        match key.code {
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.all = !self.text.is_empty();
                return true;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.text.replace_range(..self.at, "");
                self.at = 0;
            }
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.cut(text::word_before(&self.text, self.at))
            }
            KeyCode::Char(c) if !word => {
                self.put(c.encode_utf8(&mut [0; 4]));
                return true;
            }
            KeyCode::Backspace => {
                if !clear(self) {
                    self.cut(if word {
                        text::word_before(&self.text, self.at)
                    } else {
                        text::before(&self.text, self.at)
                    });
                }
            }
            KeyCode::Delete => {
                if !clear(self) {
                    let end = text::after(&self.text, self.at);
                    self.text.replace_range(self.at..end, "");
                }
            }
            KeyCode::Left => {
                self.at = if word {
                    text::word_before(&self.text, self.at)
                } else {
                    text::before(&self.text, self.at)
                }
            }
            KeyCode::Right => {
                self.at = if word {
                    text::word_after(&self.text, self.at)
                } else {
                    text::after(&self.text, self.at)
                }
            }
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = self.text.len(),
            _ => return false,
        }
        self.all = false;
        true
    }

    fn cut(&mut self, from: usize) {
        self.text.replace_range(from..self.at, "");
        self.at = from;
    }

    /// Draws on one line, keeping the caret in sight, with `hint` when empty.
    pub fn draw(&self, stage: &mut Stage, area: Rect, hint: &str) {
        let theme = stage.theme;
        let room = area.width.saturating_sub(1);
        let mut from = 0;
        while text::width(&self.text[from..self.at]) > room {
            from = text::after(&self.text, from);
        }
        if self.text.is_empty() {
            stage.text(area.x, area.y, hint, ink(theme.faint), area.width);
        }
        let style = if self.all {
            ink(theme.ink).bg(theme.select)
        } else {
            ink(theme.ink)
        };
        stage.text(area.x, area.y, &self.text[from..], style, room);
        stage.caret = Some((area.x + text::width(&self.text[from..self.at]), area.y));
    }

    /// Draws on as many lines as there are.
    pub fn draw_tall(&self, stage: &mut Stage, area: Rect, hint: &str) {
        let theme = stage.theme;
        if self.text.is_empty() {
            stage.text(area.x, area.y, hint, ink(theme.faint), area.width);
            stage.caret = Some((area.x, area.y));
            return;
        }
        let lines = text::wrap(&self.text, area.width - 1, area.width - 1);
        let on = lines
            .iter()
            .rposition(|line| line.start <= self.at)
            .unwrap_or(0);
        let top = (on + 1).saturating_sub(usize::from(area.height));
        for (row, line) in lines
            .iter()
            .skip(top)
            .take(usize::from(area.height))
            .enumerate()
        {
            stage.text(
                area.x,
                area.y + row as u16,
                self.text[line.clone()].trim_end_matches('\n'),
                ink(theme.ink),
                area.width,
            );
        }
        let x = text::width(&self.text[lines[on].start..self.at]).min(area.width - 1);
        stage.caret = Some((area.x + x, area.y + (on - top) as u16));
    }
}
