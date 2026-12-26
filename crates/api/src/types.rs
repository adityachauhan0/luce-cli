//! The things commands take and give. Every field a file may lack has a default, so an older or
//! newer Luce can read the same answer.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Book,
    Article,
    Page,
}

/// One `.luce` file, as a list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: ItemKind,
    pub title: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    /// What it was made from: `epub`, `pdf`, `kfx`, `markdown`, `web`… None for a page.
    #[serde(default)]
    pub format: Option<String>,
    /// Its folder under the library, `/` between parts, empty at the top.
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub words: u64,
    #[serde(default)]
    pub chapters: u32,
    #[serde(default)]
    pub marks: u32,
    #[serde(default)]
    pub has_cover: bool,
    /// How far you are, 0 to 1.
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub finished: bool,
    /// Milliseconds since 1970.
    pub added: i64,
    pub changed: i64,
    #[serde(default)]
    pub opened: Option<i64>,
    /// Where the `.luce` file is.
    pub path: String,
}

/// A chapter in a book's contents. A page or an article has one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub index: u32,
    pub title: String,
    /// 0 is a top level entry.
    #[serde(default)]
    pub depth: u8,
    /// A part that opens with this chapter.
    #[serde(default)]
    pub section: Option<String>,
    pub words: u64,
}

/// One block of text, the same shape in a book, an article and a page.
///
/// `kind` for books: `heading`, `paragraph`, `quote`, `verse`, `figure`, `caption`, `table_row`.
/// Pages add: `bullet`, `number`, `todo`, `toggle`, `callout`, `divider`, `code`, `equation`,
/// `diagram`, `table`, `columns`, `column`, `tabs`, `tab`, `image`, `video`, `audio`, `file`,
/// `embed`, `bookmark`, `contents`, `synced`, `subpage`, `highlight`. One you don't know is shown
/// as its text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// Permanent. Links, highlights and your place point to it.
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub text: String,
    /// Everything else. All `start` and `end` in here are UTF-8 bytes of `text`.
    /// Shared: `styles` `[{start,end,style: "bold"|"italic"|"bolditalic"|"code"|"strike"}]`,
    /// `links` `[{start,end,chapter,block,note?}]` within a book, or `[{start,end,url}]`,
    /// `level` (heading), `checked` (todo), `picture` `{file,alt,width,height}`, `table`, `list`,
    /// `ruby`, `math`, `media`, `code`. Books carry the fields of `luce_ingest::Block`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub props: Map<String, Value>,
    /// The block it sits inside, in a page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// A chapter's text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Text {
    pub item: String,
    pub chapter: Chapter,
    /// How many chapters the item has.
    pub of: u32,
    pub blocks: Vec<Block>,
    /// Goes up with every change to a page. Give it back when editing.
    #[serde(default)]
    pub version: i64,
}

/// A place in the text: a block, and UTF-8 bytes into its text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub block: String,
    #[serde(default)]
    pub at: u32,
}

/// Your place in an item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub chapter: u32,
    pub spot: Spot,
    /// 0 to 1 through the whole item.
    pub progress: f64,
}

/// A highlight, with or without a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub id: String,
    pub item: String,
    pub chapter: u32,
    pub start: Spot,
    pub end: Spot,
    /// `lamp`, `moss`, `rain` or `petal`.
    pub color: String,
    /// The words it covers, kept with it.
    pub quote: String,
    #[serde(default)]
    pub note: String,
    pub created: i64,
    pub changed: i64,
}

/// One thing search found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub item: String,
    pub title: String,
    /// `title`, `text`, `mark` or `note`.
    pub what: String,
    #[serde(default)]
    pub chapter: u32,
    #[serde(default)]
    pub chapter_title: String,
    #[serde(default)]
    pub block: Option<String>,
    /// The words around it. The match is between U+0002 and U+0003.
    pub snippet: String,
}

/// One step that can be undone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: i64,
    pub at: i64,
    /// "Highlighted a sentence".
    pub label: String,
    pub undone: bool,
}

/// One change to a page's blocks, for `page.edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Edit {
    /// Adds a block after another, or first when `after` is missing.
    /// `block.id` may be empty; the answer gives the new ids in order.
    Insert {
        block: Block,
        #[serde(default)]
        after: Option<String>,
    },
    /// Changes what is given and leaves the rest. A prop set to null goes.
    Set {
        id: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        props: Map<String, Value>,
    },
    /// Moves a block, and what is inside it.
    Move {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        after: Option<String>,
    },
    /// Takes out a block, and what is inside it.
    Remove { id: String },
}

/// A book anyone may have, from the catalogue: `books.search` answers `{books, of}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreeBook {
    pub id: String,
    pub title: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translator: Option<String>,
    /// One line.
    pub short: String,
    pub about: String,
    pub kinds: Vec<String>,
    pub words: u64,
    /// How easily it reads: 100 is very easy, 30 is hard.
    pub ease: f64,
    /// Where it can be seen, and who made it.
    pub page: String,
    /// The item it is in your library, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}
