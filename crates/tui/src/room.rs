//! What every screen shares: Luce, the time, the look of the page, and the one line that says
//! what just happened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use luce_api::Block;
use serde_json::Value;

use crate::clip::Copied;
use crate::keys::Act;
use crate::sheet::Sheet;
use crate::worker::{Calls, Tag};

/// Something for the terminal or the computer to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Copy(String),
    Browse(String),
    /// A file for whatever program opens its kind.
    Show(PathBuf),
}

pub type Clip = Arc<dyn Fn() -> Copied + Send + Sync>;

pub struct Toast {
    pub words: String,
    pub act: Option<(&'static str, Act)>,
    pub until: Instant,
    pub bad: bool,
}

/// Six seconds, as Moonlight has it.
pub const TOAST: Duration = Duration::from_secs(6);

pub struct Room {
    pub calls: Calls,
    pub now: Instant,
    /// Milliseconds since 1970.
    pub wall: i64,
    pub out: Vec<Out>,
    pub toast: Option<Toast>,
    pub sheet: Option<Sheet>,
    /// How many letters a line aims for.
    pub aim: u16,
    /// Room between a book's paragraphs.
    pub air: bool,
    /// One cell, in pixels.
    pub cell: (u16, u16),
    pub terminal_orders: bool,
    pub can: crate::keys::Can,
    /// The line of hints under a page being written.
    pub hints: bool,
    /// Reads the computer's clipboard.
    pub clip: Clip,
    /// What was last copied here, with its shape.
    pub kept: Option<(String, Vec<Block>)>,
    /// Where files were last taken from, the latest first.
    pub folders: Vec<PathBuf>,
    /// Something only the app can do, asked for along the way.
    pub wants: Option<Act>,
}

impl Room {
    pub fn say(&mut self, words: impl Into<String>) {
        self.toast = Some(Toast {
            words: words.into(),
            act: None,
            until: self.now + TOAST,
            bad: false,
        });
    }

    pub fn say_with(&mut self, words: impl Into<String>, name: &'static str, act: Act) {
        self.toast = Some(Toast {
            words: words.into(),
            act: Some((name, act)),
            until: self.now + TOAST,
            bad: false,
        });
    }

    pub fn fail(&mut self, words: impl Into<String>) {
        self.toast = Some(Toast {
            words: words.into(),
            act: None,
            until: self.now + TOAST * 2,
            bad: true,
        });
    }

    pub fn ask(&mut self, tag: Tag, command: &'static str, args: Value) {
        self.calls.main(tag, command, args);
    }
}

/// "2.4 MB", from bytes.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", (bytes + 500) / 1000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// "3 days ago", from milliseconds.
pub fn ago(wall: i64, then: i64) -> String {
    let minutes = (wall - then).max(0) / 60_000;
    let some = |n: i64, one: &str| {
        if n == 1 {
            format!("1 {one} ago")
        } else {
            format!("{n} {one}s ago")
        }
    };
    match minutes {
        0..=1 => "just now".into(),
        2..=59 => some(minutes, "minute"),
        60..=1439 => some(minutes / 60, "hour"),
        1440..=2879 => "yesterday".into(),
        2880..=43199 => some(minutes / 1440, "day"),
        43200..=525_599 => some(minutes / 43200, "month"),
        _ => some(minutes / 525_600, "year"),
    }
}

/// Words read in a minute, for "minutes left".
pub const PACE: u64 = 240;

pub fn minutes(words: u64) -> String {
    match words.div_ceil(PACE) {
        0 | 1 => "1 minute".into(),
        n if n < 90 => format!("{n} minutes"),
        n => format!("{} hours", (n + 30) / 60),
    }
}
