//! Turns HTML into text blocks. Shared by EPUB chapters and web articles.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use scraper::node::Element;
use scraper::{ElementRef, Html, Node};

use crate::words::joins_touching;
use crate::{
    Align, Block, BlockKind, Emphasis, EmphasisStyle, IdSpan, ListItem, MathNode, MathSpan,
    Picture, Ruby, StyleSpan, TableCell, TablePart, TextLink, TextSpan, TextStyle, collapse,
    is_collapsible, is_invisible,
};

/// Deeper nesting than this is flattened, so bad markup cannot exhaust the stack.
const MAX_DEPTH: usize = 200;

/// Elements whose content is not reading text.
const SKIPPED: &[&str] = &[
    "applet", "audio", "button", "canvas", "datalist", "embed", "head", "iframe", "img", "input",
    "link", "map", "math", "meta", "nav", "noscript", "object", "rp", "rt", "script", "select",
    "style", "svg", "template", "textarea", "title", "video",
];

/// Elements that end the line of text before them.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "tfoot",
    "thead",
    "tr",
    "ul",
];

/// Words in a class or epub:type that mark a run of verse.
const VERSE_WORDS: &[&str] = &[
    "hymn", "lyric", "lyrics", "poem", "poems", "poetic", "poetry", "stanza", "verse", "verses",
];

/// Classes that hold printed page numbers rather than text.
const PAGE_NUMBER_CLASSES: &[&str] = &[
    "page-number",
    "page_number",
    "pagebreak",
    "pagenum",
    "pagenumber",
    "pageno",
];

/// Blocks found in a document, and where the wanted anchors landed.
pub(crate) struct Extraction {
    pub blocks: Vec<Block>,
    /// Anchor id to the index of the first block at or after it.
    pub marks: HashMap<String, usize>,
}

/// Parses XHTML or HTML, tolerating bad markup.
pub(crate) fn parse_document(source: &str) -> Html {
    Html::parse_document(&expand_self_closing(source))
}

/// The body of a document, or its root when it has none.
pub(crate) fn body(document: &Html) -> ElementRef<'_> {
    let root = document.root_element();
    root.child_elements()
        .find(|el| el.value().name() == "body")
        .unwrap_or(root)
}

/// Walks `root` in reading order. `skip` drops whole elements from the result.
#[cfg(test)]
pub(crate) fn extract(
    root: ElementRef<'_>,
    anchors: &HashSet<String>,
    skip: &dyn Fn(ElementRef<'_>) -> bool,
) -> Extraction {
    extract_with(root, anchors, skip, true)
}

/// Walks `root` with inline CSS rules (`text-emphasis`, `text-combine-upright`).
pub(crate) fn extract_styled(
    root: ElementRef<'_>,
    anchors: &HashSet<String>,
    skip: &dyn Fn(ElementRef<'_>) -> bool,
    css: &crate::writing::InlineCss,
) -> Extraction {
    extract_inner(root, anchors, skip, true, css)
}

/// `extract`, with tables read as grids or, `grids` off, a line a row as before tables.
#[cfg(test)]
pub(crate) fn extract_with(
    root: ElementRef<'_>,
    anchors: &HashSet<String>,
    skip: &dyn Fn(ElementRef<'_>) -> bool,
    grids: bool,
) -> Extraction {
    extract_inner(
        root,
        anchors,
        skip,
        grids,
        &crate::writing::InlineCss::default(),
    )
}

fn extract_inner(
    root: ElementRef<'_>,
    anchors: &HashSet<String>,
    skip: &dyn Fn(ElementRef<'_>) -> bool,
    grids: bool,
    css: &crate::writing::InlineCss,
) -> Extraction {
    let mut walker = Walker {
        anchors,
        skip,
        css,
        blocks: Vec::new(),
        marks: HashMap::new(),
        line: String::new(),
        space: false,
        wrapped: false,
        breaks: 0,
        kind: BlockKind::Paragraph,
        preformatted: false,
        links: Vec::new(),
        open: Vec::new(),
        ids: Vec::new(),
        open_ids: Vec::new(),
        spans: Vec::new(),
        rubies: Vec::new(),
        maths: Vec::new(),
        emphases: Vec::new(),
        open_emphasis: Vec::new(),
        tcys: Vec::new(),
        open_tcy: Vec::new(),
        notes: 0,
        in_note: Vec::new(),
        table: None,
        tables: 0,
        hard: false,
        grids,
        bold: 0,
        list_stack: Vec::new(),
        li_stack: Vec::new(),
        quote_stack: Vec::new(),
        inline_bold: 0,
        inline_italic: 0,
        inline_code: 0,
        styles: Vec::new(),
    };
    walker.mark(root.value());
    walker.children(root, 0);
    walker.flush();
    walker.notes_last()
}

struct Walker<'a> {
    anchors: &'a HashSet<String>,
    skip: &'a dyn Fn(ElementRef<'_>) -> bool,
    css: &'a crate::writing::InlineCss,
    blocks: Vec<Block>,
    marks: HashMap<String, usize>,
    line: String,
    space: bool,
    /// The space to come is a line break in the source, which joins Chinese touching.
    wrapped: bool,
    breaks: u8,
    kind: BlockKind,
    preformatted: bool,
    /// Links ended on the line being built: start and end bytes, href, whether a note.
    links: Vec<(usize, usize, String, bool)>,
    /// Links open around the text being walked: where each started on the line, if it has.
    open: Vec<Option<usize>>,
    /// Every id met since the last block, for the next block: what links land on.
    ids: Vec<String>,
    /// Elements with an id open around the text being walked, for media overlays' word timing.
    open_ids: Vec<OpenId>,
    /// Ids whose elements closed on the line being built: start and end bytes.
    spans: Vec<(String, usize, usize)>,
    /// Ruby set on the line being built: start and end bytes of its base, and its words.
    rubies: Vec<(usize, usize, String)>,
    /// Formulas set on the line being built: start and end bytes of their words, whether set
    /// apart, and their shape.
    maths: Vec<(usize, usize, bool, MathNode)>,
    /// Emphasis marks ended on the line being built: start, end bytes, style.
    emphases: Vec<(usize, usize, EmphasisStyle)>,
    /// Open emphasis elements: where each started on the line (if any) and its style (`None` for
    /// `text-emphasis: none`).
    open_emphasis: Vec<(Option<usize>, Option<EmphasisStyle>)>,
    /// Explicit tate-chu-yoko spans ended on the line being built: start, end bytes.
    tcys: Vec<(usize, usize)>,
    /// Open tate-chu-yoko elements: where each started on the line (if any).
    open_tcy: Vec<Option<usize>>,
    /// How deep inside footnotes the walk is.
    notes: usize,
    /// Each block's: whether it came from inside a footnote.
    in_note: Vec<bool>,
    /// The table being walked, when it is one read as a grid (`grid_table`).
    table: Option<TableBuild>,
    /// Tables read as grids so far in this document.
    tables: u32,
    /// The space to come stands where a block ended inside a cell: a Luce before tables began a
    /// new block there, so it is a space even between two characters of Chinese.
    hard: bool,
    /// Tables are read as grids. Off, every table reads as a Luce before tables read it (tests
    /// hold the two to the same tokens).
    grids: bool,
    /// How deep inside `strong` or `b` the walk is, in a table's cell.
    bold: usize,
    /// Open `<ul>` / `<ol>` containers.
    list_stack: Vec<ListState>,
    /// Open `<li>` elements, tracking whether at least one block has been emitted inside each.
    li_stack: Vec<LiState>,
    /// Open `<blockquote>` elements: true once a `Quote` block has been flushed inside it.
    quote_stack: Vec<bool>,
    /// Inline emphasis nesting depths (recorded additively in `Block.styles`, tokens unchanged).
    inline_bold: usize,
    inline_italic: usize,
    inline_code: usize,
    /// Inline style runs recorded on the line being built: start, end bytes, style.
    styles: Vec<(usize, usize, TextStyle)>,
}

struct ListState {
    ordered: bool,
    next: u32,
}

struct LiState {
    item: ListItem,
    emitted: bool,
}

/// A table being walked as a grid. Its rows are blocks as they always were (cells joined by
/// spaces); this notes where each cell's text lies, and where the row and its cells stand.
struct TableBuild {
    index: u32,
    /// The caption's block, if it has one.
    caption: Option<usize>,
    /// thead, tbody or tfoot, as walked.
    section: Section,
    rows: Vec<RowBuild>,
    /// A cell is being walked: its row's last.
    cell_open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Head,
    Body,
    Foot,
}

struct RowBuild {
    /// The row's block, once it has ended with text.
    block: Option<usize>,
    section: Section,
    cells: Vec<CellBuild>,
    /// The bytes `flush` trimmed off the front of the row's line.
    lead: usize,
}

struct CellBuild {
    /// Where its text starts and ends on the row's line, once it has any.
    start: Option<usize>,
    end: usize,
    span: u16,
    rows: u16,
    th: bool,
    align: Align,
    /// Some of its text stood outside `strong` or `b`.
    plain: bool,
}

/// Whether an `object` holds reading matter for those who can't run it. A picture's or a film's
/// holds only an apology, or its description, and Flash's an advertisement for Flash.
fn has_fallback(object: ElementRef<'_>) -> bool {
    let kind = object
        .value()
        .attr("type")
        .unwrap_or("")
        .to_ascii_lowercase();
    kind.starts_with("application/")
        && !kind.contains("flash")
        && !kind.contains("pdf")
        && object
            .descendants()
            .filter_map(ElementRef::wrap)
            .any(|child| {
                matches!(
                    local_name(child.value().name()),
                    "li" | "figure" | "table" | "h1" | "h2" | "h3" | "h4"
                )
            })
}

/// Elements that make a table something other than a grid of text: what a Luce before tables
/// split the row at with a block of another kind, a picture or a note (so the row's words
/// wouldn't stay in one block, or in order), or a table inside it.
const NOT_IN_GRID: &[&str] = &[
    "table",
    "img",
    "svg",
    "video",
    "audio",
    "pre",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "figure",
    "figcaption",
    "hr",
    "blockquote",
    "object",
    "iframe",
    "embed",
    "switch",
];

/// A cell longer than this, in words, is a page set out as a table (a note beside its number, a
/// column of prose): it reads better as the paragraphs it is.
const LONGEST_CELL: usize = 100;

/// Whether a table is read as a grid: a table of data, at least two columns wide, whose rows hold
/// only text. A table used to lay out a page (one column, a cell of prose, `role=presentation`,
/// pictures or a table inside) is read as it always was, a line a row.
fn grid_table(el: ElementRef<'_>) -> bool {
    if el
        .value()
        .attr("role")
        .is_some_and(|role| matches!(role.trim(), "presentation" | "none"))
    {
        return false;
    }
    let mut widest = 0usize;
    for child in el.descendants().skip(1).filter_map(ElementRef::wrap) {
        let e = child.value();
        let name = local_name(e.name());
        if NOT_IN_GRID.contains(&name) || is_note(e) {
            return false;
        }
        if name == "math" && e.attr("display") == Some("block") {
            return false;
        }
        match name {
            "tr" => {
                let wide: usize = child
                    .child_elements()
                    .filter(|cell| matches!(local_name(cell.value().name()), "td" | "th"))
                    .filter(|cell| !is_hidden(cell.value()))
                    .map(|cell| span_of(cell.value(), "colspan") as usize)
                    .sum();
                widest = widest.max(wide);
            }
            "td" | "th" => {
                let words: usize = child.text().map(crate::words_in).sum();
                if words > LONGEST_CELL {
                    return false;
                }
            }
            _ => {}
        }
    }
    widest >= 2
}

/// A cell's colspan or rowspan: 1 when missing or nonsense, at most 64 (a book's 1000 is a typo).
fn span_of(e: &Element, attr: &str) -> u16 {
    e.attr(attr)
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|n| *n > 0)
        .map_or(1, |n| n.min(64))
}

/// How a cell is aligned, from `align` or an inline `text-align`.
fn align_of(e: &Element) -> Align {
    let style = e
        .attr("style")
        .map(|style| style.to_ascii_lowercase().replace(' ', ""));
    let said = e
        .attr("align")
        .map(|align| align.trim().to_ascii_lowercase())
        .or_else(|| {
            let style = style?;
            let at = style.find("text-align:")? + "text-align:".len();
            Some(style[at..].split(';').next().unwrap_or("").to_string())
        });
    match said.as_deref() {
        Some("right" | "end") => Align::End,
        Some("center" | "middle") => Align::Center,
        _ => Align::Start,
    }
}

/// An element with an id, open around the text being walked.
struct OpenId {
    id: String,
    /// Where its text started on the line being built.
    start: Option<usize>,
    /// The block its span was given to, when a block ended inside it.
    carried: Option<usize>,
}

/// An id every footnote block carries while a book is parsed, so a link into one is a note.
pub(crate) const NOTE_ID: &str = "\u{1}note";

/// `epub:type` words of a note that is shown when its reference is, not where it stands.
const NOTE_TYPES: &[&str] = &["footnote", "endnote", "rearnote", "note"];

/// Whether an element is a footnote or endnote: an aside, or anything, typed so.
fn is_note(e: &Element) -> bool {
    let typed = [e.attr("epub:type"), e.attr("role")]
        .into_iter()
        .flatten()
        .flat_map(|value| value.split_whitespace())
        .any(|word| {
            let word = word.trim_start_matches("doc-");
            NOTE_TYPES.contains(&word)
        });
    typed && local_name(e.name()) != "a"
}

/// Whether a link is a note reference.
fn is_noteref(e: &Element) -> bool {
    [e.attr("epub:type"), e.attr("role")]
        .into_iter()
        .flatten()
        .flat_map(|value| value.split_whitespace())
        .any(|word| matches!(word, "noteref" | "doc-noteref"))
}

/// Whether a block element is a pull-quote or blockquote by ARIA role or class.
fn is_quote_block(e: &Element) -> bool {
    if e.attr("role")
        .is_some_and(|r| r.trim().eq_ignore_ascii_case("blockquote"))
    {
        return true;
    }
    e.classes().any(|c| {
        let lower = c.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "pullquote"
                | "pull-quote"
                | "pull_quote"
                | "blockquote"
                | "wp-block-quote"
                | "wp-block-pullquote"
        )
    })
}

/// Whether a block element is an image/figure caption by class.
fn is_caption_block(e: &Element) -> bool {
    e.classes().any(|c| {
        let lower = c.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "caption"
                | "figcaption"
                | "image-caption"
                | "img-caption"
                | "figure-caption"
                | "photo-caption"
                | "media-caption"
                | "picture-caption"
                | "wp-caption-text"
        )
    })
}

impl Walker<'_> {
    /// The blocks with footnotes moved after the text (they're shown from their references, so
    /// they don't break into it where they stand), anchors moved with them.
    fn notes_last(self) -> Extraction {
        let Walker {
            mut blocks,
            mut marks,
            in_note,
            ..
        } = self;
        if in_note.iter().any(|note| *note) {
            let order: Vec<usize> = (0..blocks.len())
                .filter(|index| !in_note[*index])
                .chain((0..blocks.len()).filter(|index| in_note[*index]))
                .collect();
            let mut new_index = vec![0; blocks.len() + 1];
            for (new, old) in order.iter().enumerate() {
                new_index[*old] = new;
            }
            new_index[blocks.len()] = blocks.len();
            for at in marks.values_mut() {
                *at = new_index[*at];
            }
            for (index, block) in blocks.iter_mut().enumerate() {
                if in_note[index] {
                    block.ids.push(NOTE_ID.to_string());
                }
            }
            let mut taken: Vec<Option<Block>> = blocks.drain(..).map(Some).collect();
            blocks = order.iter().filter_map(|old| taken[*old].take()).collect();
        }
        Extraction { blocks, marks }
    }

    fn children(&mut self, parent: ElementRef<'_>, depth: usize) {
        for child in parent.children() {
            match child.value() {
                Node::Text(text) => self.text(text),
                Node::Element(_) => {
                    if let Some(el) = ElementRef::wrap(child) {
                        self.element(el, depth + 1);
                    }
                }
                _ => {}
            }
        }
    }

    /// Walks an element, noting the bytes of text its id holds.
    fn element(&mut self, el: ElementRef<'_>, depth: usize) {
        let open = el.value().attr("id").map(|id| {
            self.open_ids.push(OpenId {
                id: id.to_string(),
                start: None,
                carried: None,
            });
            self.open_ids.len() - 1
        });
        self.element_inner(el, depth);
        let Some(index) = open.filter(|index| *index < self.open_ids.len()) else {
            return;
        };
        let closed = self.open_ids.remove(index);
        self.open_ids.truncate(index);
        match (closed.carried, closed.start) {
            // Its text ran on past the block it started in: that block's span has no end.
            (Some(block), _) => {
                let more = self.blocks.len() > block + 1 || !self.line.trim().is_empty();
                if more
                    && let Some(span) = self
                        .blocks
                        .get_mut(block)
                        .and_then(|b| b.spans.iter_mut().find(|span| span.id == closed.id))
                {
                    span.end = u32::MAX;
                }
            }
            (None, Some(start)) if self.line.len() > start => {
                self.spans.push((closed.id, start, self.line.len()));
            }
            _ => {}
        }
    }

    fn element_inner(&mut self, el: ElementRef<'_>, depth: usize) {
        let e = el.value();
        let name = local_name(e.name());
        let block = BLOCKS.contains(&name);
        if block {
            self.end_block();
        }
        self.mark(e);
        if is_page_number(e) {
            if !self.line.trim().is_empty() {
                for id in [e.attr("id"), e.attr("name")].into_iter().flatten() {
                    self.spans
                        .push((id.to_string(), self.line.len(), self.line.len()));
                }
            }
            return;
        }
        if is_hidden(e) || (self.skip)(el) {
            return;
        }
        if self.grids
            && self.table.is_none()
            && name == "table"
            && depth <= MAX_DEPTH
            && grid_table(el)
        {
            return self.grid(el, depth);
        }
        if self.table.is_some() && self.table_part(el, name, depth) {
            return;
        }
        // A picture, or an SVG wrapping one (a cover or a plate), stands as a figure; the format
        // that called finds its bytes, or drops it.
        match name {
            "img" | "amp-img" => return self.figure(e, picture_source(el).as_deref()),
            "svg" => {
                let image = el
                    .descendants()
                    .filter_map(ElementRef::wrap)
                    .find(|child| local_name(child.value().name()) == "image");
                if let Some(image) = image {
                    let href = image
                        .value()
                        .attrs()
                        .find_map(|(attr, value)| (local_name(attr) == "href").then_some(value));
                    let alt = el
                        .descendants()
                        .filter_map(ElementRef::wrap)
                        .find(|child| local_name(child.value().name()) == "title")
                        .map(|title| title.text().collect::<String>());
                    self.figure_with(image.value(), href, alt);
                } else if el.text().any(|text| !text.trim().is_empty())
                    || el.descendants().count() > 3
                {
                    // A drawing of its own (a page set in SVG, a diagram): kept as its markup,
                    // which the format that called writes out as a picture.
                    let markup = svg_markup(&el.html());
                    let alt = el
                        .descendants()
                        .filter_map(ElementRef::wrap)
                        .find(|child| local_name(child.value().name()) == "title")
                        .map(|title| title.text().collect::<String>());
                    self.figure_with(e, Some(&format!("{INLINE_SVG}{markup}")), alt);
                }
                return;
            }
            _ => {}
        }
        match name {
            // Mathematics as words: its alt text when it says something, else the formula read
            // across (`linear`). A display formula stands on its own line, set in.
            "math" => {
                let said = e
                    .attr("alttext")
                    .map(collapse)
                    .filter(|alt| !alt.is_empty() && !alt.to_lowercase().contains("not available"))
                    .unwrap_or_else(|| collapse(&linear(el)));
                if said.is_empty() {
                    return;
                }
                let tree = crate::mathml::math_tree(el);
                let display = e.attr("display") == Some("block");
                if display {
                    self.flush();
                    let kind = std::mem::replace(&mut self.kind, BlockKind::Verse);
                    self.append_math(&said, true, tree);
                    self.flush();
                    self.kind = kind;
                } else {
                    // Spaced as the source spaces it.
                    self.append_math(&said, false, tree);
                }
                return;
            }
            // Ruby: the base is the text, as every Luce has read it (`rt` and `rp` were always
            // skipped); each `rt` is kept over the base before it, for drawing only.
            "ruby" if depth <= MAX_DEPTH => {
                self.ruby(el, depth);
                return;
            }
            // epub:switch: the MathML case when there is one, which is now read; else the
            // fallback the book gives.
            "switch" => {
                let children: Vec<ElementRef<'_>> = el.child_elements().collect();
                let case = children.iter().find(|child| {
                    local_name(child.value().name()) == "case"
                        && child
                            .value()
                            .attrs()
                            .any(|(_, value)| value.contains("MathML"))
                });
                let default = children
                    .iter()
                    .find(|child| local_name(child.value().name()) == "default");
                if let Some(chosen) = case.or(default) {
                    self.children(*chosen, depth);
                }
                return;
            }
            // A recording or a film can't be played here: it is named where it stands.
            "video" | "audio" => {
                let what = if name == "video" {
                    "A video"
                } else {
                    "A recording"
                };
                // Its title, else its file's name: "shared-culture.mp4" is "shared culture".
                let source = e.attr("src").map(str::to_owned).or_else(|| {
                    el.child_elements()
                        .find(|child| local_name(child.value().name()) == "source")
                        .and_then(|source| source.value().attr("src").map(str::to_owned))
                });
                let stem = source.map(|src| {
                    let file = src.rsplit('/').next().unwrap_or(&src).to_string();
                    let stem = file
                        .rsplit_once('.')
                        .map_or(file.as_str(), |(stem, _)| stem);
                    collapse(&stem.replace(['-', '_'], " "))
                });
                let title = [e.attr("title"), e.attr("aria-label")]
                    .into_iter()
                    .flatten()
                    .map(collapse)
                    .chain(stem)
                    .find(|title| !title.is_empty());
                let before = self.blocks.len();
                if let Some(poster) = e.attr("poster") {
                    self.figure(e, Some(poster));
                }
                let poster = self.blocks.len() > before;
                self.flush();
                let kind = std::mem::replace(&mut self.kind, BlockKind::Caption);
                match title {
                    Some(title) => self.append(&format!("{what}: {title}")),
                    None => self.append(what),
                }
                let named = self.blocks.len();
                self.flush();
                self.kind = kind;
                // What macOS can play, the file the format that called reads, or drops.
                if let Some(file) = playable(el)
                    && self.blocks.len() > named
                    && let Some(block) = self.blocks.last_mut()
                {
                    let size = |attr: &str| e.attr(attr).map_or(0, css_pixels);
                    block.media = Some(Box::new(crate::Media {
                        file,
                        video: name == "video",
                        poster,
                        width: size("width"),
                        height: size("height"),
                        still: None,
                        tracks: tracks(el),
                    }));
                }
                return;
            }
            _ => {}
        }
        // Something only a script or a plug-in could show, with what the book gives instead: a
        // quiz's questions, a gallery's pictures.
        if name == "object" && depth <= MAX_DEPTH && has_fallback(el) {
            self.flush();
            self.children(el, depth);
            self.flush();
            return;
        }
        if SKIPPED.contains(&name) {
            return;
        }
        // A chemical formula's or a footnote mark's sub and sup: walked as text, as always; set
        // small, low or high, over their own words (a formula of one script).
        if matches!(name, "sub" | "sup")
            && depth <= MAX_DEPTH
            && !(self.kind == BlockKind::Verse && has_line_class(e))
        {
            let before = self.line.len();
            self.children(el, depth);
            let lead = self.line[before..].len() - self.line[before..].trim_start().len();
            let start = before + lead;
            let said = self.line[start..].trim_end().to_owned();
            if !said.is_empty() && !said.contains(' ') {
                let script = Box::new(MathNode::Upright(said.clone()));
                let empty = Box::new(MathNode::Row(Vec::new()));
                let tree = if name == "sub" {
                    MathNode::Sub(empty, script)
                } else {
                    MathNode::Sup(empty, script)
                };
                self.maths.push((start, start + said.len(), false, tree));
            }
            return;
        }
        if depth > MAX_DEPTH {
            for text in el.text() {
                self.text(text);
            }
            return;
        }
        match name {
            "br" => return self.line_break(),
            "td" | "th" => self.space = !self.line.is_empty(),
            _ => {}
        }

        let note = is_note(e);
        if note {
            self.flush();
            self.notes += 1;
        }
        let link = (name == "a")
            .then(|| e.attr("href"))
            .flatten()
            .map(str::trim)
            .filter(|href| !href.is_empty())
            .map(|href| (href.to_string(), is_noteref(e)));
        if link.is_some() {
            self.open.push(None);
        }
        let saved = (self.kind, self.preformatted);
        let verse_line = self.kind == BlockKind::Verse && !block && has_line_class(e);
        if verse_line {
            self.end_block();
        }
        // Inside a cell the row keeps its kind: what would have changed it splits no row here.
        let in_cell = self.in_cell();
        match name {
            _ if in_cell => {}
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.kind = BlockKind::Heading,
            "pre" => {
                self.kind = BlockKind::Verse;
                self.preformatted = true;
            }
            "blockquote" if self.kind != BlockKind::Verse => self.kind = BlockKind::Quote,
            _ if block && self.kind != BlockKind::Verse && is_quote_block(e) => {
                self.kind = BlockKind::Quote;
            }
            "figcaption" => self.kind = BlockKind::Caption,
            _ if block && is_caption_block(e) => self.kind = BlockKind::Caption,
            _ if block && is_verse(e) => self.kind = BlockKind::Verse,
            _ => {}
        }
        let bold = in_cell && matches!(name, "strong" | "b");
        self.bold += usize::from(bold);
        let is_list = !in_cell && matches!(name, "ul" | "ol");
        if is_list {
            let ordered = name == "ol";
            let next = if ordered {
                e.attr("start")
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(1)
            } else {
                0
            };
            self.list_stack.push(ListState { ordered, next });
        }
        let is_li = !in_cell && name == "li" && !self.list_stack.is_empty();
        if is_li {
            let depth = self
                .list_stack
                .len()
                .saturating_sub(1)
                .min(u8::MAX as usize) as u8;
            let ordinal = if let Some(list) = self.list_stack.last_mut() {
                if list.ordered {
                    let explicit = e
                        .attr("value")
                        .and_then(|s| s.trim().parse::<u32>().ok())
                        .filter(|n| *n > 0);
                    let ord = explicit.unwrap_or(list.next.max(1));
                    list.next = ord.saturating_add(1);
                    ord
                } else {
                    0
                }
            } else {
                0
            };
            self.li_stack.push(LiState {
                item: ListItem {
                    ordinal,
                    depth,
                    continuation: false,
                },
                emitted: false,
            });
        }
        let is_quote = !in_cell
            && saved.0 != BlockKind::Verse
            && (name == "blockquote" || (block && is_quote_block(e)));
        if is_quote {
            self.quote_stack.push(false);
        }
        let style_container = matches!(
            name,
            "html" | "body" | "article" | "main" | "section" | "div" | "figure" | "blockquote"
        );
        let ibold = matches!(name, "strong" | "b")
            || (!style_container
                && self.kind != BlockKind::Heading
                && self.css.bold_of(e) == Some(true));
        let iitalic = matches!(name, "em" | "i" | "cite" | "dfn" | "var")
            || (!style_container
                && !matches!(self.kind, BlockKind::Quote | BlockKind::Caption)
                && self.css.italic_of(e) == Some(true));
        let icode = !self.preformatted && matches!(name, "code" | "kbd" | "samp");
        self.inline_bold += usize::from(ibold);
        self.inline_italic += usize::from(iitalic);
        self.inline_code += usize::from(icode);
        let emphasis = self.css.emphasis_of(e);
        if let Some(style) = emphasis {
            self.open_emphasis.push((None, style));
        }
        let tcy = !block && self.css.tcy_of(e);
        if tcy {
            self.open_tcy.push(None);
        }
        self.children(el, depth);
        self.inline_bold -= usize::from(ibold);
        self.inline_italic -= usize::from(iitalic);
        self.inline_code -= usize::from(icode);
        if tcy
            && let Some(Some(start)) = self.open_tcy.pop()
            && self.line.len() > start
        {
            let slice = self.line[start..].trim();
            if !slice.is_empty() && slice.chars().count() <= 6 {
                let lead = self.line[start..].len() - self.line[start..].trim_start().len();
                let from = start + lead;
                self.tcys.push((from, from + slice.len()));
            }
        }
        if emphasis.is_some()
            && let Some((Some(start), Some(style))) = self.open_emphasis.pop()
            && self.line.len() > start
        {
            self.emphases.push((start, self.line.len(), style));
        }
        self.bold -= usize::from(bold);
        if let Some((href, noteref)) = link
            && let Some(start) = self.open.pop().flatten()
            && self.line.len() > start
        {
            self.links.push((start, self.line.len(), href, noteref));
        }
        if block || verse_line {
            self.end_block();
        }
        if is_quote {
            self.quote_stack.pop();
        }
        if is_li {
            self.li_stack.pop();
        }
        if is_list {
            self.list_stack.pop();
        }
        (self.kind, self.preformatted) = saved;
        if note {
            self.flush();
            self.notes -= 1;
        }
        if matches!(name, "td" | "th") {
            self.space = !self.line.is_empty();
        }
    }

    /// A `ruby` element: its base walked as text, each `rt` laid over the base walked since the
    /// one before. `rp`, the brackets for readers without ruby, goes. An `rtc` (a second row of
    /// ruby, rare) is walked as any element, as before, so the text stays what it was.
    fn ruby(&mut self, el: ElementRef<'_>, depth: usize) {
        let mut base: Option<usize> = None;
        for child in el.children() {
            let before = self.line.len();
            match child.value() {
                Node::Text(text) => self.text(text),
                Node::Element(_) => {
                    let Some(child) = ElementRef::wrap(child) else {
                        continue;
                    };
                    match local_name(child.value().name()) {
                        "rp" => self.mark(child.value()),
                        "rt" => {
                            self.mark(child.value());
                            let said = collapse(&child.text().collect::<String>());
                            if let Some(start) = base.take()
                                && !said.is_empty()
                                && self.line.len() > start
                            {
                                self.rubies.push((start, self.line.len(), said));
                            }
                            continue;
                        }
                        _ => self.element(child, depth + 1),
                    }
                }
                _ => {}
            }
            if base.is_none() && self.line.len() > before {
                let lead = self.line[before..].len() - self.line[before..].trim_start().len();
                base = Some(before + lead);
            }
        }
    }

    /// A formula's words, with its shape kept over them when it has one.
    fn append_math(&mut self, said: &str, display: bool, tree: Option<MathNode>) {
        let before = self.line.len();
        self.append(said);
        let Some(tree) = tree else {
            return;
        };
        if self.line.len() > before {
            let lead = self.line[before..].len() - self.line[before..].trim_start().len();
            self.maths
                .push((before + lead, self.line.len(), display, tree));
        }
    }

    fn figure(&mut self, e: &Element, src: Option<&str>) {
        self.figure_with(e, src, e.attr("alt").map(str::to_owned));
    }

    fn figure_with(&mut self, e: &Element, src: Option<&str>, alt: Option<String>) {
        let Some(src) = src.map(str::trim).filter(|src| !src.is_empty()) else {
            return;
        };
        // A picture in the middle of a line is part of it (an icon, an equation set as a
        // picture): splitting the sentence round it would be worse than leaving it out.
        if !self.line.trim().is_empty() {
            return;
        }
        self.flush();
        let size = |attr: &str| e.attr(attr).map_or(0, css_pixels);
        let mut figure = Block::figure(Picture {
            file: src.to_owned(),
            alt: alt.map(|alt| collapse(&alt)).unwrap_or_default(),
            width: size("width"),
            height: size("height"),
            page: None,
        });
        figure.ids = std::mem::take(&mut self.ids);
        self.blocks.push(figure);
        self.in_note.push(self.notes > 0);
    }

    fn mark(&mut self, e: &Element) {
        for id in [e.attr("id"), e.attr("name")].into_iter().flatten() {
            self.ids.push(id.to_string());
            if self.anchors.contains(id) {
                self.marks
                    .entry(id.to_string())
                    .or_insert(self.blocks.len());
            }
        }
    }

    /// A break is a new line in verse and a space in prose. Two in a row are
    /// how some books mark paragraphs.
    fn line_break(&mut self) {
        if self.kind == BlockKind::Verse {
            self.end_block();
            return;
        }
        self.breaks += 1;
        if self.breaks >= 2 && self.kind != BlockKind::Heading {
            self.end_block();
        } else {
            self.space = !self.line.is_empty();
        }
    }

    fn text(&mut self, text: &str) {
        if !self.preformatted {
            return self.append(text);
        }
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.flush();
            }
            self.append(line);
        }
    }

    fn active_style(&self) -> Option<TextStyle> {
        if self.preformatted || self.kind == BlockKind::Heading {
            return None;
        }
        if self.inline_code > 0 {
            Some(TextStyle::Code)
        } else if self.inline_bold > 0 && self.inline_italic > 0 {
            Some(TextStyle::BoldItalic)
        } else if self.inline_bold > 0 {
            Some(TextStyle::Bold)
        } else if self.inline_italic > 0 {
            Some(TextStyle::Italic)
        } else {
            None
        }
    }

    fn record_style(&mut self, start: usize, end: usize) {
        let Some(style) = self.active_style() else {
            return;
        };
        if end <= start {
            return;
        }
        if let Some(last) = self.styles.last_mut()
            && last.2 == style
            && last.1 == start
        {
            last.1 = end;
        } else {
            self.styles.push((start, end, style));
        }
    }

    fn append(&mut self, text: &str) {
        for c in text.chars() {
            if is_collapsible(c) {
                self.space = !self.line.is_empty();
                self.wrapped |= matches!(c, '\n' | '\r');
            } else if !is_invisible(c) {
                if self.space {
                    let last = self.line.chars().next_back();
                    let touching = last.is_some_and(|last| joins_touching(last, c));
                    if self.hard || !(self.wrapped && touching) {
                        let before = self.line.len();
                        self.line.push(' ');
                        self.record_style(before, self.line.len());
                    }
                    self.space = false;
                }
                self.wrapped = false;
                self.hard = false;
                let (at, bold) = (self.line.len(), self.bold > 0);
                if let Some(cell) = self.open_cell() {
                    cell.start.get_or_insert(at);
                    cell.plain |= !bold;
                }
                for start in self.open.iter_mut().filter(|start| start.is_none()) {
                    *start = Some(self.line.len());
                }
                for open in self.open_ids.iter_mut().filter(|open| open.start.is_none()) {
                    open.start = Some(self.line.len());
                }
                for (start, _) in self
                    .open_emphasis
                    .iter_mut()
                    .filter(|(start, _)| start.is_none())
                {
                    *start = Some(self.line.len());
                }
                for start in self.open_tcy.iter_mut().filter(|start| start.is_none()) {
                    *start = Some(self.line.len());
                }
                self.line.push(c);
                self.record_style(at, self.line.len());
                self.breaks = 0;
            }
        }
    }

    fn flush(&mut self) {
        let text = self.line.trim();
        if !text.is_empty() {
            let lead = self.line.len() - self.line.trim_start().len();
            let end = lead + text.len();
            let links = self
                .links
                .drain(..)
                .filter(|(start, stop, _, _)| *start >= lead && *stop <= end)
                .map(|(start, stop, href, note)| TextLink {
                    start: (start - lead) as u32,
                    end: (stop - lead) as u32,
                    note,
                    href,
                    ..Default::default()
                })
                .collect();
            // Ids closed on this line, and ids still open that started on it, which the block
            // ends inside.
            let mut spans: Vec<IdSpan> = self
                .spans
                .drain(..)
                .filter(|(_, start, stop)| *start >= lead && *stop <= self.line.len())
                .map(|(id, start, stop)| IdSpan {
                    id,
                    start: (start - lead) as u32,
                    end: (stop.min(end) - lead) as u32,
                })
                .collect();
            let ruby = self
                .rubies
                .drain(..)
                .filter(|(start, stop, _)| *start >= lead && *stop <= end)
                .map(|(start, stop, text)| Ruby {
                    start: (start - lead) as u32,
                    end: (stop - lead) as u32,
                    text,
                })
                .collect();
            let math = self
                .maths
                .drain(..)
                .filter(|(start, stop, _, _)| *start >= lead && *stop <= end)
                .map(|(start, stop, display, tree)| MathSpan {
                    start: (start - lead) as u32,
                    end: (stop - lead) as u32,
                    display,
                    tree,
                })
                .collect();
            for (start, style) in &self.open_emphasis {
                if let (Some(from), Some(style)) = (*start, *style)
                    && from >= lead
                    && end > from
                {
                    self.emphases.push((from, end, style));
                }
            }
            let emphasis = self
                .emphases
                .drain(..)
                .filter(|(start, stop, _)| *start >= lead && *stop <= end && *stop > *start)
                .map(|(start, stop, style)| Emphasis {
                    start: (start - lead) as u32,
                    end: (stop - lead) as u32,
                    style,
                })
                .collect();
            let tcy = self
                .tcys
                .drain(..)
                .filter(|(start, stop)| *start >= lead && *stop <= end && *stop > *start)
                .map(|(start, stop)| TextSpan {
                    start: (start - lead) as u32,
                    end: (stop - lead) as u32,
                })
                .collect();
            let styles: Vec<StyleSpan> = self
                .styles
                .drain(..)
                .filter_map(|(start, stop, style)| {
                    let s = start.max(lead);
                    let e = stop.min(end);
                    (e > s).then(|| StyleSpan {
                        start: (s - lead) as u32,
                        end: (e - lead) as u32,
                        style,
                    })
                })
                .collect();
            let list = if self.kind == BlockKind::Paragraph && !self.in_cell() {
                self.li_stack.last_mut().map(|li| {
                    let mut item = li.item;
                    item.continuation = li.emitted;
                    li.emitted = true;
                    item
                })
            } else {
                None
            };
            let quote_continue = if self.kind == BlockKind::Quote {
                self.quote_stack.last_mut().is_some_and(|seen| {
                    let cont = *seen;
                    *seen = true;
                    cont
                })
            } else {
                false
            };
            let block = self.blocks.len();
            for open in &mut self.open_ids {
                if open.carried.is_none()
                    && let Some(from) = open.start.filter(|from| *from >= lead)
                {
                    spans.push(IdSpan {
                        id: open.id.clone(),
                        start: (from - lead) as u32,
                        end: (end - lead) as u32,
                    });
                    open.carried = Some(block);
                }
            }
            self.blocks.push(Block {
                kind: self.kind,
                text: text.to_string(),
                links,
                ids: std::mem::take(&mut self.ids),
                spans,
                ruby,
                math,
                code: self.preformatted,
                emphasis,
                tcy,
                list,
                styles,
                quote_continue,
                ..Default::default()
            });
            self.in_note.push(self.notes > 0);
        }
        self.links.clear();
        self.rubies.clear();
        self.maths.clear();
        self.emphases.clear();
        self.tcys.clear();
        self.styles.clear();
        self.spans.clear();
        // A link still open runs on into the next block: its start was on this line.
        self.open.fill(None);
        for (start, _) in &mut self.open_emphasis {
            *start = None;
        }
        self.open_tcy.fill(None);
        self.line.clear();
        self.space = false;
        self.hard = false;
        self.breaks = 0;
    }

    /// Ends a block: a new one, or inside a table's cell a hard space, where a Luce before tables
    /// began a new block, so the row stays one block with the same tokens.
    fn end_block(&mut self) {
        if !self.in_cell() {
            return self.flush();
        }
        if !self.line.is_empty() {
            self.space = true;
            self.hard = true;
        }
        self.breaks = 0;
    }

    /// The cell being walked, if any.
    fn open_cell(&mut self) -> Option<&mut CellBuild> {
        let table = self.table.as_mut()?;
        if !table.cell_open {
            return None;
        }
        table.rows.last_mut()?.cells.last_mut()
    }

    fn in_cell(&self) -> bool {
        self.table.as_ref().is_some_and(|table| table.cell_open)
    }

    /// Walks a table read as a grid, then notes on each row's block where its cells are.
    fn grid(&mut self, el: ElementRef<'_>, depth: usize) {
        self.flush();
        self.table = Some(TableBuild {
            index: self.tables,
            caption: None,
            section: Section::Body,
            rows: Vec::new(),
            cell_open: false,
        });
        self.children(el, depth);
        self.flush();
        if let Some(build) = self.table.take()
            && self.place_table(build)
        {
            self.tables += 1;
        }
    }

    /// The parts of a table read as a grid: its caption, sections, rows and cells. True when
    /// `el` was one and has been walked.
    fn table_part(&mut self, el: ElementRef<'_>, name: &str, depth: usize) -> bool {
        let e = el.value();
        match name {
            "caption" => {
                let kind = std::mem::replace(&mut self.kind, BlockKind::Caption);
                let before = self.blocks.len();
                self.children(el, depth);
                self.flush();
                self.kind = kind;
                if let Some(table) = &mut self.table
                    && self.blocks.len() > before
                {
                    table.caption.get_or_insert(before);
                }
            }
            "thead" | "tbody" | "tfoot" => {
                let section = match name {
                    "thead" => Section::Head,
                    "tfoot" => Section::Foot,
                    _ => Section::Body,
                };
                let saved = self
                    .table
                    .as_ref()
                    .map_or(Section::Body, |table| table.section);
                if let Some(table) = &mut self.table {
                    table.section = section;
                }
                self.children(el, depth);
                self.flush();
                if let Some(table) = &mut self.table {
                    table.section = saved;
                }
            }
            "tr" => {
                if let Some(table) = &mut self.table {
                    let section = table.section;
                    table.cell_open = false;
                    table.rows.push(RowBuild {
                        block: None,
                        section,
                        cells: Vec::new(),
                        lead: 0,
                    });
                }
                self.children(el, depth);
                if let Some(table) = &mut self.table {
                    table.cell_open = false;
                }
                // Where the row's text starts once its line is trimmed, as `flush` trims it.
                let lead = self.line.len() - self.line.trim_start().len();
                let before = self.blocks.len();
                self.flush();
                if let Some(row) = self.table.as_mut().and_then(|table| table.rows.last_mut())
                    && self.blocks.len() > before
                {
                    row.block = Some(before);
                    row.lead = lead;
                }
            }
            "td" | "th" => {
                let Some(row) = self.table.as_mut().and_then(|table| table.rows.last_mut()) else {
                    return false;
                };
                row.cells.push(CellBuild {
                    start: None,
                    end: 0,
                    span: span_of(e, "colspan"),
                    rows: span_of(e, "rowspan"),
                    th: name == "th",
                    align: align_of(e),
                    plain: false,
                });
                self.space = !self.line.is_empty();
                if let Some(table) = &mut self.table {
                    table.cell_open = true;
                }
                self.children(el, depth);
                let end = self.line.len();
                if let Some(table) = &mut self.table {
                    table.cell_open = false;
                    if let Some(cell) = table.rows.last_mut().and_then(|row| row.cells.last_mut()) {
                        cell.end = end;
                    }
                }
                self.space = !self.line.is_empty();
            }
            _ => return false,
        }
        true
    }

    /// Lays a walked table's cells on its grid (rowspans and colspans, rows with no text left
    /// out) and notes each row's part on its block. False when it came to less than a grid.
    fn place_table(&mut self, build: TableBuild) -> bool {
        // Each column's rows still covered by a cell reaching down from above.
        let mut covered: Vec<u16> = Vec::new();
        let mut columns = 0usize;
        let mut placed: Vec<Vec<usize>> = Vec::with_capacity(build.rows.len());
        for row in &build.rows {
            let mut col = 0usize;
            let mut cols = Vec::with_capacity(row.cells.len());
            for cell in &row.cells {
                while covered.get(col).is_some_and(|rows| *rows > 0) {
                    col += 1;
                }
                cols.push(col);
                let span = cell.span as usize;
                if covered.len() < col + span {
                    covered.resize(col + span, 0);
                }
                covered[col..col + span].fill(cell.rows);
                col += span;
                columns = columns.max(col);
            }
            for rows in &mut covered {
                *rows = rows.saturating_sub(1);
            }
            placed.push(cols);
        }
        let kept: Vec<usize> = (0..build.rows.len())
            .filter(|at| build.rows[*at].block.is_some())
            .collect();
        if columns < 2 || kept.is_empty() {
            return false;
        }
        let columns = columns.min(u16::MAX as usize) as u16;
        for (number, at) in kept.iter().enumerate() {
            let row = &build.rows[*at];
            let Some(block) = row.block else { continue };
            let length = self.blocks[block].text.len();
            let shift = |byte: usize| byte.saturating_sub(row.lead).min(length) as u32;
            let mut last_end = 0;
            // Heads: in `thead`, every cell a `th`, or a first row whose cells are all set in
            // bold (two at least: one is a section's name across the table).
            let filled: Vec<&CellBuild> = row
                .cells
                .iter()
                .filter(|cell| cell.start.is_some())
                .collect();
            let head = row.section == Section::Head
                || (!row.cells.is_empty() && row.cells.iter().all(|cell| cell.th))
                || (number == 0 && filled.len() >= 2 && filled.iter().all(|cell| !cell.plain));
            let cells = row
                .cells
                .iter()
                .zip(&placed[*at])
                .map(|(cell, col)| {
                    let (start, end) = match cell.start {
                        Some(start) => (shift(start), shift(cell.end.max(start))),
                        None => (last_end, last_end),
                    };
                    last_end = end;
                    // Rows it covers that kept their text.
                    let reach = *at + cell.rows as usize;
                    let rows = kept[number..]
                        .iter()
                        .take_while(|kept_at| **kept_at < reach)
                        .count()
                        .max(1);
                    TableCell {
                        start,
                        end,
                        col: *col as u16,
                        span: cell.span,
                        rows: rows as u16,
                        header: cell.th,
                        align: cell.align,
                    }
                })
                .collect();
            let target = &mut self.blocks[block];
            target.kind = BlockKind::Table;
            target.table = Some(Box::new(TablePart {
                table: build.index,
                row: number as u32,
                columns,
                head,
                foot: row.section == Section::Foot,
                caption: false,
                cells,
            }));
        }
        if let Some(caption) = build.caption {
            self.blocks[caption].table = Some(Box::new(TablePart {
                table: build.index,
                columns,
                caption: true,
                ..Default::default()
            }));
        }
        true
    }
}

/// Presentation MathML read across, as a person would type it: a fraction as a/b, a power as
/// x^2, a subscript as x_i, a root as √(x); everything else its symbols in order.
fn linear(el: ElementRef<'_>) -> String {
    let parts: Vec<String> = el
        .child_elements()
        .filter(|child| {
            !matches!(
                local_name(child.value().name()),
                "annotation" | "annotation-xml"
            )
        })
        .map(linear)
        .collect();
    let group = |part: &String| {
        if part.chars().count() > 1 && part.contains([' ', '+', '-', '−']) {
            format!("({part})")
        } else {
            part.clone()
        }
    };
    match local_name(el.value().name()) {
        "mi" | "mn" | "mo" | "mtext" | "ms" => collapse(&el.text().collect::<String>()),
        "mfrac" if parts.len() == 2 => format!("{}/{}", group(&parts[0]), group(&parts[1])),
        "msup" if parts.len() == 2 => format!("{}^{}", parts[0], group(&parts[1])),
        "msub" if parts.len() == 2 => format!("{}_{}", parts[0], group(&parts[1])),
        "msubsup" if parts.len() == 3 => {
            format!("{}_{}^{}", parts[0], group(&parts[1]), group(&parts[2]))
        }
        "msqrt" => format!("√({})", parts.join(" ")),
        "mroot" if parts.len() == 2 => format!("√[{}]({})", parts[1], parts[0]),
        "semantics" => parts.into_iter().next().unwrap_or_default(),
        _ => parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// The source of a film or recording that AVFoundation plays: its `src`, else the first
/// `source` whose type or extension is MPEG-4, QuickTime, MP3, AAC, WAV or AIFF (WebM and Ogg
/// aren't played on macOS).
/// A film's captions tracks as the markup names them (subtitles or captions only), files not
/// yet read.
fn tracks(el: ElementRef<'_>) -> Vec<crate::captions::Track> {
    el.child_elements()
        .filter(|child| local_name(child.value().name()) == "track")
        .filter_map(|track| {
            let t = track.value();
            let kind = t.attr("kind").unwrap_or("subtitles").to_ascii_lowercase();
            if !matches!(kind.as_str(), "subtitles" | "captions") {
                return None;
            }
            let src = t.attr("src").map(str::trim).filter(|src| !src.is_empty())?;
            let lang = t.attr("srclang").map(collapse).unwrap_or_default();
            let label = t
                .attr("label")
                .map(collapse)
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| lang.clone());
            Some(crate::captions::Track {
                src: src.to_owned(),
                label,
                lang,
                default: t.attr("default").is_some(),
                cues: Vec::new(),
            })
        })
        .take(8)
        .collect()
}

fn playable(el: ElementRef<'_>) -> Option<String> {
    let plays = |src: &str, kind: Option<&str>| {
        let kind = kind.unwrap_or("").to_ascii_lowercase();
        let ext = src
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let ext = ext.split(['?', '#']).next().unwrap_or("").to_owned();
        let by_kind = [
            "mp4",
            "m4v",
            "quicktime",
            "mpeg",
            "mp3",
            "aac",
            "m4a",
            "wav",
            "aiff",
            "x-m4a",
        ]
        .iter()
        .any(|known| kind.ends_with(known));
        let by_ext = matches!(
            ext.as_str(),
            "mp4" | "m4v" | "mov" | "mp3" | "m4a" | "aac" | "wav" | "aif" | "aiff"
        );
        (kind.is_empty() && by_ext)
            || by_kind
            || (by_ext && !kind.contains("webm") && !kind.contains("ogg"))
    };
    let e = el.value();
    if let Some(src) = e.attr("src").map(str::trim).filter(|src| !src.is_empty())
        && plays(src, e.attr("type"))
    {
        return Some(src.to_owned());
    }
    el.child_elements()
        .filter(|child| local_name(child.value().name()) == "source")
        .find_map(|source| {
            let src = source.value().attr("src")?.trim();
            (!src.is_empty() && plays(src, source.value().attr("type"))).then(|| src.to_owned())
        })
}

/// A figure's source that is an inline SVG's own markup, not a file.
pub(crate) const INLINE_SVG: &str = "inline-svg:";

/// An inline SVG as a file of its own: the SVG namespace on its root (an HTML parser drops it),
/// and the xlink one when it uses it.
fn svg_markup(html: &str) -> String {
    let mut markup = html.to_string();
    if let Some(end) = markup.find('>') {
        let head = &markup[..end];
        let mut add = String::new();
        if !head.contains("xmlns=") {
            add.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
        if markup.contains("xlink:") && !head.contains("xmlns:xlink") {
            add.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
        }
        let at = if head.ends_with('/') { end - 1 } else { end };
        markup.insert_str(at, &add);
    }
    markup
}

/// Where an `img` keeps its picture: `src`, unless a web page that loads its pictures late left
/// it missing or a placeholder (a `data:` image) and named the real one elsewhere: `data-src` and
/// kin, else the widest of `srcset` (or `data-srcset`) up to 2000 wide, else the first `source`
/// of the `picture` round it. With a `srcset`, its widest is taken over `src` (a page's `src` is
/// often its smallest). A book's pictures have `src` and no `srcset`, so they read as they did.
pub(crate) fn picture_source(el: ElementRef<'_>) -> Option<String> {
    let e = el.value();
    let src = e.attr("src").map(str::trim).filter(|src| !src.is_empty());
    let srcset = e.attr("srcset").is_some() || e.attr("data-srcset").is_some();
    let in_picture = el
        .parent()
        .and_then(ElementRef::wrap)
        .is_some_and(|parent| local_name(parent.value().name()) == "picture");
    if let Some(src) = src
        && !src.starts_with("data:")
        && !srcset
        && !in_picture
    {
        return Some(src.to_string());
    }
    let lazy = [
        "data-src",
        "data-lazy-src",
        "data-original",
        "data-url",
        "data-hi-res-src",
    ]
    .iter()
    .filter_map(|attr| e.attr(attr))
    .map(str::trim)
    .find(|value| !value.is_empty() && !value.starts_with("data:"));
    if let Some(lazy) = lazy {
        return Some(lazy.to_string());
    }
    let set = [
        e.attr("srcset"),
        e.attr("data-srcset"),
        e.attr("data-lazy-srcset"),
    ]
    .into_iter()
    .flatten()
    .find_map(widest_in_set)
    .or_else(|| {
        let picture = el.parent().and_then(ElementRef::wrap)?;
        (local_name(picture.value().name()) == "picture").then_some(())?;
        picture
            .child_elements()
            .filter(|child| local_name(child.value().name()) == "source")
            .find_map(|source| {
                [
                    source.value().attr("srcset"),
                    source.value().attr("data-srcset"),
                ]
                .into_iter()
                .flatten()
                .find_map(widest_in_set)
            })
    });
    set.or_else(|| src.map(str::to_string))
}

/// The widest picture a `srcset` offers up to 2000 wide (`url 800w` or `url 2x`), else its
/// narrowest; none from an empty or placeholder set.
fn widest_in_set(set: &str) -> Option<String> {
    let mut best: Option<(f32, &str)> = None;
    let mut smallest: Option<(f32, &str)> = None;
    // Candidates part at a comma before white space, or straight after a descriptor ("800w,"):
    // a comma inside a URL stays.
    let after_descriptor = |at: usize| {
        let before = &set[..at];
        let word = before.rsplit(char::is_whitespace).next().unwrap_or("");
        before.contains(char::is_whitespace)
            && word.len() >= 2
            && word.ends_with(['w', 'x'])
            && word[..word.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
    };
    let mut parts = Vec::new();
    let mut from = 0;
    for (at, _) in set.match_indices(',') {
        if set[at + 1..].starts_with(char::is_whitespace)
            || at + 1 == set.len()
            || after_descriptor(at)
        {
            parts.push(&set[from..at]);
            from = at + 1;
        }
    }
    parts.push(&set[from..]);
    for candidate in parts {
        let mut parts = candidate.split_whitespace();
        let Some(url) = parts.next().filter(|url| !url.starts_with("data:")) else {
            continue;
        };
        let size = parts
            .next()
            .and_then(|d| {
                let (n, unit) = d.split_at(d.len().saturating_sub(1));
                let n: f32 = n.parse().ok()?;
                Some(if unit == "x" { n * 1000. } else { n })
            })
            .unwrap_or(1000.);
        if size <= 2000. && best.is_none_or(|(b, _)| size > b) {
            best = Some((size, url));
        }
        if smallest.is_none_or(|(s, _)| size < s) {
            smallest = Some((size, url));
        }
    }
    best.or(smallest).map(|(_, url)| url.to_string())
}

/// A width or height attribute in CSS pixels: "300" or "300px". A share ("50%") or anything
/// else is 0, unknown.
pub(crate) fn css_pixels(value: &str) -> u32 {
    let value = value.trim();
    let digits = value.trim_end_matches("px").trim();
    digits
        .parse::<f32>()
        .map_or(0, |n| if n > 0. { n.round() as u32 } else { 0 })
}

/// Drops a namespace prefix such as `html:p`.
fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn is_hidden(e: &Element) -> bool {
    e.attr("hidden").is_some()
        || e.attr("style").is_some_and(|style| {
            let style = style.to_ascii_lowercase().replace(' ', "");
            style.contains("display:none")
        })
}

/// Classes of a poem's line numbers, print furniture like page numbers.
const LINE_NUMBER_CLASSES: &[&str] = &[
    "lnum",
    "linenum",
    "line-num",
    "linenumber",
    "line-number",
    "lineno",
];

fn is_page_number(e: &Element) -> bool {
    if e.classes().any(|c| {
        LINE_NUMBER_CLASSES
            .iter()
            .any(|n| c.eq_ignore_ascii_case(n))
    }) {
        return true;
    }
    e.attr("epub:type").is_some_and(|t| t.contains("pagebreak"))
        || e.attr("role") == Some("doc-pagebreak")
        || e.classes().any(|c| {
            PAGE_NUMBER_CLASSES
                .iter()
                .any(|p| c.eq_ignore_ascii_case(p))
        })
}

fn is_verse(e: &Element) -> bool {
    [e.attr("class"), e.attr("epub:type")]
        .into_iter()
        .flatten()
        .flat_map(|value| value.split(|c: char| !c.is_ascii_alphabetic()))
        .any(|word| VERSE_WORDS.iter().any(|v| word.eq_ignore_ascii_case(v)))
}

/// Inline spans that hold one line of a poem.
fn has_line_class(e: &Element) -> bool {
    e.attr("class").is_some_and(|class| {
        class
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|word| word.eq_ignore_ascii_case("line"))
    })
}

/// HTML parsers read `<title/>` or `<script/>` as an open tag that swallows the
/// rest of the file, and XHTML books are full of them. This rewrites empty
/// tags as an explicit open and close pair.
fn expand_self_closing(source: &str) -> Cow<'_, str> {
    if !source.contains("/>") {
        return Cow::Borrowed(source);
    }
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + source.len() / 16);
    let mut copied = 0;
    let mut at = 0;
    while let Some(offset) = source[at..].find('<') {
        let start = at + offset;
        let rest = &source[start..];
        let skip_to = [
            ("<!--", "-->"),
            ("<![CDATA[", "]]>"),
            ("<?", "?>"),
            ("<!", ">"),
            ("</", ">"),
        ]
        .iter()
        .find(|(open, _)| rest.starts_with(open))
        .map(|(_, close)| {
            rest.find(close)
                .map_or(source.len(), |end| start + end + close.len())
        });
        if let Some(next) = skip_to {
            at = next;
            continue;
        }
        let name_end = source[start + 1..]
            .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .map_or(source.len(), |end| start + 1 + end);
        let name = &source[start + 1..name_end];
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            at = start + 1;
            continue;
        }
        let Some(close) = tag_end(bytes, name_end) else {
            break;
        };
        if bytes[close - 1] == b'/' && !is_void(name) {
            out.push_str(&source[copied..close - 1]);
            out.push_str("></");
            out.push_str(name);
            out.push('>');
            copied = close + 1;
        }
        at = close + 1;
    }
    out.push_str(&source[copied..]);
    Cow::Owned(out)
}

/// Finds the `>` ending a tag, stepping over quoted attribute values.
fn tag_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut quote = None;
    for (index, &byte) in bytes.iter().enumerate().skip(from) {
        match (quote, byte) {
            (None, b'>') => return Some(index),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    None
}

fn is_void(name: &str) -> bool {
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    VOID.iter().any(|void| name.eq_ignore_ascii_case(void))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(source: &str) -> Vec<(BlockKind, String)> {
        let document = parse_document(source);
        extract(body(&document), &HashSet::new(), &|_| false)
            .blocks
            .into_iter()
            .map(|b| (b.kind, b.text))
            .collect()
    }

    fn para(text: &str) -> (BlockKind, String) {
        (BlockKind::Paragraph, text.to_string())
    }

    fn verse(text: &str) -> (BlockKind, String) {
        (BlockKind::Verse, text.to_string())
    }

    fn walked(source: &str, grids: bool) -> Vec<Block> {
        let document = parse_document(source);
        extract_with(body(&document), &HashSet::new(), &|_| false, grids).blocks
    }

    /// Every token of the walk, in order, as the reader splits them.
    fn tokens(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .flat_map(|block| crate::words::split(&block.text))
            .map(str::to_owned)
            .collect()
    }

    /// Each cell's text, row by row.
    fn cells(block: &Block) -> Vec<&str> {
        let part = block.table.as_ref().expect("a table part");
        part.cells
            .iter()
            .map(|cell| &block.text[cell.start as usize..cell.end as usize])
            .collect()
    }

    const TABLE: &str = "<body><p>Before.</p><table>\
        <caption>Planets <em>near</em> the Sun</caption>\
        <thead><tr><th>Planet</th><th>Distance</th><th>Moons</th></tr></thead>\
        <tbody>\
          <tr><th scope='row'>Mercury</th><td align='right'>0.39</td><td>0</td></tr>\
          <tr><th>Earth</th><td style='text-align: right'>1.00</td><td rowspan='2'><p>One,</p>\
              <p>the <a href='#moon'>Moon</a></p></td></tr>\
          <tr><th>Venus</th><td>0.72</td></tr>\
          <tr><td></td><td></td><td></td></tr>\
          <tr><td colspan='2'>Inner, in all</td><td>1</td></tr>\
        </tbody>\
        <tfoot><tr><td colspan='3'>Distances in AU.</td></tr></tfoot>\
        </table><p>After.</p></body>";

    #[test]
    fn an_object_no_reader_can_run_gives_what_it_holds_instead() {
        let found = blocks(
            "<p>Before.</p><object data='q.xml' type='application/x-epub-quiz'><h2>Quiz</h2>\
             <ol><li>Gas giants</li></ol></object><p>After.</p>",
        );
        let texts: Vec<_> = found.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["Before.", "Quiz", "Gas giants", "After."]);
        // Not an apology for a missing plug-in or picture.
        for object in [
            "<object data='a.svg' type='image/svg+xml'><h2>No SVG</h2></object>",
            "<object type='application/x-shockwave-flash'><h2>Get Flash</h2></object>",
            "<object data='x' type='application/x-thing'>Your reader can't show this.</object>",
        ] {
            assert_eq!(
                blocks(&format!("<p>Text.</p>{object}")).len(),
                1,
                "{object}"
            );
        }
    }

    #[test]
    fn a_table_keeps_its_rows_as_lines_and_notes_its_grid() {
        let grid = walked(TABLE, true);
        let lines = walked(TABLE, false);
        assert_eq!(
            tokens(&grid),
            tokens(&lines),
            "the same tokens as a Luce before tables"
        );
        let texts: Vec<&str> = grid.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Before.",
                "Planets near the Sun",
                "Planet Distance Moons",
                "Mercury 0.39 0",
                "Earth 1.00 One, the Moon",
                "Venus 0.72",
                "Inner, in all 1",
                "Distances in AU.",
                "After."
            ]
        );
        let kinds: Vec<BlockKind> = grid.iter().map(|b| b.kind).collect();
        use BlockKind::*;
        assert_eq!(
            kinds,
            [
                Paragraph, Caption, Table, Table, Table, Table, Table, Table, Paragraph
            ]
        );
        let caption = grid[1].table.as_ref().unwrap();
        assert!(caption.caption && caption.cells.is_empty() && caption.columns == 3);
        let head = grid[2].table.as_ref().unwrap();
        assert!(head.head && head.row == 0 && head.columns == 3);
        assert_eq!(cells(&grid[2]), ["Planet", "Distance", "Moons"]);
        assert_eq!(cells(&grid[3]), ["Mercury", "0.39", "0"]);
        let mercury = &grid[3].table.as_ref().unwrap().cells;
        assert!(mercury[0].header && !mercury[1].header);
        assert_eq!(mercury[1].align, Align::End);
        // A cell of two paragraphs is one cell, reaching down a row; the row it covers starts
        // its cells after it.
        assert_eq!(cells(&grid[4]), ["Earth", "1.00", "One, the Moon"]);
        let earth = &grid[4].table.as_ref().unwrap().cells;
        assert_eq!((earth[1].align, earth[2].rows), (Align::End, 2));
        assert_eq!(cells(&grid[5]), ["Venus", "0.72"]);
        let venus = &grid[5].table.as_ref().unwrap().cells;
        assert_eq!((venus[0].col, venus[1].col), (0, 1));
        // The empty row is left out and the next numbered on.
        let inner = grid[6].table.as_ref().unwrap();
        assert_eq!(
            (inner.row, inner.cells[0].span, inner.cells[1].col),
            (4, 2, 2)
        );
        let foot = grid[7].table.as_ref().unwrap();
        assert!(foot.foot && !foot.head);
        // The link is where the words are, in the row.
        let link = &grid[4].links[0];
        assert_eq!(
            &grid[4].text[link.start as usize..link.end as usize],
            "Moon"
        );
    }

    #[test]
    fn tables_that_lay_out_a_page_read_as_they_always_did() {
        for source in [
            // One column: a displayed equation, a box.
            "<table><tr><td><p>x = 1</p></td></tr><tr><td>two</td></tr></table>",
            "<table role='presentation'><tr><td>a</td><td>b</td></tr></table>",
            "<table><tr><td><img src='a.png'/></td><td>b</td></tr></table>",
            "<table><tr><td><h3>Head</h3></td><td>b</td></tr></table>",
            "<table><tr><td>a</td><td><aside epub:type='footnote'>n</aside></td></tr></table>",
        ] {
            let grid = walked(source, true);
            let lines = walked(source, false);
            assert_eq!(grid, lines, "{source}");
            assert!(grid.iter().all(|b| b.table.is_none()), "{source}");
        }
        // A cell of prose.
        let long = format!(
            "<table><tr><td>(note 1)</td><td>{}</td></tr></table>",
            "word ".repeat(LONGEST_CELL + 1)
        );
        assert!(walked(&long, true).iter().all(|b| b.table.is_none()));
        // A table laid out round a table of data: the outer reads as lines, the inner as a grid.
        let nested = "<table><tr><td>(note)</td><td><p>Widths:</p>\
            <table><tr><td>thin</td><td>0.12 mm</td></tr><tr><td>thick</td><td>0.5 mm</td></tr>\
            </table></td></tr></table>";
        let grid = walked(nested, true);
        assert_eq!(tokens(&grid), tokens(&walked(nested, false)));
        let rows: Vec<Vec<&str>> = grid
            .iter()
            .filter(|b| b.table.is_some())
            .map(cells)
            .collect();
        assert_eq!(rows, [vec!["thin", "0.12 mm"], vec!["thick", "0.5 mm"]]);
    }

    #[test]
    fn a_first_row_set_in_bold_is_the_head() {
        let source = "<table><tr><td><p><strong>Letter</strong></p></td><td><b>Word</b></td></tr>\
            <tr><td><strong>gas</strong></td><td>gas works</td></tr></table>";
        let grid = walked(source, true);
        assert!(grid[0].table.as_ref().unwrap().head);
        assert!(!grid[1].table.as_ref().unwrap().head, "only the first row");
        let plain = walked(
            "<table><tr><td><b>a</b> b</td><td><b>c</b></td></tr></table>",
            true,
        );
        assert!(
            !plain[0].table.as_ref().unwrap().head,
            "a cell not all bold"
        );
    }

    #[test]
    fn chinese_and_japanese_cells_keep_the_tokens_they_had() {
        for source in [
            // Cells on lines of their own: a Luce before tables joined them touching.
            "<table><tr><td>漢字</td>\n<td>かな</td></tr><tr><td>中</td><td>文</td></tr></table>",
            // Paragraphs inside a cell were blocks of their own: never joined.
            "<table><tr><td><p>中</p>\n<p>文</p></td><td>x</td></tr></table>",
            "<table><tr><td>「開<br/>\n<br/>き」</td><td>。</td></tr></table>",
        ] {
            let grid = walked(source, true);
            assert_eq!(tokens(&grid), tokens(&walked(source, false)), "{source}");
            assert!(grid.iter().any(|b| b.table.is_some()), "{source}");
        }
    }

    #[test]
    fn rows_and_cells_stay_in_their_text_whatever_the_markup() {
        // Odd markup a book may carry: stray whitespace, a cell before any row, spans past the
        // grid, a leading no-break space, a hidden cell, ids and links across cells.
        let sources = [
            "<table><td>a</td><td>b</td></table>",
            "<table><tr><td colspan='0'>a</td><td rowspan='999'>b</td></tr><tr><td>c</td></tr></table>",
            "<table><tr><td>&nbsp;a</td><td>b&nbsp;</td></tr></table>",
            "<table><tr><td hidden=''>x</td><td>a</td><td>b</td></tr></table>",
            "<table><tr><td id='c1'><a href='#z'>a</a></td><td><span id='w'>b c</span></td></tr></table>",
            "<table><tr><td><ul><li>one</li><li>two</li></ul></td><td>3</td></tr></table>",
            "<table><tr><td>a<br/>b</td><td>c<br/><br/>d</td></tr></table>",
        ];
        for source in sources {
            let grid = walked(source, true);
            assert_eq!(tokens(&grid), tokens(&walked(source, false)), "{source}");
            for block in &grid {
                let Some(part) = &block.table else { continue };
                for cell in &part.cells {
                    assert!(cell.start <= cell.end && cell.end as usize <= block.text.len());
                    assert!(block.text.is_char_boundary(cell.start as usize));
                    assert!(block.text.is_char_boundary(cell.end as usize));
                    assert!(cell.col + cell.span <= part.columns.max(cell.col + cell.span));
                }
                for link in &block.links {
                    assert!(link.end as usize <= block.text.len());
                }
            }
        }
        let spaced = walked(sources[2], true);
        assert_eq!(cells(&spaced[0]), ["a", "b"]);
    }

    #[test]
    fn walks_blocks_in_order() {
        let found = blocks(
            "<body><h2>One</h2><p>A <em>b</em>\n c&nbsp;d — <a href='x'>e</a><sup>1</sup>.</p>\
             <div>direct <p>nested</p> tail</div><ul><li>item</li></ul>\
             <dl><dt>term</dt><dd>meaning</dd></dl></body>",
        );
        assert_eq!(
            found,
            vec![
                (BlockKind::Heading, "One".to_string()),
                para("A b c\u{a0}d — e1."),
                para("direct"),
                para("nested"),
                para("tail"),
                para("item"),
                para("term"),
                para("meaning"),
            ]
        );
    }

    #[test]
    fn ruby_stands_over_its_base_and_the_text_is_the_base_alone() {
        let found = walked(
            "<body><p>吾輩は<ruby>猫<rp>(</rp><rt>ねこ</rt><rp>)</rp></ruby>である。\
             <ruby>漢<rt>かん</rt>字<rt>じ</rt></ruby>と<ruby><rb>東京</rb><rt>とうきょう</rt></ruby>。</p></body>",
            true,
        );
        assert_eq!(found.len(), 1);
        let block = &found[0];
        // What every Luce read before: rt and rp were skipped.
        assert_eq!(block.text, "吾輩は猫である。漢字と東京。");
        let over: Vec<(&str, &str)> = block
            .ruby
            .iter()
            .map(|r| {
                (
                    &block.text[r.start as usize..r.end as usize],
                    r.text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            over,
            [
                ("猫", "ねこ"),
                ("漢", "かん"),
                ("字", "じ"),
                ("東京", "とうきょう")
            ]
        );
    }

    #[test]
    fn ruby_in_latin_text_keeps_its_spaces() {
        let found = walked(
            "<body><p>The <ruby>word <rt>gloss</rt></ruby> here.</p></body>",
            true,
        );
        assert_eq!(found[0].text, "The word here.");
        let r = &found[0].ruby[0];
        assert_eq!(&found[0].text[r.start as usize..r.end as usize], "word");
        assert_eq!(r.text, "gloss");
    }

    #[test]
    fn a_formula_keeps_its_words_and_its_shape() {
        let found = walked(
            "<body><p>So <math><mfrac><mi>a</mi><mi>b</mi></mfrac></math> it is.</p>\
             <p><math><msup><mi>x</mi><mn>2</mn></msup></math></p>\
             <p>Water is H<sub>2</sub>O and E = mc<sup>2</sup>.</p></body>",
            true,
        );
        assert_eq!(found[0].text, "So a/b it is.", "the words as before");
        let span = &found[0].math[0];
        assert_eq!(
            &found[0].text[span.start as usize..span.end as usize],
            "a/b"
        );
        assert!(found[0].formula().is_none(), "in a line");
        assert_eq!(found[1].text, "x^2");
        assert!(
            found[1].formula().is_some(),
            "a paragraph that is one formula stands apart"
        );
        assert_eq!(found[2].text, "Water is H2O and E = mc2.");
        let scripts: Vec<&str> = found[2]
            .math
            .iter()
            .map(|m| &found[2].text[m.start as usize..m.end as usize])
            .collect();
        assert_eq!(scripts, ["2", "2"]);
        assert!(matches!(found[2].math[0].tree, MathNode::Sub(..)));
        assert!(matches!(found[2].math[1].tree, MathNode::Sup(..)));
    }

    #[test]
    fn mathematics_is_read_as_words() {
        let found = blocks(
            "<body><p>Let <math alttext='x squared'><msup><mi>x</mi><mn>2</mn></msup></math> \
             be.</p><p>So <math alttext='Alternative text not available'><mfrac><mrow><mi>a</mi>\
             <mo>+</mo><mi>b</mi></mrow><mn>2</mn></mfrac></math>.</p>\
             <math display='block'><msqrt><mi>y</mi></msqrt></math>\
             <epub:switch><epub:case required-namespace='http://www.w3.org/1998/Math/MathML'>\
             <math><mi>z</mi></math></epub:case><epub:default><p>z as a picture</p></epub:default>\
             </epub:switch></body>",
        );
        assert_eq!(
            found,
            vec![
                para("Let x squared be."),
                para("So (a + b)/2."),
                (BlockKind::Verse, "√(y)".to_string()),
                para("z"),
            ]
        );
    }

    #[test]
    fn films_and_recordings_are_named_and_line_numbers_go() {
        let found = blocks(
            "<body><video controls=''><source src='../video/shared-culture.mp4'/>\
             <p>Your reader does not support video.</p></video>\
             <audio title='The Sea'><source src='a.mp3'/></audio>\
             <div>Into the Hofgarten,<span class='lnum'>10</span></div></body>",
        );
        assert_eq!(
            found,
            vec![
                (BlockKind::Caption, "A video: shared culture".to_string()),
                (BlockKind::Caption, "A recording: The Sea".to_string()),
                para("Into the Hofgarten,"),
            ]
        );
    }

    #[test]
    fn skips_things_that_are_not_text() {
        let found = blocks(
            "<body><nav><p>menu</p></nav><script>x()</script><style>p{}</style>\
             <p>keep<img src='a.png'/> this</p><svg><text>no</text></svg>\
             <p hidden='hidden'>no</p><p style='display: none'>no</p>\
             <p>&nbsp;</p><p>on<span epub:type='pagebreak'>12</span>ward</p>\
             <p>and<span class='pagenum'>[9]</span> on</p></body>",
        );
        // The drawing's words aren't text: it stands as a figure, its markup kept for the
        // format to write out as a picture (an article drops it).
        let figure = (BlockKind::Figure, crate::FIGURE.to_string());
        assert_eq!(
            found,
            vec![para("keep this"), figure, para("onward"), para("and on")]
        );
    }

    #[test]
    fn quotes_and_verse() {
        let found = blocks(
            "<body><blockquote><p>said</p><p>again</p></blockquote>\
             <div class='poem1'><p>one<br/>two</p><span class='line'>three</span>\
             <span class='line'>four</span></div>\
             <p class='reverse'>prose<br/>line</p>\
             <pre>  first\n\n  second</pre></body>",
        );
        assert_eq!(
            found,
            vec![
                (BlockKind::Quote, "said".to_string()),
                (BlockKind::Quote, "again".to_string()),
                verse("one"),
                verse("two"),
                verse("three"),
                verse("four"),
                para("prose line"),
                verse("first"),
                verse("second"),
            ]
        );
    }

    #[test]
    fn double_breaks_end_a_paragraph() {
        let found = blocks("<body><div>one<br/>\n<br/>two<br/>three</div></body>");
        assert_eq!(found, vec![para("one"), para("two three")]);
    }

    #[test]
    fn xhtml_empty_tags_do_not_swallow_the_body() {
        let found = blocks(
            "<?xml version='1.0'?><html xmlns='x'><head><title/><script src='a.js'/>\
             <style/></head><body><div/><a id='x'/><p>one</p><p/><p>two<br/>three</p></body></html>",
        );
        assert_eq!(found, vec![para("one"), para("two three")]);
    }

    #[test]
    fn anchors_mark_the_block_they_start() {
        let source = "<body id='top'><p>one</p><h2 id='a'>two</h2>\
                      <p>three <a id='b'></a>more</p><p><span id='c'/>four</p><p>five</p></body>";
        let document = parse_document(source);
        let anchors = ["top", "a", "b", "c", "missing"].map(String::from).into();
        let found = extract(body(&document), &anchors, &|_| false);
        assert_eq!(found.blocks.len(), 5);
        assert_eq!(found.marks["top"], 0);
        assert_eq!(found.marks["a"], 1);
        assert_eq!(found.marks["b"], 2);
        assert_eq!(found.marks["c"], 3);
        assert!(!found.marks.contains_key("missing"));
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let source = format!("{}deep{}", "<div>".repeat(5_000), "</div>".repeat(5_000));
        assert_eq!(blocks(&source), vec![para("deep")]);
    }

    #[test]
    fn self_closing_rewrite_leaves_other_markup_alone() {
        let source = "<a href='x/>y'>t</a><!-- <b/> --><br/><c d='e'/>";
        assert_eq!(
            expand_self_closing(source),
            "<a href='x/>y'>t</a><!-- <b/> --><br/><c d='e'></c>"
        );
    }

    #[test]
    fn css_styles_cite_pullquote_and_caption_classes_are_preserved() {
        let source = r#"<html><head><style>.emph { font-style: italic; } .heavy { font-weight: 700; }</style></head>
            <body>
            <p>A <span class="emph">slanted</span> and <span class="heavy">strong</span> and
            <span style="font-style: italic; font-weight: bold">both</span> and <cite>book</cite>.</p>
            <div class="pull-quote"><p>Quoted wisdom.</p></div>
            <p class="image-caption">Figure 1: Observed data.</p>
            </body></html>"#;
        let document = parse_document(source);
        let css = crate::writing::InlineCss::from_document(&document);
        let found = extract_styled(body(&document), &HashSet::new(), &|_| false, &css);
        assert_eq!(found.blocks.len(), 3);
        let styles: Vec<(&str, TextStyle)> = found.blocks[0]
            .styles
            .iter()
            .map(|s| {
                (
                    found.blocks[0].text[s.start as usize..s.end as usize].trim(),
                    s.style,
                )
            })
            .collect();
        assert_eq!(
            styles,
            vec![
                ("slanted", TextStyle::Italic),
                ("strong", TextStyle::Bold),
                ("both", TextStyle::BoldItalic),
                ("book", TextStyle::Italic),
            ]
        );
        assert_eq!(found.blocks[1].kind, BlockKind::Quote);
        assert_eq!(found.blocks[2].kind, BlockKind::Caption);
    }
}
