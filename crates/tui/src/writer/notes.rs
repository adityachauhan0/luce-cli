//! Footnotes and highlights: what a page says about its own words.

use luce_api::{Mark, Spot};
use serde_json::{Value, json};

use super::{Pos, Writer, cells, shape};
use crate::flow;
use crate::keys::Act;
use crate::room::Room;
use crate::sheet::{Sheet, To};
use crate::theme::MARKS;
use crate::worker::Tag;

impl Writer {
    // Footnotes

    /// The footnote number over a byte or ending at it, and the note it leads to.
    pub(super) fn note_at(
        &self,
        at: usize,
        spot: usize,
    ) -> Option<(std::ops::Range<usize>, String)> {
        flow::spans(&self.blocks[at], "links")
            .filter(|(_, link)| link.get("note").and_then(Value::as_bool) == Some(true))
            .find(|(range, _)| range.start < spot && spot <= range.end)
            .and_then(|(range, link)| Some((range, link.get("block")?.as_str()?.to_string())))
    }

    /// Puts a number after the caret's words, and its note at the foot of the page.
    pub(super) fn add_note(&mut self, room: &mut Room) {
        let (at, spot) = self.caret;
        if at == 0 || !self.types(at) || self.is_raw(at) || self.blocks[at].kind == "footnote" {
            return room.say("Put the caret after some words first.");
        }
        self.save(room);
        self.anchor = None;
        let mut note = shape::plain(None);
        note.kind = "footnote".into();
        note.props.insert("label".into(), json!("0"));
        let id = note.id.clone();
        let block = &mut self.blocks[at];
        cells::insert(block, spot, "0", Some(0));
        cells::tie(
            block,
            spot..spot + 1,
            Some(json!({"chapter": 0, "block": id, "note": true})),
        );
        self.caret.1 = spot + 1;
        // In the order of their numbers: before the note of the next number there is.
        let next = self
            .notes()
            .into_iter()
            .skip_while(|one| *one != id)
            .skip(1)
            .find_map(|one| self.blocks.iter().position(|block| block.id == one));
        let last = self
            .blocks
            .iter()
            .rposition(|block| block.kind == "footnote")
            // Past what stands inside that note, or it would come between them.
            .map(|last| self.end_of_tree(last));
        let to = next.or(last).unwrap_or(self.blocks.len());
        let to = if last.is_none() {
            self.blocks.len()
        } else {
            to
        };
        self.blocks.insert(to, note);
        self.caret = (to, 0);
        self.look = None;
        self.touch(room);
    }

    /// The notes led to, in the order their numbers stand in the page.
    fn notes(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for block in &self.blocks {
            let mut here: Vec<(usize, &str)> = flow::spans(block, "links")
                .filter(|(_, link)| link.get("note").and_then(Value::as_bool) == Some(true))
                .filter_map(|(range, link)| Some((range.start, link.get("block")?.as_str()?)))
                .collect();
            here.sort_unstable();
            for (_, id) in here {
                if !out.iter().any(|one| one == id) {
                    out.push(id.into());
                }
            }
        }
        out
    }

    /// Footnotes are numbered as they come, whatever was moved or cut.
    pub(super) fn number_notes(&mut self) {
        if !self.blocks.iter().any(|block| block.kind == "footnote") {
            return;
        }
        let order = self.notes();
        for at in 0..self.blocks.len() {
            if self.blocks[at].kind == "footnote" {
                let nth = order.iter().position(|id| *id == self.blocks[at].id);
                let label = nth.map(|nth| json!((nth + 1).to_string()));
                let props = &mut self.blocks[at].props;
                match label {
                    Some(label) => {
                        if props.get("label") != Some(&label) {
                            props.insert("label".into(), label);
                        }
                    }
                    None => drop(props.remove("label")),
                }
            }
            let mut wrong: Vec<_> = flow::spans(&self.blocks[at], "links")
                .filter(|(_, link)| link.get("note").and_then(Value::as_bool) == Some(true))
                .filter_map(|(range, link)| {
                    let id = link.get("block")?.as_str()?;
                    if !self.blocks.iter().any(|block| block.id == id) {
                        return None;
                    }
                    let nth = order.iter().position(|one| one == id)?;
                    let number = (nth + 1).to_string();
                    (self.blocks[at].text[range.clone()] != number).then_some((range, number))
                })
                .collect();
            wrong.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
            for (range, number) in wrong {
                cells::replace(&mut self.blocks[at], range.clone(), &number);
                let moved = |spot: usize| {
                    if spot >= range.end {
                        spot + number.len() - range.len()
                    } else {
                        spot.min(range.start + number.len())
                    }
                };
                if self.caret.0 == at {
                    self.caret.1 = moved(self.caret.1);
                }
                if let Some(anchor) = self.anchor.as_mut().filter(|anchor| anchor.0 == at) {
                    anchor.1 = moved(anchor.1);
                }
            }
        }
    }

    /// A note no number leads to, with nothing in it, goes.
    pub(super) fn drop_lone_notes(&mut self) {
        let order = self.notes();
        let here = self.blocks[self.caret.0].id.clone();
        self.blocks.retain(|block| {
            block.kind != "footnote" || !block.text.is_empty() || order.contains(&block.id)
        });
        self.fill();
        if let Some(at) = self.blocks.iter().position(|block| block.id == here) {
            self.caret.0 = at;
        }
    }

    /// From a number to its note, and from the note back.
    pub(super) fn follow_note(&mut self) -> bool {
        let (at, spot) = self.caret;
        let to: Option<Pos> = if self.blocks[at].kind == "footnote" {
            let id = self.blocks[at].id.clone();
            (0..self.blocks.len()).find_map(|other| {
                flow::spans(&self.blocks[other], "links")
                    .find(|(_, link)| link.get("block").and_then(Value::as_str) == Some(&id))
                    .map(|(range, _)| (other, range.end))
            })
        } else {
            self.note_at(at, spot)
                .or_else(|| self.note_at(at, spot + 1))
                .and_then(|(_, id)| self.blocks.iter().position(|block| block.id == id))
                .map(|note| self.end_of(note))
        };
        match to {
            Some(to) => {
                self.go(to, false);
                true
            }
            None => false,
        }
    }

    // Highlights

    pub fn put_marks(&mut self, marks: Vec<Mark>) {
        self.marks = marks;
    }

    pub fn ask_marks(&self, room: &mut Room) {
        let id = self.item.id.clone();
        room.ask(Tag::Marks(id.clone()), "mark.list", json!({"id": id}));
    }

    /// Where a highlight's words are now. They may have moved since Luce last heard.
    fn mark_range(&self, mark: &Mark) -> Option<(Pos, Pos)> {
        let find = |spot: &Spot| {
            let at = self
                .blocks
                .iter()
                .position(|block| block.id == spot.block)?;
            Some((at, spot.at as usize))
        };
        let (from, to) = (find(&mark.start)?, find(&mark.end)?);
        if from.0 == to.0 {
            let text = &self.blocks[from.0].text;
            if text.get(from.1..to.1) != Some(mark.quote.as_str())
                && let Some((at, _)) = text
                    .match_indices(&mark.quote)
                    .filter(|_| !mark.quote.is_empty())
                    .min_by_key(|(at, _)| at.abs_diff(from.1))
            {
                return Some(((from.0, at), (from.0, at + mark.quote.len())));
            }
        }
        let settle = |at: Pos| (at.0, crate::text::settle(&self.blocks[at.0].text, at.1));
        Some((settle(from), settle(to))).filter(|(from, to)| from < to)
    }

    pub(super) fn mark_washes(&self) -> Vec<(Pos, Pos, String)> {
        self.marks
            .iter()
            .filter_map(|mark| {
                let (from, to) = self.mark_range(mark)?;
                Some((from, to, mark.color.clone()))
            })
            .collect()
    }

    /// The highlight the caret is in, or the chosen words touch.
    pub(super) fn mark_here(&self) -> Option<&Mark> {
        let (from, to) = self.range().unwrap_or((self.caret, self.caret));
        self.marks.iter().find(|mark| {
            self.mark_range(mark)
                .is_some_and(|(start, end)| start <= to && from <= end)
        })
    }

    /// Highlights the chosen words, once Luce has them.
    pub fn mark(&mut self, start: Spot, end: Spot, color: usize, note: &str, room: &mut Room) {
        self.marking.push(json!({
            "id": self.item.id,
            "start": start,
            "end": end,
            "color": MARKS[color.min(3)],
            "note": note,
        }));
        self.save(room);
        self.send_marks(room);
    }

    pub(super) fn send_marks(&mut self, room: &mut Room) {
        if self.unsaved() {
            return;
        }
        for args in std::mem::take(&mut self.marking) {
            room.ask(Tag::MarkMade(self.item.id.clone()), "mark.add", args);
        }
    }

    fn spots(&self) -> Option<(Spot, Spot)> {
        let (from, to) = self.range()?;
        let from = if from.0 == 0 { (1, 0) } else { from };
        let spot = |at: Pos| Spot {
            block: self.blocks[at.0].id.clone(),
            at: at.1 as u32,
        };
        (from < to).then(|| (spot(from), spot(to)))
    }

    pub(super) fn highlight(&mut self, act: &Act, room: &mut Room) {
        let here = self
            .mark_here()
            .map(|mark| (mark.id.clone(), mark.note.clone()));
        let item = self.item.id.clone();
        match (act, self.spots(), here) {
            (Act::Mark(color), Some((start, end)), _) => {
                self.mark(start, end, *color, "", room);
                self.caret = self.range().map_or(self.caret, |(_, to)| to);
                self.anchor = None;
            }
            (Act::Mark(color), None, Some((mark, _))) => room.ask(
                Tag::MarkMade(item.clone()),
                "mark.set",
                json!({"id": item, "mark": mark, "color": MARKS[(*color).min(3)]}),
            ),
            (Act::Unmark, _, Some((mark, _))) => room.ask(
                Tag::MarkMade(item.clone()),
                "mark.delete",
                json!({"id": item, "mark": mark}),
            ),
            (Act::Note, None, Some((mark, note))) => {
                self.note_sheet(&note, To::Note { item, mark }, room)
            }
            (Act::Note, Some((start, end)), _) => {
                self.note_sheet("", To::NewNote { item, start, end }, room)
            }
            _ => room.say("Select some words first."),
        }
    }

    fn note_sheet(&self, words: &str, to: To, room: &mut Room) {
        room.sheet = Some(Sheet::Write {
            title: "Note".into(),
            hint: "Shift-Enter for a new line".into(),
            field: crate::field::Field::new(words),
            to,
            tall: true,
        });
    }
}
