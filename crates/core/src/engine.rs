//! The engine: one library folder, its index, and the news. Commands are in `commands.rs`.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use luce_api::{Caller, Code, Error, Item, Luce, News, Result};
use serde_json::{Value, json};

use crate::books::Catalogue;
use crate::file::LuceFile;
use crate::index::{Again, Index, stamp};
use crate::{commands, oops};

/// Folders at the top of the library that hold Luce's own things and not yours.
const OURS: [&str; 3] = ["layouts", "themes", "plugins"];

/// How much news waits for someone who doesn't listen. The room is taken at once, for each of them. Then their channel is closed, which tells
/// them they missed some: they read again what they show, and ask to listen again.
pub(crate) const WAITING: usize = 2048;

/// The `detail` of an error that only means the index is behind the folder.
pub(crate) static STALE: LazyLock<Value> = LazyLock::new(|| json!({ "stale": true }));

pub struct Engine {
    pub home: PathBuf,
    /// Held for the whole of a change, so changes happen one after another.
    index: Mutex<Index>,
    /// Something was saved that the index couldn't take, as when the disk is full.
    behind: AtomicBool,
    listeners: Mutex<Vec<SyncSender<News>>>,
    /// The catalogue of free books, once someone looks.
    pub(crate) books: Mutex<Option<Arc<Catalogue>>>,
    /// The library's lock. Here, so it is held until the last command still running is done.
    _lock: File,
}

impl Engine {
    /// Opens a library, making it if it isn't there. `lock` is the library's, held: use
    /// `connect`, not this.
    pub(crate) fn open(home: &Path, lock: File) -> Result<Arc<Self>> {
        let engine = Self {
            index: Mutex::new(Index::open(&home.join(".index/library.db"))?),
            home: home.to_path_buf(),
            behind: AtomicBool::new(false),
            listeners: Mutex::default(),
            books: Mutex::default(),
            _lock: lock,
        };
        for made in [home.join(".trash"), home.join(".index/cache")] {
            std::fs::create_dir_all(made).map_err(oops)?;
        }
        // One that can't be brought up to date still opens: the files are the truth.
        engine
            .behind
            .store(engine.look_again(false).is_err(), Relaxed);
        Ok(Arc::new(engine))
    }

    /// Tries again to give the index what it couldn't take.
    pub(crate) fn catch_up(&self) {
        if self.behind.swap(false, Relaxed) && self.look_again(false).is_err() {
            self.behind.store(true, Relaxed);
        }
    }

    /// This engine, as someone. What they may do without a person's yes depends on who they are.
    pub fn hand_to(self: &Arc<Self>, caller: Caller) -> Arc<dyn Luce> {
        Arc::new(Hand {
            engine: self.clone(),
            caller,
        })
    }

    pub(crate) fn index(&self) -> MutexGuard<'_, Index> {
        // A panic in one command doesn't end the rest: the index is saved whole or not at all.
        self.index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn tell(&self, by: Caller, what: &str, item: Option<&str>, detail: Value) {
        let news = News {
            what: what.into(),
            item: item.map(String::from),
            detail,
            by,
        };
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        listeners.retain(|listener| listener.try_send(news.clone()).is_ok());
    }

    pub(crate) fn listen(&self) -> Receiver<News> {
        let (send, receive) = sync_channel(WAITING);
        self.listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(send);
        receive
    }

    /// A folder inside the library, from a name someone gave. Never outside it, never ours.
    pub(crate) fn folder(&self, folder: &str) -> Result<PathBuf> {
        let folder = folder.trim_matches('/');
        let path = Path::new(folder);
        let fine = path.components().all(|part| matches!(part, Component::Normal(name) if !name.to_string_lossy().starts_with('.')));
        let first = path
            .components()
            .next()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase());
        if !fine || first.is_some_and(|first| OURS.contains(&first.as_str())) {
            return Err(Error::new(
                Code::BadRequest,
                format!("“{folder}” can't be a folder in your library."),
            ));
        }
        let full = self.home.join(path);
        // A link could lead anywhere.
        let mut at = self.home.clone();
        for part in path.components() {
            at.push(part);
            if at.is_symlink() {
                return Err(Error::new(
                    Code::BadRequest,
                    format!("“{folder}” leads outside your library."),
                ));
            }
        }
        Ok(full)
    }

    /// A free place for a file named after its title.
    pub(crate) fn free_path(&self, folder: &Path, title: &str, own: Option<&Path>) -> PathBuf {
        let name = file_name(title);
        let mut path = folder.join(format!("{name}.luce"));
        let mut n = 2;
        // Changing only the case of a name finds the file itself on a Mac.
        let is_own = |path: &Path| {
            own.is_some_and(|own| {
                own == path
                    || own
                        .canonicalize()
                        .is_ok_and(|own| path.canonicalize().is_ok_and(|path| path == own))
            })
        };
        // A journal left by a file that is gone would be played back into the new one.
        while (path.exists() && !is_own(&path)) || (!path.exists() && journal(&path).exists()) {
            path = folder.join(format!("{name} {n}.luce"));
            n += 1;
        }
        path
    }

    pub(crate) fn find(&self, index: &Index, id: &str) -> Result<(Item, bool)> {
        index.item(id)?.ok_or_else(|| {
            Error::new(
                Code::NotFound,
                format!("There is nothing with the id {id} in your library."),
            )
        })
    }

    /// Opens an item's file, when it isn't in the trash.
    pub(crate) fn open_item(&self, index: &Index, id: &str) -> Result<LuceFile> {
        let (item, trashed) = self.find(index, id)?;
        if trashed {
            return Err(Error::new(
                Code::NotFound,
                format!("“{}” is in the trash. Restore it first.", item.title),
            ));
        }
        let path = Path::new(&item.path);
        let seen = index.stamp_of(id)?;
        let unseen = seen != stamp(path);
        match LuceFile::open(path) {
            Ok(mut file) if file.birth.id == id => {
                file.unseen = unseen;
                Ok(file)
            }
            Err(error) if path.exists() => Err(error),
            _ => Err(Error::new(
                Code::NotFound,
                format!("“{}” isn't where it was.", item.title),
            )
            .with(STALE.clone())),
        }
    }

    /// An item's facts, read from its file.
    pub(crate) fn item(&self, file: &LuceFile, trashed: bool) -> Result<Item> {
        let facts = file.facts()?;
        let chapters = file.chapters()?;
        let place = file.place()?;
        let folder = if trashed {
            file.state::<String>("trashed_from")?.unwrap_or_default()
        } else {
            let folder = file
                .path
                .parent()
                .and_then(|folder| folder.strip_prefix(&self.home).ok());
            folder
                .map(|folder| {
                    folder
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default()
        };
        Ok(Item {
            id: file.birth.id.clone(),
            kind: file.birth.kind,
            title: facts.title,
            author: facts.author,
            language: facts.language,
            format: file.birth.format.clone(),
            folder,
            tags: facts.tags,
            words: crate::file::all_words(&chapters),
            chapters: chapters.len() as u32,
            marks: file.marks()?.len() as u32,
            has_cover: file.has_data("cover")?,
            progress: place.progress,
            finished: facts.finished,
            added: file.birth.added,
            changed: file.state("changed")?.unwrap_or(file.birth.added),
            opened: file.state("opened")?,
            path: file.path.to_string_lossy().into_owned(),
        })
    }

    /// Tells the index what a file now says.
    pub(crate) fn keep(&self, index: &mut Index, file: &LuceFile, again: Again) -> Result<Item> {
        self.keep_as(index, file, false, again)
    }

    /// The file is saved by now, so nothing that goes wrong here may say it isn't.
    pub(crate) fn keep_as(
        &self,
        index: &mut Index,
        file: &LuceFile,
        trashed: bool,
        again: Again,
    ) -> Result<Item> {
        let item = self.item(file, trashed)?;
        // Keeping it says "seen", so what came from outside is read now or never.
        if index
            .keep(
                file,
                &item,
                trashed,
                if file.unseen {
                    Again::Everything
                } else {
                    again
                },
            )
            .is_err()
        {
            self.behind.store(true, Relaxed);
        }
        Ok(item)
    }

    /// Compares the folder with the index, and reads what changed outside Luce. Answers how many
    /// items there are. `all` reads every file again.
    pub(crate) fn look_again(&self, all: bool) -> Result<u64> {
        let mut index = self.index();
        let seen = index.seen()?;
        let by_path: HashMap<&str, &crate::index::Seen> =
            seen.iter().map(|seen| (seen.path.as_str(), seen)).collect();
        let mut here = HashSet::new();
        let mut news = Vec::new();
        let mut files = Vec::new();
        walk(&self.home, true, &mut files);
        let trash = self.home.join(".trash");
        walk(&trash, false, &mut files);
        let paths: HashSet<String> = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        for path in files {
            let name = path.to_string_lossy().into_owned();
            let known = by_path.get(name.as_str());
            if let Some(known) = known
                && !all
                && stamp(&path) == Some((known.size, known.stamp))
            {
                here.insert(known.id.clone());
                continue;
            }
            // One damaged file doesn't keep the rest from being read. It is left where it is.
            let Ok(mut file) = LuceFile::open(&path) else {
                continue;
            };
            let trashed = path.starts_with(&trash);
            let same_id = seen
                .iter()
                .find(|seen| seen.id == file.birth.id && seen.path != name);
            // The same id in two places is a copy someone made; the one we knew keeps the id. Unless
            // what is there now is another item: two files that swapped names.
            let still_there = |seen: &crate::index::Seen| {
                paths.contains(&seen.path)
                    && LuceFile::open(Path::new(&seen.path))
                        .is_ok_and(|file| file.birth.id == seen.id)
            };
            if (here.contains(&file.birth.id) || same_id.is_some_and(still_there))
                && file.take_new_id().is_err()
            {
                continue;
            }
            let Ok(item) = self.item(&file, trashed) else {
                continue;
            };
            index.keep(&file, &item, trashed, Again::Everything)?;
            here.insert(item.id.clone());
            let what = if known.is_some() || same_id.is_some() {
                "file.reloaded"
            } else {
                "item.added"
            };
            news.push((what, item.id));
        }
        for seen in &seen {
            if !here.contains(&seen.id) {
                index.forget(&seen.id)?;
                news.push(("item.gone", seen.id.clone()));
            }
        }
        let count = index.count()?;
        drop(index);
        for (what, id) in news {
            self.tell(Caller::App, what, Some(&id), Value::Null);
        }
        Ok(count)
    }
}

/// Where SQLite keeps a file's unfinished save.
fn journal(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-journal");
    name.into()
}

fn walk(folder: &Path, top: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `file_type` doesn't follow links, so the walk never leaves the library or goes round.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        // We hold the library's lock, so nobody is still making this one.
        if name.starts_with(".making-") {
            std::fs::remove_file(entry.path()).ok();
        }
        if name.starts_with('.') || (top && OURS.contains(&name.to_lowercase().as_str())) {
            continue;
        }
        if kind.is_dir() {
            walk(&entry.path(), false, out);
        } else if kind.is_file() && name.ends_with(".luce") {
            out.push(entry.path());
        }
    }
}

/// A title as a file name every system takes.
pub(crate) fn file_name(title: &str) -> String {
    let mut name = String::new();
    for c in title.trim().chars() {
        let c = if c.is_control()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            ' '
        } else {
            c
        };
        // File names end at 255 bytes; room is left for a number and the ending.
        if name.len() + c.len_utf8() > 180 {
            break;
        }
        if !(c == ' ' && name.ends_with(' ')) {
            name.push(c);
        }
    }
    let name = name.trim().trim_matches('.').trim();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let taken = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    match (name.is_empty(), taken) {
        (true, _) => "Untitled".into(),
        (_, true) => format!("{name}_"),
        _ => name.into(),
    }
}

struct Hand {
    engine: Arc<Engine>,
    caller: Caller,
}

impl Luce for Hand {
    fn call(&self, command: &str, args: Value) -> Result<Value> {
        commands::run(&self.engine, self.caller, command, args)
    }

    fn listen(&self) -> Result<Receiver<News>> {
        Ok(self.engine.listen())
    }
}
