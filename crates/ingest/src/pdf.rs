//! PDF, read through macOS PDFKit.
//!
//! The text clean-up here is plain Rust. Only `platform` talks to Objective-C.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use crate::layout::{Line, Origin, Sheet, order_is_wrong, reading_order};
use crate::{Block, BlockKind, Chapter, Error, Parsed, collapse, count_words, words};

pub use crate::pdf_annot::{
    ImportedPdfHighlight, PdfAnnotationKind, PdfExportMark, export_annotated_pdf, pdf_highlights,
    unwrap_pdf_text,
};
pub use platform::PdfFile;

/// Pages per chapter when the file has no outline.
const PAGES_PER_CHAPTER: usize = 20;
/// How many lines at each end of a page may be a running header or footer.
const EDGE_LINES: usize = 2;
/// A line shorter than this share of the usual width can end a paragraph.
const SHORT_LINE_PERCENT: usize = 70;
/// A page with this many lines is measured by its own usual width, not the book's.
const PAGE_LINES_FOR_WIDTH: usize = 8;
/// Pages before the first outline entry are kept from this size up.
const MIN_FRONT_WORDS: usize = 30;
/// Height of the cover image in pixels.
const COVER_HEIGHT: f64 = 900.0;

pub(crate) fn parse(path: &Path) -> Result<Parsed, Error> {
    platform::parse(path)
}

/// A scanned PDF, ready to shelve: its pages have no text yet, so its chapters are empty, each
/// standing for the pages it will hold once they're read.
pub fn parse_scan(path: &Path) -> Result<Parsed, Error> {
    platform::parse_scan(path)
}

/// A page drawn to pixels, four bytes each in the order blue, green, red, alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl PageBitmap {
    /// The page as a PNG file. `None` when the bitmap isn't the size it says.
    pub fn png(&self) -> Option<Vec<u8>> {
        use image::ImageEncoder;
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        let pixels = self.width as usize * self.height as usize;
        if pixels == 0 || self.bgra.len() != pixels * 4 {
            return None;
        }
        // Pages are drawn on white, so the fourth byte says nothing.
        let rgb: Vec<u8> = self
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        let mut out = Vec::new();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
            .write_image(
                &rgb,
                self.width,
                self.height,
                image::ExtendedColorType::Rgb8,
            )
            .ok()?;
        Some(out)
    }
}

/// Where each chapter falls in the pages, before any text is known. Mirrors how chapters are cut
/// from text: the outline, or twenty pages at a time.
fn plan(pages: usize, outline: &[OutlineEntry]) -> Vec<(String, Range<usize>)> {
    let mut entries: Vec<&OutlineEntry> = outline.iter().filter(|e| e.page < pages).collect();
    entries.sort_by_key(|entry| entry.page);
    entries.reverse();
    entries.dedup_by_key(|entry| entry.page);
    entries.reverse();
    if entries.len() < 2 {
        return (0..pages)
            .step_by(PAGES_PER_CHAPTER)
            .map(|first| {
                let end = (first + PAGES_PER_CHAPTER).min(pages);
                (page_range_title(first, end - 1), first..end)
            })
            .collect();
    }
    let mut chapters = Vec::new();
    if let Some(first) = entries.first().filter(|entry| entry.page > 0) {
        chapters.push((page_range_title(0, first.page - 1), 0..first.page));
    }
    for (index, entry) in entries.iter().enumerate() {
        let end = entries.get(index + 1).map_or(pages, |next| next.page);
        let title = if entry.title.is_empty() {
            format!("Chapter {}", chapters.len() + 1)
        } else {
            entry.title.clone()
        };
        chapters.push((title, entry.page..end));
    }
    chapters
}

/// The pages a chapter plan gives each chapter, for a book being read a page at a time.
pub fn chapter_plan(file: &PdfFile) -> Vec<(String, Range<usize>)> {
    plan(file.page_count(), &file.outline())
}

/// A sheet's text as blocks, from that sheet alone. While pages are still being read, a page's
/// words must never move once they have tokens, so nothing here looks at another page.
pub fn sheet_blocks(sheet: &Sheet) -> Vec<Block> {
    let raw = [sheet.text()];
    let lines: Vec<Vec<&str>> = raw
        .iter()
        .map(|page| page.lines().map(str::trim).collect())
        .collect();
    let edges = edge_lines(&lines[0]);
    let kept: Vec<String> = lines[0]
        .iter()
        .filter(|line| {
            let at_edge = edges.iter().any(|edge| std::ptr::eq(*edge, **line));
            !(at_edge && is_page_number(line))
        })
        .map(|line| line.to_string())
        .collect();
    let pages = [kept];
    rebuild_blocks(&pages, usual_width(&pages))
}

/// The chapters as they stand while pages are being read: each planned chapter holds what has
/// been read of its pages, and later pages only ever add to the end.
pub fn interim_chapters(plan: &[(String, Range<usize>)], sheets: &[Sheet]) -> Vec<Chapter> {
    plan.iter()
        .map(|(title, pages)| Chapter {
            title: title.clone(),
            blocks: sheets
                .get(pages.clone())
                .unwrap_or_default()
                .iter()
                .flat_map(sheet_blocks)
                .collect(),
            depth: 0,
            section: None,
        })
        .collect()
}

/// The chapters of a finished book, from all its sheets, as an import of the same text would make
/// them. `Scanned` when no page has any text.
pub fn text_chapters(file: &PdfFile, sheets: &[Sheet]) -> Result<Vec<Chapter>, Error> {
    let pages: Vec<String> = sheets.iter().map(Sheet::text).collect();
    build_chapters(&pages, &file.outline())
}

/// Puts a sheet's lines in reading order if the file's own order jumps between columns. A line
/// that the file ran across a gutter is first cut in two there. Gives true if anything moved.
fn fix_order(sheet: &mut Sheet) -> bool {
    let rects: Vec<_> = sheet.lines.iter().map(Line::rect).collect();
    let split = split_wide_lines(sheet);
    let rects = if split {
        sheet.lines.iter().map(Line::rect).collect()
    } else {
        rects
    };
    if !order_is_wrong(&rects) {
        return split;
    }
    let order = reading_order(&rects);
    let mut lines: Vec<Option<Line>> = std::mem::take(&mut sheet.lines)
        .into_iter()
        .map(Some)
        .collect();
    sheet.lines = order
        .into_iter()
        .filter_map(|index| lines[index].take())
        .collect();
    true
}

/// A gap between words this many times the line's height is a gutter, not a space.
const WIDE_GAP: f32 = 1.8;

/// Cuts lines at wide gaps, when enough of them have one to say this page has columns.
fn split_wide_lines(sheet: &mut Sheet) -> bool {
    let wide = |line: &Line| {
        line.words.windows(2).position(|pair| {
            let (a, b) = (&pair[0].rect, &pair[1].rect);
            b.x0 - a.x1 > a.height().max(b.height()) * WIDE_GAP
        })
    };
    let cut = sheet
        .lines
        .iter()
        .filter(|line| wide(line).is_some())
        .count();
    if cut * 3 < sheet.lines.len() {
        return false;
    }
    let mut lines = Vec::with_capacity(sheet.lines.len() + cut);
    for mut line in std::mem::take(&mut sheet.lines) {
        while let Some(at) = wide(&line) {
            let rest = line.words.split_off(at + 1);
            lines.push(std::mem::replace(&mut line, Line { words: rest }));
        }
        lines.push(line);
    }
    sheet.lines = lines;
    true
}

/// A top level outline entry.
#[derive(Debug)]
pub(crate) struct OutlineEntry {
    title: String,
    page: usize,
}

/// Cuts running headers, footers and page numbers from the raw page text.
fn clean_pages(pages: &[String]) -> Vec<Vec<String>> {
    let lines: Vec<Vec<&str>> = pages
        .iter()
        .map(|page| page.lines().map(str::trim).collect())
        .collect();

    // A running line comes back on nearby pages, while a chapter heading that
    // differs only in its number comes back many pages later.
    let mut seen: HashMap<String, (usize, usize)> = HashMap::new();
    for (index, page) in lines.iter().enumerate() {
        for line in edge_lines(page) {
            let key = line_key(line);
            let entry = seen.entry(key).or_insert((index, 0));
            if entry.0 != index && index - entry.0 <= 2 {
                entry.1 += 1;
            }
            entry.0 = index;
        }
    }

    lines
        .iter()
        .map(|page| {
            let edges = edge_lines(page);
            page.iter()
                .filter(|line| {
                    let at_edge = edges.iter().any(|edge| std::ptr::eq(*edge, **line));
                    !at_edge
                        || !(is_page_number(line)
                            || seen.get(&line_key(line)).is_some_and(|s| s.1 >= 2))
                })
                .map(|line| line.to_string())
                .collect()
        })
        .collect()
}

/// The first and last few lines of a page that have text on them.
fn edge_lines<'a>(page: &[&'a str]) -> Vec<&'a str> {
    let filled: Vec<&str> = page.iter().copied().filter(|l| !l.is_empty()).collect();
    let top = filled.iter().take(EDGE_LINES);
    let bottom = filled.iter().skip(EDGE_LINES).rev().take(EDGE_LINES);
    top.chain(bottom).copied().collect()
}

/// Lower-cases a line and blanks its numbers, so page numbers do not hide a repeat.
fn line_key(line: &str) -> String {
    let mut key = String::with_capacity(line.len());
    for c in line.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !key.ends_with('#') {
                key.push('#');
            }
        } else if !c.is_whitespace() {
            key.push(c);
        }
    }
    key
}

/// True for lines like `12`, `- 12 -`, `[12]`, `xiv` or `Page 12`.
fn is_page_number(line: &str) -> bool {
    let bare = line.trim_matches(|c: char| !c.is_alphanumeric());
    let lower = bare.to_lowercase();
    let bare = lower.strip_prefix("page").map_or(lower.as_str(), str::trim);
    !bare.is_empty()
        && (bare.chars().all(|c| c.is_ascii_digit())
            || bare.len() <= 7 && bare.chars().all(|c| "ivxlc".contains(c)))
}

/// The line length that counts as a full line for this document.
fn usual_width(pages: &[Vec<String>]) -> usize {
    let mut lengths: Vec<usize> = pages
        .iter()
        .flatten()
        .map(|line| line.chars().count())
        .filter(|&len| len > 0)
        .collect();
    lengths.sort_unstable();
    lengths.get(lengths.len() * 3 / 4).copied().unwrap_or(0)
}

/// Rebuilds paragraphs from lines. Paragraphs run on across page breaks. A line is short against
/// its own page's usual width where the page has enough lines to say, so a page set in columns
/// isn't measured by the book's full-width pages, and every column line read as a paragraph's
/// end; `width`, the book's, stands for a page with only a few.
fn rebuild_blocks(pages: &[Vec<String>], width: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    let (mut last_len, mut last_width) = (0, width);
    for page in pages {
        let lines = page.iter().filter(|line| !line.is_empty()).count();
        let page_width = if lines >= PAGE_LINES_FOR_WIDTH {
            usual_width(std::slice::from_ref(page))
        } else {
            width
        };
        for line in page {
            if line.is_empty() {
                blocks.extend(Block::new(BlockKind::Paragraph, &current));
                current.clear();
                continue;
            }
            let short = last_len * 100 < last_width * SHORT_LINE_PERCENT;
            if !current.is_empty() && short && starts_sentence(line) {
                blocks.extend(Block::new(BlockKind::Paragraph, &current));
                current.clear();
            }
            join_line(&mut current, line);
            last_len = line.chars().count();
            last_width = page_width;
        }
    }
    blocks.extend(Block::new(BlockKind::Paragraph, &current));
    blocks
}

fn starts_sentence(line: &str) -> bool {
    line.chars()
        .next()
        .is_some_and(|c| c.is_uppercase() || c.is_numeric() || "\"'“‘(".contains(c))
}

/// Adds a line to a paragraph, undoing a hyphen that only wrapped a word.
fn join_line(current: &mut String, line: &str) {
    let mut tail = current.chars().rev();
    let hyphen = tail.next();
    let before = tail.next();
    let wrapped = matches!(hyphen, Some('-' | '\u{2010}' | '\u{ad}'))
        && before.is_some_and(char::is_lowercase)
        && line.starts_with(char::is_lowercase);
    let touching = current.chars().next_back().zip(line.chars().next());
    let touching = touching.is_some_and(|(last, first)| words::joins_touching(last, first));
    if wrapped {
        current.pop();
    } else if !current.is_empty() && !touching {
        current.push(' ');
    }
    current.push_str(line);
}

fn page_range_title(first: usize, last: usize) -> String {
    if first == last {
        format!("Page {}", first + 1)
    } else {
        format!("Pages {}–{}", first + 1, last + 1)
    }
}

/// Chapters of about twenty pages each.
fn chapters_by_pages(pages: &[Vec<String>], width: usize) -> Vec<Chapter> {
    pages
        .chunks(PAGES_PER_CHAPTER)
        .enumerate()
        .filter_map(|(index, chunk)| {
            let first = index * PAGES_PER_CHAPTER;
            let blocks = rebuild_blocks(chunk, width);
            (!blocks.is_empty()).then(|| Chapter {
                title: page_range_title(first, first + chunk.len() - 1),
                blocks,
                depth: 0,
                section: None,
            })
        })
        .collect()
}

/// Chapters from the outline. Each spans from its page to the next entry's.
fn chapters_by_outline(
    pages: &[Vec<String>],
    outline: &[OutlineEntry],
    width: usize,
) -> Vec<Chapter> {
    let mut entries: Vec<&OutlineEntry> = outline.iter().filter(|e| e.page < pages.len()).collect();
    entries.sort_by_key(|entry| entry.page);
    // Entries that share a page cannot be told apart, so the last one names it.
    entries.reverse();
    entries.dedup_by_key(|entry| entry.page);
    entries.reverse();

    let mut chapters = Vec::new();
    if let Some(first) = entries.first().filter(|entry| entry.page > 0) {
        let blocks = rebuild_blocks(&pages[..first.page], width);
        if count_words(&blocks) >= MIN_FRONT_WORDS {
            chapters.push(Chapter {
                title: page_range_title(0, first.page - 1),
                blocks,
                depth: 0,
                section: None,
            });
        }
    }
    for (index, entry) in entries.iter().enumerate() {
        let end = entries.get(index + 1).map_or(pages.len(), |next| next.page);
        let mut blocks = rebuild_blocks(&pages[entry.page..end], width);
        let Some(first) = blocks.first_mut() else {
            continue;
        };
        if first.text.eq_ignore_ascii_case(&entry.title) {
            first.kind = BlockKind::Heading;
        }
        let title = if entry.title.is_empty() {
            format!("Chapter {}", chapters.len() + 1)
        } else {
            entry.title.clone()
        };
        chapters.push(Chapter {
            title,
            blocks,
            depth: 0,
            section: None,
        });
    }
    chapters
}

/// Builds the chapters from raw page text. `Scanned` when no page has any.
fn build_chapters(raw_pages: &[String], outline: &[OutlineEntry]) -> Result<Vec<Chapter>, Error> {
    let pages = clean_pages(raw_pages);
    let width = usual_width(&pages);
    let usable = outline.iter().filter(|e| e.page < pages.len()).count();
    let mut chapters = if usable >= 2 {
        chapters_by_outline(&pages, outline, width)
    } else {
        Vec::new()
    };
    if chapters.len() < 2 {
        chapters = chapters_by_pages(&pages, width);
    }
    if chapters.is_empty() {
        return Err(Error::Scanned);
    }
    Ok(chapters)
}

/// Cleans a metadata title, dropping what authoring tools leave behind.
fn usable_title(title: &str) -> Option<String> {
    let title = collapse(title);
    let lower = title.to_lowercase();
    const JUNK_NAMES: &[&str] = &[
        "untitled",
        "unknown",
        "title",
        "document",
        "no title",
        "powerpoint presentation",
        "layout 1",
        "none",
        "null",
    ];
    const JUNK_STARTS: &[&str] = &[
        "microsoft word",
        "microsoft powerpoint",
        "untitled-",
        "untitled ",
    ];
    const JUNK_ENDS: &[&str] = &[
        ".doc", ".docx", ".dvi", ".indd", ".odt", ".pages", ".pdf", ".ppt", ".pptx", ".ps", ".qxd",
        ".qxp", ".rtf", ".tex", ".txt",
    ];
    let junk = title.is_empty()
        || JUNK_NAMES.contains(&lower.as_str())
        || JUNK_STARTS.iter().any(|start| lower.starts_with(start))
        || JUNK_ENDS.iter().any(|end| lower.ends_with(end))
        || !lower.chars().any(char::is_alphabetic);
    (!junk).then_some(title)
}

fn usable_author(author: &str) -> Option<String> {
    let author = collapse(author);
    const JUNK: &[&str] = &[
        "",
        "unknown",
        "user",
        "owner",
        "admin",
        "administrator",
        "author",
        "none",
    ];
    (!JUNK.contains(&author.to_lowercase().as_str())).then_some(author)
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::collections::HashMap;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;

    use image::imageops::FilterType;

    use super::*;
    use crate::layout::{Rect, Word};
    use crate::{Kind, clean_stem};

    fn run_poppler(
        tool: &str,
        args: &[&str],
        path: &Path,
        extra_after: &[&str],
    ) -> Result<std::process::Output, Error> {
        let mut cmd = Command::new(tool);
        cmd.args(args).arg(path).args(extra_after);
        cmd.output().map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                Error::Unsupported(format!(
                    "Poppler ({tool}) is required to read PDF books on Linux"
                ))
            } else {
                Error::Io(err)
            }
        })
    }

    fn classify_poppler_failure(stderr: &[u8]) -> Error {
        let msg = String::from_utf8_lossy(stderr);
        let lower = msg.to_ascii_lowercase();
        if lower.contains("incorrect password")
            || lower.contains("command line error: incorrect password")
            || lower.contains("encrypted")
        {
            Error::Encrypted
        } else {
            let detail = msg
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("it is not a valid PDF");
            Error::Corrupt(detail.to_owned())
        }
    }

    /// Strips XML 1.0 illegal control bytes (`< 0x20` except `\t`, `\n`, `\r`) that some PDFs
    /// emit into `pdftotext -bbox-layout` output so `roxmltree` parses cleanly.
    fn sanitize_xml(raw: &[u8]) -> String {
        let text = String::from_utf8_lossy(raw);
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            let code = ch as u32;
            if code < 0x20 && !matches!(ch, '\t' | '\n' | '\r') {
                out.push(' ');
            } else {
                out.push(ch);
            }
        }
        out
    }

    /// Parses `"612 x 792 pts (letter)"` into `(612.0, 792.0)`.
    fn parse_size_pts(rhs: &str) -> Option<(f32, f32)> {
        let mut parts = rhs.split_whitespace();
        let w: f32 = parts.next()?.parse().ok()?;
        let x = parts.next()?;
        if x != "x" {
            return None;
        }
        let h: f32 = parts.next()?.parse().ok()?;
        (w > 0.0 && h > 0.0).then_some((w, h))
    }

    struct PdfInfo {
        pages: usize,
        sizes: Vec<(f32, f32)>,
        title: Option<String>,
        author: Option<String>,
    }

    fn read_pdfinfo(path: &Path) -> Result<PdfInfo, Error> {
        let out = run_poppler("pdfinfo", &["-enc", "UTF-8"], path, &[])?;
        if !out.status.success() {
            return Err(classify_poppler_failure(&out.stderr));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut pages = 0usize;
        let mut title = None;
        let mut author = None;
        let mut default_size = (612.0f32, 792.0f32);
        let mut default_rot = 0i32;

        for line in stdout.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "Pages" => pages = val.parse().unwrap_or(0),
                "Title" if !val.is_empty() => title = Some(val.to_owned()),
                "Author" if !val.is_empty() => author = Some(val.to_owned()),
                "Page size" => {
                    if let Some(sz) = parse_size_pts(val) {
                        default_size = sz;
                    }
                }
                "Page rot" => {
                    default_rot = val.parse().unwrap_or(0);
                }
                _ => {}
            }
        }
        if pages == 0 {
            return Err(Error::Corrupt("it has no pages".to_string()));
        }

        let effective_default = if default_rot.rem_euclid(180) != 0 {
            (default_size.1, default_size.0)
        } else {
            default_size
        };

        let mut sizes = vec![effective_default; pages];
        if pages > 1 {
            let last = pages.to_string();
            if let Ok(all) = run_poppler(
                "pdfinfo",
                &["-enc", "UTF-8", "-f", "1", "-l", &last],
                path,
                &[],
            ) && all.status.success()
            {
                let text = String::from_utf8_lossy(&all.stdout);
                let mut raw_sizes = vec![default_size; pages];
                let mut rots = vec![default_rot; pages];
                for line in text.lines() {
                    let Some((k, v)) = line.split_once(':') else {
                        continue;
                    };
                    let tokens: Vec<&str> = k.split_whitespace().collect();
                    if tokens.len() == 3
                        && tokens[0] == "Page"
                        && let Ok(num) = tokens[1].parse::<usize>()
                        && (1..=pages).contains(&num)
                    {
                        let idx = num - 1;
                        if tokens[2] == "size" {
                            if let Some(sz) = parse_size_pts(v.trim()) {
                                raw_sizes[idx] = sz;
                            }
                        } else if tokens[2] == "rot" {
                            rots[idx] = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                for i in 0..pages {
                    let (w, h) = raw_sizes[i];
                    sizes[i] = if rots[i].rem_euclid(180) != 0 {
                        (h, w)
                    } else {
                        (w, h)
                    };
                }
            }
        }

        Ok(PdfInfo {
            pages,
            sizes,
            title,
            author,
        })
    }

    /// Parses Poppler `pdftotext -cropbox -bbox-layout` XHTML into one `Sheet` per `<page>`.
    fn parse_bbox_sheets(
        raw: &[u8],
        expected_sizes: &[(f32, f32)],
        first_page: usize,
    ) -> Vec<Sheet> {
        let xml = sanitize_xml(raw);
        let mut sheets = Vec::new();

        let xml_opts = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        if let Ok(doc) = roxmltree::Document::parse_with_options(&xml, xml_opts) {
            for (offset, page_node) in doc
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "page")
                .enumerate()
            {
                let fallback = expected_sizes
                    .get(first_page + offset)
                    .copied()
                    .unwrap_or((612.0, 792.0));
                let pw = page_node
                    .attribute("width")
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| *v > 0.0)
                    .unwrap_or(fallback.0);
                let ph = page_node
                    .attribute("height")
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| *v > 0.0)
                    .unwrap_or(fallback.1);
                // Poppler prints unrotated `<page width height>` even when word rects are rotated;
                // use the rotation-adjusted `expected_sizes` when available.
                let (width, height) = expected_sizes
                    .get(first_page + offset)
                    .copied()
                    .unwrap_or((pw, ph));

                let mut lines = Vec::new();
                for line_node in page_node
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "line")
                {
                    let mut words_vec = Vec::new();
                    for word_node in line_node
                        .children()
                        .filter(|n| n.is_element() && n.tag_name().name() == "word")
                    {
                        let text: String = word_node
                            .text()
                            .unwrap_or_default()
                            .chars()
                            .filter(|c| !c.is_whitespace() && *c != '\u{0}')
                            .collect();
                        if text.is_empty() {
                            continue;
                        }
                        let x0 = word_node
                            .attribute("xMin")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0);
                        let y0 = word_node
                            .attribute("yMin")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0);
                        let x1 = word_node
                            .attribute("xMax")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(x0);
                        let y1 = word_node
                            .attribute("yMax")
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(y0);
                        words_vec.push(Word {
                            text,
                            rect: Rect {
                                x0: x0.min(x1),
                                y0: y0.min(y1),
                                x1: x0.max(x1),
                                y1: y0.max(y1),
                            },
                            at: None,
                        });
                    }
                    if !words_vec.is_empty() {
                        lines.push(Line { words: words_vec });
                    }
                }
                let origin = if lines.is_empty() {
                    Origin::Unread
                } else {
                    Origin::Layer
                };
                sheets.push(Sheet {
                    width,
                    height,
                    origin,
                    lines,
                });
            }
            return sheets;
        }

        // Fallback via tolerant HTML parser if XML had malformed markup/entities.
        let html = scraper::Html::parse_document(&xml);
        let page_sel = scraper::Selector::parse("page").unwrap();
        let line_sel = scraper::Selector::parse("line").unwrap();
        let word_sel = scraper::Selector::parse("word").unwrap();
        for (offset, page_el) in html.select(&page_sel).enumerate() {
            let (width, height) = expected_sizes
                .get(first_page + offset)
                .copied()
                .unwrap_or((612.0, 792.0));
            let mut lines = Vec::new();
            for line_el in page_el.select(&line_sel) {
                let mut words_vec = Vec::new();
                for word_el in line_el.select(&word_sel) {
                    let raw_text: String = word_el.text().collect();
                    let text: String = raw_text
                        .chars()
                        .filter(|c| !c.is_whitespace() && *c != '\u{0}')
                        .collect();
                    if text.is_empty() {
                        continue;
                    }
                    let attr =
                        |k: &str| word_el.value().attr(k).and_then(|s| s.parse::<f32>().ok());
                    let x0 = attr("xmin").or_else(|| attr("xMin")).unwrap_or(0.0);
                    let y0 = attr("ymin").or_else(|| attr("yMin")).unwrap_or(0.0);
                    let x1 = attr("xmax").or_else(|| attr("xMax")).unwrap_or(x0);
                    let y1 = attr("ymax").or_else(|| attr("yMax")).unwrap_or(y0);
                    words_vec.push(Word {
                        text,
                        rect: Rect {
                            x0: x0.min(x1),
                            y0: y0.min(y1),
                            x1: x0.max(x1),
                            y1: y0.max(y1),
                        },
                        at: None,
                    });
                }
                if !words_vec.is_empty() {
                    lines.push(Line { words: words_vec });
                }
            }
            let origin = if lines.is_empty() {
                Origin::Unread
            } else {
                Origin::Layer
            };
            sheets.push(Sheet {
                width,
                height,
                origin,
                lines,
            });
        }
        sheets
    }

    fn parse_outline_xml(raw: &[u8]) -> Vec<OutlineEntry> {
        let xml = sanitize_xml(raw);
        let xml_opts = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let Ok(doc) = roxmltree::Document::parse_with_options(&xml, xml_opts) else {
            return Vec::new();
        };
        let Some(mut root) = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "outline")
        else {
            return Vec::new();
        };

        // Step through a lone wrapper outline (e.g. the book's own title wrapping its chapters).
        loop {
            let items: Vec<_> = root
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "item")
                .collect();
            let sub_outlines: Vec<_> = root
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "outline")
                .collect();
            if items.len() == 1 && sub_outlines.len() == 1 {
                root = sub_outlines[0];
            } else {
                break;
            }
        }

        root.children()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
            .filter_map(|item| {
                let page_1based: usize = item.attribute("page")?.parse().ok()?;
                let title = collapse(item.text().unwrap_or_default());
                Some(OutlineEntry {
                    title,
                    page: page_1based.saturating_sub(1),
                })
            })
            .collect()
    }

    pub(super) fn parse(path: &Path) -> Result<Parsed, Error> {
        std::fs::metadata(path)?;
        let file = PdfFile::open(path)?;
        let mut sheets = file.read_all_sheets();
        let pages: Vec<String> = sheets
            .iter_mut()
            .map(|sheet| {
                fix_order(sheet);
                sheet.text()
            })
            .collect();
        let chapters = build_chapters(&pages, &file.outline())?;
        Ok(file.parsed(path, chapters, sheets))
    }

    pub(super) fn parse_scan(path: &Path) -> Result<Parsed, Error> {
        std::fs::metadata(path)?;
        let file = PdfFile::open(path)?;
        let sheets = file.read_all_sheets();
        let plan = plan(sheets.len(), &file.outline());
        Ok(file.parsed(path, interim_chapters(&plan, &sheets), sheets))
    }

    /// A PDF opened via Poppler (`pdfinfo`, `pdftotext`, `pdftoppm`, `pdftohtml`).
    pub struct PdfFile {
        path: PathBuf,
        pages: usize,
        sizes: Vec<(f32, f32)>,
        title: Option<String>,
        author: Option<String>,
        sheets: Mutex<HashMap<usize, Sheet>>,
    }

    impl PdfFile {
        pub fn open(path: &Path) -> Result<Self, Error> {
            std::fs::metadata(path)?;
            let info = read_pdfinfo(path)?;
            Ok(Self {
                path: path.to_path_buf(),
                pages: info.pages,
                sizes: info.sizes,
                title: info.title,
                author: info.author,
                sheets: Mutex::new(HashMap::new()),
            })
        }

        pub fn page_count(&self) -> usize {
            self.pages
        }

        pub fn size(&self, index: usize) -> (f32, f32) {
            self.sizes.get(index).copied().unwrap_or((0., 0.))
        }

        fn empty_sheet(&self, index: usize) -> Sheet {
            let (width, height) = self.size(index);
            Sheet {
                width,
                height,
                origin: Origin::Unread,
                lines: Vec::new(),
            }
        }

        fn read_all_sheets(&self) -> Vec<Sheet> {
            let mut result = match run_poppler(
                "pdftotext",
                &["-cropbox", "-bbox-layout", "-enc", "UTF-8"],
                &self.path,
                &["-"],
            ) {
                Ok(out) if out.status.success() => parse_bbox_sheets(&out.stdout, &self.sizes, 0),
                _ => Vec::new(),
            };
            while result.len() < self.pages {
                let idx = result.len();
                result.push(self.empty_sheet(idx));
            }
            result.truncate(self.pages);
            if let Ok(mut cache) = self.sheets.lock() {
                for (i, sheet) in result.iter().enumerate() {
                    cache.insert(i, sheet.clone());
                }
            }
            result
        }

        pub fn sheet(&self, index: usize) -> Sheet {
            if index >= self.pages {
                return Sheet::default();
            }
            if let Ok(cache) = self.sheets.lock()
                && let Some(hit) = cache.get(&index)
            {
                return hit.clone();
            }
            let page_str = (index + 1).to_string();
            let sheet = match run_poppler(
                "pdftotext",
                &[
                    "-cropbox",
                    "-bbox-layout",
                    "-enc",
                    "UTF-8",
                    "-f",
                    &page_str,
                    "-l",
                    &page_str,
                ],
                &self.path,
                &["-"],
            ) {
                Ok(out) if out.status.success() => {
                    parse_bbox_sheets(&out.stdout, &self.sizes, index)
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| self.empty_sheet(index))
                }
                _ => self.empty_sheet(index),
            };
            if let Ok(mut cache) = self.sheets.lock() {
                cache.insert(index, sheet.clone());
            }
            sheet
        }

        /// Draws a page into a new BGRA bitmap of exact size `(width, height)` on white via `pdftoppm`.
        pub fn render(&self, index: usize, width: u32, height: u32) -> Option<PageBitmap> {
            if index >= self.pages || width == 0 || height == 0 {
                return None;
            }
            let (pw, ph) = self.size(index);
            if pw <= 0. || ph <= 0. {
                return None;
            }
            let page_str = (index + 1).to_string();
            let w_str = width.to_string();
            let h_str = height.to_string();
            let out = run_poppler(
                "pdftoppm",
                &[
                    "-png",
                    "-cropbox",
                    "-f",
                    &page_str,
                    "-l",
                    &page_str,
                    "-scale-to-x",
                    &w_str,
                    "-scale-to-y",
                    &h_str,
                ],
                &self.path,
                &[],
            )
            .ok()?;
            if !out.status.success() || out.stdout.is_empty() {
                return None;
            }
            let decoded =
                image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?;
            let rgba = if decoded.width() == width && decoded.height() == height {
                decoded.into_rgba8()
            } else {
                decoded
                    .resize_exact(width, height, FilterType::Triangle)
                    .into_rgba8()
            };
            let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
            for pixel in rgba.pixels() {
                let [r, g, b, a] = pixel.0;
                // Flatten onto opaque white matching macOS CGContext fill_rect(white) + BGRA.
                if a == 255 {
                    bgra.extend_from_slice(&[b, g, r, 255]);
                } else {
                    let alpha = u16::from(a);
                    let inv = 255 - alpha;
                    let fr = ((u16::from(r) * alpha + 255 * inv) / 255) as u8;
                    let fg = ((u16::from(g) * alpha + 255 * inv) / 255) as u8;
                    let fb = ((u16::from(b) * alpha + 255 * inv) / 255) as u8;
                    bgra.extend_from_slice(&[fb, fg, fr, 255]);
                }
            }
            Some(PageBitmap {
                width,
                height,
                bgra,
            })
        }

        pub(super) fn outline(&self) -> Vec<OutlineEntry> {
            match run_poppler(
                "pdftohtml",
                &["-xml", "-i", "-stdout", "-f", "1", "-l", "1", "-q"],
                &self.path,
                &[],
            ) {
                Ok(out) if out.status.success() => parse_outline_xml(&out.stdout),
                _ => Vec::new(),
            }
        }

        fn render_cover(&self) -> Option<Vec<u8>> {
            let (pw, ph) = self.size(0);
            if pw <= 0. || ph <= 0. {
                return None;
            }
            let cover_h = COVER_HEIGHT as u32;
            let cover_w = (COVER_HEIGHT * f64::from(pw) / f64::from(ph))
                .round()
                .max(1.0) as u32;
            let w_str = cover_w.to_string();
            let h_str = cover_h.to_string();
            let out = run_poppler(
                "pdftoppm",
                &[
                    "-png",
                    "-cropbox",
                    "-f",
                    "1",
                    "-l",
                    "1",
                    "-scale-to-x",
                    &w_str,
                    "-scale-to-y",
                    &h_str,
                ],
                &self.path,
                &[],
            )
            .ok()?;
            (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
        }

        fn parsed(&self, path: &Path, chapters: Vec<Chapter>, sheets: Vec<Sheet>) -> Parsed {
            Parsed {
                kind: Kind::Pdf,
                title: self
                    .title
                    .as_deref()
                    .and_then(usable_title)
                    .unwrap_or_else(|| clean_stem(path)),
                author: self.author.as_deref().and_then(usable_author),
                language: None,
                chapters,
                cover: self.render_cover(),
                sheets,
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
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::panic::AssertUnwindSafe;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, exception};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
        kCGColorSpaceSRGB,
    };
    use objc2_foundation::{NSDictionary, NSRange, NSRect, NSSize, NSString, NSURL};
    use objc2_pdf_kit::{
        PDFActionGoTo, PDFDestination, PDFDisplayBox, PDFDocument, PDFDocumentAuthorAttribute,
        PDFDocumentTitleAttribute, PDFOutline, PDFPage,
    };

    use super::*;
    use crate::layout::{Rect, Word};
    use crate::{Kind, clean_stem};

    /// Calls into PDFKit. It reports trouble in damaged files by raising exceptions, which must
    /// not unwind into Rust.
    fn guarded<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        autoreleasepool(|_| {
            exception::catch(AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err(Error::Corrupt("PDFKit could not read it".to_string())))
        })
    }

    pub(super) fn parse(path: &Path) -> Result<Parsed, Error> {
        std::fs::metadata(path)?;
        guarded(|| read_document(path))
    }

    pub(super) fn parse_scan(path: &Path) -> Result<Parsed, Error> {
        std::fs::metadata(path)?;
        guarded(|| {
            let file = PdfFile::open(path)?;
            let sheets: Vec<Sheet> = (0..file.page_count())
                .map(|page| file.sheet(page))
                .collect();
            let plan = plan(sheets.len(), &file.outline());
            Ok(file.parsed(path, interim_chapters(&plan, &sheets), sheets))
        })
    }

    fn read_document(path: &Path) -> Result<Parsed, Error> {
        let file = PdfFile::open(path)?;
        let count = file.page_count();
        let mut sheets = Vec::with_capacity(count);
        let pages: Vec<String> = (0..count)
            .map(|index| {
                autoreleasepool(|_| {
                    let mut sheet = file.sheet(index);
                    // The file's own text, unless its order jumps between columns.
                    let text = if fix_order(&mut sheet) {
                        sheet.text()
                    } else {
                        file.page_text(index)
                    };
                    sheets.push(sheet);
                    text
                })
            })
            .collect();
        let chapters = build_chapters(&pages, &file.outline())?;
        Ok(file.parsed(path, chapters, sheets))
    }

    /// A PDF held open for its pages. PDFKit's objects stay on the thread that opened them, so
    /// this isn't `Send`: give it a thread of its own.
    pub struct PdfFile {
        document: Retained<PDFDocument>,
    }

    impl PdfFile {
        pub fn open(path: &Path) -> Result<Self, Error> {
            let path_text = NSString::from_str(&path.to_string_lossy());
            let url = NSURL::fileURLWithPath(&path_text);
            guarded(|| {
                // SAFETY: the URL is valid and the document stays on this thread.
                let document = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) }
                    .ok_or_else(|| Error::Corrupt("it is not a valid PDF".to_string()))?;
                // SAFETY: plain getters on a live document.
                unsafe {
                    if document.isEncrypted() && document.isLocked() {
                        return Err(Error::Encrypted);
                    }
                    if document.pageCount() == 0 {
                        return Err(Error::Corrupt("it has no pages".to_string()));
                    }
                }
                Ok(Self { document })
            })
        }

        pub fn page_count(&self) -> usize {
            // SAFETY: a plain getter on a live document.
            unsafe { self.document.pageCount() }
        }

        fn page(&self, index: usize) -> Option<Retained<PDFPage>> {
            // SAFETY: the index is checked, as PDFKit raises past the end.
            (index < self.page_count())
                .then(|| unsafe { self.document.pageAtIndex(index) })
                .flatten()
        }

        /// A page's size in points as it is shown, rotation applied.
        pub fn size(&self, index: usize) -> (f32, f32) {
            let Some(page) = self.page(index) else {
                return (0., 0.);
            };
            let view = View::of(&page);
            (view.width as f32, view.height as f32)
        }

        /// A page's raw text, as the file gives it.
        pub(super) fn page_text(&self, index: usize) -> String {
            // SAFETY: a plain getter on a live page.
            self.page(index)
                .and_then(|page| unsafe { page.string() })
                .map(|text| text.to_string())
                .unwrap_or_default()
                .replace("\r\n", "\n")
                .replace('\r', "\n")
        }

        /// A page's words with their rectangles, in the file's own order.
        pub fn sheet(&self, index: usize) -> Sheet {
            let read = guarded(|| Ok(self.read_sheet(index)));
            read.unwrap_or_else(|_| {
                let (width, height) = self.size(index);
                Sheet {
                    width,
                    height,
                    origin: Origin::Unread,
                    lines: Vec::new(),
                }
            })
        }

        fn read_sheet(&self, index: usize) -> Sheet {
            let Some(page) = self.page(index) else {
                return Sheet::default();
            };
            let view = View::of(&page);
            // SAFETY: a plain getter on a live page.
            let text = unsafe { page.string() }
                .map(|text| text.to_string())
                .unwrap_or_default();

            // A selection's bounds. `characterBoundsAtIndex` looks handier, but it doesn't count
            // the line breaks PDFKit adds to the string, so it drifts down the page, and it's
            // far slower.
            let bounds = |first: usize, end: usize| {
                // SAFETY: the range is within the page's string.
                unsafe {
                    page.selectionForRange(NSRange::new(first, end - first))
                        .map(|selection| view.place(selection.boundsForPage(&page)))
                        .unwrap_or_default()
                }
            };
            let mut lines = Vec::new();
            let mut line = Line::default();
            let mut word = String::new();
            let mut first = 0;
            let finish = |word: &mut String, line: &mut Line, first: usize, end: usize| {
                if word.is_empty() {
                    return;
                }
                line.words.push(Word {
                    text: std::mem::take(word),
                    rect: bounds(first, end),
                    at: None,
                });
            };
            let mut at = 0;
            for c in text.chars() {
                if c.is_whitespace() || c == '\u{0}' {
                    finish(&mut word, &mut line, first, at);
                    if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') && !line.words.is_empty()
                    {
                        lines.push(std::mem::take(&mut line));
                    }
                } else {
                    if word.is_empty() {
                        first = at;
                    }
                    word.push(c);
                }
                at += c.len_utf16();
            }
            finish(&mut word, &mut line, first, at);
            if !line.words.is_empty() {
                lines.push(line);
            }
            Sheet {
                width: view.width as f32,
                height: view.height as f32,
                origin: if lines.is_empty() {
                    Origin::Unread
                } else {
                    Origin::Layer
                },
                lines,
            }
        }

        /// Draws a page into a new bitmap of exactly this size, on white. The page's own shape
        /// is the caller's to keep to.
        pub fn render(&self, index: usize, width: u32, height: u32) -> Option<PageBitmap> {
            let page = self.page(index)?;
            let view = View::of(&page);
            if width == 0 || height == 0 || view.width <= 0. || view.height <= 0. {
                return None;
            }
            let stride = width as usize * 4;
            let mut bgra = vec![255_u8; stride * height as usize];
            let drawn = guarded(|| {
                // SAFETY: the name is a live constant, and the buffer outlives the context, which
                // is released at the end of this closure.
                unsafe {
                    let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))
                        .ok_or_else(|| Error::Corrupt("no colour space".to_string()))?;
                    let info = CGImageByteOrderInfo::Order32Little.0
                        | CGImageAlphaInfo::PremultipliedFirst.0;
                    let context = CGBitmapContextCreate(
                        bgra.as_mut_ptr().cast(),
                        width as usize,
                        height as usize,
                        8,
                        stride,
                        Some(&space),
                        info,
                    )
                    .ok_or_else(|| Error::Corrupt("no bitmap".to_string()))?;
                    CGContext::set_rgb_fill_color(Some(&context), 1., 1., 1., 1.);
                    CGContext::fill_rect(
                        Some(&context),
                        CGRect::new(
                            CGPoint::new(0., 0.),
                            CGSize::new(f64::from(width), f64::from(height)),
                        ),
                    );
                    CGContext::scale_ctm(
                        Some(&context),
                        f64::from(width) / view.width,
                        f64::from(height) / view.height,
                    );
                    page.drawWithBox_toContext(PDFDisplayBox::CropBox, &context);
                }
                Ok(())
            });
            drawn.ok()?;
            Some(PageBitmap {
                width,
                height,
                bgra,
            })
        }

        pub(super) fn outline(&self) -> Vec<OutlineEntry> {
            // SAFETY: the document is live.
            guarded(|| Ok(unsafe { read_outline(&self.document) })).unwrap_or_default()
        }

        /// The book from what the document says of itself.
        fn parsed(&self, path: &Path, chapters: Vec<Chapter>, sheets: Vec<Sheet>) -> Parsed {
            // SAFETY: plain getters on a live document.
            unsafe {
                let attributes = self.document.documentAttributes();
                let attribute =
                    |key: &NSString| attributes.as_deref().and_then(|map| string_value(map, key));
                Parsed {
                    kind: Kind::Pdf,
                    title: attribute(PDFDocumentTitleAttribute)
                        .and_then(|title| usable_title(&title))
                        .unwrap_or_else(|| clean_stem(path)),
                    author: attribute(PDFDocumentAuthorAttribute).and_then(|a| usable_author(&a)),
                    language: None,
                    chapters,
                    cover: self.page(0).and_then(|page| render_cover(&page)),
                    sheets,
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
                }
            }
        }
    }

    /// How a page's own coordinates turn into the page as shown: crop, rotation, and a top left
    /// origin.
    struct View {
        x: f64,
        y: f64,
        box_width: f64,
        box_height: f64,
        rotation: isize,
        width: f64,
        height: f64,
    }

    impl View {
        fn of(page: &PDFPage) -> Self {
            // SAFETY: plain getters on a live page.
            let (bounds, rotation) = unsafe {
                (
                    page.boundsForBox(PDFDisplayBox::CropBox),
                    page.rotation().rem_euclid(360),
                )
            };
            let (box_width, box_height) = (bounds.size.width, bounds.size.height);
            let (width, height) = if rotation % 180 != 0 {
                (box_height, box_width)
            } else {
                (box_width, box_height)
            };
            Self {
                x: bounds.origin.x,
                y: bounds.origin.y,
                box_width,
                box_height,
                rotation,
                width,
                height,
            }
        }

        /// A rectangle in page space, as a rectangle on the page as shown.
        fn place(&self, rect: NSRect) -> Rect {
            if rect.size.width <= 0. && rect.size.height <= 0. {
                return Rect::default();
            }
            let (left, bottom) = (rect.origin.x - self.x, rect.origin.y - self.y);
            let (right, top) = (left + rect.size.width, bottom + rect.size.height);
            let (x0, y0, x1, y1) = match self.rotation {
                90 => (bottom, left, top, right),
                180 => (self.box_width - right, bottom, self.box_width - left, top),
                270 => (
                    self.box_height - top,
                    self.box_width - right,
                    self.box_height - bottom,
                    self.box_width - left,
                ),
                _ => (left, self.box_height - top, right, self.box_height - bottom),
            };
            // Some files give characters a negative width.
            Rect {
                x0: x0.min(x1) as f32,
                y0: y0.min(y1) as f32,
                x1: x0.max(x1) as f32,
                y1: y0.max(y1) as f32,
            }
        }
    }

    fn string_value(map: &NSDictionary, key: &NSString) -> Option<String> {
        let key: &AnyObject = key;
        let value = map.objectForKey(key)?;
        value
            .downcast::<NSString>()
            .ok()
            .map(|text| text.to_string())
    }

    /// Reads the top level of the outline. A lone root entry, such as the book's
    /// own title, is stepped through to the chapters under it.
    unsafe fn read_outline(document: &PDFDocument) -> Vec<OutlineEntry> {
        // SAFETY: plain getters on live objects, as the caller promises.
        unsafe {
            let Some(mut root) = document.outlineRoot() else {
                return Vec::new();
            };
            while root.numberOfChildren() == 1 {
                match root.childAtIndex(0) {
                    Some(only) if only.numberOfChildren() > 0 => root = only,
                    _ => break,
                }
            }
            (0..root.numberOfChildren())
                .filter_map(|index| root.childAtIndex(index))
                .filter_map(|item| {
                    let page = outline_page(&item)?;
                    let title = item
                        .label()
                        .map(|l| collapse(&l.to_string()))
                        .unwrap_or_default();
                    let page = document.indexForPage(&page);
                    Some(OutlineEntry { title, page })
                })
                .collect()
        }
    }

    unsafe fn outline_page(item: &PDFOutline) -> Option<Retained<PDFPage>> {
        // SAFETY: plain getters on a live item, as the caller promises.
        unsafe {
            let destination: Option<Retained<PDFDestination>> = item.destination().or_else(|| {
                let action = item.action()?;
                let goto = action.downcast::<PDFActionGoTo>().ok()?;
                Some(goto.destination())
            });
            destination?.page()
        }
    }

    /// Renders a page to PNG bytes at the cover height.
    unsafe fn render_cover(page: &PDFPage) -> Option<Vec<u8>> {
        // SAFETY: plain calls on a live page, as the caller promises.
        unsafe {
            let bounds = page.boundsForBox(PDFDisplayBox::CropBox);
            let (mut width, mut height) = (bounds.size.width, bounds.size.height);
            if page.rotation() % 180 != 0 {
                std::mem::swap(&mut width, &mut height);
            }
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            let size = NSSize::new(COVER_HEIGHT * width / height, COVER_HEIGHT);
            let image = page.thumbnailOfSize_forBox(size, PDFDisplayBox::CropBox);
            let tiff = image.TIFFRepresentation()?;
            let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
            let png = bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )?;
            Some(png.to_vec())
        }
    }
}

#[cfg(test)]
mod sheet_tests {
    use super::*;
    use crate::layout::{Rect, Word};

    fn word(text: &str, x: f32, y: f32) -> Word {
        Word {
            text: text.to_owned(),
            rect: Rect {
                x0: x,
                y0: y,
                x1: x + 40.,
                y1: y + 12.,
            },
            at: None,
        }
    }

    #[test]
    fn a_file_that_reads_across_columns_is_put_right() {
        let lines: Vec<Line> = (0..12)
            .map(|row| {
                let y = row as f32 * 14.;
                Line {
                    words: vec![word("left", 50., y), word("right", 320., y)],
                }
            })
            .collect();
        let mut sheet = Sheet {
            width: 612.,
            height: 792.,
            origin: Origin::Layer,
            lines,
        };
        assert!(fix_order(&mut sheet));
        let text = sheet.text();
        let text: Vec<&str> = text.lines().collect();
        assert_eq!(text.len(), 24);
        assert_eq!(text[11], "left");
        assert_eq!(text[12], "right");
    }

    #[test]
    fn one_column_is_left_alone() {
        let mut sheet = Sheet {
            width: 612.,
            height: 792.,
            origin: Origin::Layer,
            lines: (0..12)
                .map(|row| Line {
                    words: vec![
                        word("some", 50., row as f32 * 14.),
                        word("words", 95., row as f32 * 14.),
                    ],
                })
                .collect(),
        };
        let before = sheet.clone();
        assert!(!fix_order(&mut sheet));
        assert_eq!(sheet, before);
    }

    #[test]
    fn a_plan_cuts_twenty_pages_at_a_time() {
        let plan = plan(45, &[]);
        let ranges: Vec<_> = plan.iter().map(|(_, pages)| pages.clone()).collect();
        assert_eq!(ranges, [0..20, 20..40, 40..45]);
        assert_eq!(plan[2].0, "Pages 41–45");
    }

    #[test]
    fn a_plan_follows_the_outline_and_keeps_the_front() {
        let entry = |title: &str, page| OutlineEntry {
            title: title.to_owned(),
            page,
        };
        let plan = plan(30, &[entry("One", 4), entry("Two", 12)]);
        let titles: Vec<&str> = plan.iter().map(|(title, _)| title.as_str()).collect();
        assert_eq!(titles, ["Pages 1–4", "One", "Two"]);
        assert_eq!(plan[2].1, 12..30);
    }

    #[test]
    fn a_page_s_blocks_leave_out_its_number_alone() {
        let sheet = Sheet {
            width: 612.,
            height: 792.,
            origin: Origin::Ocr,
            lines: vec![
                Line {
                    words: vec![word("Some", 0., 0.), word("words.", 45., 0.)],
                },
                Line {
                    words: vec![word("12", 0., 700.)],
                },
            ],
        };
        let blocks = sheet_blocks(&sheet);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "Some words.");
    }

    #[test]
    fn pages_being_read_only_ever_add_to_a_chapter() {
        let filled = |text: &str| Sheet {
            origin: Origin::Ocr,
            lines: vec![Line {
                words: text
                    .split(' ')
                    .map(|word_text| word(word_text, 0., 0.))
                    .collect(),
            }],
            ..Sheet::default()
        };
        let plan = vec![("One".to_owned(), 0..2), ("Two".to_owned(), 2..3)];
        let mut sheets = vec![
            filled("first page words"),
            Sheet::default(),
            Sheet::default(),
        ];
        let before = interim_chapters(&plan, &sheets);
        sheets[1] = filled("second page words");
        let after = interim_chapters(&plan, &sheets);
        assert_eq!(before.len(), after.len());
        assert_eq!(before[0].blocks[0], after[0].blocks[0]);
        assert_eq!(after[0].blocks.len(), 2);
        assert!(after[1].blocks.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(pages: &[&[&str]]) -> Vec<String> {
        pages.iter().map(|lines| lines.join("\n")).collect()
    }

    /// A different word for each number, as a repeat that differs only in digits
    /// looks like a running header.
    fn word(index: usize) -> String {
        char::from(b'a' + index as u8).to_string().repeat(4)
    }

    fn text(blocks: &[Block]) -> Vec<&str> {
        blocks.iter().map(|b| b.text.as_str()).collect()
    }

    #[test]
    fn running_lines_and_page_numbers_go() {
        let raw = pages(&[
            &["Great Book", "First body line", "12"],
            &["Chapter 3 Heading", "Second body line", "13"],
            &["Great Book", "Third body line", "- 14 -"],
            &["Chapter 3 Heading", "Fourth body line", "Page 15"],
            &["Great Book", "Fifth body line", "xvi"],
            &["Chapter 3 Heading", "Sixth body line", "17"],
        ]);
        let cleaned = clean_pages(&raw);
        let lines: Vec<&str> = cleaned.iter().flatten().map(String::as_str).collect();
        assert_eq!(
            lines,
            [
                "First body line",
                "Second body line",
                "Third body line",
                "Fourth body line",
                "Fifth body line",
                "Sixth body line",
            ]
        );
    }

    #[test]
    fn chapter_headings_far_apart_stay() {
        let filler: &[&str] = &["Body words go here", "and here as well", "and on this line"];
        let mut raw = Vec::new();
        for chapter in 1..=4 {
            raw.push(format!("Chapter {chapter}\n{}", filler.join("\n")));
            raw.extend(std::iter::repeat_n(filler.join("\n"), 4));
        }
        let cleaned = clean_pages(&raw);
        assert_eq!(cleaned[0][0], "Chapter 1");
        assert_eq!(cleaned[5][0], "Chapter 2");
    }

    #[test]
    fn numbers_in_the_body_stay() {
        let raw = pages(&[&["top", "one", "two", "12", "three", "four", "bottom"]]);
        assert!(clean_pages(&raw)[0].contains(&"12".to_string()));
    }

    fn lines(lines: &[&str]) -> Vec<Vec<String>> {
        vec![lines.iter().map(|l| l.to_string()).collect()]
    }

    #[test]
    fn paragraphs_rejoin() {
        let page = lines(&[
            "This line runs to the full width of the",
            "page and then it stops here.",
            "A new paragraph begins with a capital and",
            "breaks a long word in the mid-",
            "dle of it, then keeps a well-established-",
            "Known hyphen, and runs on",
            "",
            "After a blank line.",
        ]);
        let found = rebuild_blocks(&page, 42);
        assert_eq!(
            text(&found),
            [
                "This line runs to the full width of the page and then it stops here.",
                "A new paragraph begins with a capital and breaks a long word in the middle \
                 of it, then keeps a well-established- Known hyphen, and runs on",
                "After a blank line.",
            ]
        );
    }

    #[test]
    fn paragraphs_run_across_pages() {
        let mut pages = lines(&["A sentence that fills the whole width and"]);
        pages.extend(lines(&["goes on over the page."]));
        assert_eq!(rebuild_blocks(&pages, 42).len(), 1);
    }

    /// QA round 2, P2-7: a page in narrow columns, in a book of wide pages, kept its lines as
    /// paragraphs of their own wherever the next began with a capital.
    #[test]
    fn a_page_in_columns_is_measured_by_its_own_lines() {
        let mut pages = lines(&[
            "Call me Ishmael. Some years ago, never mind how long precisely, having",
            "little or no money in my purse, and nothing particular to interest me",
            "on shore, I thought I would sail about a little and see the watery",
            "part of the world. It is a way I have of driving off the spleen and",
            "regulating the circulation. Whenever I find myself growing grim about",
            "the mouth; whenever it is a damp, drizzly November in my soul;",
            "whenever I find myself involuntarily pausing before coffin warehouses,",
            "and bringing up the rear of every funeral I meet; and especially.",
        ]);
        pages.extend(lines(&[
            "how long precisely, having little or no",
            "money in my purse, and nothing particular to",
            "interest me on shore, I thought I would sail",
            "about a little and see the watery part of",
            "the world. It is a way I have of driving off",
            "the spleen and regulating the circulation.",
            "Whenever I find myself growing grim about",
            "the mouth; whenever it is a damp, drizzly",
            "November in my soul; whenever I find myself",
            "involuntarily pausing before coffin",
        ]));
        let width = usual_width(&pages);
        assert!(width > 60, "the wide page sets the book's width");
        let found = rebuild_blocks(&pages, width);
        assert_eq!(found.len(), 1, "{:?}", text(&found));
        assert!(text(&found)[0].contains("a damp, drizzly November in my soul"));
    }

    #[test]
    fn grouping_by_pages_titles_ranges() {
        let raw: Vec<String> = (0..21)
            .map(|i| format!("Words on leaf {}", word(i)))
            .collect();
        let chapters = build_chapters(&raw, &[]).expect("chapters");
        let titles: Vec<&str> = chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Pages 1–20", "Page 21"]);
    }

    #[test]
    fn outline_chapters_span_to_the_next_entry() {
        let raw: Vec<String> = (0..6)
            .map(|i| format!("Unique words on leaf {}", word(i)))
            .collect();
        let entry = |title: &str, page| OutlineEntry {
            title: title.to_string(),
            page,
        };
        let outline = [
            entry("One", 1),
            entry("Dropped", 3),
            entry("Two", 3),
            entry("", 5),
            entry("Gone", 99),
        ];
        let chapters = build_chapters(&raw, &outline).expect("chapters");
        let titles: Vec<&str> = chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two", "Chapter 3"]);
        assert!(chapters[0].blocks[0].text.contains(&word(1)));
        assert!(
            chapters[0]
                .blocks
                .last()
                .is_some_and(|b| b.text.contains(&word(2)))
        );
    }

    #[test]
    fn blank_pages_are_empty() {
        let raw = vec![String::new(); 3];
        assert!(matches!(build_chapters(&raw, &[]), Err(Error::Scanned)));
    }

    #[test]
    fn junk_metadata_is_ignored() {
        for title in [
            "Microsoft Word - thesis.doc",
            "untitled",
            "Untitled-1",
            "  ",
            "report.pdf",
            "1234",
            "Layout 1",
        ] {
            assert_eq!(usable_title(title), None, "{title}");
        }
        assert_eq!(
            usable_title(" A  Real Title ").as_deref(),
            Some("A Real Title")
        );
        assert_eq!(usable_author("Unknown"), None);
        assert_eq!(usable_author("Ann Author").as_deref(), Some("Ann Author"));
    }

    #[test]
    fn unwrap_pdf_text_joins_wrapped_lines_and_preserves_paragraphs() {
        let raw = "The quick brown\nfox jumps over  the\tlazy dog.\r\n\r\nSecond paragraph\ncontinues here.";
        assert_eq!(
            unwrap_pdf_text(raw),
            "The quick brown fox jumps over the lazy dog.\n\nSecond paragraph continues here."
        );
    }

    #[test]
    fn unwrap_pdf_text_rejoins_hyphenation_and_keeps_compounds() {
        assert_eq!(unwrap_pdf_text("informa-\ntion"), "information");
        assert_eq!(unwrap_pdf_text("foo-\nbar"), "foobar");
        assert_eq!(unwrap_pdf_text("mid-\ndle of it"), "middle of it");
        assert_eq!(unwrap_pdf_text("soft\u{00ad}\nhyphen"), "softhyphen");
        assert_eq!(unwrap_pdf_text("well-\nknown fact"), "well-known fact");
        assert_eq!(
            unwrap_pdf_text("self-\ncontained module"),
            "self-contained module"
        );
        assert_eq!(unwrap_pdf_text("self-\nish act"), "selfish act");
        assert_eq!(unwrap_pdf_text("up-to-\ndate guide"), "up-to-date guide");
        assert_eq!(unwrap_pdf_text("UTF-\n8 text"), "UTF-8 text");
        assert_eq!(unwrap_pdf_text("foo -\nbar"), "foo - bar");
        assert_eq!(unwrap_pdf_text("   \n  \n  "), "");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod file_tests {
    use std::path::PathBuf;

    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSDictionary, NSString, NSURL};
    use objc2_pdf_kit::{
        PDFDocument, PDFDocumentOwnerPasswordOption, PDFDocumentUserPasswordOption,
    };

    use super::*;
    use crate::Kind;

    /// Writes a small PDF by hand. Core Graphics or cupsfilter could not give the
    /// test its exact lines, metadata and outline as simply.
    fn build_pdf(
        pages: &[Vec<String>],
        info: Option<(&str, &str)>,
        outline: &[(&str, usize)],
    ) -> Vec<u8> {
        let page_id = |index: usize| 10 + index * 2;
        let outline_id = |index: usize| 1000 + index;
        let kids: Vec<String> = (0..pages.len())
            .map(|i| format!("{} 0 R", page_id(i)))
            .collect();

        let outlines = if outline.is_empty() {
            ""
        } else {
            "/Outlines 5 0 R"
        };
        let mut objects = vec![
            (1, format!("<< /Type /Catalog /Pages 2 0 R {outlines} >>")),
            (
                2,
                format!(
                    "<< /Type /Pages /Kids [{}] /Count {} >>",
                    kids.join(" "),
                    pages.len()
                ),
            ),
            (
                3,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            ),
        ];
        if let Some((title, author)) = info {
            objects.push((4, format!("<< /Title ({title}) /Author ({author}) >>")));
        }
        for (index, lines) in pages.iter().enumerate() {
            let mut stream = String::from("BT /F1 11 Tf 14 TL 72 720 Td\n");
            for line in lines {
                stream.push_str(&format!("({line}) Tj T*\n"));
            }
            stream.push_str("ET\n");
            objects.push((
                page_id(index),
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                     /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
                    page_id(index) + 1
                ),
            ));
            objects.push((
                page_id(index) + 1,
                format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
            ));
        }
        if let (Some(_), Some(last)) = (outline.first(), outline.len().checked_sub(1)) {
            objects.push((
                5,
                format!(
                    "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
                    outline_id(0),
                    outline_id(last),
                    outline.len()
                ),
            ));
            for (index, (title, page)) in outline.iter().enumerate() {
                let mut links = String::new();
                if index > 0 {
                    links.push_str(&format!("/Prev {} 0 R ", outline_id(index - 1)));
                }
                if index < last {
                    links.push_str(&format!("/Next {} 0 R ", outline_id(index + 1)));
                }
                objects.push((
                    outline_id(index),
                    format!(
                        "<< /Title ({title}) /Parent 5 0 R {links}/Dest [{} 0 R /Fit] >>",
                        page_id(*page)
                    ),
                ));
            }
        }
        objects.sort_by_key(|(id, _)| *id);

        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (id, body) in &objects {
            offsets.push((*id, out.len()));
            out.push_str(&format!("{id} 0 obj\n{body}\nendobj\n"));
        }
        let start = out.len();
        let size = objects.last().map_or(1, |(id, _)| id + 1);
        out.push_str("xref\n0 1\n0000000000 65535 f \n");
        for (id, offset) in offsets {
            out.push_str(&format!("{id} 1\n{offset:010} 00000 n \n"));
        }
        let info_ref = if info.is_some() { "/Info 4 0 R" } else { "" };
        out.push_str(&format!(
            "trailer\n<< /Size {size} /Root 1 0 R {info_ref} >>\nstartxref\n{start}\n%%EOF\n"
        ));
        out.into_bytes()
    }

    fn scratch(name: &str, bytes: &[u8]) -> crate::test_dir::TestFile {
        let path = crate::test_dir::TestFile::new("pdf", name);
        std::fs::write(&path, bytes).expect("write");
        path
    }

    fn book_pages(count: usize) -> Vec<Vec<String>> {
        (0..count)
            .map(|page| {
                let word = char::from(b'a' + page as u8).to_string().repeat(4);
                vec![
                    "The Running Header".to_string(),
                    format!("Page body {word} has words on it that fill a line right up."),
                    format!("It goes on {word} with more words to the end of it now."),
                    format!("{}", page + 1),
                ]
            })
            .collect()
    }

    fn png_height(png: &[u8]) -> u32 {
        assert_eq!(&png[1..4], b"PNG");
        u32::from_be_bytes([png[20], png[21], png[22], png[23]])
    }

    #[test]
    fn reads_metadata_outline_and_cover_on_a_background_thread() {
        let bytes = build_pdf(
            &book_pages(5),
            Some(("A Real Book", "Ann Author")),
            &[("Opening", 0), ("Middle", 2), ("Ending", 4)],
        );
        let path = scratch("outline.pdf", &bytes);
        let thread_path = path.to_path_buf();
        let book = std::thread::spawn(move || parse(&thread_path))
            .join()
            .expect("thread")
            .expect("parse");
        assert_eq!(book.kind, Kind::Pdf);
        assert_eq!(book.title, "A Real Book");
        assert_eq!(book.author.as_deref(), Some("Ann Author"));
        let titles: Vec<&str> = book.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Opening", "Middle", "Ending"]);
        let all: Vec<&str> = book
            .chapters
            .iter()
            .flat_map(|c| &c.blocks)
            .map(|b| b.text.as_str())
            .collect();
        assert!(all.iter().any(|t| t.contains("Page body cccc")));
        assert!(!all.iter().any(|t| t.contains("Running Header")));
        let cover = book.cover.expect("cover");
        let height = png_height(&cover);
        assert!((850..=1900).contains(&height), "cover height {height}");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn groups_pages_and_cleans_a_junk_title() {
        let bytes = build_pdf(
            &book_pages(25),
            Some(("Microsoft Word - draft.doc", "owner")),
            &[],
        );
        let path = scratch("my_scanned-report.pdf", &bytes);
        let book = parse(&path).expect("parse");
        assert_eq!(book.title, "My Scanned Report");
        assert_eq!(book.author, None);
        let titles: Vec<&str> = book.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Pages 1–20", "Pages 21–25"]);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn pages_with_no_text_are_a_scan() {
        let bytes = build_pdf(&[Vec::new(), Vec::new()], None, &[]);
        let path = scratch("scan.pdf", &bytes);
        let error = parse(&path).expect_err("scan");
        assert!(matches!(error, Error::Scanned));
        assert_eq!(error.to_string(), "no text found on these pages");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn words_sit_where_the_page_draws_them() {
        let path = scratch("geometry.pdf", &build_pdf(&book_pages(2), None, &[]));
        let file = PdfFile::open(&path).expect("open");
        assert_eq!(file.page_count(), 2);
        assert_eq!(file.size(0), (612., 792.));
        let sheet = file.sheet(0);
        assert_eq!(sheet.origin, Origin::Layer);
        let first = sheet.lines[0].words[0].clone();
        assert_eq!(first.text, "The");
        // The test file sets its first line at 720 points from the foot.
        assert!((first.rect.x0 - 72.).abs() < 2., "{first:?}");
        assert!((first.rect.y1 - 792. + 720.).abs() < 6., "{first:?}");
        // The word's pixels are dark, and the margin beside it isn't.
        let (width, height) = (612, 792);
        let bitmap = file.render(0, width, height).expect("render");
        let dark = |x: u32, y: u32| bitmap.bgra[((y * width + x) * 4) as usize] < 128;
        let inked = (first.rect.x0 as u32..first.rect.x1 as u32)
            .flat_map(|x| (first.rect.y0 as u32..first.rect.y1 as u32).map(move |y| (x, y)))
            .filter(|(x, y)| dark(*x, *y))
            .count();
        assert!(inked > 10, "{inked}");
        assert!(!dark(20, 20));
        std::fs::remove_file(path).ok();
    }

    /// A share of a rectangle's pixels that are dark on a drawn page.
    fn ink_in(bitmap: &PageBitmap, rect: &crate::layout::Rect) -> usize {
        let width = bitmap.width as usize;
        (rect.y0 as usize..rect.y1 as usize)
            .flat_map(|y| (rect.x0 as usize..rect.x1 as usize).map(move |x| (x, y)))
            .filter(|(x, y)| {
                bitmap
                    .bgra
                    .get((y * width + x) * 4)
                    .is_some_and(|b| *b < 128)
            })
            .count()
    }

    #[test]
    fn words_land_on_their_ink_however_a_page_is_turned() {
        for rotation in [90, 180, 270] {
            let plain = scratch(
                &format!("turn{rotation}.pdf"),
                &build_pdf(&book_pages(1), None, &[]),
            );
            let turned = plain.with_file_name(format!("turned{rotation}.pdf"));
            let url = NSURL::fileURLWithPath(&NSString::from_str(&plain.to_string_lossy()));
            let out = NSURL::fileURLWithPath(&NSString::from_str(&turned.to_string_lossy()));
            // SAFETY: the document is live and the page is in range.
            unsafe {
                let document = PDFDocument::initWithURL(PDFDocument::alloc(), &url).expect("open");
                document.pageAtIndex(0).expect("page").setRotation(rotation);
                assert!(document.writeToURL(&out));
            }
            let file = PdfFile::open(&turned).expect("open");
            let (width, height) = file.size(0);
            assert_eq!((width, height) == (612., 792.), rotation == 180);
            let bitmap = file.render(0, width as u32, height as u32).expect("render");
            let sheet = file.sheet(0);
            let inked = sheet
                .words()
                .filter(|word| ink_in(&bitmap, &word.rect) > 0)
                .count();
            let words = sheet.words().count();
            assert!(words > 10);
            assert_eq!(inked, words, "at {rotation} degrees");
            std::fs::remove_file(plain).ok();
            std::fs::remove_file(turned).ok();
        }
    }

    #[test]
    fn a_scan_comes_with_empty_chapters_and_its_sheets() {
        let bytes = build_pdf(&vec![Vec::new(); 25], Some(("Old Papers", "A. Clerk")), &[]);
        let path = scratch("scan-book.pdf", &bytes);
        let book = crate::parse_scan(&path).expect("parse");
        assert_eq!(book.title, "Old Papers");
        assert_eq!(book.sheets.len(), 25);
        assert!(
            book.sheets
                .iter()
                .all(|sheet| sheet.origin == Origin::Unread)
        );
        assert_eq!(book.chapters.len(), 2);
        assert!(
            book.chapters
                .iter()
                .all(|chapter| chapter.blocks.is_empty())
        );
        assert!(book.cover.is_some());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn password_files_are_encrypted() {
        let plain = scratch("open.pdf", &build_pdf(&book_pages(1), None, &[]));
        let locked = plain.with_file_name("locked.pdf");
        let url =
            |path: &PathBuf| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let password: Retained<AnyObject> = NSString::from_str("secret").into();
        // SAFETY: the document is live, and the option values are strings as PDFKit asks.
        let written = unsafe {
            let document =
                PDFDocument::initWithURL(PDFDocument::alloc(), &url(&plain.to_path_buf()))
                    .expect("open");
            let options = NSDictionary::from_retained_objects(
                &[
                    PDFDocumentOwnerPasswordOption,
                    PDFDocumentUserPasswordOption,
                ],
                &[password.clone(), password],
            );
            document.writeToURL_withOptions(&url(&locked), Some(&options))
        };
        assert!(written);
        assert!(matches!(parse(&locked), Err(Error::Encrypted)));
        std::fs::remove_file(plain).ok();
        std::fs::remove_file(locked).ok();
    }

    #[test]
    fn damaged_files_are_refused() {
        let path = scratch("junk.pdf", b"this is not a pdf at all");
        assert!(matches!(parse(&path), Err(Error::Corrupt(_))));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn page_view_place_and_unplace_roundtrip_all_rotations() {
        let rect = crate::layout::Rect {
            x0: 72.0,
            y0: 110.0,
            x1: 240.0,
            y1: 126.0,
        };
        for rotation in [0, 90, 180, 270] {
            let back =
                crate::pdf_annot::test_view_roundtrip(12.0, 18.0, 612.0, 792.0, rotation, rect);
            assert!((back.x0 - rect.x0).abs() < 0.01, "rot {rotation}: {back:?}");
            assert!((back.y0 - rect.y0).abs() < 0.01, "rot {rotation}: {back:?}");
            assert!((back.x1 - rect.x1).abs() < 0.01, "rot {rotation}: {back:?}");
            assert!((back.y1 - rect.y1).abs() < 0.01, "rot {rotation}: {back:?}");
        }
    }

    #[test]
    fn export_annotated_pdf_roundtrips_through_pdf_highlights() {
        let pages = vec![
            vec![
                "First line about reading systems in depth.".to_string(),
                "Second line continues the exact thought here.".to_string(),
            ],
            vec!["Another page with a standalone note anchor.".to_string()],
        ];
        let orig = scratch(
            "annot_src.pdf",
            &build_pdf(&pages, Some(("Annot Test", "Tester")), &[]),
        );
        let dest = orig.with_file_name("annot_out.pdf");

        let file = PdfFile::open(&orig).expect("open");
        let sheet0 = file.sheet(0);
        let sheet1 = file.sheet(1);
        assert!(sheet0.lines.len() >= 2, "expected 2 lines on page 0");
        assert!(!sheet1.lines.is_empty(), "expected line on page 1");

        // Multi-line highlight covering words on line 0 and line 1 of page 0, plus a note body.
        let r0 = sheet0.lines[0].words[1]
            .rect
            .union(&sheet0.lines[0].words[3].rect);
        let r1 = sheet0.lines[1].words[0]
            .rect
            .union(&sheet0.lines[1].words[2].rect);
        // Standalone text note on page 1.
        let note_rect = crate::layout::Rect {
            x0: 72.0,
            y0: 60.0,
            x1: 96.0,
            y1: 84.0,
        };

        let export_marks = vec![
            PdfExportMark {
                page: 0,
                kind: PdfAnnotationKind::Highlight,
                rects: vec![r0, r1],
                note: "Key insight from chapter one.".to_string(),
                color: [0.19, 0.87, 0.59, 0.45],
            },
            PdfExportMark {
                page: 1,
                kind: PdfAnnotationKind::Note,
                rects: vec![note_rect],
                note: "Margin reminder on page two.".to_string(),
                color: [0.95, 0.78, 0.25, 0.9],
            },
        ];

        export_annotated_pdf(&orig, &dest, &export_marks).expect("export annotated pdf");
        assert!(dest.is_file());

        let imported = pdf_highlights(&dest);
        assert_eq!(
            imported.len(),
            2,
            "expected 2 imported annotations: {imported:?}"
        );

        let hl = imported
            .iter()
            .find(|a| a.page == 0 && a.kind == PdfAnnotationKind::Highlight)
            .expect("highlight on page 0");
        assert_eq!(hl.note, "Key insight from chapter one.");
        assert!(
            hl.quote.contains("about") || hl.quote.contains("line"),
            "unexpected extracted highlight quote: {:?}",
            hl.quote
        );
        assert!(
            hl.quote.contains("Second") || hl.quote.contains("continues"),
            "expected second line text in multi-line quote: {:?}",
            hl.quote
        );
        assert_eq!(hl.rects.len(), 2, "expected 2 quad rects: {:?}", hl.rects);
        assert!(
            (hl.rects[0].x0 - r0.x0).abs() < 2.0,
            "{:?} vs {:?}",
            hl.rects[0],
            r0
        );
        assert!(
            (hl.rects[0].y0 - r0.y0).abs() < 2.0,
            "{:?} vs {:?}",
            hl.rects[0],
            r0
        );

        let note = imported
            .iter()
            .find(|a| a.page == 1 && a.kind == PdfAnnotationKind::Note)
            .expect("text note on page 1");
        assert_eq!(note.note, "Margin reminder on page two.");

        std::fs::remove_file(orig).ok();
        std::fs::remove_file(dest).ok();
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod linux_pdf_tests {
    use super::*;

    fn write_sample_pdf(path: &Path) {
        let content_1 = "BT /F1 18 Tf 72 720 Td (Hello Luce PDF reader) Tj 0 -28 Td (Second line on page one.) Tj ET";
        let content_2 = "BT /F1 18 Tf 72 720 Td (Chapter Two begins here with clear words.) Tj ET";
        let pdf = format!(
            "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R /Outlines 8 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >> endobj\n\
4 0 obj << /Length {} >> stream\n{content_1}\nendstream endobj\n\
5 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >> endobj\n\
6 0 obj << /Length {} >> stream\n{content_2}\nendstream endobj\n\
7 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n\
8 0 obj << /Type /Outlines /First 9 0 R /Last 10 0 R /Count 2 >> endobj\n\
9 0 obj << /Title (Chapter One) /Parent 8 0 R /Next 10 0 R /Dest [3 0 R /Fit] >> endobj\n\
10 0 obj << /Title (Chapter Two) /Parent 8 0 R /Prev 9 0 R /Dest [5 0 R /Fit] >> endobj\n\
11 0 obj << /Title (The Test Book) /Author (Ada Reader) >> endobj\n\
trailer << /Root 1 0 R /Info 11 0 R >>\n\
%%EOF\n",
            content_1.len(),
            content_2.len()
        );
        std::fs::write(path, pdf.as_bytes()).expect("write sample pdf");
    }

    #[test]
    fn linux_poppler_parses_renders_and_extracts_word_boxes_and_outline() {
        let dir = std::env::temp_dir().join(format!("luce-linux-pdf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("sample.pdf");
        write_sample_pdf(&pdf_path);

        let file = PdfFile::open(&pdf_path).expect("PdfFile::open");
        assert_eq!(file.page_count(), 2);
        assert_eq!(file.size(0), (612.0, 792.0));
        assert_eq!(file.size(1), (612.0, 792.0));

        let sheet0 = file.sheet(0);
        assert_eq!(sheet0.origin, Origin::Layer);
        let words: Vec<&str> = sheet0.words().map(|w| w.text.as_str()).collect();
        assert!(words.contains(&"Hello"), "words: {words:?}");
        assert!(words.contains(&"Luce"), "words: {words:?}");
        assert!(sheet0.words().all(|w| !w.rect.is_empty()));

        let outline = file.outline();
        assert_eq!(outline.len(), 2, "outline: {outline:?}");
        assert_eq!(outline[0].title, "Chapter One");
        assert_eq!(outline[0].page, 0);
        assert_eq!(outline[1].title, "Chapter Two");
        assert_eq!(outline[1].page, 1);

        let bmp = file.render(0, 306, 396).expect("render page 0");
        assert_eq!(bmp.width, 306);
        assert_eq!(bmp.height, 396);
        assert_eq!(bmp.bgra.len(), 306 * 396 * 4);
        // Should contain dark text pixels on white background (not blank white).
        let dark_pixels = bmp
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
            .count();
        assert!(
            dark_pixels > 50,
            "expected rendered glyph ink, got {dark_pixels}"
        );

        let parsed = parse(&pdf_path).expect("parse pdf");
        assert_eq!(parsed.title, "The Test Book");
        assert_eq!(parsed.author.as_deref(), Some("Ada Reader"));
        assert_eq!(parsed.chapters.len(), 2);
        assert_eq!(parsed.sheets.len(), 2);
        assert!(
            parsed
                .cover
                .as_ref()
                .is_some_and(|c| c.starts_with(b"\x89PNG"))
        );

        let bad_path = dir.join("corrupt.pdf");
        std::fs::write(&bad_path, b"not a pdf at all").unwrap();
        assert!(matches!(PdfFile::open(&bad_path), Err(Error::Corrupt(_))));

        std::fs::remove_dir_all(&dir).ok();
    }
}
