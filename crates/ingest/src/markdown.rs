//! Markdown.

use std::fs;
use std::path::Path;

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{
    Align, Block, BlockKind, Chapter, Error, Kind, ListItem, Parsed, StyleSpan, TableCell,
    TablePart, TextStyle, clean_stem, collapse, is_collapsible, is_invisible, plain, words,
};

/// A Markdown table being read: each row is a block as before tables (its cells' text joined by
/// spaces), and this notes where the cells are in it.
struct Grid {
    index: u32,
    aligns: Vec<Align>,
    /// Rows kept so far (rows with no text are left out).
    rows: u32,
    /// The current row's cells, as written.
    cells: Vec<String>,
    /// Where the cell being read starts in the buffer.
    from: usize,
}

/// A row's part, if its text is its cells' text joined by spaces (it always is: `collapse` of the
/// buffer the row was read into), with where each cell is.
fn row_part(grid: &Grid, text: &str, head: bool) -> Option<TablePart> {
    let mut joined = String::new();
    let mut cells = Vec::new();
    for (col, raw) in grid.cells.iter().enumerate() {
        let cell = collapse(raw);
        if !cell.is_empty() && !joined.is_empty() {
            joined.push(' ');
        }
        let start = joined.len() as u32;
        joined.push_str(&cell);
        cells.push(TableCell {
            start,
            end: joined.len() as u32,
            col: col as u16,
            span: 1,
            rows: 1,
            header: head,
            align: grid.aligns.get(col).copied().unwrap_or_default(),
        });
    }
    (joined == text).then(|| TablePart {
        table: grid.index,
        row: grid.rows,
        columns: grid.aligns.len().max(grid.cells.len()) as u16,
        head,
        cells,
        ..Default::default()
    })
}

pub(crate) fn parse(path: &Path) -> Result<Parsed, Error> {
    let bytes = fs::read(path)?;
    let text = plain::decode(&bytes)?;
    parse_text(&text, clean_stem(path))
}

fn parse_text(text: &str, fallback_title: String) -> Result<Parsed, Error> {
    let (front, body) = split_front_matter(text);
    let items = read_items(body);

    let levels = heading_levels(&items);
    let split_level = [1, 2].into_iter().find(|&level| levels[level - 1] > 1);
    let first_h1 = items.iter().find_map(|item| match item {
        Item::Heading(1, text) => Some(text.as_str()),
        _ => None,
    });
    // A heading repeated at the top level names chapters, not the book.
    let heading_title = first_h1.filter(|_| levels[0] == 1).map(str::to_string);
    let title = front.title.or(heading_title).unwrap_or(fallback_title);

    let chapters = build_chapters(items, split_level, &title);
    if chapters.is_empty() {
        return Err(Error::Unsupported("this file has no text".to_string()));
    }
    Ok(Parsed {
        kind: Kind::Markdown,
        title,
        author: front.author,
        language: None,
        chapters,
        cover: None,
        sheets: Vec::new(),
        pictures: Vec::new(),
        face: None,
        fonts: Vec::new(),
        rtl: false,
        writing: crate::Writing::Across,
        overlay: None,
        article: None,
        pls: None,
        regions: None,
        pagelist: None,
        renditions: None,
        original_html: None,
        original_file: None,
    })
}

#[derive(Default)]
struct FrontMatter {
    title: Option<String>,
    author: Option<String>,
}

/// Reads `title:` and `author:` from a YAML block at the top of the file.
fn split_front_matter(text: &str) -> (FrontMatter, &str) {
    let mut front = FrontMatter::default();
    let Some(rest) = text.strip_prefix("---\n") else {
        return (front, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            return (front, &rest[offset + line.len()..]);
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let value = collapse(value.trim().trim_matches(['"', '\'']));
            if !value.is_empty() {
                match key.trim().to_lowercase().as_str() {
                    "title" => front.title = Some(value),
                    "author" => front.author = Some(value),
                    _ => {}
                }
            }
        }
        offset += line.len();
    }
    // Never closed, so it was a thematic break and not front matter.
    (FrontMatter::default(), text)
}

enum Item {
    Heading(usize, String),
    Block(Block),
}

fn heading_levels(items: &[Item]) -> [usize; 6] {
    let mut counts = [0; 6];
    for item in items {
        if let Item::Heading(level, _) = item {
            counts[level - 1] += 1;
        }
    }
    counts
}

fn level_number(level: HeadingLevel) -> usize {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Collapses `raw` identically to `crate::collapse`, remapping raw inline style spans onto exact
/// byte offsets in the collapsed text.
fn collapse_with_styles(
    raw: &str,
    raw_styles: &[(usize, usize, TextStyle)],
) -> (String, Vec<StyleSpan>) {
    let mut out = String::with_capacity(raw.len());
    let mut map: Vec<usize> = vec![0; raw.len() + 1];
    let mut space = false;
    let mut wrapped = false;
    for (byte_idx, c) in raw.char_indices() {
        map[byte_idx] = out.len();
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
            map[byte_idx] = out.len();
            out.push(c);
        }
        let next_idx = byte_idx + c.len_utf8();
        for slot in &mut map[byte_idx + 1..=next_idx] {
            *slot = out.len();
        }
    }
    let trimmed = out.trim();
    let lead = out.len() - out.trim_start().len();
    let end = lead + trimmed.len();
    let text = if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_string()
    };
    let mut styles: Vec<StyleSpan> = Vec::new();
    for &(s, e, style) in raw_styles {
        let cs = map.get(s).copied().unwrap_or(end).max(lead);
        let ce = map.get(e).copied().unwrap_or(end).min(end);
        if ce > cs {
            let start = (cs - lead) as u32;
            let stop = (ce - lead) as u32;
            if let Some(last) = styles.last_mut()
                && last.style == style
                && last.end == start
            {
                last.end = stop;
            } else {
                styles.push(StyleSpan {
                    start,
                    end: stop,
                    style,
                });
            }
        }
    }
    (text, styles)
}

/// Flattens the markdown events into headings and text blocks.
fn read_items(body: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut buffer = String::new();
    let mut raw_styles: Vec<(usize, usize, TextStyle)> = Vec::new();
    let mut quote_stack: Vec<bool> = Vec::new();
    let mut list_stack: Vec<(bool, u32)> = Vec::new();
    let mut li_stack: Vec<(ListItem, bool)> = Vec::new();
    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut image_depth = 0usize;

    let flush = |buffer: &mut String,
                 raw_styles: &mut Vec<(usize, usize, TextStyle)>,
                 items: &mut Vec<Item>,
                 quote_stack: &mut Vec<bool>,
                 li_stack: &mut Vec<(ListItem, bool)>,
                 in_table: bool| {
        let in_quote = !quote_stack.is_empty();
        let kind = if in_quote {
            BlockKind::Quote
        } else {
            BlockKind::Paragraph
        };
        let (text, styles) = collapse_with_styles(buffer, raw_styles);
        buffer.clear();
        raw_styles.clear();
        if text.is_empty() {
            return;
        }
        let quote_continue = if in_quote {
            quote_stack.last_mut().is_some_and(|seen| {
                let cont = *seen;
                *seen = true;
                cont
            })
        } else {
            false
        };
        let list = if !in_table && kind == BlockKind::Paragraph {
            li_stack.last_mut().map(|(item, emitted)| {
                let mut out = *item;
                out.continuation = *emitted;
                *emitted = true;
                out
            })
        } else {
            None
        };
        items.push(Item::Block(Block {
            kind,
            text,
            styles,
            list,
            quote_continue,
            ..Default::default()
        }));
    };

    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut grid: Option<Grid> = None;
    let mut tables = 0;
    for event in Parser::new_ext(body, options) {
        match event {
            Event::Start(Tag::Table(aligns)) => {
                grid = Some(Grid {
                    index: tables,
                    aligns: aligns
                        .iter()
                        .map(|align| match align {
                            Alignment::Right => Align::End,
                            Alignment::Center => Align::Center,
                            Alignment::Left | Alignment::None => Align::Start,
                        })
                        .collect(),
                    rows: 0,
                    cells: Vec::new(),
                    from: 0,
                });
                tables += 1;
            }
            Event::End(TagEnd::Table) => grid = None,
            Event::Start(Tag::TableCell) => {
                if let Some(grid) = &mut grid {
                    grid.from = buffer.len();
                }
            }
            Event::End(TagEnd::TableRow | TagEnd::TableHead) if grid.is_some() => {
                let head = matches!(event, Event::End(TagEnd::TableHead));
                let before = items.len();
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    true,
                );
                if let Some(grid) = &mut grid {
                    if items.len() > before
                        && let Some(Item::Block(block)) = items.last_mut()
                        && let Some(part) = row_part(grid, &block.text, head)
                        && part.columns >= 2
                    {
                        block.kind = BlockKind::Table;
                        block.table = Some(Box::new(part));
                        grid.rows += 1;
                    }
                    grid.cells.clear();
                }
            }
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            _ if image_depth > 0 => {}
            Event::Start(Tag::BlockQuote(_)) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                quote_stack.push(false);
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                quote_stack.pop();
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
            }
            Event::End(TagEnd::CodeBlock) => {
                let lines = buffer.lines().filter_map(|l| {
                    Block::new(BlockKind::Verse, l).map(|mut b| {
                        b.code = true;
                        b
                    })
                });
                items.extend(lines.map(Item::Block));
                buffer.clear();
                raw_styles.clear();
            }
            Event::Start(Tag::List(start)) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                match start {
                    Some(n) => list_stack.push((true, n.max(1).min(u32::MAX as u64) as u32)),
                    None => list_stack.push((false, 0)),
                }
            }
            Event::End(TagEnd::List(_)) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                let depth = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
                let ordinal = if let Some((ordered, next)) = list_stack.last_mut() {
                    if *ordered {
                        let ord = (*next).max(1);
                        *next = ord.saturating_add(1);
                        ord
                    } else {
                        0
                    }
                } else {
                    0
                };
                li_stack.push((
                    ListItem {
                        ordinal,
                        depth,
                        continuation: false,
                    },
                    false,
                ));
            }
            Event::End(TagEnd::Item) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
                li_stack.pop();
            }
            Event::Start(Tag::Heading { .. } | Tag::Paragraph) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
            }
            Event::End(TagEnd::Heading(level)) => {
                let text = collapse(&buffer);
                buffer.clear();
                raw_styles.clear();
                if !text.is_empty() {
                    items.push(Item::Heading(level_number(level), text));
                }
            }
            Event::End(TagEnd::Paragraph | TagEnd::TableRow | TagEnd::TableHead) => {
                flush(
                    &mut buffer,
                    &mut raw_styles,
                    &mut items,
                    &mut quote_stack,
                    &mut li_stack,
                    grid.is_some(),
                );
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(grid) = &mut grid {
                    let from = grid.from.min(buffer.len());
                    grid.cells.push(buffer[from..].to_string());
                }
                buffer.push(' ');
            }
            Event::Start(Tag::Strong) => bold_depth += 1,
            Event::End(TagEnd::Strong) => bold_depth = bold_depth.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic_depth += 1,
            Event::End(TagEnd::Emphasis) => italic_depth = italic_depth.saturating_sub(1),
            Event::Text(text) => {
                let start = buffer.len();
                buffer.push_str(&text);
                let style = match (bold_depth > 0, italic_depth > 0) {
                    (true, true) => Some(TextStyle::BoldItalic),
                    (true, false) => Some(TextStyle::Bold),
                    (false, true) => Some(TextStyle::Italic),
                    (false, false) => None,
                };
                if let Some(style) = style
                    && buffer.len() > start
                {
                    raw_styles.push((start, buffer.len(), style));
                }
            }
            Event::Code(text) => {
                let start = buffer.len();
                buffer.push_str(&text);
                if buffer.len() > start {
                    raw_styles.push((start, buffer.len(), TextStyle::Code));
                }
            }
            // A break, which `Block::new` makes a space, or nothing inside Chinese.
            Event::SoftBreak | Event::HardBreak => buffer.push('\n'),
            _ => {}
        }
    }
    flush(
        &mut buffer,
        &mut raw_styles,
        &mut items,
        &mut quote_stack,
        &mut li_stack,
        grid.is_some(),
    );
    items
}

fn build_chapters(items: Vec<Item>, split_level: Option<usize>, book_title: &str) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut lead = Vec::new();
    let mut lead_has_text = false;

    for item in items {
        let block = match item {
            Item::Heading(level, text) => {
                if Some(level) == split_level {
                    let blocks = Block::new(BlockKind::Heading, &text).into_iter().collect();
                    chapters.push(Chapter {
                        title: text,
                        blocks,
                        depth: 0,
                        section: None,
                    });
                    continue;
                }
                Block::new(BlockKind::Heading, &text)
            }
            Item::Block(block) => {
                lead_has_text |= chapters.is_empty();
                Some(block)
            }
        };
        match chapters.last_mut() {
            Some(chapter) => chapter.blocks.extend(block),
            None => lead.extend(block),
        }
    }

    // Before the first split there may be only the book's own title.
    if lead_has_text || (chapters.is_empty() && !lead.is_empty()) {
        chapters.insert(
            0,
            Chapter {
                title: book_title.to_string(),
                blocks: lead,
                depth: 0,
                section: None,
            },
        );
    }
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(text: &str) -> Parsed {
        parse_text(text, "Fallback".to_string()).expect("parse")
    }

    #[test]
    fn a_table_is_rows_of_cells_with_their_alignment() {
        let parsed = book(
            "Before.\n\n| Planet | Distance | Note |\n|:--|--:|:-:|\n\
             | Mercury | 0.39 | *hot* |\n| Earth | 1.00 | `home` and [more](x) |\n|  |  |  |\n\
             | Mars |  | red |\n\nAfter.\n",
        );
        let blocks = &parsed.chapters[0].blocks;
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        // The same lines as before tables.
        assert_eq!(
            texts,
            [
                "Before.",
                "Planet Distance Note",
                "Mercury 0.39 hot",
                "Earth 1.00 home and more",
                "Mars red",
                "After."
            ]
        );
        let cells = |at: usize| -> Vec<&str> {
            let block = &blocks[at];
            let part = block.table.as_ref().expect("a row");
            part.cells
                .iter()
                .map(|cell| &block.text[cell.start as usize..cell.end as usize])
                .collect()
        };
        assert_eq!(cells(1), ["Planet", "Distance", "Note"]);
        assert_eq!(cells(4), ["Mars", "", "red"]);
        let head = blocks[1].table.as_ref().unwrap();
        assert!(head.head && head.columns == 3 && head.cells[0].header);
        let earth = blocks[3].table.as_ref().unwrap();
        assert_eq!(earth.row, 2);
        let aligns: Vec<Align> = earth.cells.iter().map(|cell| cell.align).collect();
        assert_eq!(aligns, [Align::Start, Align::End, Align::Center]);
        assert_eq!(
            blocks[4].table.as_ref().unwrap().row,
            3,
            "the empty row is left out"
        );
        assert_eq!(blocks[2].kind, BlockKind::Table);
        assert_eq!(blocks[0].kind, BlockKind::Paragraph);
    }

    fn titles(book: &Parsed) -> Vec<&str> {
        book.chapters.iter().map(|c| c.title.as_str()).collect()
    }

    fn lines(chapter: &Chapter) -> Vec<(BlockKind, &str)> {
        chapter
            .blocks
            .iter()
            .map(|b| (b.kind, b.text.as_str()))
            .collect()
    }

    #[test]
    fn title_from_first_heading_and_split_at_h2() {
        let parsed =
            book("# The Book\n\nIntro.\n\n## One\n\nA.\n\n### Sub\n\nB.\n\n## Two\n\nC.\n");
        assert_eq!(parsed.kind, Kind::Markdown);
        assert_eq!(parsed.title, "The Book");
        assert_eq!(titles(&parsed), ["The Book", "One", "Two"]);
        assert_eq!(
            lines(&parsed.chapters[1]),
            [
                (BlockKind::Heading, "One"),
                (BlockKind::Paragraph, "A."),
                (BlockKind::Heading, "Sub"),
                (BlockKind::Paragraph, "B."),
            ]
        );
    }

    #[test]
    fn a_lone_title_heading_is_not_a_chapter() {
        let parsed = book("# The Book\n\n## One\n\nA.\n\n## Two\n\nB.\n");
        assert_eq!(titles(&parsed), ["One", "Two"]);
    }

    #[test]
    fn repeated_h1_splits_and_does_not_name_the_book() {
        let parsed = book("Lead in.\n\n# First\n\nA.\n\n# Second\n\nB.\n");
        assert_eq!(parsed.title, "Fallback");
        assert_eq!(titles(&parsed), ["Fallback", "First", "Second"]);
    }

    #[test]
    fn front_matter_wins() {
        let parsed =
            book("---\ntitle: \"Real: Title\"\nauthor: Ann\nother: x\n---\n# Heading\n\nText.\n");
        assert_eq!(parsed.title, "Real: Title");
        assert_eq!(parsed.author.as_deref(), Some("Ann"));
        assert_eq!(titles(&parsed), ["Real: Title"]);
    }

    #[test]
    fn unclosed_front_matter_is_text() {
        let parsed = book("---\ntitle: nope\n\nJust text.\n");
        assert_eq!(parsed.title, "Fallback");
    }

    #[test]
    fn blocks_and_inline_markup() {
        let parsed = book(
            "A **bold** _word_ with `code`, a [link](http://x) and ![alt](a.png).\nWrapped.\n\n\
             > Quoted\n> line.\n>\n> - in a list\n\n\
             ```\nfirst\n\n  second\n```\n\n\
             - one\n- two\n  - nested\n\n\
             <div>html</div>\n\n\
             | a | b |\n|---|---|\n| c | d |\n",
        );
        assert_eq!(
            lines(&parsed.chapters[0]),
            [
                (
                    BlockKind::Paragraph,
                    "A bold word with code, a link and . Wrapped."
                ),
                (BlockKind::Quote, "Quoted line."),
                (BlockKind::Quote, "in a list"),
                (BlockKind::Verse, "first"),
                (BlockKind::Verse, "second"),
                (BlockKind::Paragraph, "one"),
                (BlockKind::Paragraph, "two"),
                (BlockKind::Paragraph, "nested"),
                // A table's rows, each the line it always was.
                (BlockKind::Table, "a b"),
                (BlockKind::Table, "c d"),
            ]
        );
    }

    #[test]
    fn empty_markdown_is_refused() {
        assert!(matches!(
            parse_text("---\ntitle: x\n---\n", "x".to_string()),
            Err(Error::Unsupported(_))
        ));
    }
}
