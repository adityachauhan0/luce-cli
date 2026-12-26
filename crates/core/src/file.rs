//! A `.luce` file: a SQLite database holding one book, article or page.
//!
//! Every change is one transaction, so it is saved whole or not at all. Every change that can be
//! undone is also kept as a step: the rows it touched, before and after. Undoing a step puts the
//! "before" rows back, whatever the change was, so new commands get undo for free.
//!
//! A file may come from a stranger. It is opened with SQLite's protections on, and refused when it
//! holds anything that runs (triggers, views).

use std::collections::hash_map::Entry;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use luce_api::{Block, Chapter, Code, Error, ItemKind, Mark, Place, Result, Spot, Step};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{now, oops};

/// "Luce" in a database's header, so the file can be told from any other.
const APPLICATION: i64 = 0x4C75_6365;
const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE meta(id TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE state(id TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE chapters(n INTEGER PRIMARY KEY, title TEXT NOT NULL, depth INTEGER NOT NULL, section TEXT, words INTEGER NOT NULL);
CREATE TABLE blocks(id TEXT PRIMARY KEY, chapter INTEGER NOT NULL, parent TEXT, pos REAL NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, props TEXT NOT NULL);
CREATE INDEX blocks_in_order ON blocks(chapter, pos);
CREATE TABLE marks(id TEXT PRIMARY KEY, chapter INTEGER NOT NULL, value TEXT NOT NULL);
CREATE TABLE files(name TEXT PRIMARY KEY, packed INTEGER NOT NULL, data BLOB NOT NULL);
CREATE TABLE steps(n INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, label TEXT NOT NULL, joins TEXT, rows TEXT NOT NULL, undone INTEGER NOT NULL DEFAULT 0);
";

/// Facts about the item that can be changed and undone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub title: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub finished: bool,
}

/// Facts set once, when the file is made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Birth {
    pub id: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub format: Option<String>,
    /// What it was made from: the original's SHA-256, or a web page's address.
    #[serde(default)]
    pub source: Option<String>,
    pub added: i64,
}

/// One row a step touched. `None` is "wasn't there".
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Touched {
    table: String,
    id: String,
    before: Option<Value>,
    after: Option<Value>,
}

pub struct LuceFile {
    db: Connection,
    pub path: PathBuf,
    pub birth: Birth,
    /// Changed outside Luce since the index last read it.
    pub unseen: bool,
    /// The rows changed since it was opened, by table and id, for the index to read again.
    pub touched: Vec<(String, String)>,
}

fn setup(db: &Connection) -> Result<()> {
    db.busy_timeout(Duration::from_secs(5)).map_err(oops)?;
    for (config, on) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        db.set_db_config(config, on).map_err(oops)?;
    }
    // One file, always: no side files left beside it to lose. `fullfsync` makes a Mac really
    // write to the disk, not only to the disk's own memory.
    db.execute_batch(
        "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON; PRAGMA cell_size_check=ON;",
    )
    .map_err(oops)
}

impl LuceFile {
    /// Makes a new file. `fill` puts the content in; if it fails, no file is left.
    pub fn create(
        path: &Path,
        birth: Birth,
        facts: &Facts,
        fill: impl FnOnce(&Transaction) -> Result<()>,
    ) -> Result<Self> {
        // Made beside its place under a hidden name, then moved in: a half-made file is never seen.
        let making = path.with_file_name(format!(".making-{}", birth.id));
        let made = (|| {
            let mut db = Connection::open(&making).map_err(oops)?;
            setup(&db)?;
            let tx = db.transaction().map_err(oops)?;
            tx.execute_batch(SCHEMA).map_err(oops)?;
            tx.pragma_update(None, "application_id", APPLICATION)
                .map_err(oops)?;
            tx.pragma_update(None, "user_version", VERSION)
                .map_err(oops)?;
            put_json(&tx, "state", "birth", &birth)?;
            put_json(&tx, "meta", "facts", facts)?;
            fill(&tx)?;
            tx.commit().map_err(oops)?;
            db.close().map_err(|(_, error)| oops(error))?;
            // Never over something that is there.
            std::fs::hard_link(&making, path)
                .or_else(|_| {
                    if path.exists() {
                        return Err(std::io::ErrorKind::AlreadyExists.into());
                    }
                    std::fs::rename(&making, path)
                })
                .map_err(oops)
        })();
        std::fs::remove_file(&making).ok();
        made?;
        Self::open(path)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let unreadable = |why: &str| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Error::new(Code::Unreadable, format!("{name} can't be opened: {why}."))
        };
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(path, flags).map_err(|_| {
            if path.exists() {
                unreadable("Luce isn't allowed to, or it is damaged")
            } else {
                Error::new(
                    Code::NotFound,
                    format!("{} isn't there any more.", path.display()),
                )
            }
        })?;
        let number = |name: &str| db.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
        if number("application_id")
            .map_err(|_| unreadable("it isn't a Luce file, or it is damaged"))?
            != APPLICATION
        {
            return Err(unreadable("it isn't a Luce file"));
        }
        if number("user_version").map_err(oops)? > VERSION {
            return Err(unreadable("it was made by a newer Luce"));
        }
        let runs: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type IN ('trigger','view')",
                [],
                |row| row.get(0),
            )
            .map_err(oops)?;
        if runs > 0 {
            return Err(unreadable("it holds something that isn't text"));
        }
        setup(&db)?;
        let birth: Birth =
            get_json(&db, "state", "birth")?.ok_or_else(|| unreadable("it is damaged"))?;
        // Files and folders are named after the id, and this one may be a stranger's.
        if !(1..=64).contains(&birth.id.len())
            || !birth.id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(unreadable("it is damaged"));
        }
        Ok(Self {
            db,
            path: path.to_path_buf(),
            birth,
            unseen: false,
            touched: Vec::new(),
        })
    }

    pub fn facts(&self) -> Result<Facts> {
        Ok(get_json(&self.db, "meta", "facts")?.unwrap_or_default())
    }

    /// A small thing that isn't undone: your place, when it was opened, a page's version.
    pub fn state<T: for<'a> Deserialize<'a>>(&self, name: &str) -> Result<Option<T>> {
        get_json(&self.db, "state", name)
    }

    pub fn set_state<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        put_json(&self.db, "state", name, value)
    }

    pub fn clear_state(&self, name: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM state WHERE id=?1", [name])
            .map(drop)
            .map_err(oops)
    }

    /// A copy of this file made outside Luce becomes its own item.
    pub fn take_new_id(&mut self) -> Result<()> {
        self.birth.id = crate::new_id();
        self.set_state("birth", &self.birth.clone())
    }

    pub fn place(&self) -> Result<Place> {
        Ok(self.state("place")?.unwrap_or_default())
    }

    pub fn version(&self) -> Result<i64> {
        Ok(self.state("version")?.unwrap_or(0))
    }

    pub fn chapters(&self) -> Result<Vec<Chapter>> {
        if self.birth.kind == ItemKind::Page {
            let words = match self.state("words")? {
                Some(words) => words,
                None => page_words(&self.db)?,
            };
            let title = self.facts()?.title;
            return Ok(vec![Chapter {
                index: 0,
                title,
                depth: 0,
                section: None,
                words,
            }]);
        }
        let mut find = self
            .db
            .prepare_cached("SELECT n,title,depth,section,words FROM chapters ORDER BY n")
            .map_err(oops)?;
        let rows = find.query_map([], |row| {
            Ok(Chapter {
                index: row.get(0)?,
                title: row.get(1)?,
                depth: row.get(2)?,
                section: row.get(3)?,
                words: row.get(4)?,
            })
        });
        rows.map_err(oops)?
            .collect::<rusqlite::Result<_>>()
            .map_err(oops)
    }

    /// A chapter's blocks as they are read: each followed by what is inside it.
    pub fn blocks(&self, chapter: u32) -> Result<Vec<Block>> {
        blocks(&self.db, chapter)
    }

    pub fn block(&self, id: &str) -> Result<Option<(u32, Block)>> {
        let row = self
            .db
            .query_row(
                "SELECT chapter,id,parent,kind,text,props FROM blocks WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(oops)?;
        Ok(row.map(|(chapter, id, parent, kind, text, props)| {
            (
                chapter,
                Block {
                    id,
                    kind,
                    text,
                    parent,
                    props: serde_json::from_str(&props).unwrap_or_default(),
                },
            )
        }))
    }

    pub fn marks(&self) -> Result<Vec<Mark>> {
        let mut find = self
            .db
            .prepare_cached("SELECT value FROM marks ORDER BY chapter")
            .map_err(oops)?;
        let rows = find
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(oops)?;
        let mut marks = Vec::new();
        for row in rows {
            if let Ok(mark) = serde_json::from_str::<Mark>(&row.map_err(oops)?) {
                // The file may have been copied, which gives it a new id.
                marks.push(Mark {
                    item: self.birth.id.clone(),
                    ..mark
                });
            }
        }
        Ok(marks)
    }

    /// A picture, the cover, the original, or anything else kept whole.
    pub fn data(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let row = self
            .db
            .query_row(
                "SELECT packed,data FROM files WHERE name=?1",
                [name],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(oops)?;
        let Some((packed, data)) = row else {
            return Ok(None);
        };
        if !packed {
            return Ok(Some(data));
        }
        // A small file can claim to unpack to a huge one.
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(&data[..])
            .take(512 << 20)
            .read_to_end(&mut out)
            .map_err(oops)?;
        Ok(Some(out))
    }

    /// Keeps a file inside this one. Not undone: a block that shows it may come and go.
    pub fn add_data(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let tx = self.db.transaction().map_err(oops)?;
        put_data(&tx, name, data, false)?;
        tx.commit().map_err(oops)
    }

    pub fn has_data(&self, name: &str) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE name=?1)",
                [name],
                |row| row.get(0),
            )
            .map_err(oops)
    }

    pub fn data_names(&self) -> Result<Vec<String>> {
        let mut find = self
            .db
            .prepare("SELECT name FROM files ORDER BY name")
            .map_err(oops)?;
        let rows = find.query_map([], |row| row.get(0)).map_err(oops)?;
        rows.collect::<rusqlite::Result<_>>().map_err(oops)
    }

    /// Makes one change that can be undone, whole or not at all.
    ///
    /// `joins`: a change with the same name straight after, within a few seconds, becomes part of
    /// the same step, so undo takes back a run of typing and not one letter.
    pub fn change<T>(
        &mut self,
        label: &str,
        joins: Option<&str>,
        make: impl FnOnce(&mut Change) -> Result<T>,
    ) -> Result<T> {
        let tx = self.db.transaction().map_err(oops)?;
        let mut change = Change {
            tx: &tx,
            touched: Vec::new(),
            at: Default::default(),
        };
        let made = make(&mut change)?;
        let mut touched = change.touched;
        touched.retain(|row| row.before != row.after);
        if !touched.is_empty() {
            let at = now();
            // After an undo, a step of its own, whatever came before.
            let undid = tx
                .execute("DELETE FROM steps WHERE undone=1", [])
                .map_err(oops)?
                > 0;
            let last = tx
                .query_row(
                    "SELECT n,at,joins FROM steps ORDER BY n DESC LIMIT 1",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(oops)?;
            match last {
                Some((n, before, Some(name)))
                    if !undid && Some(name.as_str()) == joins && at - before < 3000 =>
                {
                    let rows: String = tx
                        .query_row("SELECT rows FROM steps WHERE n=?1", [n], |row| row.get(0))
                        .map_err(oops)?;
                    let mut all: Vec<Touched> = serde_json::from_str(&rows).map_err(oops)?;
                    for row in touched.iter().cloned() {
                        match all
                            .iter_mut()
                            .find(|old| old.table == row.table && old.id == row.id)
                        {
                            Some(old) => old.after = row.after,
                            None => all.push(row),
                        }
                    }
                    let rows = serde_json::to_string(&all).map_err(oops)?;
                    tx.execute(
                        "UPDATE steps SET at=?2, rows=?3 WHERE n=?1",
                        params![n, at, rows],
                    )
                    .map_err(oops)?;
                }
                _ => {
                    let rows = serde_json::to_string(&touched).map_err(oops)?;
                    tx.execute(
                        "INSERT INTO steps(at,label,joins,rows) VALUES(?1,?2,?3,?4)",
                        params![at, label, joins, rows],
                    )
                    .map_err(oops)?;
                }
            }
            after_change(&tx, &touched)?;
        }
        tx.commit().map_err(oops)?;
        self.touched
            .extend(touched.into_iter().map(|row| (row.table, row.id)));
        Ok(made)
    }

    pub fn steps(&self, limit: usize) -> Result<Vec<Step>> {
        let mut find = self
            .db
            .prepare("SELECT n,at,label,undone FROM steps ORDER BY n DESC LIMIT ?1")
            .map_err(oops)?;
        let rows = find
            .query_map([limit as i64], |row| {
                Ok(Step {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    label: row.get(2)?,
                    undone: row.get(3)?,
                })
            })
            .map_err(oops)?;
        rows.collect::<rusqlite::Result<_>>().map_err(oops)
    }

    /// Takes back the last step, or with `redo` puts back the last one taken back.
    pub fn step(&mut self, redo: bool) -> Result<Step> {
        let tx = self.db.transaction().map_err(oops)?;
        let find = if redo {
            "SELECT n,at,label,rows FROM steps WHERE undone=1 ORDER BY n LIMIT 1"
        } else {
            "SELECT n,at,label,rows FROM steps WHERE undone=0 ORDER BY n DESC LIMIT 1"
        };
        let row = tx
            .query_row(find, [], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .optional()
            .map_err(oops)?;
        let Some((id, at, label, rows)) = row else {
            let what = if redo {
                "There is nothing to redo."
            } else {
                "There is nothing to undo."
            };
            return Err(Error::new(Code::NotFound, what));
        };
        let mut touched: Vec<Touched> = serde_json::from_str(&rows).map_err(oops)?;
        if !redo {
            touched.reverse();
            // Going back: what was before is what comes after.
            touched
                .iter_mut()
                .for_each(|row| std::mem::swap(&mut row.before, &mut row.after));
        }
        for row in &touched {
            put_row(&tx, &row.table, &row.id, row.after.as_ref())?;
        }
        // Typing after an undo starts a step of its own.
        tx.execute(
            "UPDATE steps SET undone=?2, joins=NULL WHERE n=?1",
            params![id, !redo],
        )
        .map_err(oops)?;
        after_change(&tx, &touched)?;
        tx.commit().map_err(oops)?;
        self.touched
            .extend(touched.into_iter().map(|row| (row.table, row.id)));
        Ok(Step {
            id,
            at,
            label,
            undone: !redo,
        })
    }

    /// Checks the whole file. Slow on a big one.
    pub fn check(&self) -> Result<bool> {
        self.db
            .query_row("PRAGMA integrity_check", [], |row| {
                Ok(row.get::<_, String>(0)? == "ok")
            })
            .map_err(oops)
    }
}

fn after_change(tx: &Transaction, touched: &[Touched]) -> Result<()> {
    if touched.iter().any(|row| row.table == "blocks") {
        // By the clock and not by one: the same page changed on two computers never has one
        // version for two texts.
        let version = (get_json::<i64>(tx, "state", "version")?.unwrap_or(0) + 1).max(now());
        put_json(tx, "state", "version", &version)?;
        // Counted by what changed: a long page isn't read through at every letter.
        let count = |row: &Option<Value>| {
            row.as_ref()
                .and_then(|row| row["text"].as_str())
                .map_or(0, words)
        };
        let all = match get_json::<u64>(tx, "state", "words")? {
            Some(all) => touched.iter().fold(all, |all, row| {
                if row.table == "blocks" {
                    (all + count(&row.after)).saturating_sub(count(&row.before))
                } else {
                    all
                }
            }),
            None => page_words(tx)?,
        };
        put_json(tx, "state", "words", &all)?;
    }
    put_json(tx, "state", "changed", &now())
}

fn page_words(db: &Connection) -> Result<u64> {
    Ok(blocks(db, 0)?.iter().map(|block| words(&block.text)).sum())
}

/// A change being made. Everything written through it can be undone.
pub struct Change<'a> {
    tx: &'a Transaction<'a>,
    touched: Vec<Touched>,
    /// Where each row is in `touched`.
    at: std::collections::HashMap<(String, String), usize>,
}

impl Change<'_> {
    fn put(&mut self, table: &str, id: &str, after: Option<Value>) -> Result<()> {
        match self.at.entry((table.into(), id.into())) {
            Entry::Occupied(at) => self.touched[*at.get()].after = after.clone(),
            Entry::Vacant(at) => {
                at.insert(self.touched.len());
                let before = get_row(self.tx, table, id)?;
                self.touched.push(Touched {
                    table: table.into(),
                    id: id.into(),
                    before,
                    after: after.clone(),
                });
            }
        }
        put_row(self.tx, table, id, after.as_ref())
    }

    pub fn facts(&self) -> Result<Facts> {
        Ok(get_json(self.tx, "meta", "facts")?.unwrap_or_default())
    }

    pub fn set_facts(&mut self, facts: &Facts) -> Result<()> {
        let value = serde_json::to_string(facts).map_err(oops)?;
        self.put("meta", "facts", Some(json!({ "value": value })))
    }

    pub fn set_mark(&mut self, mark: &Mark) -> Result<()> {
        let value = serde_json::to_string(mark).map_err(oops)?;
        self.put(
            "marks",
            &mark.id,
            Some(json!({ "chapter": mark.chapter, "value": value })),
        )
    }

    pub fn remove_mark(&mut self, id: &str) -> Result<()> {
        self.put("marks", id, None)
    }

    pub fn version(&self) -> Result<i64> {
        Ok(get_json(self.tx, "state", "version")?.unwrap_or(0))
    }

    fn row(&self, id: &str) -> Result<Map<String, Value>> {
        match get_row(self.tx, "blocks", id)? {
            Some(Value::Object(row)) => Ok(row),
            _ => Err(Error::new(
                Code::NotFound,
                format!("There is no block {id} in this page."),
            )),
        }
    }

    /// The blocks directly inside `parent`, in order, leaving out `but`.
    fn inside(&self, parent: Option<&str>, but: &str) -> Result<Vec<(String, f64)>> {
        let mut find = self
            .tx
            .prepare_cached("SELECT id,pos FROM blocks WHERE chapter=0 AND parent IS ?1 AND id<>?2 ORDER BY pos,id")
            .map_err(oops)?;
        let rows = find
            .query_map(params![parent, but], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(oops)?;
        rows.collect::<rusqlite::Result<_>>().map_err(oops)
    }

    /// Room for a block after `after`, or first inside `parent`.
    fn room(&mut self, parent: Option<&str>, after: Option<&str>, but: &str) -> Result<f64> {
        let low: Option<f64> = after
            .map(|after| {
                self.tx
                    .query_row("SELECT pos FROM blocks WHERE id=?1 AND chapter=0 AND parent IS ?2 AND id<>?3", params![after, parent, but], |row| row.get(0))
                    .optional()
                    .map_err(oops)?
                    .ok_or_else(|| Error::new(Code::NotFound, format!("Block {after} isn't in that place.")))
            })
            .transpose()?;
        let next: Option<f64> = self
            .tx
            .prepare_cached(
                "SELECT pos FROM blocks WHERE chapter=0 AND parent IS ?1 AND id<>?2 AND (?3 IS NULL OR (pos,id)>(?3,?4)) AND pos>=ifnull(?3,-9e999) ORDER BY pos,id LIMIT 1",
            )
            .and_then(|mut find| find.query_row(params![parent, but, low, after], |row| row.get(0)).optional())
            .map_err(oops)?;
        let pos = match (low, next) {
            (None, None) => 0.0,
            (None, Some(high)) => high - 1.0,
            (Some(low), None) => low + 1.0,
            (Some(low), Some(high)) => (low + high) / 2.0,
        };
        let clear = |other: Option<f64>| other.is_none_or(|other| (other - pos).abs() >= 1e-9);
        if clear(low) && clear(next) {
            return Ok(pos);
        }
        // Crowded. The blocks after this one move up, as few as make room: each one moved is kept
        // in the history, and a long page has thousands.
        let all = self.inside(parent, but)?;
        let spot = after.map_or(0, |after| {
            1 + all.iter().position(|(id, _)| id == after).unwrap_or(0)
        });
        let Some(low) = low.filter(|low| low.abs() < 1e12) else {
            // The numbers themselves are odd: count them all anew, with a place left at `spot`.
            for (at, (id, _)) in all.iter().enumerate() {
                self.put_at(id, (at + usize::from(at >= spot)) as f64)?;
            }
            return Ok(spot as f64);
        };
        let mut many = 32;
        let step = loop {
            // Up to the end of the page there is all the room in the world.
            let Some((_, high)) = all.get(spot + many) else {
                break 1.0;
            };
            let step = (high - low) / (many + 2) as f64;
            if step > 1e-3 {
                break step;
            }
            many *= 2;
        };
        for (at, (id, _)) in all[spot..].iter().take(many).enumerate() {
            self.put_at(id, low + step * (at + 2) as f64)?;
        }
        Ok(low + step)
    }

    fn put_at(&mut self, id: &str, pos: f64) -> Result<()> {
        let mut row = self.row(id)?;
        row.insert("pos".into(), json!(pos));
        self.put("blocks", id, Some(Value::Object(row)))
    }

    pub fn insert(&mut self, block: &Block, after: Option<&str>) -> Result<String> {
        let id = if block.id.is_empty() {
            crate::new_id()
        } else {
            block.id.clone()
        };
        if get_row(self.tx, "blocks", &id)?.is_some() {
            return Err(Error::new(
                Code::BadRequest,
                format!("There already is a block {id}."),
            ));
        }
        let mut parent = block.parent.clone();
        if parent.is_none()
            && let Some(after) = after
        {
            parent = self
                .row(after)?
                .get("parent")
                .and_then(Value::as_str)
                .map(String::from);
        }
        if let Some(parent) = &parent {
            self.row(parent)?;
        }
        let pos = self.room(parent.as_deref(), after, &id)?;
        let props = Value::Object(block.props.clone()).to_string();
        let row = json!({ "chapter": 0, "parent": parent, "pos": pos, "kind": block.kind, "text": block.text, "props": props });
        self.put("blocks", &id, Some(row))?;
        Ok(id)
    }

    pub fn set(
        &mut self,
        id: &str,
        kind: Option<&str>,
        text: Option<&str>,
        props: &Map<String, Value>,
    ) -> Result<()> {
        let mut row = self.row(id)?;
        if let Some(kind) = kind {
            row.insert("kind".into(), json!(kind));
        }
        if let Some(text) = text {
            let old = row
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.follow(id, &old, text)?;
            row.insert("text".into(), json!(text));
        }
        if !props.is_empty() {
            let old = row.get("props").and_then(Value::as_str).unwrap_or("{}");
            let mut all: Map<String, Value> = serde_json::from_str(old).unwrap_or_default();
            for (name, value) in props {
                if value.is_null() {
                    all.remove(name);
                } else {
                    all.insert(name.clone(), value.clone());
                }
            }
            row.insert("props".into(), json!(Value::Object(all).to_string()));
        }
        self.put("blocks", id, Some(Value::Object(row)))
    }

    /// Highlights stay on their words when the words around them change.
    fn follow(&mut self, id: &str, old: &str, new: &str) -> Result<()> {
        let same = |a: &mut dyn Iterator<Item = (char, char)>| {
            a.take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>()
        };
        let head = same(&mut old.chars().zip(new.chars()));
        let tail = same(&mut old[head..].chars().rev().zip(new[head..].chars().rev()));
        // `old[head..gone]` became `new[head..come]`.
        let (gone, come) = (old.len() - tail, new.len() - tail);
        let moved = |at: usize, starts: bool| {
            // What is typed right before a highlight, or right after it, isn't part of it.
            if at < head || (at == head && !(starts && head == gone)) {
                at
            } else if at >= gone {
                at - gone + come
            } else {
                // Inside what was replaced: its end.
                come
            }
        };
        let marks: Vec<String> = {
            let mut find = self
                .tx
                .prepare_cached("SELECT value FROM marks WHERE instr(value,?1)>0")
                .map_err(oops)?;
            let rows = find.query_map([id], |row| row.get(0)).map_err(oops)?;
            rows.collect::<rusqlite::Result<_>>().map_err(oops)?
        };
        for mut mark in marks
            .iter()
            .filter_map(|mark| serde_json::from_str::<Mark>(mark).ok())
        {
            let before = mark.clone();
            for (spot, starts) in [(&mut mark.start, true), (&mut mark.end, false)] {
                if spot.block == id {
                    spot.at = moved(spot.at as usize, starts) as u32;
                }
            }
            if mark.start.block == mark.end.block {
                mark.end.at = mark.end.at.max(mark.start.at);
            }
            // Changed on both sides at once: look for the words themselves in what is new there. The
            // same words further off are other words.
            let near = head.min(mark.start.at as usize)..=come.max(mark.end.at as usize);
            if before.start.block == id
                && before.end.block == id
                && let Some(words) = old.get(before.start.at as usize..before.end.at as usize)
                && new.get(mark.start.at as usize..mark.end.at as usize) != Some(words)
                && !words.is_empty()
                && let Some((at, _)) = new
                    .match_indices(words)
                    .filter(|(at, _)| near.contains(at) && near.contains(&(at + words.len())))
                    .min_by_key(|(at, _)| at.abs_diff(before.start.at as usize))
            {
                mark.start.at = at as u32;
                mark.end.at = (at + words.len()) as u32;
            }
            if mark != before {
                self.set_mark(&mark)?;
            }
        }
        Ok(())
    }

    pub fn move_block(
        &mut self,
        id: &str,
        parent: Option<&str>,
        after: Option<&str>,
    ) -> Result<()> {
        let mut row = self.row(id)?;
        let mut up = parent.map(String::from);
        let mut passed = std::collections::HashSet::new();
        while let Some(at) = up {
            // Going round without meeting `id`: a damaged file, where blocks already hold each other.
            if at == id || !passed.insert(at.clone()) {
                return Err(Error::new(
                    Code::BadRequest,
                    "A block can't go inside itself.",
                ));
            }
            up = self
                .row(&at)?
                .get("parent")
                .and_then(Value::as_str)
                .map(String::from);
        }
        let pos = self.room(parent, after, id)?;
        row.insert("parent".into(), json!(parent));
        row.insert("pos".into(), json!(pos));
        self.put("blocks", id, Some(Value::Object(row)))
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.row(id)?;
        let mut going = vec![id.to_string()];
        while let Some(id) = going.pop() {
            going.extend(self.inside(Some(&id), "")?.into_iter().map(|(id, _)| id));
            self.put("blocks", &id, None)?;
        }
        Ok(())
    }
}

/// The columns of each table a step can touch, beside its id.
fn columns(table: &str) -> Result<&'static [&'static str]> {
    match table {
        "meta" => Ok(&["value"]),
        "marks" => Ok(&["chapter", "value"]),
        "blocks" => Ok(&["chapter", "parent", "pos", "kind", "text", "props"]),
        // Steps come from the file, and the file may come from a stranger.
        _ => Err(Error::new(
            Code::Unreadable,
            "This file's history is damaged.",
        )),
    }
}

fn get_row(db: &Connection, table: &str, id: &str) -> Result<Option<Value>> {
    use rusqlite::types::ValueRef;
    let columns = columns(table)?;
    let sql = format!("SELECT {} FROM {table} WHERE id=?1", columns.join(","));
    db.prepare_cached(&sql)
        .and_then(|mut find| {
            find.query_row([id], |row| {
                let mut out = Map::new();
                for (at, name) in columns.iter().enumerate() {
                    let value = match row.get_ref(at)? {
                        ValueRef::Integer(number) => json!(number),
                        ValueRef::Real(number) => json!(number),
                        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                        _ => Value::Null,
                    };
                    out.insert((*name).into(), value);
                }
                Ok(Value::Object(out))
            })
            .optional()
        })
        .map_err(oops)
}

fn put_row(db: &Connection, table: &str, id: &str, row: Option<&Value>) -> Result<()> {
    use rusqlite::types::Value as Sql;
    let columns = columns(table)?;
    let Some(row) = row else {
        return db
            .execute(&format!("DELETE FROM {table} WHERE id=?1"), [id])
            .map(drop)
            .map_err(oops);
    };
    let mut values = vec![Sql::Text(id.into())];
    for name in columns {
        values.push(match &row[*name] {
            Value::String(text) => Sql::Text(text.clone()),
            Value::Number(number) => match number.as_i64() {
                Some(whole) => Sql::Integer(whole),
                None => Sql::Real(number.as_f64().unwrap_or(0.0)),
            },
            _ => Sql::Null,
        });
    }
    let marks = vec!["?"; values.len()].join(",");
    let sql = format!(
        "INSERT OR REPLACE INTO {table}(id,{}) VALUES({marks})",
        columns.join(",")
    );
    db.prepare_cached(&sql)
        .and_then(|mut put| put.execute(rusqlite::params_from_iter(values)))
        .map(drop)
        .map_err(oops)
}

fn get_json<T: for<'a> Deserialize<'a>>(
    db: &Connection,
    table: &str,
    id: &str,
) -> Result<Option<T>> {
    let text = db
        .query_row(
            &format!("SELECT value FROM {table} WHERE id=?1"),
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(oops)?;
    text.map(|text| serde_json::from_str(&text).map_err(oops))
        .transpose()
}

pub fn put_json<T: Serialize>(db: &Connection, table: &str, id: &str, value: &T) -> Result<()> {
    let text = serde_json::to_string(value).map_err(oops)?;
    db.execute(
        &format!("INSERT OR REPLACE INTO {table}(id,value) VALUES(?1,?2)"),
        [id, &text],
    )
    .map(drop)
    .map_err(oops)
}

fn blocks(db: &Connection, chapter: u32) -> Result<Vec<Block>> {
    let mut find = db
        .prepare_cached(
            "SELECT id,parent,kind,text,props FROM blocks WHERE chapter=?1 ORDER BY pos,id",
        )
        .map_err(oops)?;
    let rows = find
        .query_map([chapter], |row| {
            let props: String = row.get(4)?;
            Ok(Block {
                id: row.get(0)?,
                parent: row.get(1)?,
                kind: row.get(2)?,
                text: row.get(3)?,
                props: serde_json::from_str(&props).unwrap_or_default(),
            })
        })
        .map_err(oops)?;
    let all: Vec<Block> = rows.collect::<rusqlite::Result<_>>().map_err(oops)?;
    if all.iter().all(|block| block.parent.is_none()) {
        return Ok(all);
    }
    let known: std::collections::HashSet<String> =
        all.iter().map(|block| block.id.clone()).collect();
    let mut inside: std::collections::HashMap<Option<String>, Vec<Block>> = Default::default();
    for block in all {
        // A block whose holder is missing is shown at the top, never lost.
        let parent = block.parent.clone().filter(|parent| known.contains(parent));
        inside.entry(parent).or_default().push(block);
    }
    let mut out = Vec::new();
    let mut next = inside.remove(&None).unwrap_or_default();
    next.reverse();
    while let Some(block) = next.pop() {
        if let Some(mut within) = inside.remove(&Some(block.id.clone())) {
            within.reverse();
            out.push(block);
            next.extend(within);
        } else {
            out.push(block);
        }
    }
    // Two blocks holding each other: only a damaged file has them.
    out.extend(inside.into_values().flatten());
    Ok(out)
}

/// For filling a new file.
pub fn put_chapter(tx: &Transaction, chapter: &Chapter) -> Result<()> {
    tx.prepare_cached("INSERT INTO chapters(n,title,depth,section,words) VALUES(?1,?2,?3,?4,?5)")
        .and_then(|mut put| {
            put.execute(params![
                chapter.index,
                chapter.title,
                chapter.depth,
                chapter.section,
                chapter.words
            ])
        })
        .map(drop)
        .map_err(oops)
}

pub fn put_block(tx: &Transaction, chapter: u32, pos: usize, block: &Block) -> Result<()> {
    let props = Value::Object(block.props.clone()).to_string();
    tx.prepare_cached(
        "INSERT INTO blocks(id,chapter,parent,pos,kind,text,props) VALUES(?1,?2,?3,?4,?5,?6,?7)",
    )
    .and_then(|mut put| {
        put.execute(params![
            block.id,
            chapter,
            block.parent,
            pos as f64,
            block.kind,
            block.text,
            props
        ])
    })
    .map(drop)
    .map_err(oops)
}

/// Keeps something whole. `pack` for text-like data; pictures and books are packed already.
pub fn put_data(tx: &Transaction, name: &str, data: &[u8], pack: bool) -> Result<()> {
    let packed;
    let data = if pack {
        let mut out =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        out.write_all(data).map_err(oops)?;
        packed = out.finish().map_err(oops)?;
        &packed[..]
    } else {
        data
    };
    tx.execute(
        "INSERT OR REPLACE INTO files(name,packed,data) VALUES(?1,?2,?3)",
        params![name, pack, data],
    )
    .map(drop)
    .map_err(oops)
}

/// Words as a person counts them; Chinese and Japanese by the character.
pub fn words(text: &str) -> u64 {
    let mut count = 0;
    let mut inside = false;
    for c in text.chars() {
        if is_cjk(c) {
            count += 1;
            inside = false;
        } else if c.is_alphanumeric() {
            count += u64::from(!inside);
            inside = true;
        } else if c.is_whitespace() || matches!(c, '—' | '–' | '/') {
            inside = false;
        }
    }
    count
}

/// All the words of some chapters. A damaged file can claim more than a number holds.
pub fn all_words(chapters: &[Chapter]) -> u64 {
    chapters
        .iter()
        .fold(0, |all, chapter| all.saturating_add(chapter.words))
}

/// Written without spaces between words.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF | 0x0E00..=0x0EFF)
}

/// Whether a spot is a real place in a block's text.
pub fn fits(block: &Block, spot: &Spot) -> bool {
    block.text.is_char_boundary(spot.at as usize)
}
