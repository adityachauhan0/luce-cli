//! Finding words in the page, and putting others in their place. It sits where the hints do, so
//! nothing moves.

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use super::{Pos, Writer, cells};
use crate::field::Field;
use crate::flow;
use crate::keys::Act;
use crate::rich;
use crate::room::Room;
use crate::stage::{Stage, ink, rect};
use crate::text;

#[derive(Default)]
pub struct Find {
    pub words: Field,
    pub with: Field,
    pub replacing: bool,
    /// The keys go to what it is replaced with.
    second: bool,
}

/// Where words are in a text, whatever their case.
pub fn matches(text: &str, want: &str) -> Vec<Range<usize>> {
    let want: Vec<char> = want.chars().flat_map(char::to_lowercase).collect();
    if want.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0;
    while from < text.len() {
        let mut left = want.as_slice();
        let mut end = from;
        for c in text[from..].chars() {
            let mut fits = true;
            for low in c.to_lowercase() {
                match left.split_first() {
                    Some((first, rest)) if *first == low => left = rest,
                    _ => {
                        fits = false;
                        break;
                    }
                }
            }
            if !fits {
                break;
            }
            end += c.len_utf8();
            if left.is_empty() {
                break;
            }
        }
        if left.is_empty() && end > from {
            out.push(from..end);
            from = end;
        } else {
            from += text[from..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

impl Writer {
    pub(super) fn found(&self) -> Vec<(usize, Range<usize>)> {
        let Some(find) = &self.find else {
            return Vec::new();
        };
        (0..self.blocks.len())
            .flat_map(|at| {
                matches(&self.blocks[at].text, &find.words.text)
                    .into_iter()
                    .filter(move |range| {
                        // Not across two cells.
                        let near = cells::around(&self.blocks[at], range.start);
                        range.end <= near.end
                    })
                    .map(move |range| (at, range))
            })
            .collect()
    }

    pub(super) fn open_find(&mut self, replacing: bool) {
        let words = self
            .range()
            .filter(|(from, to)| from.0 == to.0)
            .and_then(|(from, to)| self.blocks[from.0].text.get(from.1..to.1))
            .filter(|words| !words.contains('\n'))
            .map(String::from);
        let mut find = self.find.take().unwrap_or_default();
        if let Some(words) = words {
            find.words = Field::new(words);
        } else {
            find.words.all = !find.words.text.is_empty();
        }
        find.replacing = replacing;
        find.second = replacing && !find.words.text.is_empty();
        self.find = Some(find);
        self.menu = None;
        self.near();
    }

    /// To the first found from the caret on.
    fn near(&mut self) {
        let from = self.range().map_or(self.caret, |(from, _)| from);
        let found = self.found();
        let next = found
            .iter()
            .find(|(at, range)| (*at, range.start) >= from)
            .or(found.first());
        if let Some((at, range)) = next.cloned() {
            self.show(at, range);
        }
    }

    fn show(&mut self, at: usize, range: Range<usize>) {
        self.unfold(at);
        self.anchor = Some((at, range.start));
        self.caret = (at, range.end);
        self.goal = None;
        self.look = None;
        self.one_tab();
        self.changed();
    }

    /// Opens every toggle a block is inside of.
    pub(super) fn unfold(&mut self, at: usize) {
        let mut now = at;
        while let Some(up) = self.up(now) {
            if self.blocks[up].kind == "toggle" {
                self.folded.remove(&self.blocks[up].id);
            }
            now = up;
        }
    }

    pub(super) fn next_found(&mut self, on: bool) {
        let found = self.found();
        if found.is_empty() {
            return;
        }
        let here = self.range().unwrap_or((self.caret, self.caret));
        let next = if on {
            let from: Pos = here.1;
            found
                .iter()
                .find(|(at, range)| (*at, range.start) >= from)
                .or(found.first())
        } else {
            found
                .iter()
                .rev()
                .find(|(at, range)| (*at, range.end) <= here.0)
                .or(found.last())
        };
        if let Some((at, range)) = next.cloned() {
            self.show(at, range);
        }
    }

    fn put_instead(&mut self, at: usize, range: Range<usize>, with: &str) {
        let look = rich::look_at(&self.blocks[at], range.start + 1);
        cells::remove(&mut self.blocks[at], range.clone());
        cells::insert(&mut self.blocks[at], range.start, with, Some(look));
    }

    pub(super) fn replace(&mut self, all: bool, room: &mut Room) {
        let found = self.found();
        let Some(with) = self.find.as_ref().map(|find| find.with.text.clone()) else {
            return;
        };
        if found.is_empty() {
            return room.say("Nothing to replace.");
        }
        self.save(room);
        if all {
            let count = found.len();
            for (at, range) in found.into_iter().rev() {
                self.put_instead(at, range, &with);
            }
            self.anchor = None;
            self.caret.1 = text::settle(
                &self.blocks[self.caret.0].text,
                self.caret.1.min(self.blocks[self.caret.0].text.len()),
            );
            self.apart = true;
            self.touch(room);
            return room.say(format!(
                "Replaced {count} time{}. Undo brings {} back.",
                if count == 1 { "" } else { "s" },
                if count == 1 { "it" } else { "them" }
            ));
        }
        let here = self
            .range()
            .and_then(|(from, to)| (from.0 == to.0).then_some((from.0, from.1..to.1)))
            .filter(|here| found.contains(here));
        let Some((at, range)) = here else {
            return self.next_found(true);
        };
        self.put_instead(at, range.clone(), &with);
        self.anchor = None;
        self.caret = (at, range.start + with.len());
        self.apart = true;
        self.touch(room);
        self.next_found(true);
    }

    /// A key while finding. False when the page may have it.
    pub(super) fn find_key(&mut self, key: KeyEvent, room: &mut Room) -> bool {
        let Some(find) = &mut self.find else {
            return false;
        };
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.find = None,
            KeyCode::Enter if find.second && !shift => self.replace(control, room),
            KeyCode::Down => self.next_found(true),
            KeyCode::Up => self.next_found(false),
            KeyCode::Enter => self.next_found(!shift),
            KeyCode::Tab | KeyCode::BackTab if find.replacing => find.second = !find.second,
            KeyCode::Tab | KeyCode::BackTab => {}
            _ => {
                let field = if find.second {
                    &mut find.with
                } else {
                    &mut find.words
                };
                let before = field.text.clone();
                if !field.key(key) {
                    return false;
                }
                let words = !find.second && find.words.text != before;
                if words {
                    self.anchor = None;
                    self.near();
                }
            }
        }
        true
    }

    pub(super) fn find_paste(&mut self, words: &str) -> bool {
        let Some(find) = &mut self.find else {
            return false;
        };
        if find.second {
            find.with.paste(words);
        } else {
            find.words.paste(words);
            self.near();
        }
        true
    }

    pub(super) fn find_field(&mut self, second: bool) {
        if let Some(find) = &mut self.find {
            find.second = second;
        }
    }

    /// Lights what was found on the lines that are shown.
    pub(super) fn found_washes(&self, rows: &Range<usize>) -> Vec<(Pos, Pos)> {
        if self.find.is_none() {
            return Vec::new();
        }
        let shown: std::collections::HashSet<usize> = self
            .flow
            .on_rows(rows.clone())
            .map(|nth| self.flow.lines[nth].block)
            .collect();
        self.found()
            .into_iter()
            .filter(|(at, _)| shown.contains(at))
            .map(|(at, range)| ((at, range.start), (at, range.end)))
            .collect()
    }

    pub(super) fn draw_find(&self, stage: &mut Stage, area: Rect) {
        let Some(find) = &self.find else { return };
        let theme = stage.theme;
        let y = area.bottom() - 1;
        let found = self.found();
        let here = self.range().and_then(|(from, to)| {
            found
                .iter()
                .position(|(at, range)| (*at, range.start) == from && (*at, range.end) == to)
        });
        let count = match (find.words.text.is_empty(), found.len(), here) {
            (true, ..) => String::new(),
            (_, 0, _) => "Nothing found".into(),
            (_, all, Some(at)) => format!("{} of {all}", at + 1),
            (_, all, None) => format!("{all} found"),
        };
        let mut words = vec![("‹", Act::PrevHit), ("›", Act::NextHit)];
        if find.replacing {
            words.push(("Replace", Act::ReplaceOne));
            if area.width >= 90 {
                words.push(("Ctrl-R All", Act::ReplaceAll));
            }
        } else if area.width >= 76 {
            words.push(("Replace…", Act::Swap));
        }
        words.push(("Esc Done", Act::Press("esc")));
        let right: u16 = words.iter().map(|(word, _)| text::width(word) + 2).sum();
        let mut at = area.right() - 2 - right;
        for (word, act) in words {
            let spot = rect(at, y, text::width(word) + 2, 1);
            if stage.hot(spot, act) {
                stage.fill(spot, theme.hover);
            }
            stage.text(at + 1, y, word, ink(theme.soft), spot.width);
            at = spot.right();
        }
        let long = text::width(&count).max(5);
        let edge = area.right() - 2 - right - long - 2;
        stage.text(edge + 1, y, &count, ink(theme.faint), long);
        let x = area.x + 2;
        let fields = if find.replacing { 2 } else { 1 };
        let wide = (edge.saturating_sub(x + (fields - 1))) / fields;
        let wide = wide.min(40);
        for nth in 0..fields {
            let well = rect(x + nth * (wide + 1), y, wide, 1);
            stage.well(well);
            stage.hot(well, Act::FindField(nth == 1));
            let within = rect(well.x + 1, y, wide.saturating_sub(2), 1);
            let caret = stage.caret;
            if nth == 0 {
                find.words.draw(stage, within, "Find");
            } else {
                find.with.draw(stage, within, "Put instead");
            }
            if (nth == 1) != find.second {
                stage.caret = caret;
            }
        }
    }

    /// The number of words, without what code or addresses are made of.
    pub(super) fn word_count(&self) -> usize {
        self.blocks[1..]
            .iter()
            .filter(|block| !flow::holds(&block.kind))
            .map(|block| text::words(&block.text).count())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn words_are_found_whatever_their_case() {
        assert_eq!(matches("Rain, rain", "RAIN"), [0..4, 6..10]);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4]);
        assert_eq!(matches("Straße ÉTÉ", "été"), [8..13]);
        assert!(matches("abc", "").is_empty());
        assert!(matches("ab", "abc").is_empty());
        // One letter that is two in lower case.
        assert_eq!(matches("İx", "x"), [2..3]);
    }
}
