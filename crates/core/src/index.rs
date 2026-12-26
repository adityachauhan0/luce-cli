//! The search index: what is in the library, and every word of it.
//!
//! Nothing here is the truth. All of it can be made again from the `.luce` files, and is, when a
//! file changed behind Luce's back or the index is gone.

use std::path::Path;

use luce_api::{Hit, Item, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::file::{LuceFile, is_cjk};
use crate::oops;

/// Raised when what is kept here changes: the old index is thrown away and made again.
const VERSION: i64 = 2;

const SCHEMA: &str = "
CREATE TABLE items(id TEXT PRIMARY KEY, path TEXT NOT NULL, item TEXT NOT NULL, source TEXT, size INTEGER NOT NULL, stamp INTEGER NOT NULL, trashed INTEGER NOT NULL DEFAULT 0);
CREATE INDEX items_source ON items(source);
CREATE TABLE texts(n INTEGER PRIMARY KEY, item TEXT NOT NULL, chapter INTEGER NOT NULL, block TEXT, what TEXT NOT NULL, dense INTEGER NOT NULL, text TEXT NOT NULL);
CREATE INDEX texts_item ON texts(item, block);
CREATE VIRTUAL TABLE words USING fts5(text, content='texts', content_rowid='n', tokenize='unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE runs USING fts5(text, content='texts', content_rowid='n', tokenize='trigram');
CREATE TRIGGER texts_in AFTER INSERT ON texts BEGIN INSERT INTO words(rowid,text) VALUES(new.n,new.text); END;
CREATE TRIGGER texts_out AFTER DELETE ON texts BEGIN INSERT INTO words(words,rowid,text) VALUES('delete',old.n,old.text); END;
CREATE TRIGGER runs_in AFTER INSERT ON texts WHEN new.dense BEGIN INSERT INTO runs(rowid,text) VALUES(new.n,new.text); END;
CREATE TRIGGER runs_out AFTER DELETE ON texts WHEN old.dense BEGIN INSERT INTO runs(runs,rowid,text) VALUES('delete',old.n,old.text); END;
";

pub struct Index {
    db: Connection,
}

/// Which of an item's words to read again.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Again {
    Nothing,
    /// The rows the file says were changed. A whole book or a long page is slow to read.
    Changed,
    Everything,
}

/// A file as the index last saw it.
pub struct Seen {
    pub id: String,
    pub path: String,
    pub size: i64,
    pub stamp: i64,
}

/// Size and time of a file, to tell whether it changed.
pub fn stamp(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    let time = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((meta.len() as i64, time.as_nanos() as i64))
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Ok(index) = Self::try_open(path) {
            return Ok(index);
        }
        // Damaged or from another version. It holds nothing that isn't in the files.
        for end in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(end);
            std::fs::remove_file(name).ok();
        }
        Self::try_open(path)
    }

    fn try_open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).map_err(oops)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .map_err(oops)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(oops)?;
        if version == 0 {
            db.execute_batch(&format!(
                "BEGIN; {SCHEMA} PRAGMA user_version={VERSION}; COMMIT;"
            ))
            .map_err(oops)?;
        } else if version != VERSION {
            return Err(oops("another version"));
        }
        db.query_row("SELECT count(*) FROM items", [], |_| Ok(()))
            .map_err(oops)?;
        Ok(Self { db })
    }

    pub fn seen(&self) -> Result<Vec<Seen>> {
        let mut find = self
            .db
            .prepare("SELECT id,path,size,stamp FROM items")
            .map_err(oops)?;
        let rows = find
            .query_map([], |row| {
                Ok(Seen {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    size: row.get(2)?,
                    stamp: row.get(3)?,
                })
            })
            .map_err(oops)?;
        rows.collect::<rusqlite::Result<_>>().map_err(oops)
    }

    pub fn items(&self, trashed: bool) -> Result<Vec<Item>> {
        let mut find = self
            .db
            .prepare_cached("SELECT item FROM items WHERE trashed=?1")
            .map_err(oops)?;
        let rows = find
            .query_map([trashed], |row| row.get::<_, String>(0))
            .map_err(oops)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row.map_err(oops)?).map_err(oops)?);
        }
        Ok(out)
    }

    pub fn count(&self) -> Result<u64> {
        self.db
            .query_row("SELECT count(*) FROM items WHERE trashed=0", [], |row| {
                row.get(0)
            })
            .map_err(oops)
    }

    pub fn item(&self, id: &str) -> Result<Option<(Item, bool)>> {
        let row = self
            .db
            .query_row("SELECT item,trashed FROM items WHERE id=?1", [id], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?))
            })
            .optional()
            .map_err(oops)?;
        row.map(|(item, trashed)| Ok((serde_json::from_str(&item).map_err(oops)?, trashed)))
            .transpose()
    }

    /// The size and time an item's file had when it was last read.
    pub fn stamp_of(&self, id: &str) -> Result<Option<(i64, i64)>> {
        self.db
            .query_row("SELECT size,stamp FROM items WHERE id=?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(oops)
    }

    /// The item made from this source, if it is in the library and not in the trash.
    pub fn by_source(&self, source: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT id FROM items WHERE source=?1 AND trashed=0",
                [source],
                |row| row.get(0),
            )
            .optional()
            .map_err(oops)
    }

    /// Keeps an item's facts, and the words that changed.
    pub fn keep(
        &mut self,
        file: &LuceFile,
        item: &Item,
        trashed: bool,
        again: Again,
    ) -> Result<()> {
        let (size, stamp) = stamp(&file.path).unwrap_or_default();
        let value = serde_json::to_string(item).map_err(oops)?;
        let tx = self.db.transaction().map_err(oops)?;
        tx.execute(
            "INSERT OR REPLACE INTO items(id,path,item,source,size,stamp,trashed) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![item.id, item.path, value, file.birth.source, size, stamp, trashed],
        )
        .map_err(oops)?;
        if again != Again::Nothing {
            let all = again == Again::Everything;
            let old = if all {
                "DELETE FROM texts WHERE item=?1"
            } else {
                "DELETE FROM texts WHERE item=?1 AND what<>'text'"
            };
            let about = all || file.touched.iter().any(|(table, _)| table != "blocks");
            if about {
                tx.execute(old, [&item.id]).map_err(oops)?;
            }
            let mut put = tx
                .prepare("INSERT INTO texts(item,chapter,block,what,dense,text) VALUES(?1,?2,?3,?4,?5,?6)")
                .map_err(oops)?;
            let mut put =
                |chapter: u32, block: Option<&str>, what: &str, text: &str| -> Result<()> {
                    if text.chars().all(|c| c.is_whitespace() || c == '\u{FFFC}') {
                        return Ok(());
                    }
                    // No text can pretend to be a match's edge.
                    let text = text.replace(['\u{2}', '\u{3}'], "");
                    put.execute(params![
                        item.id,
                        chapter,
                        block,
                        what,
                        text.chars().any(is_cjk),
                        text
                    ])
                    .map(drop)
                    .map_err(oops)
                };
            let name = [Some(item.title.as_str()), item.author.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            if about {
                put(0, None, "title", &name)?;
            }
            for chapter in if all { file.chapters()? } else { Vec::new() } {
                for block in file.blocks(chapter.index)? {
                    put(chapter.index, Some(&block.id), "text", &block.text)?;
                }
            }
            for (_, id) in file
                .touched
                .iter()
                .filter(|(table, _)| !all && table == "blocks")
            {
                tx.prepare_cached("DELETE FROM texts WHERE item=?1 AND block=?2 AND what='text'")
                    .and_then(|mut gone| gone.execute([&item.id, id]))
                    .map_err(oops)?;
                if let Some((chapter, block)) = file.block(id)? {
                    put(chapter, Some(id), "text", &block.text)?;
                }
            }
            for mark in if about { file.marks()? } else { Vec::new() } {
                put(mark.chapter, Some(&mark.start.block), "mark", &mark.quote)?;
                put(mark.chapter, Some(&mark.start.block), "note", &mark.note)?;
            }
        }
        tx.commit().map_err(oops)
    }

    pub fn forget(&mut self, id: &str) -> Result<()> {
        let tx = self.db.transaction().map_err(oops)?;
        tx.execute("DELETE FROM texts WHERE item=?1", [id])
            .map_err(oops)?;
        tx.execute("DELETE FROM items WHERE id=?1", [id])
            .map_err(oops)?;
        tx.commit().map_err(oops)
    }

    pub fn search(&self, query: &str, item: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
        let terms: Vec<&str> = query
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|term| !term.is_empty())
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let quoted = |term: &str| format!("\"{}\"", term.replace('"', "\"\""));
        let dense = query.chars().any(is_cjk);
        // Two characters of Chinese or Japanese are a whole word, and too short for `runs`.
        if dense && terms.iter().any(|term| term.chars().count() < 3) {
            return self.scan(&terms, item, limit);
        }
        let (table, ask) = if dense {
            (
                "runs",
                terms
                    .iter()
                    .map(|term| quoted(term))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        } else {
            // The last word may still be being typed.
            let mut all: Vec<String> = terms.iter().map(|term| quoted(term)).collect();
            if let Some(last) = all.last_mut()
                && !query.ends_with(char::is_whitespace)
            {
                last.push('*');
            }
            ("words", all.join(" "))
        };
        let sql = format!(
            "SELECT t.item,i.item,t.what,t.chapter,t.block,snippet({table},0,char(2),char(3),'…',24)
             FROM {table} JOIN texts t ON t.n={table}.rowid JOIN items i ON i.id=t.item
             WHERE {table} MATCH ?1 AND i.trashed=0 AND (?2 IS NULL OR t.item=?2)
             ORDER BY CASE t.what WHEN 'title' THEN 0 WHEN 'mark' THEN 1 WHEN 'note' THEN 1 ELSE 2 END, bm25({table}), t.n LIMIT ?3"
        );
        self.hits(&sql, params![ask, item, limit as i64])
    }

    fn scan(&self, terms: &[&str], item: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
        let sql = "SELECT t.item,i.item,t.what,t.chapter,t.block,
                replace(substr(t.text,max(1,instr(t.text,?1)-12),60),?1,char(2)||?1||char(3))
             FROM texts t JOIN items i ON i.id=t.item
             WHERE t.dense AND i.trashed=0 AND (?2 IS NULL OR t.item=?2)
               AND NOT EXISTS (SELECT 1 FROM json_each(?4) WHERE instr(t.text,value)=0)
             ORDER BY CASE t.what WHEN 'title' THEN 0 WHEN 'text' THEN 2 ELSE 1 END, t.n LIMIT ?3";
        let all = serde_json::to_string(terms).map_err(oops)?;
        self.hits(sql, params![terms[0], item, limit as i64, all])
    }

    fn hits(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<Hit>> {
        let mut find = self.db.prepare_cached(sql).map_err(oops)?;
        let rows = find
            .query_map(args, |row| {
                let title =
                    serde_json::from_str::<Item>(&row.get::<_, String>(1)?).map(|item| item.title);
                Ok(Hit {
                    item: row.get(0)?,
                    title: title.unwrap_or_default(),
                    what: row.get(2)?,
                    chapter: row.get(3)?,
                    chapter_title: String::new(),
                    block: row.get(4)?,
                    snippet: row.get(5)?,
                })
            })
            .map_err(oops)?;
        rows.collect::<rusqlite::Result<_>>().map_err(oops)
    }
}
