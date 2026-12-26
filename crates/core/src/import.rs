//! Turning a book or a web page into a `.luce` file. The source is copied in whole and never
//! touched, so a better parser can read it again one day.

use std::fs::File;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use luce_api::{Block, Chapter, Code, Error, ItemKind, Place, Result, Spot};
use luce_ingest::{BlockKind, Kind, Parsed};
use luce_ocr::{OcrError, ReadError};
use rusqlite::Transaction;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::file::{Birth, Facts, put_block, put_chapter, put_data, put_json, words};
use crate::oops;

pub fn hash_file(path: &Path) -> Result<String> {
    let missing = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => Error::new(
            Code::NotFound,
            format!("There is no file at {}.", path.display()),
        ),
        _ => Error::new(
            Code::Unreadable,
            format!("Luce can't read {}: {error}.", path.display()),
        ),
    };
    let mut file = File::open(path).map_err(missing)?;
    if file.metadata().map_err(missing)?.is_dir() {
        return Err(Error::new(
            Code::BadRequest,
            format!("{} is a folder. Give a file.", path.display()),
        ));
    }
    let mut hash = Sha256::new();
    let mut part = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut part).map_err(missing)?;
        if read == 0 {
            break;
        }
        hash.update(&part[..read]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn unreadable(error: luce_ingest::Error) -> Error {
    let mut message = error.to_string();
    if let Some(first) = message.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    if !message.ends_with('.') {
        message.push('.');
    }
    Error::new(Code::Unreadable, message)
}

/// Reads a file, whatever it is. `models` is where the scanned-page reader's models are kept; they
/// are fetched (21 MB, once) the first time a book is only pictures of pages.
pub fn read(path: &Path, models: &Path, progress: &dyn Fn(&str, usize, usize)) -> Result<Parsed> {
    let pages = |done, of| progress("pages", done, of);
    // A book that breaks the parser ends its own import, and never the Luce you are reading in.
    let first = catch_unwind(AssertUnwindSafe(|| {
        luce_ocr::read_file(path, models, &pages)
    }));
    let first = first.map_err(|_| {
        Error::new(
            Code::Unreadable,
            "This file is damaged in a way Luce doesn't understand.",
        )
    })?;
    let read = match first {
        Err(ReadError::Pages(OcrError::NotReady)) => {
            let of = luce_ocr::TOTAL_BYTES as usize;
            luce_ocr::ensure(models, &AtomicBool::new(false), &mut |done| progress("model", done as usize, of)).map_err(|error| {
                Error::new(Code::Unreadable, format!("This book is pictures of pages. Luce needs a small free model to read them, and couldn't fetch it: {error}."))
            })?;
            luce_ocr::read_file(path, models, &pages)
        }
        read => read,
    };
    read.map_err(|error| match error {
        ReadError::File(error) => unreadable(error),
        ReadError::Pages(error) => Error::new(
            Code::Unreadable,
            format!("This book is pictures of pages, and they couldn't be read: {error}."),
        ),
    })
}

fn format_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Epub => "epub",
        Kind::Pdf => "pdf",
        Kind::Txt => "txt",
        Kind::Markdown => "markdown",
        Kind::Article => "web",
        Kind::Mobi => "mobi",
        Kind::Azw3 => "azw3",
        Kind::Kfx => "kfx",
    }
}

pub fn birth(parsed: &Parsed, source: String) -> (Birth, Facts) {
    let birth = Birth {
        id: crate::new_id(),
        kind: if parsed.kind == Kind::Article {
            ItemKind::Article
        } else {
            ItemKind::Book
        },
        format: Some(format_of(parsed.kind).into()),
        source: Some(source),
        added: crate::now(),
    };
    let facts = Facts {
        title: parsed.title.clone(),
        author: parsed.author.clone(),
        language: parsed.language.clone(),
        ..Facts::default()
    };
    (birth, facts)
}

fn kind_name(kind: BlockKind) -> &'static str {
    match kind {
        BlockKind::Heading => "heading",
        BlockKind::Paragraph | BlockKind::Formula | BlockKind::Unseen => "paragraph",
        BlockKind::Quote => "quote",
        BlockKind::Verse => "verse",
        BlockKind::Figure => "figure",
        BlockKind::Caption => "caption",
        BlockKind::Table => "table_row",
    }
}

/// Puts a parsed book into a new file. `original` is the file it came from.
/// Pages about the book as a thing. Never the first page of what someone came to read.
fn front(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    [
        "cover",
        "titlepage",
        "title page",
        "imprint",
        "copyright",
        "copyright page",
        "colophon",
    ]
    .contains(&title.as_str())
}

pub fn fill(tx: &Transaction, parsed: &Parsed, original: Option<(&str, &[u8])>) -> Result<()> {
    for (n, chapter) in parsed.chapters.iter().enumerate() {
        let count = chapter.blocks.iter().map(|block| words(&block.text)).sum();
        let row = Chapter {
            index: n as u32,
            title: chapter.title.clone(),
            depth: chapter.depth,
            section: chapter.section.clone(),
            words: count,
        };
        put_chapter(tx, &row)?;
        for (at, block) in chapter.blocks.iter().enumerate() {
            let Value::Object(mut props) = serde_json::to_value(block).map_err(oops)? else {
                return Err(oops("a block that isn't an object"));
            };
            for name in ["kind", "text", "figure", "caption", "ids"] {
                props.remove(name);
            }
            // A link's place, as the block it lands on: a book's blocks are named by where they stand.
            let block = Block {
                id: format!("{n}.{at}"),
                kind: kind_name(block.kind).into(),
                text: block.text.clone(),
                props,
                parent: None,
            };
            put_block(tx, n as u32, at, &block)?;
        }
    }
    // A book opens where its own words begin, not at who published it.
    let start = parsed
        .chapters
        .iter()
        .position(|chapter| !front(&chapter.title))
        .unwrap_or(0);
    if start > 0 {
        let place = Place {
            chapter: start as u32,
            spot: Spot {
                block: format!("{start}.0"),
                at: 0,
            },
            progress: 0.0,
        };
        put_json(tx, "state", "place", &place)?;
    }
    if let Some(cover) = &parsed.cover {
        put_data(tx, "cover", cover, false)?;
    }
    for (name, data) in &parsed.pictures {
        put_data(tx, &format!("picture/{name}"), data, false)?;
    }
    for (name, data) in &parsed.fonts {
        put_data(tx, &format!("font/{name}"), data, false)?;
    }
    let look = json!({ "rtl": parsed.rtl, "writing": format!("{:?}", parsed.writing).to_lowercase(), "face": parsed.face });
    let mut extra: Vec<(&str, Value)> = vec![("look", look)];
    let mut add = |name, value: serde_json::Result<Value>| -> Result<()> {
        let value = value.map_err(oops)?;
        if !value.is_null() && value != json!([]) {
            extra.push((name, value));
        }
        Ok(())
    };
    add("sheets", serde_json::to_value(&parsed.sheets))?;
    add("narration", serde_json::to_value(&parsed.overlay))?;
    add("article", serde_json::to_value(&parsed.article))?;
    add("pronunciation", serde_json::to_value(&parsed.pls))?;
    add("regions", serde_json::to_value(&parsed.regions))?;
    add("print_pages", serde_json::to_value(&parsed.pagelist))?;
    for (name, value) in extra {
        put_data(
            tx,
            &format!("extra/{name}"),
            value.to_string().as_bytes(),
            true,
        )?;
    }
    if let Some(html) = &parsed.original_html {
        put_data(tx, "original.html", html.as_bytes(), true)?;
    }
    let fetched = parsed
        .original_file
        .as_ref()
        .map(|(end, data)| (end.as_str(), data.as_slice()));
    if let Some((end, data)) = original.or(fetched) {
        put_data(tx, &format!("original.{end}"), data, false)?;
    }
    Ok(())
}
