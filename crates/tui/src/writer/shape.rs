//! Blocks that hold others side by side or behind a name: columns, tabs, blocks kept the same in
//! several places. Whatever is moved or cut, what is left here is whole again afterwards.

use std::collections::{HashMap, HashSet};

use luce_api::Block;
use serde_json::{Value, json};

use super::{Writer, new_id};
use crate::flow;
use crate::keys::Act;
use crate::room::Room;
use crate::sheet::Row;
use crate::sync;

pub fn plain(parent: Option<String>) -> Block {
    Block {
        id: new_id(),
        kind: "paragraph".into(),
        parent,
        ..Default::default()
    }
}

/// Puts right what holds others: a column stands in columns, and columns are two or more. What
/// has nothing in it goes, and what it held stays.
pub fn mend(blocks: &mut Vec<Block>) {
    let odd = |block: &Block| flow::holds(&block.kind) || block.kind == "tab";
    if !blocks.iter().any(odd) {
        return;
    }
    loop {
        let kinds: HashMap<&str, &str> = blocks
            .iter()
            .map(|block| (block.id.as_str(), block.kind.as_str()))
            .collect();
        let above = |block: &Block| {
            block
                .parent
                .as_deref()
                .and_then(|id| kinds.get(id).copied())
                .unwrap_or("")
        };
        let count = |id: &str| {
            blocks
                .iter()
                .filter(|block| block.parent.as_deref() == Some(id))
                .count()
        };
        // What stands right in columns or tabs without being one of them.
        let stray = blocks.iter().position(|block| {
            matches!(
                (above(block), block.kind.as_str()),
                ("columns", kind) if kind != "column"
            ) || matches!(
                (above(block), block.kind.as_str()),
                ("tabs", kind) if kind != "tab"
            )
        });
        if let Some(at) = stray {
            // Into the one before it, or out when there is none.
            let id = blocks[at].parent.clone();
            let holder = blocks[..at].iter().rfind(|one| one.parent == id);
            blocks[at].parent = match holder {
                Some(holder) if odd(holder) => Some(holder.id.clone()),
                _ => blocks
                    .iter()
                    .find(|one| Some(&one.id) == id.as_ref())
                    .and_then(|one| one.parent.clone()),
            };
            continue;
        }
        let gone = blocks.iter().position(|block| match block.kind.as_str() {
            "column" => above(block) != "columns" || count(&block.id) == 0,
            "columns" => count(&block.id) < 2,
            "tabs" | "synced" => count(&block.id) == 0,
            _ => false,
        });
        if let Some(at) = gone {
            let block = blocks.remove(at);
            for one in blocks.iter_mut() {
                if one.parent.as_ref() == Some(&block.id) {
                    one.parent = block.parent.clone();
                }
            }
            continue;
        }
        let lone = blocks
            .iter()
            .position(|block| block.kind == "tab" && above(block) != "tabs");
        match lone {
            Some(at) => blocks[at].kind = "paragraph".into(),
            None => return,
        }
    }
}

impl Writer {
    /// The block it is behind or beside others in, if any.
    pub(super) fn holder(&self, at: usize) -> Option<usize> {
        let mut now = at;
        while let Some(id) = self.blocks[now].parent.as_deref() {
            now = self.blocks[..now]
                .iter()
                .rposition(|block| block.id == id)?;
            if flow::holds(&self.blocks[now].kind) || self.blocks[now].kind == "tab" {
                return Some(now);
            }
        }
        None
    }

    pub(super) fn whole_again(&mut self) {
        let odd = |block: &Block| flow::holds(&block.kind) || block.kind == "tab";
        if !self.blocks.iter().any(odd) {
            return;
        }
        let was = self.blocks[self.caret.0].id.clone();
        let other = self.anchor.map(|at| self.blocks[at.0].id.clone());
        let before = self.blocks.len();
        let mut body = self.blocks.split_off(1);
        mend(&mut body);
        self.blocks.extend(sync::tidy(body));
        self.fill();
        let find = |id: &str| self.blocks.iter().position(|block| block.id == id);
        let to = find(&was).unwrap_or(self.caret.0.min(self.blocks.len() - 1));
        let anchor = other.and_then(|id| find(&id));
        self.anchor = self.anchor.and_then(|at| Some((anchor?, at.1)));
        self.caret.0 = to;
        if before != self.blocks.len() {
            self.caret.1 = self.caret.1.min(self.end_of(to).1);
        }
        self.mirror(&was);
        self.one_tab();
    }

    /// Copies kept the same follow the one being written in.
    fn mirror(&mut self, id: &str) {
        let Some(at) = self.blocks.iter().position(|block| block.id == id) else {
            return;
        };
        let mut now = at;
        let from = loop {
            let Some(parent) = self.blocks[now].parent.as_deref() else {
                return;
            };
            let Some(up) = self.blocks[..now].iter().rposition(|one| one.id == parent) else {
                return;
            };
            if self.blocks[up].kind == "synced" {
                break up;
            }
            now = up;
        };
        let group = |block: &Block| {
            block
                .props
                .get("source")
                .and_then(Value::as_str)
                .map(String::from)
        };
        let Some(name) = group(&self.blocks[from]) else {
            return;
        };
        let inside: Vec<Block> = self.blocks[from + 1..self.end_of_tree(from)].to_vec();
        let others: Vec<String> = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(nth, block)| {
                *nth != from && block.kind == "synced" && group(block).as_ref() == Some(&name)
            })
            .map(|(_, block)| block.id.clone())
            .collect();
        for other in others {
            let Some(to) = self.blocks.iter().position(|block| block.id == other) else {
                continue;
            };
            let end = self.end_of_tree(to);
            let old = &self.blocks[to + 1..end];
            // Blocks keep their own names in each copy, so highlights and links to them hold.
            let mut names: HashMap<String, String> = HashMap::new();
            names.insert(self.blocks[from].id.clone(), other.clone());
            for (nth, block) in inside.iter().enumerate() {
                let kept = old.get(nth).map_or_else(new_id, |old| old.id.clone());
                names.insert(block.id.clone(), kept);
            }
            let copy: Vec<Block> = inside
                .iter()
                .map(|block| {
                    let mut block = block.clone();
                    block.id = names[&block.id].clone();
                    block.parent = block.parent.and_then(|parent| names.get(&parent).cloned());
                    block
                })
                .collect();
            if copy.as_slice() == old {
                continue;
            }
            let more = copy.len() as isize - (end - to - 1) as isize;
            self.blocks.splice(to + 1..end, copy);
            if self.caret.0 > to {
                self.caret.0 = self.caret.0.saturating_add_signed(more);
            }
            if let Some(anchor) = self.anchor.as_mut().filter(|anchor| anchor.0 > to) {
                anchor.0 = anchor.0.saturating_add_signed(more);
            }
        }
    }

    /// One tab of each set is open: the one the caret is in, or the one that was.
    pub(super) fn one_tab(&mut self) {
        let sets: Vec<String> = self
            .blocks
            .iter()
            .filter(|block| block.kind == "tabs")
            .map(|block| block.id.clone())
            .collect();
        if sets.is_empty() {
            return;
        }
        // Every name the caret is under is open.
        let mut under: HashSet<String> = HashSet::new();
        let mut up = Some(self.blocks[self.caret.0].id.clone());
        while let Some(id) = up {
            up = self
                .blocks
                .iter()
                .find(|block| block.id == id)
                .and_then(|block| block.parent.clone());
            under.insert(id);
        }
        for set in sets {
            let tabs: Vec<String> = self
                .blocks
                .iter()
                .filter(|block| block.parent.as_ref() == Some(&set))
                .map(|block| block.id.clone())
                .collect();
            let open = tabs
                .iter()
                .find(|id| under.contains(*id))
                .or_else(|| {
                    let mut open = tabs.iter().filter(|id| !self.folded.contains(*id));
                    open.next().filter(|_| open.next().is_none())
                })
                .or(tabs.first())
                .cloned();
            for tab in tabs {
                if Some(&tab) == open.as_ref() {
                    self.folded.remove(&tab);
                } else {
                    self.folded.insert(tab);
                }
            }
        }
    }

    /// Puts columns, tabs or a block kept the same after the caret's block, or in its place when
    /// it is empty, and goes into the first.
    pub(super) fn hold(&mut self, kind: &str, count: usize, room: &mut Room) {
        let at = self.caret.0.max(1);
        let parent = self.blocks[at].parent.clone();
        let empty = self.blocks[at].kind == "paragraph"
            && self.blocks[at].text.is_empty()
            && self.end_of_tree(at) == at + 1;
        let to = if empty { at } else { self.end_of_tree(at) };
        let mut holder = plain(parent);
        holder.kind = kind.into();
        let id = holder.id.clone();
        let mut made = Vec::new();
        let within = match kind {
            "columns" => "column",
            "tabs" => "tab",
            _ => {
                holder.props.insert("source".into(), json!(new_id()));
                ""
            }
        };
        made.push(holder);
        if within.is_empty() {
            made.push(plain(Some(id)));
        } else {
            for nth in 0..count {
                let mut part = plain(Some(id.clone()));
                part.kind = within.into();
                if within == "tab" {
                    part.text = format!("Tab {}", nth + 1);
                }
                let inside = plain(Some(part.id.clone()));
                made.extend([part, inside]);
            }
        }
        let first = made
            .iter()
            .position(|block| block.kind == "paragraph")
            .unwrap_or(0);
        self.blocks.splice(to..to + usize::from(empty), made);
        // Somewhere to go on below.
        let end = self.end_of_tree(to);
        if end == self.blocks.len() {
            let below = plain(self.blocks[to].parent.clone());
            self.blocks.push(below);
        }
        self.caret = (to + first, 0);
        self.touch(room);
    }

    /// One more column or tab beside the caret's.
    pub(super) fn beside(&mut self, room: &mut Room) {
        let Some(at) = self.in_part() else {
            return room.say("Put the caret in columns or tabs first.");
        };
        self.save(room);
        let end = self.end_of_tree(at);
        let mut part = plain(self.blocks[at].parent.clone());
        part.kind = self.blocks[at].kind.clone();
        if part.kind == "tab" {
            part.text = "New tab".into();
        }
        let inside = plain(Some(part.id.clone()));
        let name = part.kind == "tab";
        self.blocks.splice(end..end, [part, inside]);
        self.caret = if name { self.end_of(end) } else { (end + 1, 0) };
        self.touch(room);
    }

    /// Takes the column or tab the caret is in away. What is in it goes too, and undo brings it
    /// back; or, for the whole of them, what is inside stays and stands under each other.
    pub(super) fn part_gone(&mut self, room: &mut Room) {
        if let Some(at) = self.in_part() {
            self.save(room);
            let end = self.end_of_tree(at);
            self.blocks.drain(at..end);
            self.fill();
            self.caret = (at.min(self.blocks.len() - 1), 0);
            self.touch(room);
            self.stand();
        }
    }

    pub(super) fn unhold(&mut self, room: &mut Room) {
        let at = self.caret.0;
        let Some(mut holder) = self
            .holder(at)
            .or((self.blocks[at].kind == "tab").then_some(at))
        else {
            return;
        };
        if matches!(self.blocks[holder].kind.as_str(), "column" | "tab")
            && let Some(up) = self.blocks[holder].parent.clone()
            && let Some(up) = self.blocks.iter().position(|block| block.id == up)
        {
            holder = up;
        }
        self.save(room);
        let id = self.blocks[at].id.clone();
        let whole = self.blocks[holder].id.clone();
        let parts: Vec<String> = self
            .blocks
            .iter()
            .filter(|block| {
                block.parent.as_ref() == Some(&whole)
                    && matches!(block.kind.as_str(), "column" | "tab")
            })
            .map(|block| block.id.clone())
            .collect();
        let up = self.blocks[holder].parent.clone();
        for block in &mut self.blocks {
            let parent = block.parent.clone().unwrap_or_default();
            if parts.contains(&parent) || parent == whole {
                block.parent = up.clone();
            }
            if block.kind == "tab" && parts.contains(&block.id) {
                block.kind = "heading".into();
                block.props.insert("level".into(), json!(3));
            }
        }
        self.blocks.retain(|block| {
            block.id != whole && !(block.kind == "column" && parts.contains(&block.id))
        });
        self.caret.0 = self
            .blocks
            .iter()
            .position(|block| block.id == id)
            .unwrap_or(1);
        self.touch(room);
    }

    /// The column or tab the caret is in.
    pub(super) fn in_part(&self) -> Option<usize> {
        let at = self.caret.0;
        if self.blocks[at].kind == "tab" {
            return Some(at);
        }
        let mut now = at;
        while let Some(up) = self.holder(now) {
            if matches!(self.blocks[up].kind.as_str(), "column" | "tab") {
                return Some(up);
            }
            now = up;
        }
        None
    }

    /// The caret never stands where nothing is shown.
    pub(super) fn stand(&mut self) {
        let at = self.caret.0;
        if flow::holds(&self.blocks[at].kind) {
            let to = self.seen(true, at).or(self.seen(false, at)).unwrap_or(0);
            self.caret = (to, 0);
        }
    }

    pub(super) fn part_rows(&self) -> Vec<Row> {
        let row = |key, words: &str, act| Row {
            key: Some(key),
            words: words.into(),
            note: String::new(),
            act,
            on: false,
        };
        let mut out = Vec::new();
        if let Some(at) = self.in_part() {
            let tab = self.blocks[at].kind == "tab";
            let (add, take, all) = if tab {
                ("Add a tab", "Delete this tab", "Tabs under each other")
            } else {
                (
                    "Add a column",
                    "Delete this column",
                    "Columns under each other",
                )
            };
            out.push(row('+', add, Act::Beside));
            out.push(row('-', take, Act::PartGone));
            out.push(row('_', all, Act::Unhold));
        } else if self.holder(self.caret.0).is_some() {
            out.push(row('_', "Stop keeping it the same", Act::Unhold));
        }
        out
    }
}
