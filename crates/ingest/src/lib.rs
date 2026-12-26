//! Turns book files and web articles into plain structured text.
//!
//! Call [`parse`] for a file, or [`fetch_article`] for a web page. Both give a
//! [`Parsed`] book: metadata, an optional cover, and chapters of text blocks.

#![allow(
    clippy::explicit_counter_loop,
    clippy::large_enum_variant,
    clippy::needless_bool,
    clippy::single_match,
    clippy::single_range_in_vec_init,
    clippy::type_complexity
)]

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

mod article;
pub mod captions;
pub mod decisions;
mod epub;
mod fonts;
mod html;
mod kindle;
pub mod layout;
mod markdown;
mod mathml;
pub mod overlay;
mod page_words;
pub mod pagelist;
mod pdf;
mod pdf_annot;
mod plain;
pub mod pls;
pub mod regions;
pub mod renditions;
mod templates;
pub mod tex;
pub mod words;
mod writing;

pub use article::{
    article_candidates_for_training, fetch_article, fetch_following_pages, fetch_pictures,
    parse_article_html, parse_fragment, read_response,
};
pub use decisions::ort_environment;
pub use epub::epub_language;
pub use overlay::{OVERLAY_VERSION, Overlay, OverlayClip};
pub use pagelist::{PAGELIST_VERSION, PageList, PrintPage};
pub use pdf::{
    ImportedPdfHighlight, PageBitmap, PdfAnnotationKind, PdfExportMark, PdfFile, chapter_plan,
    export_annotated_pdf, interim_chapters, parse_scan, pdf_highlights, sheet_blocks,
    text_chapters, unwrap_pdf_text,
};
pub use pls::{InlineHint, Lexeme, PLS_VERSION, Pronunciation};
pub use regions::{PanelRegion, REGIONS_VERSION, Regions};
pub use renditions::{
    ExtraRendition, RENDITIONS_VERSION, RenditionManifest, RenditionMeta, Renditions,
};

/// The kind of source a book came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Epub,
    Pdf,
    Txt,
    Markdown,
    Article,
    /// Mobipocket (MOBI 6: `.mobi`, `.azw`, `.prc`) and PalmDoc.
    Mobi,
    /// KF8 (`.azw3`, or the KF8 half of a combined `.mobi`/`.azw`).
    Azw3,
    /// KFX (`.kfx`, KFX-ZIP).
    Kfx,
}

/// A book turned into plain text.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub kind: Kind,
    /// Never empty. Falls back to a cleaned file stem.
    pub title: String,
    pub author: Option<String>,
    pub language: Option<String>,
    /// Never empty on `Ok`.
    pub chapters: Vec<Chapter>,
    /// Encoded image bytes (png, jpeg and so on) at their original quality.
    pub cover: Option<Vec<u8>>,
    /// A PDF's real pages, with where their words sit. Empty for every other kind.
    pub sheets: Vec<layout::Sheet>,
    /// The pictures the text shows, by the name a `Picture` gives them, as the file had them.
    /// Only EPUB fills this.
    pub pictures: Vec<(String, Vec<u8>)>,
    /// The book's own face for its text, by the name the font gives itself, and its files as
    /// plain OpenType (unmasked and unpacked). Only an EPUB that carries its face has one.
    pub face: Option<String>,
    pub fonts: Vec<(String, Vec<u8>)>,
    /// Pages run right to left: the spine says so (a manga, a Hebrew or Arabic book), or the
    /// book's language is written so.
    pub rtl: bool,
    /// Which way its lines run, as its own stylesheets set them (CSS `writing-mode`): across,
    /// or down the page in columns (Japanese and Chinese set vertically). Only an EPUB says.
    pub writing: Writing,
    /// The book's own recorded narration, laid onto its tokens (EPUB 3 media overlays). Kept
    /// apart from the text, in `overlay.json`. Only an EPUB that carries narration has one.
    pub overlay: Option<Overlay>,
    /// Where a web article came from and what its page says of itself, beyond title and author.
    /// Kept apart from the text, in `article.json`. Only an article has one.
    pub article: Option<ArticleMeta>,
    /// EPUB 3 pronunciation hints (PLS lexicons and inline SSML). Kept apart from the text,
    /// in `pls.json`. Only an EPUB that carries pronunciation hints has one.
    pub pls: Option<Pronunciation>,
    /// Panel regions for fixed-layout / manga region navigation (EPUB 3 `data-nav`). Kept apart
    /// from the text, in `regions.json`. Only an EPUB that carries region nav has one.
    pub regions: Option<Regions>,
    /// Print page numbers (`<nav epub:type="page-list">` or NCX `<pageList>`), laid onto this
    /// book's tokens. Kept apart from the text in `pagelist.json`. Only an EPUB has one.
    pub pagelist: Option<PageList>,
    /// Additional renditions from `META-INF/container.xml` when an EPUB carries more than one
    /// `<rootfile>`. Kept apart from the primary `text.json` in `renditions/`.
    pub renditions: Option<Renditions>,
    /// Raw HTML fetched for a web article, saved as `original.html` in the book folder on import
    /// for offline permanence and lossless re-extraction. None for non-article formats.
    pub original_html: Option<String>,
    /// Original file bytes when a direct PDF/EPUB URL was downloaded (extension, bytes), saved as
    /// `original.<ext>` in the book folder on import. None for local file imports or HTML articles.
    pub original_file: Option<(String, Vec<u8>)>,
}

/// A web article's page, as its own markup describes it. Every field may be missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArticleMeta {
    /// The page's address once redirects were followed (its canonical link when it gives one).
    pub url: String,
    /// The site's own name (`og:site_name`, else its host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// When it was published, as the page gives it (ISO 8601 as a rule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    /// The page's lead picture's address (`og:image`), when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    /// Its short summary (`og:description` or `description`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The page says it isn't free to read (`isAccessibleForFree` false): what came is the part
    /// the site shows without a subscription.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// A web article's page description, for tools.
pub fn article_meta(parsed: &Parsed) -> Option<ArticleMeta> {
    parsed.article.clone()
}

/// Which way a book's lines run (CSS `writing-mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Writing {
    /// Lines across the page, one under another (`horizontal-tb`).
    #[default]
    Across,
    /// Lines down the page in columns, the first on the right (`vertical-rl`): Japanese,
    /// Chinese and Korean set vertically.
    DownRtl,
    /// Lines down the page in columns, the first on the left (`vertical-lr`): Mongolian.
    DownLtr,
}

impl Writing {
    /// Its lines run down the page.
    pub fn is_vertical(self) -> bool {
        self != Writing::Across
    }

    /// As kept beside a book (`writing.txt`): the CSS value.
    pub fn css(self) -> &'static str {
        match self {
            Writing::Across => "horizontal-tb",
            Writing::DownRtl => "vertical-rl",
            Writing::DownLtr => "vertical-lr",
        }
    }

    /// Read back from `css`; anything else is across.
    pub fn from_css(value: &str) -> Self {
        match value.trim() {
            "vertical-rl" => Writing::DownRtl,
            "vertical-lr" => Writing::DownLtr,
            _ => Writing::Across,
        }
    }
}

/// Whether a language tag names a language written right to left.
pub fn rtl_language(tag: &str) -> bool {
    let primary = tag
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        primary.as_str(),
        "ar" | "he" | "iw" | "fa" | "ur" | "yi" | "ps" | "sd" | "ug" | "dv" | "syr" | "ckb"
    )
}

/// A run of text with a title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    /// The real table of contents title when known, else "Chapter N" or "Page N".
    pub title: String,
    pub blocks: Vec<Block>,
    /// How deep the table of contents holds it: 0 is a top level entry. Books read before depth
    /// was kept come back as 0.
    #[serde(default)]
    pub depth: u8,
    /// A part the table of contents names but links nowhere, opening with this chapter.
    #[serde(default)]
    pub section: Option<String>,
}

/// One line of structured text. Kept in `text.json` as `StoredBlock`: see there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredBlock", into = "StoredBlock")]
pub struct Block {
    pub kind: BlockKind,
    /// A single line with whitespace collapsed and no newlines. A figure's is `FIGURE`, one
    /// token, so it counts as a word wherever words are counted and marks stay in step.
    pub text: String,
    /// What a figure shows. None for text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Box<Picture>>,
    /// Links in the text to elsewhere in the book: a note, a chapter, an index entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<TextLink>,
    /// While a book is parsed: the anchors that land on this block, as `path#id` (a document's
    /// own start as `path`). Empty once links are resolved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    /// While a book is parsed: the ids whose elements held text of this block, and which bytes,
    /// for media overlays' word timing. Never written: `StoredBlock` leaves it out.
    #[serde(skip)]
    pub spans: Vec<IdSpan>,
    /// Where the block stands in a table: one of its rows (kind `Table`), or its caption (kind
    /// `Caption`). None outside tables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<Box<TablePart>>,
    /// Ruby (furigana): small words set over runs of the text, which stays the base alone, so
    /// tokens and Find never see them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ruby: Vec<Ruby>,
    /// Formulas (MathML): the bytes of the text that read them as words, and the formula as
    /// set. The text stays those words, so tokens are as before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub math: Vec<MathSpan>,
    /// A film or a recording this block names (a Caption): played where it stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Box<Media>>,
    /// Words a fixed layout's drawn page (SVG) sets itself, kept after its figure so Find,
    /// marks reach them; the book view and the facing page don't set them again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub page_words: bool,
    /// A line of preformatted text (`pre`: code, mostly), set in a fixed-width face (epub-dust).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    /// Emphasis dots (`text-emphasis` / `-epub-text-emphasis`: sesame, dot, etc.) over bytes of
    /// the text. Tokens stay unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emphasis: Vec<Emphasis>,
    /// Explicit horizontal-in-vertical runs (`text-combine-upright` / `-epub-text-combine` /
    /// `span.tcy`) over bytes of the text. Tokens stay unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tcy: Vec<TextSpan>,
    /// Text or detail blocks belonging to a fixed-layout page's opening picture (e.g. caption
    /// overlays in cole-voyage-of-life-tol): drawn as an overlay card on the painting instead of
    /// pushing text onto a separate page, while tokens stay identical.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub page_overlay: bool,
    /// List item metadata (`<ul>`/`<ol>` `<li>`), additive: markers and hanging indents without
    /// altering `text` or tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<ListItem>,
    /// Inline style runs (bold, italic, bold-italic, inline code) over bytes of `text`. Additive:
    /// tokens stay unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<StyleSpan>,
    /// True on the second and subsequent paragraphs inside one multi-paragraph `<blockquote>`, so
    /// the reader draws one continuous vertical accent rule across paragraphs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quote_continue: bool,
    /// Standalone shared link card (e.g. an embedded link between sections of an article).
    /// `text` alone still reads as a plain paragraph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<Box<EmbedCard>>,
}

/// List item metadata for `<ul>` / `<ol>` paragraphs (tokens stay unchanged).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    /// `0` for an unordered bullet (`•`), `>= 1` for an ordered item (`1.`, `2.`, ...).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub ordinal: u32,
    /// Nesting depth (`0` = top-level list).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub depth: u8,
    /// True for continuation paragraphs inside the same `<li>` (indented without repeating marker).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continuation: bool,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn is_zero_u8(n: &u8) -> bool {
    *n == 0
}

/// Inline typographic emphasis style over a byte span of a block's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextStyle {
    Bold,
    Italic,
    BoldItalic,
    Code,
}

/// An inline style run: byte range of the block's text and its style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleSpan {
    pub start: u32,
    pub end: u32,
    pub style: TextStyle,
}

/// A compact standalone embed link card (e.g. a shared URL between article sections).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedCard {
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// A film or a recording in a book's text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Media {
    /// Its name among `Parsed::pictures` (`m<n>.<ext>`), and in the book's `pictures/` folder;
    /// while a document is read, its source as the markup gave it.
    pub file: String,
    /// A film; else a recording.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
    /// The book gave a poster, shown as the figure just before this block.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub poster: bool,
    /// Its frame's size in pixels: the markup's, else the film's own (found on import); 0 unknown.
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// A still of its first frames, a picture in the book's `pictures/` folder (found on import).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub still: Option<String>,
    /// A film's captions, from its WebVTT or TTML `track`s. An older
    /// Luce passes over the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<captions::Track>,
}

/// A formula in a block: the bytes of the text that say it, and its shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MathSpan {
    pub start: u32,
    pub end: u32,
    /// Set apart from the text (`display="block"`); a block that is one formula is too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub display: bool,
    pub tree: MathNode,
}

/// Presentation MathML as Luce sets it. Short names, as a book can hold thousands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MathNode {
    /// Side by side.
    #[serde(rename = "r")]
    Row(Vec<MathNode>),
    /// An identifier set in italic (`mi` of one letter).
    #[serde(rename = "i")]
    Ident(String),
    /// Upright: a number, a function's name, `mathvariant="normal"`.
    #[serde(rename = "u")]
    Upright(String),
    /// An operator, a fence or a separator, spaced as its kind is.
    #[serde(rename = "o")]
    Op(String),
    /// Words in a formula (`mtext`), spaces kept.
    #[serde(rename = "t")]
    Text(String),
    #[serde(rename = "f")]
    Frac(Box<MathNode>, Box<MathNode>),
    #[serde(rename = "sp")]
    Sup(Box<MathNode>, Box<MathNode>),
    #[serde(rename = "sb")]
    Sub(Box<MathNode>, Box<MathNode>),
    #[serde(rename = "ss")]
    SubSup(Box<MathNode>, Box<MathNode>, Box<MathNode>),
    #[serde(rename = "q")]
    Sqrt(Box<MathNode>),
    /// A root: its base, then its index.
    #[serde(rename = "rt")]
    Root(Box<MathNode>, Box<MathNode>),
    /// A base with something over it (an accent, a limit).
    #[serde(rename = "ov")]
    Over(Box<MathNode>, Box<MathNode>),
    #[serde(rename = "un")]
    Under(Box<MathNode>, Box<MathNode>),
    /// Base, under, over: a sum's limits.
    #[serde(rename = "uo")]
    UnderOver(Box<MathNode>, Box<MathNode>, Box<MathNode>),
    /// Open, close, and what they hold (`mfenced`).
    #[serde(rename = "fe")]
    Fenced(String, String, Box<MathNode>),
    /// Rows of cells (`mtable`); `left` when its columns align left, else centred.
    #[serde(rename = "tb")]
    Table {
        rows: Vec<Vec<MathNode>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        left: bool,
    },
    /// Room, in hundredths of an em (`mspace`, `mphantom`).
    #[serde(rename = "s")]
    Space(u16),
}

/// A block's place in a table. A row is one block, its cells' text joined by spaces exactly as
/// a Luce before tables read the row (main `0048c59`), so its tokens are the same; the cells are
/// byte ranges of that text. Kept in `text.json` beside the text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablePart {
    /// Which table of its document, from 0: every part of one table has the same.
    pub table: u32,
    /// The row, from 0, rows with no text left out. 0 on a caption.
    #[serde(default)]
    pub row: u32,
    /// How many columns the table has, the same on each of its parts.
    #[serde(default)]
    pub columns: u16,
    /// A row of column heads: in `thead`, or every cell a `th`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub head: bool,
    /// A row of the table's foot (`tfoot`): totals, notes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub foot: bool,
    /// The table's caption, not a row: it has no cells.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub caption: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<TableCell>,
}

/// One cell of a row: where its text is in the row's block, and where it stands in the grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCell {
    /// The cell's text, as bytes of the row's text. An empty cell has `start == end`.
    pub start: u32,
    pub end: u32,
    /// Its first column, from 0, counting cells reaching down from rows above.
    pub col: u16,
    /// How many columns and rows it covers.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub span: u16,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub rows: u16,
    /// A head: a `th`, in a head row or heading its own row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub header: bool,
    /// How the book aligns it, when it says.
    #[serde(default, skip_serializing_if = "Align::is_start")]
    pub align: Align,
}

fn one() -> u16 {
    1
}

fn is_one(n: &u16) -> bool {
    *n == 1
}

/// How a cell's text sits across it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    /// As the book didn't say: the reader decides (numbers to the right).
    #[default]
    Start,
    Center,
    End,
}

impl Align {
    fn is_start(&self) -> bool {
        *self == Align::Start
    }
}

/// A ruby annotation: the bytes of the block's text it stands over, and what it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ruby {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// Emphasis mark shape from CSS `text-emphasis-style` / `-epub-text-emphasis-style`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmphasisStyle {
    #[default]
    Dot,
    Sesame,
    Circle,
    DoubleCircle,
    Triangle,
    OpenDot,
    OpenSesame,
    OpenCircle,
    OpenDoubleCircle,
    OpenTriangle,
}

impl EmphasisStyle {
    fn is_dot(&self) -> bool {
        *self == EmphasisStyle::Dot
    }

    /// The Unicode mark drawn beside (vertical) or above (horizontal) each emphasised character.
    pub fn mark(self) -> &'static str {
        match self {
            EmphasisStyle::Dot => "\u{2022}",              // •
            EmphasisStyle::Sesame => "\u{FE45}",           // ﹅
            EmphasisStyle::Circle => "\u{25CF}",           // ●
            EmphasisStyle::DoubleCircle => "\u{25C9}",     // ◉
            EmphasisStyle::Triangle => "\u{25B2}",         // ▲
            EmphasisStyle::OpenDot => "\u{25E6}",          // ◦
            EmphasisStyle::OpenSesame => "\u{FE46}",       // ﹆
            EmphasisStyle::OpenCircle => "\u{25CB}",       // ○
            EmphasisStyle::OpenDoubleCircle => "\u{25CE}", // ◎
            EmphasisStyle::OpenTriangle => "\u{25B3}",     // △
        }
    }
}

/// An emphasis-dot run: byte range of the block's text and its mark style.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Emphasis {
    pub start: u32,
    pub end: u32,
    #[serde(default, skip_serializing_if = "EmphasisStyle::is_dot")]
    pub style: EmphasisStyle,
}

/// A byte range within a block's text (e.g. explicit `span.tcy` / `text-combine-upright`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan {
    pub start: u32,
    pub end: u32,
}

/// An element's id and the bytes of its block's text it held, while a book is parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdSpan {
    pub id: String,
    pub start: u32,
    pub end: u32,
}

/// A block as `text.json` keeps it. A Luce from before figures knows four kinds
/// and must still open the library, so a
/// Figure is kept as a Paragraph with `figure: true`, a Caption as a Paragraph with
/// `caption: true` and a table's row as a Paragraph with its `table` part; the older build reads a paragraph (a figure's is its one U+FFFC token, so
/// tokens and marks stay in step) and passes over the fields it doesn't know.
#[derive(Serialize, Deserialize)]
struct StoredBlock {
    kind: StoredKind,
    text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    figure: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    caption: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    picture: Option<Box<Picture>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<TextLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    table: Option<Box<TablePart>>,
    /// Newer than main `52bd8dc`, which passes over it: see `Block::ruby`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ruby: Vec<Ruby>,
    /// Newer than main `52bd8dc`, which passes over it: see `Block::math`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    math: Vec<MathSpan>,
    /// Newer than main `52bd8dc`, which passes over it: see `Block::media`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media: Option<Box<Media>>,
    /// Newer than main `1977f56`, which passes over it: see `Block::page_words`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    page_words: bool,
    /// Newer than main `b4cf87f`, which passes over it: see `Block::code`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    code: bool,
    /// Newer than main `2860805`, which passes over it: see `Block::emphasis`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    emphasis: Vec<Emphasis>,
    /// Newer than main `2860805`, which passes over it: see `Block::tcy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tcy: Vec<TextSpan>,
    /// Newer than main `2860805`, which passes over it: see `Block::page_overlay`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    page_overlay: bool,
    /// What a list item is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    list: Option<ListItem>,
    /// Bold, italic, code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    styles: Vec<StyleSpan>,
    /// Whether a quote goes on from the paragraph before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quote_continue: bool,
    /// A link that stands alone, as a card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    embed: Option<Box<EmbedCard>>,
}

/// The kinds every Luce knows, as they are written.
#[derive(Serialize, Deserialize)]
enum StoredKind {
    Heading,
    Paragraph,
    Quote,
    Verse,
}

impl From<Block> for StoredBlock {
    fn from(block: Block) -> Self {
        let kind = match block.kind {
            BlockKind::Heading => StoredKind::Heading,
            BlockKind::Quote => StoredKind::Quote,
            BlockKind::Verse => StoredKind::Verse,
            BlockKind::Paragraph
            | BlockKind::Figure
            | BlockKind::Caption
            | BlockKind::Table
            | BlockKind::Formula
            | BlockKind::Unseen => StoredKind::Paragraph,
        };
        Self {
            kind,
            text: block.text,
            figure: block.kind == BlockKind::Figure,
            caption: block.kind == BlockKind::Caption,
            picture: block.picture,
            links: block.links,
            ids: block.ids,
            table: block.table,
            ruby: block.ruby,
            math: block.math,
            media: block.media,
            page_words: block.page_words,
            code: block.code,
            emphasis: block.emphasis,
            tcy: block.tcy,
            page_overlay: block.page_overlay,
            list: block.list,
            styles: block.styles,
            quote_continue: block.quote_continue,
            embed: block.embed,
        }
    }
}

impl From<StoredBlock> for Block {
    fn from(stored: StoredBlock) -> Self {
        let kind = match stored.kind {
            _ if stored.figure => BlockKind::Figure,
            _ if stored.caption => BlockKind::Caption,
            _ if stored.table.as_ref().is_some_and(|part| !part.caption) => BlockKind::Table,
            StoredKind::Heading => BlockKind::Heading,
            StoredKind::Paragraph => BlockKind::Paragraph,
            StoredKind::Quote => BlockKind::Quote,
            StoredKind::Verse => BlockKind::Verse,
        };
        Self {
            kind,
            text: stored.text,
            picture: stored.picture,
            links: stored.links,
            ids: stored.ids,
            spans: Vec::new(),
            table: stored.table,
            ruby: stored.ruby,
            math: stored.math,
            media: stored.media,
            page_words: stored.page_words,
            code: stored.code,
            emphasis: stored.emphasis,
            tcy: stored.tcy,
            page_overlay: stored.page_overlay,
            list: stored.list,
            styles: stored.styles,
            quote_continue: stored.quote_continue,
            embed: stored.embed,
        }
    }
}

/// A link inside a block's text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextLink {
    /// The linked words, as bytes of the block's text.
    pub start: u32,
    pub end: u32,
    /// Where it goes: a chapter, and a block of that chapter's `blocks`.
    pub chapter: u32,
    pub block: u32,
    /// A note reference (`epub:type` noteref, or a link into a footnote): shown, not gone to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub note: bool,
    /// While a book is parsed: the target, `path#id`. Empty once resolved.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
}

impl Block {
    /// The formula this block is, when it is one set apart: `display="block"`, or the whole of
    /// a paragraph or a line of verse (as linear-algebra sets its equations, `p` round `math`).
    pub fn formula(&self) -> Option<&MathSpan> {
        if !matches!(self.kind, BlockKind::Paragraph | BlockKind::Verse) || self.math.len() != 1 {
            return None;
        }
        let span = &self.math[0];
        let whole = span.start == 0 && span.end as usize == self.text.len();
        (whole || (span.display && self.text.len() == (span.end - span.start) as usize))
            .then_some(span)
    }

    /// A figure showing `picture`.
    pub fn figure(picture: Picture) -> Self {
        Self {
            kind: BlockKind::Figure,
            text: FIGURE.to_string(),
            picture: Some(Box::new(picture)),
            ..Default::default()
        }
    }
}

/// A figure's text: the object replacement character, a token of its own that nothing reads.
pub const FIGURE: &str = "\u{FFFC}";

/// A picture in a book's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// Its name in `Parsed::pictures`, and in the book's folder once imported. While a document
    /// is being read, the source as the markup gave it.
    pub file: String,
    /// What it shows, in words, from `alt`: for VoiceOver, never read aloud.
    #[serde(default)]
    pub alt: String,
    /// Its size in CSS pixels: the markup's width and height, else the image's own. 0 unknown.
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// A page of a fixed layout (`rendition:layout` pre-paginated): drawn as the whole page, on
    /// the side of a spread the book asks for. None for a figure in flowing text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageSide>,
}

/// Where a fixed layout's page stands in a spread (`page-spread-left`, `-right`), or alone
/// (`rendition:spread` none), or wherever it falls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageSide {
    Left,
    Right,
    Alone,
    Any,
}

/// What a block of text is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlockKind {
    Heading,
    #[default]
    Paragraph,
    Quote,
    Verse,
    /// A picture: the block's `picture`, its text `FIGURE`.
    Figure,
    /// The words under a picture, or over a table (then with a `table` part).
    Caption,
    /// A row of a table: its `table` part says where its cells are. Kept as a Paragraph,
    /// so without that part the row still reads as a line.
    Table,
    /// A formula set apart, as the reader sees it: a block that is one formula
    /// (`Block::formula`). Never read or written: the block stays a Paragraph or Verse.
    Formula,
    /// Words the book view doesn't set, as the reader sees them: a drawn page's own words
    /// (`Block::page_words`), or a heading the opener already shows (`Chapter::shown_heading`).
    /// Their tokens stand; their lines take no room. Never read or written.
    Unseen,
}

/// Why a book could not be read.
#[derive(Debug)]
pub enum Error {
    Unsupported(String),
    /// A PDF locked with a password.
    Encrypted,
    /// A web page with too little text to be an article.
    Empty,
    /// A PDF with no text on any page. `parse_scan` reads such a file for its pictures, and this
    /// is what's left if reading them finds nothing either.
    Scanned,
    /// A book locked to the store it came from (DRM): an EPUB's `rights.xml` or encryption
    /// beyond font obfuscation, a Kindle book's. Refused: Luce holds no keys.
    Locked,
    Corrupt(String),
    Io(io::Error),
    /// A web page that couldn't be fetched: the site refused, the page is gone, no connection.
    Network(String),
    /// A web page that came but holds no article Luce can read: a check for a person, a page
    /// put together by scripts.
    Unreadable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(message) | Error::Network(message) | Error::Unreadable(message) => {
                f.write_str(message)
            }
            // Calm and plain: a lock is not a fault, and the queue shows it
            // as "locked", not as an error.
            Error::Encrypted => f.write_str(
                "This PDF is locked with a password. Luce opens files that aren't locked.",
            ),
            Error::Empty => f.write_str("Luce found no article on this page."),
            Error::Scanned => f.write_str("no text found on these pages"),
            Error::Locked => f.write_str(
                "This book is locked to the store it came from. Luce opens books that aren't locked.",
            ),
            Error::Corrupt(message) => write!(f, "this file is damaged: {message}"),
            Error::Io(error) => f.write_str(match error.kind() {
                io::ErrorKind::NotFound => "this file could not be found",
                io::ErrorKind::PermissionDenied => "luce has no permission to read this file",
                _ => "this file could not be read",
            }),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

impl Chapter {
    /// Counts the words in this chapter.
    pub fn words(&self) -> usize {
        count_words(&self.blocks)
    }

    /// Whether the chapter has more than `limit` words, counting only until it knows: cheap on
    /// a long chapter, for questions asked once per row of a long list (Mahabharata's 2,013
    /// chapters froze Contents).
    pub fn words_over(&self, limit: usize) -> bool {
        let mut seen = 0;
        for block in &self.blocks {
            seen += words_in(&block.text);
            if seen > limit {
                return true;
            }
        }
        false
    }
}

impl Parsed {
    /// Counts the words in the whole book.
    pub fn words(&self) -> usize {
        self.chapters.iter().map(Chapter::words).sum()
    }
}

/// Picks the kind of a file from its extension.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "epub" => Some(Kind::Epub),
        "pdf" => Some(Kind::Pdf),
        "txt" => Some(Kind::Txt),
        "md" | "markdown" => Some(Kind::Markdown),
        "mobi" | "azw" | "prc" | "pdb" => Some(Kind::Mobi),
        "azw3" => Some(Kind::Azw3),
        "kfx" | "kfx-zip" => Some(Kind::Kfx),
        _ => None,
    }
}

/// A Kindle book laid out as the EPUB Luce reads it from.
pub fn kindle_as_epub(path: &Path) -> Result<Vec<u8>, Error> {
    let bytes = std::fs::read(path)?;
    Ok(kindle::read(&bytes)?.1.to_epub())
}

/// Reads a book file, choosing the parser from its extension.
pub fn parse(path: &Path) -> Result<Parsed, Error> {
    match kind_of(path) {
        Some(Kind::Epub) => epub::parse(path),
        Some(Kind::Pdf) => pdf::parse(path),
        Some(Kind::Txt) => plain::parse(path),
        Some(Kind::Markdown) => markdown::parse(path),
        // Which Kindle format a file is comes from its bytes, not its name: an `.azw` may be
        // MOBI 6 or KF8, a `.mobi` may carry both.
        Some(Kind::Mobi | Kind::Azw3 | Kind::Kfx) => kindle::parse(path),
        Some(Kind::Article) | None => Err(Error::Unsupported(
            "luce cannot read this kind of file".to_string(),
        )),
    }
}

impl Block {
    /// Makes a block from raw text, or `None` when there is nothing to show.
    pub(crate) fn new(kind: BlockKind, text: &str) -> Option<Block> {
        let text = collapse(text);
        (!text.is_empty()).then_some(Block {
            kind,
            text,
            ..Default::default()
        })
    }
}

pub(crate) fn count_words(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| words_in(&b.text)).sum()
}

/// Counts words: the reader's tokens, so Chinese and Japanese count where a line may break,
/// about a character each. See [`words`].
pub(crate) fn words_in(text: &str) -> usize {
    words::count(text)
}

/// True for whitespace that collapses to one space. Non-breaking spaces stay.
pub(crate) fn is_collapsible(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// True for characters with no visible use in reading text.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}' | '\u{feff}')
}

/// Collapses whitespace to single spaces and trims the ends. Text that is only
/// spaces of any sort becomes empty.
/// A line break between two characters of Chinese, Japanese or Thai is a wrap, not a space,
/// and goes.
pub(crate) fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    let mut wrapped = false;
    for c in text.chars() {
        if is_collapsible(c) {
            space = !out.is_empty();
            wrapped |= matches!(c, '\n' | '\r');
        } else if !is_invisible(c) {
            if space {
                let last = out.chars().next_back();
                if !(wrapped && last.is_some_and(|last| words::joins_touching(last, c))) {
                    out.push(' ');
                }
                space = false;
            }
            wrapped = false;
            out.push(c);
        }
    }
    let trimmed = out.trim();
    if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_string()
    }
}

/// Makes a readable title from a file name. Never empty.
pub(crate) fn clean_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or(Cow::Borrowed(""));
    let spaced = !stem.contains(' ');
    let text: String = stem
        .chars()
        .map(|c| match c {
            '_' => ' ',
            '.' | '-' if spaced => ' ',
            c => c,
        })
        .collect();
    let title = collapse(&text);
    if title.is_empty() {
        "Untitled".to_string()
    } else if title.chars().any(char::is_uppercase) {
        // Someone cased it: keep theirs ("iOS notes", "McCarthy").
        title
    } else {
        title_case(&title)
    }
}

/// Words a title keeps in lower case, unless one starts or ends it.
const SMALL_WORDS: [&str; 17] = [
    "a", "an", "and", "as", "at", "but", "by", "for", "from", "in", "nor", "of", "on", "or", "the",
    "to", "with",
];

/// "two columns" to "Two Columns": a file name all in lower case, as a title. Small words stay
/// small inside it.
fn title_case(text: &str) -> String {
    let words: Vec<&str> = text.split(' ').collect();
    let last = words.len().saturating_sub(1);
    words
        .iter()
        .enumerate()
        .map(|(at, word)| {
            if at != 0 && at != last && SMALL_WORDS.contains(word) {
                return (*word).to_string();
            }
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decodes XML or HTML bytes, honouring a byte order mark or a declared charset.
pub(crate) fn decode_markup(bytes: &[u8]) -> String {
    if let Some((encoding, skip)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[skip..])
            .0
            .into_owned();
    }
    let encoding = declared_charset(bytes).unwrap_or(encoding_rs::UTF_8);
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

/// Looks for `encoding="..."` or `charset=...` near the start of a document.
fn declared_charset(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
    let at = ["charset=", "encoding="]
        .iter()
        .filter_map(|key| head.find(key).map(|at| at + key.len()))
        .min()?;
    let value: String = head[at..]
        .trim_start_matches(['"', '\'', ' '])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
        .collect();
    // A declared UTF-16 cannot be true if it could be read as ASCII here.
    encoding_rs::Encoding::for_label(value.as_bytes()).map(|e| e.output_encoding())
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/support/test_dir.rs"]
mod test_dir;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_over_agrees_with_words() {
        let chapter = Chapter {
            title: "One".into(),
            blocks: vec![
                Block {
                    kind: BlockKind::Paragraph,
                    text: "one two three".into(),
                    ..Default::default()
                },
                Block {
                    kind: BlockKind::Paragraph,
                    text: "four five".into(),
                    ..Default::default()
                },
            ],
            depth: 0,
            section: None,
        };
        assert_eq!(chapter.words(), 5);
        assert!(chapter.words_over(4));
        assert!(!chapter.words_over(5));
        assert!(chapter.words_over(0));
    }

    #[test]
    fn a_wrap_inside_chinese_or_japanese_joins_touching() {
        assert_eq!(collapse("吾輩は\n猫である"), "吾輩は猫である");
        assert_eq!(collapse("吾輩は \r\n 猫"), "吾輩は猫");
        assert_eq!(collapse("one\ntwo"), "one two");
        assert_eq!(collapse("猫\nand"), "猫 and");
        assert_eq!(collapse("猫 犬"), "猫 犬", "a space the text has stays");
    }

    #[test]
    fn kinds_come_from_extensions() {
        assert_eq!(kind_of(Path::new("a/b.EPUB")), Some(Kind::Epub));
        assert_eq!(kind_of(Path::new("b.pdf")), Some(Kind::Pdf));
        assert_eq!(kind_of(Path::new("b.txt")), Some(Kind::Txt));
        assert_eq!(kind_of(Path::new("b.md")), Some(Kind::Markdown));
        assert_eq!(kind_of(Path::new("b.markdown")), Some(Kind::Markdown));
        assert_eq!(kind_of(Path::new("b.cbz")), None);
        assert_eq!(kind_of(Path::new("noextension")), None);
    }

    #[test]
    fn unknown_files_are_unsupported() {
        assert!(matches!(
            parse(Path::new("book.cbz")),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn missing_files_are_io_errors() {
        assert!(matches!(
            parse(Path::new("/no/such/book.epub")),
            Err(Error::Io(_))
        ));
        assert!(matches!(
            parse(Path::new("/no/such/book.txt")),
            Err(Error::Io(_))
        ));
    }

    #[test]
    fn collapse_keeps_non_breaking_spaces_and_dashes() {
        assert_eq!(collapse("  a \n\t b\u{a0}c — d\u{ad}e "), "a b\u{a0}c — de");
        assert_eq!(collapse(" \u{a0} "), "");
    }

    #[test]
    fn words_are_counted_across_scripts() {
        assert_eq!(words_in("two  words"), 2);
        assert_eq!(words_in("non\u{a0}breaking — dash"), 4);
        assert_eq!(words_in("日本語 ok"), 4);
        assert_eq!(words_in(""), 0);
    }

    #[test]
    fn stems_are_cleaned() {
        assert_eq!(
            clean_stem(Path::new("/x/the_great-book.v2.epub")),
            "The Great Book V2"
        );
        assert_eq!(clean_stem(Path::new("/x/two_columns.pdf")), "Two Columns");
        assert_eq!(
            clean_stem(Path::new("/x/the-old-man-and-the-sea.pdf")),
            "The Old Man and the Sea"
        );
        assert_eq!(
            clean_stem(Path::new("/x/what it is for.txt")),
            "What It Is For"
        );
        assert_eq!(clean_stem(Path::new("/x/iOS notes.pdf")), "iOS notes");
        assert_eq!(
            clean_stem(Path::new("/x/Keep-this one.epub")),
            "Keep-this one"
        );
        assert_eq!(clean_stem(Path::new("/x/___.txt")), "Untitled");
    }

    #[test]
    fn errors_read_as_short_lowercase_text() {
        assert_eq!(
            Error::Locked.to_string(),
            "This book is locked to the store it came from. Luce opens books that aren't locked."
        );
        assert_eq!(Error::Scanned.to_string(), "no text found on these pages");
    }

    #[test]
    fn markup_charsets_are_honoured() {
        let latin = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>caf\xe9</a>";
        assert!(decode_markup(latin).contains("café"));
        let bom = b"\xef\xbb\xbf<a>x</a>";
        assert_eq!(decode_markup(bom), "<a>x</a>");
        let false_label = "<?xml version='1.0' encoding='utf-16'?><a>é</a>";
        assert_eq!(decode_markup(false_label.as_bytes()), false_label);
    }
}
