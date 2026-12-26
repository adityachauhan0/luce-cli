//! Where words sit on a page, and how the reader's tokens map onto them. Pure logic.
//!
//! A *sheet* is one real page of a PDF. Its words are in reading order, each with a rectangle in
//! points, from the top left of the page as it is shown, rotation and crop applied. A word's `at`
//! says which token of which chapter it is, so a mark on the extracted text and a mark on the
//! page are the same mark. The tokens stay the source of truth: nothing here changes them.

use serde::{Deserialize, Serialize};

use crate::{Block, BlockKind, Chapter};

/// A rectangle in points, from the top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f32; 4]", into = "[f32; 4]")]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl From<[f32; 4]> for Rect {
    fn from([x0, y0, x1, y1]: [f32; 4]) -> Self {
        Self { x0, y0, x1, y1 }
    }
}

impl From<Rect> for [f32; 4] {
    fn from(rect: Rect) -> Self {
        // A tenth of a point is far below a pixel, and keeps the files small.
        [rect.x0, rect.y0, rect.x1, rect.y1].map(|value| (value * 10.).round() / 10.)
    }
}

impl Rect {
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0. || self.height() <= 0.
    }

    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    fn middle_y(&self) -> f32 {
        (self.y0 + self.y1) / 2.
    }
}

/// A word on a sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    #[serde(rename = "t")]
    pub text: String,
    #[serde(rename = "r")]
    pub rect: Rect,
    /// The chapter and token this is. A word the text leaves out, like a running head, has none.
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(u32, u32)>,
}

/// A line of a sheet, as a reader's eye takes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    #[serde(rename = "w")]
    pub words: Vec<Word>,
}

impl Line {
    pub fn rect(&self) -> Rect {
        self.words
            .iter()
            .fold(Rect::default(), |rect, word| rect.union(&word.rect))
    }

    pub fn text(&self) -> String {
        let words: Vec<&str> = self.words.iter().map(|word| word.text.as_str()).collect();
        words.join(" ")
    }
}

/// Where a sheet's text came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    /// The PDF's own text layer.
    #[default]
    Layer,
    /// Read from the page's picture.
    Ocr,
    /// No text yet: the sheet is a picture waiting to be read.
    Unread,
}

/// One real page of a PDF and the words on it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    /// Size in points as shown, after rotation.
    #[serde(rename = "w")]
    pub width: f32,
    #[serde(rename = "h")]
    pub height: f32,
    #[serde(rename = "o", default)]
    pub origin: Origin,
    #[serde(rename = "l", default)]
    pub lines: Vec<Line>,
}

impl Sheet {
    /// The sheet's text as lines, the way a text layer gives it.
    pub fn text(&self) -> String {
        let lines: Vec<String> = self.lines.iter().map(Line::text).collect();
        lines.join("\n")
    }

    pub fn words(&self) -> impl Iterator<Item = &Word> {
        self.lines.iter().flat_map(|line| &line.words)
    }
}

/// What the reader keeps in memory of each sheet, to lay out a book without touching its words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SheetEntry {
    #[serde(rename = "w")]
    pub width: f32,
    #[serde(rename = "h")]
    pub height: f32,
    #[serde(rename = "o", default)]
    pub origin: Origin,
    /// The first and last tokens on this sheet, as chapter and token.
    #[serde(rename = "f", default, skip_serializing_if = "Option::is_none")]
    pub first: Option<(u32, u32)>,
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    pub last: Option<(u32, u32)>,
}

/// The sheets of a book, and where each chapter starts among them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SheetIndex {
    pub sheets: Vec<SheetEntry>,
    /// The sheet each chapter starts on.
    pub chapters: Vec<u32>,
}

impl SheetIndex {
    /// Sums up sheets. `planned` gives each chapter's first page where the text can't, as in a
    /// book still being read; otherwise a chapter starts where its first token sits.
    pub fn of(sheets: &[Sheet], chapters: usize, planned: Option<&[u32]>) -> Self {
        let entries: Vec<SheetEntry> = sheets.iter().map(SheetEntry::of).collect();
        let starts = match planned {
            Some(planned) => planned.to_vec(),
            None => {
                let mut starts = vec![u32::MAX; chapters];
                for (page, entry) in entries.iter().enumerate().rev() {
                    let tokens = entry.first.zip(entry.last);
                    if let Some(((first, _), (last, _))) = tokens {
                        for chapter in first..=last {
                            if let Some(start) = starts.get_mut(chapter as usize) {
                                *start = page as u32;
                            }
                        }
                    }
                }
                // Pages before the first text belong to the first chapter, and a chapter with no
                // sheet of its own sits where the next one starts.
                let mut next = entries.len().saturating_sub(1) as u32;
                for start in starts.iter_mut().rev() {
                    if *start == u32::MAX {
                        *start = next;
                    }
                    next = *start;
                }
                if let Some(first) = starts.first_mut() {
                    *first = 0;
                }
                starts
            }
        };
        Self {
            sheets: entries,
            chapters: starts,
        }
    }

    /// The sheet holding a token, or the nearest before it if the token has no place of its own.
    pub fn page_of(&self, chapter: u32, token: u32) -> Option<usize> {
        let wanted = (chapter, token);
        let mut found = None;
        for (page, entry) in self.sheets.iter().enumerate() {
            let (Some(first), Some(last)) = (entry.first, entry.last) else {
                continue;
            };
            if first > wanted {
                break;
            }
            found = Some(page);
            if last >= wanted {
                break;
            }
        }
        found
    }

    /// The chapter a sheet belongs to.
    pub fn chapter_of(&self, page: usize) -> usize {
        self.chapters
            .partition_point(|start| *start as usize <= page)
            .saturating_sub(1)
    }

    /// The sheet a chapter opens on.
    pub fn start_of(&self, chapter: usize) -> usize {
        self.chapters
            .get(chapter)
            .map_or(0, |start| *start as usize)
    }

    /// True while some sheets have no text yet.
    pub fn has_unread(&self) -> bool {
        self.sheets
            .iter()
            .any(|sheet| sheet.origin == Origin::Unread)
    }
}

impl SheetEntry {
    pub fn of(sheet: &Sheet) -> Self {
        let mut tokens = sheet.words().filter_map(|word| word.at);
        let first = tokens.next();
        Self {
            width: sheet.width,
            height: sheet.height,
            origin: sheet.origin,
            first,
            last: tokens.last().or(first),
        }
    }
}

/// A chapter's reading tokens: what `Document` makes of it. Keep this the one definition.
pub fn tokens_of(chapter: &Chapter) -> Vec<&str> {
    chapter
        .reading_blocks()
        .iter()
        .flat_map(|block| crate::words::split(&block.text))
        .collect()
}

impl Chapter {
    /// The blocks the reader tokens. A heading that repeats the chapter's title is left to the
    /// opener. Keep this rule as it is: every Luce counts tokens by it, so an older build reading
    /// the same library puts marks on the same words (the importer makes a heading match its
    /// title instead, `Chapter::heading_spelling_title`).
    pub fn reading_blocks(&self) -> &[Block] {
        let same = |text: &str| text.trim().eq_ignore_ascii_case(self.title.trim());
        let skip = usize::from(
            self.blocks.len() > 1
                && self.blocks[0].kind == BlockKind::Heading
                && same(&self.blocks[0].text),
        );
        &self.blocks[skip..]
    }

    /// The title to show in the Contents, the opener, the running head and the player. It is
    /// `title` unless that is long (over `SHOWN_TITLE_MAX` characters; with no heading to lean on, over `SHOWN_TITLE_KEEP`), as a nav that describes
    /// each entry makes it ("what does it mean to be human epubReadingSystem aware scripted
    /// video control ..."). Then: the chapter's own first heading when the title is that
    /// heading (one of its first three) followed by more words that carry no subtitle mark (no colon, dash or comma
    /// after it); else the title cut at a sentence or clause end, with an ellipsis. Display
    /// only: `title` is what `reading_blocks` and tokens go by, and it is never rewritten.
    pub fn shown_title(&self) -> String {
        let title = collapse(&self.title);
        if title.chars().count() <= SHOWN_TITLE_MAX {
            return title;
        }
        if let Some(at) = self.shown_heading() {
            return clip(&collapse(&self.blocks[at].text));
        }
        // A title only a little over the mark is a real title that runs long, not a description.
        if title.chars().count() <= SHOWN_TITLE_KEEP {
            return title;
        }
        clip(&title)
    }

    /// The block whose heading `shown_title` shows in place of a long title: one of the
    /// headings the chapter opens with (up to three: a book's name may come first) that leads
    /// the title. The opener then says it, so the book view doesn't set it again (its tokens
    /// stay). None when the title is shown as it is, or cut.
    pub fn shown_heading(&self) -> Option<usize> {
        let title = collapse(&self.title);
        if title.chars().count() <= SHOWN_TITLE_MAX {
            return None;
        }
        self.blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| !block.text.trim().is_empty())
            .take_while(|(_, block)| block.kind == BlockKind::Heading)
            .take(3)
            .find(|(_, block)| heading_leads(&title, &collapse(&block.text)))
            .map(|(at, _)| at)
    }

    /// How many headings at the head of the chapter spell its title, by letters and digits
    /// alone ("Population." under "Population"), up to three in a row ("194" over "THE
    /// NIGHTINGALE" spells "194 THE NIGHTINGALE"), leaving something after them. 0 when none.
    pub fn heading_spelling_title(&self) -> usize {
        let title = fold(&self.title);
        if title.is_empty() {
            return 0;
        }
        let mut said = String::new();
        for (index, block) in self.blocks.iter().enumerate().take(3) {
            if block.kind != BlockKind::Heading || index + 1 >= self.blocks.len() {
                return 0;
            }
            said.push_str(&fold(&block.text));
            if said == title {
                return index + 1;
            }
            if !title.starts_with(&said) {
                return 0;
            }
        }
        0
    }
}

/// What two spellings of a word share: its letters and digits, or itself if it has none.
/// Longest title shown whole unless its own heading says it better, and where a cut one ends
/// (`Chapter::shown_title`).
pub const SHOWN_TITLE_MAX: usize = 60;

/// Longest title kept whole when no heading leads it: "Appendix A: American Society of Indexers
/// Recommended Indexing Agreement" (71) is a title; the cc-shared-culture descriptions run past.
pub const SHOWN_TITLE_KEEP: usize = 80;

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `title` is `heading` and then more words that describe it: the heading's words come
/// first, the heading is under two thirds of the title, and what follows isn't a subtitle
/// (it doesn't start with a colon, dash or comma).
fn heading_leads(title: &str, heading: &str) -> bool {
    let words = |text: &str| -> Vec<String> { text.split_whitespace().map(fold).collect() };
    let (title_words, heading_words) = (words(title), words(heading));
    if heading_words.is_empty()
        || heading_words.len() >= title_words.len()
        || !title_words.starts_with(&heading_words)
        || heading.chars().count() * 3 > title.chars().count() * 2
    {
        return false;
    }
    // The heading's words end where the title's word of that count ends; what follows is `rest`.
    let mut seen = 0;
    let mut cut = title.len();
    let mut from = 0;
    for word in title.split_whitespace() {
        let at = from + title[from..].find(word).unwrap_or(0);
        from = at + word.len();
        seen += 1;
        if seen == heading_words.len() {
            cut = from;
            break;
        }
    }
    let rest = title[cut..].trim_start();
    !rest.starts_with([':', '-', '\u{2013}', '\u{2014}', ',', ';', '(', '['])
        && !title[..cut].ends_with([':', ';'])
}

/// `text` cut at the last sentence end, else clause mark, else word within `SHOWN_TITLE_MAX`
/// characters, with the stop dropped and an ellipsis; as is when it fits.
fn clip(text: &str) -> String {
    if text.chars().count() <= SHOWN_TITLE_MAX {
        return text.to_owned();
    }
    let room: String = text.chars().take(SHOWN_TITLE_MAX + 1).collect();
    let chars: Vec<char> = room.chars().collect();
    // A stop counts when a space follows it and enough comes before it to be a title.
    let stop = |marks: &[char]| {
        (12..chars.len().saturating_sub(1)).rev().find(|&at| {
            marks.contains(&chars[at - 1]) && chars[at].is_whitespace() && at <= SHOWN_TITLE_MAX
        })
    };
    let cut = stop(&['.', '!', '?', '\u{2026}'])
        .or_else(|| stop(&[';', ':', ',', '\u{2014}', '\u{2013}']))
        .or_else(|| {
            (8..=SHOWN_TITLE_MAX)
                .rev()
                .find(|&at| chars.get(at).is_some_and(|c| c.is_whitespace()))
        })
        .unwrap_or(SHOWN_TITLE_MAX);
    let head: String = chars[..cut].iter().collect();
    let head = head.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '-' | '\u{2013}' | '\u{2014}')
    });
    format!("{head}\u{2026}")
}

fn fold(word: &str) -> String {
    let letters: String = word
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if letters.is_empty() {
        word.trim().to_owned()
    } else {
        letters
    }
}

/// How far ahead a lost walk looks to find its footing. Running heads are short, and a page or
/// two dropped from the text is not long.
const LOOK_AHEAD: usize = 1200;

/// Fills in each word's `at` by walking the chapters' tokens and the sheets' words side by side.
/// Words the text left out are passed over, and a word the parser joined across a line end, or a
/// page, gets every piece. Works on any text the file gave, new or old.
pub fn align(chapters: &[Chapter], sheets: &mut [Sheet]) {
    let tokens: Vec<(u32, u32, String)> = chapters
        .iter()
        .enumerate()
        .flat_map(|(chapter, found)| {
            tokens_of(found)
                .into_iter()
                .enumerate()
                .map(move |(token, word)| (chapter as u32, token as u32, fold(word)))
        })
        .collect();
    walk(&tokens, sheets);
}

/// As `align`, for one sheet whose tokens are known to run from `first` in a chapter, in a book
/// being read a page at a time.
pub fn align_sheet(chapter: u32, first: u32, words: &[&str], sheet: &mut Sheet) {
    let tokens: Vec<(u32, u32, String)> = words
        .iter()
        .enumerate()
        .map(|(index, word)| (chapter, first + index as u32, fold(word)))
        .collect();
    walk(&tokens, std::slice::from_mut(sheet));
}

fn walk(tokens: &[(u32, u32, String)], sheets: &mut [Sheet]) {
    let spots: Vec<(usize, usize, usize)> = sheets
        .iter()
        .enumerate()
        .flat_map(|(sheet, found)| {
            found.lines.iter().enumerate().flat_map(move |(line, row)| {
                (0..row.words.len()).map(move |word| (sheet, line, word))
            })
        })
        .collect();
    let words: Vec<String> = spots
        .iter()
        .map(|(sheet, line, word)| fold(&sheets[*sheet].lines[*line].words[*word].text))
        .collect();
    for (sheet, line, word) in &spots {
        sheets[*sheet].lines[*line].words[*word].at = None;
    }

    let matches = |w: usize, t: usize| {
        words
            .get(w)
            .zip(tokens.get(t))
            .is_some_and(|(word, token)| *word == token.2)
    };
    // Two in a row, so a common word doesn't pull the walk off course.
    let footing = |w: usize, t: usize| {
        matches(w, t) && (w + 1 >= words.len() || t + 1 >= tokens.len() || matches(w + 1, t + 1))
    };

    let (mut w, mut t) = (0, 0);
    while w < words.len() && t < tokens.len() {
        let token = &tokens[t].2;
        if words[w] == *token {
            let (sheet, line, word) = spots[w];
            sheets[sheet].lines[line].words[word].at = Some((tokens[t].0, tokens[t].1));
            w += 1;
            t += 1;
            continue;
        }
        // One token in several pieces: "mid-" and "dle" are "middle".
        if !words[w].is_empty() && token.starts_with(words[w].as_str()) {
            let mut joined = words[w].clone();
            let mut end = w + 1;
            while end < words.len() && joined.len() < token.len() {
                joined.push_str(&words[end]);
                end += 1;
            }
            if joined == *token {
                for spot in &spots[w..end] {
                    let (sheet, line, word) = *spot;
                    sheets[sheet].lines[line].words[word].at = Some((tokens[t].0, tokens[t].1));
                }
                w = end;
                t += 1;
                continue;
            }
        }
        // One word in several tokens, which a differently spaced text layer can give.
        if !token.is_empty() && words[w].starts_with(token.as_str()) {
            let mut joined = token.clone();
            let mut end = t + 1;
            while end < tokens.len() && joined.len() < words[w].len() {
                joined.push_str(&tokens[end].2);
                end += 1;
            }
            if joined == words[w] {
                let (sheet, line, word) = spots[w];
                sheets[sheet].lines[line].words[word].at = Some((tokens[t].0, tokens[t].1));
                w += 1;
                t = end;
                continue;
            }
        }
        // Lost: find the nearest place the two agree again, words passed over first.
        let found = (1..LOOK_AHEAD).find_map(|ahead| {
            if footing(w + ahead, t) {
                Some((w + ahead, t))
            } else if footing(w, t + ahead) {
                Some((w, t + ahead))
            } else {
                None
            }
        });
        match found {
            Some((next_w, next_t)) => (w, t) = (next_w, next_t),
            None => w += 1,
        }
    }
}

/// Lines in reading order, from their boxes alone. Lines that run across a gutter split the page
/// into bands; in a band, columns read left to right.
///
/// Gives indices into `lines`.
pub fn reading_order(lines: &[Rect]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by(|a, b| {
        lines[*a]
            .middle_y()
            .total_cmp(&lines[*b].middle_y())
            .then(lines[*a].x0.total_cmp(&lines[*b].x0))
    });
    let gutters = gutters(lines);
    if gutters.is_empty() {
        return rows_first(lines, order);
    }
    let crosses = |rect: &Rect| {
        gutters
            .iter()
            .any(|gutter| rect.x0 < *gutter && rect.x1 > *gutter)
    };
    let column = |rect: &Rect| gutters.iter().filter(|gutter| rect.x0 >= **gutter).count();

    let mut result = Vec::with_capacity(lines.len());
    let mut band: Vec<usize> = Vec::new();
    let flush = |band: &mut Vec<usize>, result: &mut Vec<usize>| {
        // Stable, so each column stays top to bottom.
        band.sort_by_key(|index| column(&lines[*index]));
        result.extend(rows_first(lines, std::mem::take(band)));
    };
    for index in order {
        if crosses(&lines[index]) {
            flush(&mut band, &mut result);
            result.push(index);
        } else {
            band.push(index);
        }
    }
    flush(&mut band, &mut result);
    result
}

/// Puts boxes on one row left to right, for a page with no columns.
fn rows_first(lines: &[Rect], order: Vec<usize>) -> Vec<usize> {
    let mut result: Vec<usize> = Vec::with_capacity(order.len());
    let mut row: Vec<usize> = Vec::new();
    let flush = |row: &mut Vec<usize>, result: &mut Vec<usize>| {
        row.sort_by(|a, b| lines[*a].x0.total_cmp(&lines[*b].x0));
        result.append(row);
    };
    for index in order {
        let together = row.last().is_some_and(|last| {
            let (a, b) = (&lines[*last], &lines[index]);
            (a.middle_y() - b.middle_y()).abs() < 0.3 * a.height().min(b.height())
                && (a.x1 <= b.x0 + a.height() || b.x1 <= a.x0 + a.height())
        });
        if !together {
            flush(&mut row, &mut result);
        }
        row.push(index);
    }
    flush(&mut row, &mut result);
    result
}

/// Share of a page's width a gutter must clear, at the least.
const GUTTER_SHARE: f32 = 0.012;
/// A column must hold at least this share of the lines.
const COLUMN_SHARE: f32 = 0.2;
/// At most this share of the lines may run across a gutter: titles, not the body.
const CROSSING_SHARE: f32 = 0.2;

/// The x of each gutter between columns of text, if the lines fall into columns.
fn gutters(lines: &[Rect]) -> Vec<f32> {
    if lines.len() < 8 {
        return Vec::new();
    }
    let left = lines.iter().map(|rect| rect.x0).fold(f32::MAX, f32::min);
    let right = lines.iter().map(|rect| rect.x1).fold(f32::MIN, f32::max);
    let width = right - left;
    if width <= 0. {
        return Vec::new();
    }
    // Count the lines over each of a few hundred strips, and look for an empty run. Lines that
    // would fill the whole width, like a title, are left out so they can't close a gutter.
    const STRIPS: usize = 400;
    let mut cover = [0usize; STRIPS];
    let strip = |x: f32| (((x - left) / width * STRIPS as f32) as usize).min(STRIPS - 1);
    let body: Vec<&Rect> = lines
        .iter()
        .filter(|rect| rect.width() < width * 0.7)
        .collect();
    if body.len() * 2 < lines.len() {
        return Vec::new();
    }
    for rect in &body {
        let (from, to) = (strip(rect.x0), strip(rect.x1));
        for count in &mut cover[from.min(to)..=from.max(to)] {
            *count += 1;
        }
    }
    let quiet = (body.len() as f32 * 0.03).ceil() as usize;
    let least = ((STRIPS as f32 * GUTTER_SHARE) as usize).max(2);
    let mut gaps = Vec::new();
    let mut run = None;
    for (index, count) in cover.iter().enumerate() {
        match (*count <= quiet, run) {
            (true, None) => run = Some(index),
            (false, Some(start)) => {
                if index - start >= least && start > 0 {
                    gaps.push(left + width * ((start + index) as f32 / 2.) / STRIPS as f32);
                }
                run = None;
            }
            _ => {}
        }
    }
    // Only columns with real text in them count, and only if few lines cross.
    gaps.retain(|gap| {
        let before = lines.iter().filter(|rect| rect.x1 <= *gap).count() as f32;
        let after = lines.iter().filter(|rect| rect.x0 >= *gap).count() as f32;
        let across = lines.len() as f32 - before - after;
        let total = lines.len() as f32;
        before >= total * COLUMN_SHARE
            && after >= total * COLUMN_SHARE
            && across <= total * CROSSING_SHARE
    });
    gaps
}

/// True when the lines as given jump between columns, so PDFKit's order can't be trusted.
pub fn order_is_wrong(lines: &[Rect]) -> bool {
    let gutters = gutters(lines);
    if gutters.is_empty() {
        return false;
    }
    let column = |rect: &Rect| gutters.iter().filter(|gutter| rect.x0 >= **gutter).count();
    let crosses = |rect: &Rect| {
        gutters
            .iter()
            .any(|gutter| rect.x0 < *gutter && rect.x1 > *gutter)
    };
    let body: Vec<&Rect> = lines.iter().filter(|rect| !crosses(rect)).collect();
    let changes = body
        .windows(2)
        .filter(|pair| column(pair[0]) != column(pair[1]))
        .count();
    // Reading down each column changes column once per gutter per band. Going across, nearly
    // every line does.
    changes * 4 > body.len()
}

/// How wide a character sits in proportion to others, for placing words in a line of OCR.
fn char_share(c: char) -> f32 {
    match c {
        ' ' => 0.55,
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' | '’' | '‘' => 0.45,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '-' | '"' | '“' | '”' => 0.65,
        'm' | 'w' | 'M' | 'W' | '—' => 1.5,
        c if c.is_uppercase() => 1.2,
        c if c.is_ascii() => 1.,
        // Wide scripts: each character takes a full square.
        _ => 1.7,
    }
}

/// Splits a line's box into its words, by the proportional width of their characters. A skewed
/// line is taken along its own slope by the caller; here the box is level.
pub fn split_line(text: &str, rect: Rect) -> Vec<Word> {
    let total: f32 = text.chars().map(char_share).sum();
    if total <= 0. {
        return Vec::new();
    }
    let scale = rect.width() / total;
    let mut words = Vec::new();
    let mut x = rect.x0;
    let mut current = String::new();
    let mut start = x;
    for c in text.chars() {
        let width = char_share(c) * scale;
        if c.is_whitespace() {
            if !current.is_empty() {
                words.push(Word {
                    text: std::mem::take(&mut current),
                    rect: Rect {
                        x0: start,
                        y0: rect.y0,
                        x1: x,
                        y1: rect.y1,
                    },
                    at: None,
                });
            }
            x += width;
            start = x;
        } else {
            current.push(c);
            x += width;
        }
    }
    if !current.is_empty() {
        words.push(Word {
            text: current,
            rect: Rect {
                x0: start,
                y0: rect.y0,
                x1: rect.x1,
                y1: rect.y1,
            },
            at: None,
        });
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titled(title: &str, first: Option<(BlockKind, &str)>) -> Chapter {
        Chapter {
            title: title.to_owned(),
            blocks: first
                .into_iter()
                .map(|(kind, text)| Block {
                    kind,
                    text: text.to_owned(),
                    ..Block::default()
                })
                .chain([Block {
                    kind: BlockKind::Paragraph,
                    text: "Words.".into(),
                    ..Block::default()
                }])
                .collect(),
            depth: 0,
            section: None,
        }
    }

    #[test]
    fn a_title_that_describes_gives_way_to_the_chapters_own_heading() {
        let nav = "a shared culture\n   Unscripted, using @controls. Video sources: mp4, webm";
        let chapter = titled(nav, Some((BlockKind::Heading, "A Shared Culture")));
        assert_eq!(chapter.shown_title(), "A Shared Culture");
        // The stored title and the tokens never move.
        assert_eq!(chapter.title, nav);
        assert_eq!(chapter.reading_blocks().len(), 2);
    }

    #[test]
    fn the_heading_a_long_title_gives_way_to_is_named() {
        let nav = "a shared culture\n   Unscripted, using @controls. Video sources: mp4, webm";
        assert_eq!(
            titled(nav, Some((BlockKind::Heading, "A Shared Culture"))).shown_heading(),
            Some(0)
        );
        // A short title is shown as it is, and a cut one leans on no heading.
        assert_eq!(
            titled("Loomings", Some((BlockKind::Heading, "Loomings"))).shown_heading(),
            None
        );
        let long =
            "what does it mean to be human epubReadingSystem aware scripted video control and more";
        assert_eq!(
            titled(long, Some((BlockKind::Paragraph, "what does"))).shown_heading(),
            None
        );
    }

    #[test]
    fn the_heading_that_leads_may_come_after_the_books_name() {
        let nav = "a shared culture Unscripted, using @controls. Video sources: mp4, webm";
        let mut chapter = titled(nav, Some((BlockKind::Heading, "creative commons")));
        chapter.blocks.insert(
            1,
            Block {
                kind: BlockKind::Heading,
                text: "a shared culture".into(),
                ..Block::default()
            },
        );
        assert_eq!(chapter.shown_title(), "a shared culture");
    }

    #[test]
    fn a_long_title_without_a_heading_to_lean_on_is_cut_where_a_clause_ends() {
        let nav = "what does it mean to be human epubReadingSystem aware scripted video control using click and dblclick, space key";
        assert_eq!(
            titled(nav, None).shown_title(),
            "what does it mean to be human epubReadingSystem aware\u{2026}"
        );
        let sentences = "The long and winding road to the sea. And then it went on for many pages more and more";
        assert_eq!(
            titled(sentences, Some((BlockKind::Paragraph, "x"))).shown_title(),
            "The long and winding road to the sea\u{2026}"
        );
        let clause = "A very long title that holds a clause, and then a very long second part here and there";
        assert_eq!(
            titled(clause, None).shown_title(),
            "A very long title that holds a clause\u{2026}"
        );
    }

    #[test]
    fn a_long_real_title_with_no_heading_to_lean_on_is_kept() {
        let title = "Appendix A: American Society of Indexers Recommended Indexing Agreement";
        assert_eq!(titled(title, None).shown_title(), title);
    }

    #[test]
    fn a_subtitle_is_not_a_description_and_short_titles_are_untouched() {
        let subtitled = "Chapter One: the beginning of a very long story about a whale and the sea and all that is in it";
        let chapter = titled(subtitled, Some((BlockKind::Heading, "Chapter One")));
        assert_ne!(chapter.shown_title(), "Chapter One");
        assert!(chapter.shown_title().chars().count() <= SHOWN_TITLE_MAX + 1);
        assert_eq!(titled("Loomings", None).shown_title(), "Loomings");
        assert_eq!(
            titled("  Chapter 3.\n  The Spouter-Inn ", None).shown_title(),
            "Chapter 3. The Spouter-Inn"
        );
    }

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect { x0, y0, x1, y1 }
    }

    fn sheet(pages: &[&[&str]]) -> Vec<Sheet> {
        pages
            .iter()
            .map(|lines| Sheet {
                width: 600.,
                height: 800.,
                origin: Origin::Layer,
                lines: lines
                    .iter()
                    .enumerate()
                    .map(|(row, line)| Line {
                        words: line
                            .split(' ')
                            .enumerate()
                            .map(|(column, text)| Word {
                                text: text.to_owned(),
                                rect: rect(
                                    column as f32 * 50.,
                                    row as f32 * 14.,
                                    column as f32 * 50. + 40.,
                                    row as f32 * 14. + 12.,
                                ),
                                at: None,
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect()
    }

    fn chapter(title: &str, paragraphs: &[&str]) -> Chapter {
        Chapter {
            title: title.to_owned(),
            blocks: paragraphs
                .iter()
                .map(|text| Block {
                    kind: BlockKind::Paragraph,
                    text: (*text).to_owned(),
                    ..Default::default()
                })
                .collect(),
            depth: 0,
            section: None,
        }
    }

    fn tokens(sheets: &[Sheet]) -> Vec<Option<(u32, u32)>> {
        sheets
            .iter()
            .flat_map(Sheet::words)
            .map(|word| word.at)
            .collect()
    }

    #[test]
    fn every_word_finds_its_token() {
        let mut sheets = sheet(&[&["Call me Ishmael.", "Some years ago"], &["never mind"]]);
        let chapters = [
            chapter("One", &["Call me Ishmael. Some years"]),
            chapter("Two", &["ago never mind"]),
        ];
        align(&chapters, &mut sheets);
        assert_eq!(
            tokens(&sheets),
            [
                Some((0, 0)),
                Some((0, 1)),
                Some((0, 2)),
                Some((0, 3)),
                Some((0, 4)),
                Some((1, 0)),
                Some((1, 1)),
                Some((1, 2)),
            ]
        );
    }

    #[test]
    fn a_running_head_and_folio_have_no_token() {
        let mut sheets = sheet(&[
            &["The Book", "first words here", "12"],
            &["The Book", "go on", "13"],
        ]);
        let chapters = [chapter("One", &["first words here go on"])];
        align(&chapters, &mut sheets);
        let at = tokens(&sheets);
        assert_eq!(at[0], None);
        assert_eq!(at[2], Some((0, 0)));
        assert_eq!(at[5], None, "the folio");
        assert_eq!(at[8], Some((0, 3)));
        assert_eq!(at[10], None);
    }

    #[test]
    fn a_word_joined_across_a_line_end_gets_both_pieces() {
        let mut sheets = sheet(&[&["in the mid-", "dle of it"]]);
        let chapters = [chapter("One", &["in the middle of it"])];
        align(&chapters, &mut sheets);
        assert_eq!(
            tokens(&sheets),
            [
                Some((0, 0)),
                Some((0, 1)),
                Some((0, 2)),
                Some((0, 2)),
                Some((0, 3)),
                Some((0, 4)),
            ]
        );
    }

    #[test]
    fn a_word_joined_across_a_page_gets_both_pieces() {
        let mut sheets = sheet(&[&["the mid-"], &["dle of"]]);
        let chapters = [chapter("One", &["the middle of"])];
        align(&chapters, &mut sheets);
        assert_eq!(sheets[0].lines[0].words[1].at, Some((0, 1)));
        assert_eq!(sheets[1].lines[0].words[0].at, Some((0, 1)));
    }

    #[test]
    fn a_heading_left_to_the_opener_is_not_a_token() {
        let mut sheets = sheet(&[&["Loomings", "Call me"]]);
        let chapters = [Chapter {
            title: "Loomings".to_owned(),
            blocks: vec![
                Block {
                    kind: BlockKind::Heading,
                    text: "Loomings".to_owned(),
                    ..Default::default()
                },
                Block {
                    kind: BlockKind::Paragraph,
                    text: "Call me".to_owned(),
                    ..Default::default()
                },
            ],
            depth: 0,
            section: None,
        }];
        align(&chapters, &mut sheets);
        assert_eq!(tokens(&sheets), [None, Some((0, 0)), Some((0, 1))]);
    }

    #[test]
    fn headings_that_spell_the_title_are_found_by_letters() {
        let with = |title: &str, blocks: &[(BlockKind, &str)]| Chapter {
            title: title.to_owned(),
            blocks: blocks
                .iter()
                .map(|(kind, text)| Block {
                    kind: *kind,
                    text: (*text).to_owned(),
                    ..Default::default()
                })
                .collect(),
            depth: 0,
            section: None,
        };
        let h = BlockKind::Heading;
        let p = BlockKind::Paragraph;
        // Georgia: "Population." under the Contents' "Population".
        let one = with("Population", &[(h, "Population."), (p, "The population")]);
        assert_eq!(one.heading_spelling_title(), 1);
        // The reader's rule is unchanged: the same tokens are counted.
        assert_eq!(one.reading_blocks().len(), 2);
        // Children's Literature: two headings spell the title between them.
        let two = with(
            "194 THE NIGHTINGALE",
            &[
                (h, "194"),
                (h, "THE NIGHTINGALE"),
                (h, "HANS CHRISTIAN ANDERSEN"),
                (p, "In China"),
            ],
        );
        assert_eq!(two.heading_spelling_title(), 2);
        // A heading that only starts the title, or says something else, stays.
        let part = with("194 THE NIGHTINGALE", &[(h, "194"), (p, "In China")]);
        assert_eq!(part.heading_spelling_title(), 0);
        let other = with("Population", &[(h, "Climate"), (p, "Mild")]);
        assert_eq!(other.heading_spelling_title(), 0);
        // A chapter that is only its heading keeps it.
        let bare = with("Notes", &[(h, "Notes")]);
        assert_eq!(bare.heading_spelling_title(), 0);
    }

    #[test]
    fn punctuation_and_case_do_not_lose_the_walk() {
        let mut sheets = sheet(&[&["“Call”, me—Ishmael"]]);
        let chapters = [chapter("One", &["Call, me—ishmael."])];
        align(&chapters, &mut sheets);
        assert_eq!(tokens(&sheets), [Some((0, 0)), Some((0, 1))]);
    }

    #[test]
    fn a_page_of_other_words_is_passed_over() {
        let mut sheets = sheet(&[
            &["start here"],
            &["unrelated front matter words"],
            &["end now"],
        ]);
        let chapters = [chapter("One", &["start here end now"])];
        align(&chapters, &mut sheets);
        assert_eq!(sheets[2].lines[0].words[0].at, Some((0, 2)));
    }

    #[test]
    fn one_sheet_takes_tokens_from_where_its_chapter_has_got_to() {
        let mut sheets = sheet(&[&["more words", "12"]]);
        align_sheet(3, 40, &["more", "words"], &mut sheets[0]);
        assert_eq!(tokens(&sheets), [Some((3, 40)), Some((3, 41)), None]);
    }

    #[test]
    fn the_index_finds_a_token_s_sheet_and_a_sheet_s_chapter() {
        let mut sheets = sheet(&[&["one two"], &["three"], &["four five"]]);
        let chapters = [
            chapter("One", &["one two three"]),
            chapter("Two", &["four five"]),
        ];
        align(&chapters, &mut sheets);
        let index = SheetIndex::of(&sheets, 2, None);
        assert_eq!(index.chapters, [0, 2]);
        assert_eq!(index.page_of(0, 2), Some(1));
        assert_eq!(index.page_of(1, 1), Some(2));
        assert_eq!(index.chapter_of(1), 0);
        assert_eq!(index.chapter_of(2), 1);
    }

    #[test]
    fn a_scan_s_chapters_start_where_the_plan_says() {
        let sheets = vec![Sheet::default(); 45];
        let index = SheetIndex::of(&sheets, 3, Some(&[0, 20, 40]));
        assert_eq!(index.start_of(2), 40);
        assert_eq!(index.chapter_of(39), 1);
        assert_eq!(index.page_of(1, 0), None);
    }

    /// Two columns, four lines each.
    fn columns() -> Vec<Rect> {
        let mut lines = Vec::new();
        for row in 0..12 {
            let y = 100. + row as f32 * 14.;
            lines.push(rect(50., y, 290., y + 12.));
            lines.push(rect(320., y, 560., y + 12.));
        }
        lines
    }

    #[test]
    fn two_columns_read_down_the_left_then_the_right() {
        let order = reading_order(&columns());
        let lefts: Vec<usize> = (0..12).map(|row| row * 2).collect();
        let rights: Vec<usize> = (0..12).map(|row| row * 2 + 1).collect();
        assert_eq!(&order[..12], &lefts[..]);
        assert_eq!(&order[12..], &rights[..]);
    }

    #[test]
    fn a_title_across_both_columns_comes_first() {
        let mut lines = columns();
        lines.push(rect(120., 40., 480., 70.));
        let order = reading_order(&lines);
        assert_eq!(order[0], 24);
        assert_eq!(order[1], 0);
    }

    #[test]
    fn a_page_wide_line_between_bands_keeps_them_apart() {
        let mut lines = columns();
        for line in lines.iter_mut().skip(12) {
            line.y0 += 40.;
            line.y1 += 40.;
        }
        lines.push(rect(50., 190., 560., 202.));
        let order = reading_order(&lines);
        let rule = order.iter().position(|index| *index == 24).unwrap();
        assert_eq!(rule, 12, "after the first band's two columns");
        assert_eq!(order[13], 12, "the second band starts on the left");
    }

    #[test]
    fn one_column_stays_top_to_bottom() {
        let lines: Vec<Rect> = (0..20)
            .map(|row| rect(50., row as f32 * 14., 500., row as f32 * 14. + 12.))
            .collect();
        assert_eq!(reading_order(&lines), (0..20).collect::<Vec<_>>());
        assert!(!order_is_wrong(&lines));
    }

    #[test]
    fn short_lines_on_the_left_are_not_a_column() {
        let lines: Vec<Rect> = (0..20)
            .map(|row| {
                let end = if row % 3 == 0 { 300. } else { 500. };
                rect(50., row as f32 * 14., end, row as f32 * 14. + 12.)
            })
            .collect();
        assert_eq!(reading_order(&lines), (0..20).collect::<Vec<_>>());
    }

    #[test]
    fn pieces_of_a_line_read_left_to_right() {
        let lines = [
            rect(300., 101., 500., 113.),
            rect(50., 100., 280., 112.),
            rect(50., 120., 500., 132.),
        ];
        assert_eq!(reading_order(&lines), [1, 0, 2]);
    }

    #[test]
    fn lines_across_columns_are_a_wrong_order() {
        assert!(order_is_wrong(&columns()));
        let mut right = columns();
        right.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        assert!(!order_is_wrong(&right));
    }

    #[test]
    fn a_line_splits_into_words_by_width() {
        let words = split_line("mill wall", rect(100., 10., 200., 22.));
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "mill");
        assert_eq!(words[0].rect.x0, 100.);
        assert_eq!(words[1].rect.x1, 200.);
        assert!(words[0].rect.x1 < words[1].rect.x0);
        assert_eq!(words[0].rect.y0, 10.);
    }

    #[test]
    fn wide_letters_take_more_room_than_narrow_ones() {
        let words = split_line("illicit MMMWWW", rect(0., 0., 300., 12.));
        assert!(words[0].rect.width() * 2. < words[1].rect.width());
    }

    #[test]
    fn spaces_at_the_ends_make_no_words() {
        let words = split_line("  one  ", rect(0., 0., 100., 12.));
        assert_eq!(words.len(), 1);
        assert!(split_line("   ", rect(0., 0., 100., 12.)).is_empty());
    }
}
