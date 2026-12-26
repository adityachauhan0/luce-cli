//! How a person likes the terminal app, kept with the library's settings under `terminal`, so it
//! is so again next time and in every terminal on the same library.

use std::path::PathBuf;

use luce_api::Luce;
use serde_json::{Value, json};

use crate::page::{AIM, LEAST, MOST};
use crate::room::Room;
use crate::shelf::{SORTS, Shelf};

#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// Night or day, once it was chosen. Until then it goes by the terminal's own colours.
    pub dark: Option<bool>,
    aim: u16,
    air: bool,
    sort: usize,
    covers: bool,
    hints: bool,
    folders: Vec<PathBuf>,
}

/// How the sorts are called in the settings, in the order of `SORTS`.
const NAMES: [&str; SORTS.len()] = ["opened", "added", "title", "author"];

impl Kept {
    pub fn of(dark: Option<bool>, room: &Room, shelf: &Shelf) -> Self {
        Self {
            dark,
            aim: room.aim,
            air: room.air,
            sort: shelf.sort,
            covers: shelf.grid,
            hints: room.hints,
            folders: room.folders.clone(),
        }
    }

    pub fn read(luce: &dyn Luce) -> Self {
        let all = luce.call("settings.get", json!({})).unwrap_or_default();
        Self::from(all.get("terminal").unwrap_or(&Value::Null))
    }

    /// What isn't there, or is nothing we know, is as it is for someone new.
    pub fn from(value: &Value) -> Self {
        let word = |name: &str| value.get(name).and_then(Value::as_str);
        let flag = |name: &str| value.get(name).and_then(Value::as_bool);
        Self {
            dark: match word("theme") {
                Some("night") => Some(true),
                Some("day") => Some(false),
                _ => None,
            },
            aim: value
                .get("width")
                .and_then(Value::as_u64)
                .map_or(AIM, |wide| wide.clamp(LEAST.into(), MOST.into()) as u16),
            air: flag("air").unwrap_or(false),
            sort: word("sort")
                .and_then(|name| NAMES.iter().position(|one| *one == name))
                .unwrap_or(0),
            covers: flag("covers").unwrap_or(false),
            hints: flag("hints").unwrap_or(true),
            folders: value
                .get("folders")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|path| path.as_str().map(PathBuf::from))
                .take(3)
                .collect(),
        }
    }

    pub fn put(&self, room: &mut Room, shelf: &mut Shelf) {
        (room.aim, room.air, room.hints) = (self.aim, self.air, self.hints);
        room.folders.clone_from(&self.folders);
        (shelf.sort, shelf.grid) = (self.sort, self.covers);
    }

    pub fn write(&self) -> Value {
        json!({
            "theme": self.dark.map(|dark| if dark { "night" } else { "day" }),
            "width": self.aim,
            "air": self.air,
            "sort": NAMES[self.sort.min(NAMES.len() - 1)],
            "covers": self.covers,
            "hints": self.hints,
            "folders": self.folders,
        })
    }
}
