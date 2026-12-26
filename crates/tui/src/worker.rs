//! Asking Luce, away from the drawing. Each lane is a thread that does its jobs in order, so a
//! slow import never holds up a page turn, and edits to a page never pass each other.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use crossterm::event::Event;
use luce_api::{Code, Error, Luce, News, Result};
use serde_json::Value;

use crate::clip::Copied;
use crate::files::{Entry, Use};
use crate::pictures::{Drawn, Key};

/// Everything that can happen to the app.
pub enum Msg {
    Input(Event),
    Answer(Tag, Result<Value>),
    Picture(Key, Option<Drawn>),
    News(News),
    /// What was on the clipboard, for a paste the terminal began with these words, or a key.
    Copied(Option<String>, Box<Copied>),
    /// What a folder has in it, for the picker.
    Folder(PathBuf, std::result::Result<Vec<Entry>, String>),
    /// The terminal is gone.
    Lost,
}

/// What an answer is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Items,
    Folders,
    Trash,
    /// An item asked for in order to open it, and where in it.
    Open {
        chapter: Option<u32>,
        block: Option<String>,
    },
    Contents(String),
    Text(String, u32),
    Place(String),
    Marks(String),
    MarkMade(String),
    /// The passage on Home: where, then what.
    Stopped(String),
    StoppedText(String, luce_api::Place),
    Found(u64),
    /// Free books that match, for the nth time asked.
    Free(u64),
    /// A free book, fetched and added.
    Got(String),
    Page(String),
    /// Undo or redo came back: read the page or the marks again.
    Stepped {
        item: String,
        redo: bool,
    },
    Saved(String),
    TitleSaved(String),
    Made {
        write: bool,
    },
    Imported {
        command: &'static str,
        source: String,
        folder: String,
    },
    Exported {
        copy: bool,
    },
    /// Nothing to do but say so, if it worked.
    Say {
        words: String,
        undo: Option<String>,
    },
    /// A file was given to a page.
    Attached {
        page: String,
        what: Use,
    },
    /// A page's file was copied out, to be opened.
    Shown {
        name: String,
        kind: String,
    },
    /// Highlights to choose one from.
    Quotes,
    /// A page made to go inside this one.
    SubMade(String),
    /// Nothing to do, and nothing to say unless it failed.
    Quiet,
}

#[derive(Debug, Clone, Copy)]
pub enum Lane {
    /// Quick, and in order.
    Main,
    /// Search, which may lag behind the typing.
    Look,
    /// Imports and exports.
    Slow,
    /// Pictures.
    Art,
}

type Job = Box<dyn FnOnce(&dyn Luce) -> Msg + Send>;

pub struct Calls {
    lanes: [Sender<Job>; 4],
    /// Jobs not yet answered, by lane.
    waiting: [usize; 4],
}

impl Calls {
    pub fn new(luce: &Arc<dyn Luce>, back: &Sender<Msg>) -> Self {
        let lanes = [(); 4].map(|()| {
            let (send, jobs) = channel::<Job>();
            let (luce, back) = (luce.clone(), back.clone());
            std::thread::spawn(move || work(&jobs, &*luce, &back));
            send
        });
        Self {
            lanes,
            waiting: [0; 4],
        }
    }

    pub fn ask(&mut self, lane: Lane, tag: Tag, command: &'static str, args: Value) {
        self.run(lane, move |luce| {
            let answer = catch_unwind(AssertUnwindSafe(|| luce.call(command, args)));
            let answer = answer.unwrap_or_else(|_| {
                Err(Error::new(
                    Code::Internal,
                    format!("Luce tripped over “{command}”. Nothing else was touched."),
                ))
            });
            Msg::Answer(tag, answer)
        });
    }

    /// The usual: quick, and in order.
    pub fn main(&mut self, tag: Tag, command: &'static str, args: Value) {
        self.ask(Lane::Main, tag, command, args);
    }

    pub fn run(&mut self, lane: Lane, job: impl FnOnce(&dyn Luce) -> Msg + Send + 'static) {
        if self.lanes[lane as usize].send(Box::new(job)).is_ok() {
            self.waiting[lane as usize] += 1;
        }
    }

    pub fn answered(&mut self, msg: &Msg) {
        let lane = match msg {
            Msg::Answer(Tag::Found(_) | Tag::Free(_), _) => Lane::Look,
            Msg::Copied(..) | Msg::Folder(..) => Lane::Look,
            Msg::Answer(
                Tag::Imported { .. }
                | Tag::Got(_)
                | Tag::Exported { .. }
                | Tag::Attached { .. }
                | Tag::Shown { .. },
                _,
            ) => Lane::Slow,
            Msg::Answer(..) => Lane::Main,
            Msg::Picture(..) => Lane::Art,
            _ => return,
        };
        self.waiting[lane as usize] = self.waiting[lane as usize].saturating_sub(1);
    }

    pub fn waiting(&self, lane: Lane) -> usize {
        self.waiting[lane as usize]
    }

    #[cfg(test)]
    pub fn idle(&self) -> bool {
        self.waiting.iter().all(|count| *count == 0)
    }
}

fn work(jobs: &Receiver<Job>, luce: &dyn Luce, back: &Sender<Msg>) {
    while let Ok(job) = jobs.recv() {
        if back.send(job(luce)).is_err() {
            return;
        }
    }
}
