//! Plain text, including Project Gutenberg files.

use std::fs;
use std::path::Path;

use crate::{
    Block, BlockKind, Chapter, Error, Kind, Parsed, clean_stem, collapse, count_words, words_in,
};

/// Text with no chapters is split into parts of about this many words.
const PART_WORDS: usize = 8000;
/// Text with no chapters stays whole up to this size.
const MAX_SINGLE_WORDS: usize = 10_000;
/// A last part smaller than this joins the one before it.
const MIN_PART_WORDS: usize = 2000;
/// Text before the first chapter is kept from this size up.
const MIN_FRONT_WORDS: usize = 50;
/// Longest line that can be a chapter heading.
const MAX_HEADING_CHARS: usize = 80;

pub(crate) fn parse(path: &Path) -> Result<Parsed, Error> {
    let bytes = fs::read(path)?;
    let text = decode(&bytes)?;
    parse_text(&text, clean_stem(path))
}

/// Decodes text as UTF-8, else Windows-1252, and normalises line endings.
pub(crate) fn decode(bytes: &[u8]) -> Result<String, Error> {
    let text = if let Some((encoding, skip)) = encoding_rs::Encoding::for_bom(bytes) {
        encoding
            .decode_without_bom_handling(&bytes[skip..])
            .0
            .into_owned()
    } else if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err(Error::Corrupt("it does not hold text".to_string()));
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => encoding_rs::WINDOWS_1252
                .decode_without_bom_handling(bytes)
                .0
                .into_owned(),
        }
    };
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn no_text() -> Error {
    Error::Unsupported("this file has no text".to_string())
}

pub(crate) fn parse_text(text: &str, fallback_title: String) -> Result<Parsed, Error> {
    let source = strip_gutenberg(text);
    let title = source.title.unwrap_or(fallback_title);
    let chapters = split_chapters(&paragraphs(source.body), &title);
    if chapters.is_empty() {
        return Err(no_text());
    }
    Ok(Parsed {
        kind: Kind::Txt,
        title,
        author: source.author,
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

struct Source<'a> {
    body: &'a str,
    title: Option<String>,
    author: Option<String>,
}

/// Cuts Project Gutenberg's header and licence away and reads the header fields.
fn strip_gutenberg(text: &str) -> Source<'_> {
    let mut start = None;
    let mut end = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let upper = trimmed.to_uppercase();
        if start.is_none() && trimmed.starts_with("***") && upper.contains("START OF") {
            start = Some((offset, offset + line.len(), trimmed.ends_with("***")));
        } else if start.is_some() && is_gutenberg_end(trimmed, &upper) {
            end = Some(offset);
            break;
        }
        offset += line.len();
    }
    let Some((marker, after, closed)) = start else {
        return Source {
            body: text,
            title: None,
            author: None,
        };
    };
    let mut body_start = after;
    if !closed {
        // The marker wrapped onto a second line, so skip to the next blank line.
        body_start = text[after..].find("\n\n").map_or(after, |at| after + at);
    }
    let header = &text[..marker];
    let mut body = &text[body_start..end.unwrap_or(text.len())];
    if let Some(rest) = skip_credit(body) {
        body = rest;
    }
    Source {
        body,
        title: header_field(header, "Title:"),
        author: header_field(header, "Author:"),
    }
}

/// Drops the "Produced by" paragraph that opens many Gutenberg texts.
fn skip_credit(body: &str) -> Option<&str> {
    let text = body.trim_start();
    let credit = [
        "Produced by",
        "E-text prepared by",
        "Transcribed from",
        "This etext was",
    ]
    .iter()
    .any(|start| text.starts_with(start));
    credit.then(|| text.find("\n\n").map_or("", |at| &text[at..]))
}

fn is_gutenberg_end(trimmed: &str, upper: &str) -> bool {
    (trimmed.starts_with("***") && upper.contains("END OF"))
        || upper.starts_with("END OF THE PROJECT GUTENBERG")
        || upper.starts_with("END OF PROJECT GUTENBERG")
}

/// Reads a `Key: value` header line and any indented lines that continue it.
fn header_field(header: &str, key: &str) -> Option<String> {
    let mut lines = header.lines();
    let first = lines
        .by_ref()
        .find_map(|line| line.trim().strip_prefix(key))?;
    let mut value = first.trim().to_string();
    for line in lines {
        if !line.starts_with([' ', '\t']) || line.trim().is_empty() {
            break;
        }
        value.push(' ');
        value.push_str(line.trim());
    }
    let value = collapse(&value);
    (!value.is_empty()).then_some(value)
}

/// Splits text at blank lines. Each paragraph keeps its lines.
fn paragraphs(text: &str) -> Vec<Vec<&str>> {
    let lines: Vec<&str> = text.lines().collect();
    let filled: Vec<&&str> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    let blanks = lines.len() - filled.len();
    let average = filled.iter().map(|l| l.len()).sum::<usize>() / filled.len().max(1);
    // Wrapped text never runs this long, and dialogue keeps the average down.
    let unwrapped = filled.iter().filter(|l| l.chars().count() > 160).count() * 10 >= filled.len();
    if blanks * 50 < filled.len() && (average > 120 || unwrapped) {
        // One long line per paragraph, with no blank lines between them.
        return filled.iter().map(|line| vec![**line]).collect();
    }
    lines
        .split(|line| line.trim().is_empty())
        .filter(|para| !para.is_empty())
        .map(<[&str]>::to_vec)
        .collect()
}

/// What a run of the text turned out to be.
enum Piece {
    Heading(String),
    Text(Block),
}

fn split_chapters(paras: &[Vec<&str>], book_title: &str) -> Vec<Chapter> {
    let pieces = classify(paras);
    let headed = group_headings(&pieces, book_title);
    if headed.len() >= 2 {
        return headed;
    }
    let blocks: Vec<Block> = pieces
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Heading(title) => Block::new(BlockKind::Heading, &title),
            Piece::Text(block) => Some(block),
        })
        .collect();
    split_parts(blocks, book_title)
}

fn classify(paras: &[Vec<&str>]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut index = 0;
    while let Some(lines) = paras.get(index) {
        index += 1;
        let first = lines[0];
        // Several headings in one paragraph are a printed contents list.
        if lines.len() >= 2 && lines.iter().all(|line| is_named_heading(line)) {
            continue;
        }
        if lines.len() == 1 && is_illustration(first) {
            continue;
        }
        if is_named_heading(first) || (lines.len() == 1 && is_roman_heading(first)) {
            let mut title = clean_heading(first);
            let mut rest = &lines[1..];
            if let [subtitle] = rest {
                // Right under its number a name may ask or exclaim; after a gap that's speech.
                if looks_like_subtitle(subtitle.trim_end().trim_end_matches(['?', '!'])) {
                    title = format!("{title}: {}", clean_heading(subtitle));
                    rest = &[];
                }
            } else if rest.is_empty() {
                let next = paras.get(index);
                let after = paras.get(index + 1);
                if let (Some([subtitle]), Some(_)) = (next.map(Vec::as_slice), after) {
                    let sentence = subtitle.trim_end().ends_with('.');
                    if looks_like_subtitle(subtitle) && !sentence && !is_heading_line(subtitle) {
                        title = format!("{title}: {}", clean_heading(subtitle));
                        index += 1;
                    }
                }
            }
            pieces.push(Piece::Heading(title));
            push_text(&mut pieces, rest);
        } else {
            push_text(&mut pieces, lines);
        }
    }
    pieces
}

fn push_text(pieces: &mut Vec<Piece>, lines: &[&str]) {
    // Joined at their breaks, which `Block::new` makes spaces, or nothing inside Chinese.
    if let Some(block) = Block::new(BlockKind::Paragraph, &lines.join("\n")) {
        pieces.push(Piece::Text(block));
    }
}

fn is_illustration(line: &str) -> bool {
    let line = line.trim().to_lowercase();
    line.starts_with("[illustration") && line.ends_with(']')
}

fn is_heading_line(line: &str) -> bool {
    is_named_heading(line) || is_roman_heading(line)
}

fn clean_heading(line: &str) -> String {
    collapse(line)
        .trim_end_matches(['.', ':', '-', '—'])
        .trim()
        .to_string()
}

/// A short line with no sentence ending, usable as the name of a chapter.
fn looks_like_subtitle(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() <= 60
        && line.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit() || "\"'“‘".contains(c))
        && !line.ends_with([',', ';', '?', '!'])
        && (!line.ends_with('.') || line.split_whitespace().count() <= 8)
}

/// Lines like `CHAPTER I`, `Chapter 12`, `Chapter Three: Name`, `BOOK II`, `PART ONE`.
fn is_named_heading(line: &str) -> bool {
    let line = line.trim();
    if line.chars().count() > MAX_HEADING_CHARS {
        return false;
    }
    let mut words = line.split_whitespace();
    let Some(label) = words.next() else {
        return false;
    };
    if !["chapter", "book", "part"]
        .iter()
        .any(|l| label.eq_ignore_ascii_case(l))
    {
        return false;
    }
    let Some(number) = words.next() else {
        return false;
    };
    let bare = number.trim_end_matches(['.', ':', ',', '-', '—']);
    if !is_numeral(bare) {
        return false;
    }
    // Text after the number must read as a name, not as a sentence going on.
    match words.next() {
        None => true,
        Some(next) => {
            bare.len() != number.len()
                || next.starts_with(|c: char| c.is_uppercase() || "-—–:".contains(c))
        }
    }
}

fn is_numeral(word: &str) -> bool {
    !word.is_empty()
        && (word.chars().all(|c| c.is_ascii_digit())
            || roman_value(word).is_some()
            || is_number_word(&word.to_lowercase()))
}

fn is_number_word(word: &str) -> bool {
    const SMALL: &[&str] = &[
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: &[&str] = &[
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    const ORDINALS: &[&str] = &[
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ];
    if SMALL.contains(&word) || TENS.contains(&word) || ORDINALS.contains(&word) {
        return true;
    }
    word.split_once('-')
        .is_some_and(|(tens, unit)| TENS.contains(&tens) && SMALL.contains(&unit))
}

/// Roman numerals alone on a line, up to 200 so words like `MIX` stay words.
fn is_roman_heading(line: &str) -> bool {
    let bare = line.trim().trim_end_matches('.');
    bare.chars().all(|c| c.is_ascii_uppercase()) && roman_value(bare).is_some_and(|v| v <= 200)
}

/// Reads a canonical roman numeral in either case.
fn roman_value(word: &str) -> Option<u32> {
    if word.is_empty() || word.len() > 12 {
        return None;
    }
    let upper = word.to_ascii_uppercase();
    let digit = |c| {
        Some(match c {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            'D' => 500,
            'M' => 1000,
            _ => return None,
        })
    };
    let values: Option<Vec<u32>> = upper.chars().map(digit).collect();
    let values = values?;
    let mut total = 0;
    for (index, &value) in values.iter().enumerate() {
        if values.get(index + 1).is_some_and(|&next| next > value) {
            total -= value as i64;
        } else {
            total += value as i64;
        }
    }
    let total = u32::try_from(total).ok()?;
    (to_roman(total) == upper).then_some(total)
}

fn to_roman(mut value: u32) -> String {
    const PARTS: &[(u32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for &(part, text) in PARTS {
        while value >= part {
            out.push_str(text);
            value -= part;
        }
    }
    out
}

/// Builds chapters at headings. Runs of bare headings are a contents list, or a
/// book heading sitting directly over a chapter heading.
fn group_headings(pieces: &[Piece], book_title: &str) -> Vec<Chapter> {
    let mut front = Vec::new();
    let mut groups: Vec<(String, Vec<Block>)> = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Heading(title) => groups.push((title.clone(), Vec::new())),
            Piece::Text(block) => match groups.last_mut() {
                Some((_, blocks)) => blocks.push(block.clone()),
                None => front.push(block.clone()),
            },
        }
    }

    let mut chapters = Vec::new();
    if count_words(&front) >= MIN_FRONT_WORDS {
        chapters.push(Chapter {
            title: book_title.to_string(),
            blocks: front,
            depth: 0,
            section: None,
        });
    }
    let mut bare: Vec<String> = Vec::new();
    for (title, blocks) in groups {
        if blocks.is_empty() {
            bare.push(title);
            continue;
        }
        let over = if bare.len() == 1 { bare.pop() } else { None };
        bare.clear();
        let mut all: Vec<Block> = over
            .iter()
            .chain([&title])
            .filter_map(|t| Block::new(BlockKind::Heading, t))
            .collect();
        all.extend(blocks);
        let title = match over {
            Some(over) => format!("{over}, {title}"),
            None => title,
        };
        chapters.push(Chapter {
            title,
            blocks: all,
            depth: 0,
            section: None,
        });
    }
    chapters
}

/// Keeps short text whole and cuts long text into parts at paragraph ends.
fn split_parts(blocks: Vec<Block>, book_title: &str) -> Vec<Chapter> {
    if blocks.is_empty() {
        return Vec::new();
    }
    if count_words(&blocks) <= MAX_SINGLE_WORDS {
        return vec![Chapter {
            title: book_title.to_string(),
            blocks,
            depth: 0,
            section: None,
        }];
    }
    let mut parts: Vec<Vec<Block>> = vec![Vec::new()];
    let mut words = 0;
    for block in blocks {
        if words >= PART_WORDS {
            parts.push(Vec::new());
            words = 0;
        }
        words += words_in(&block.text);
        if let Some(part) = parts.last_mut() {
            part.push(block);
        }
    }
    if parts.len() > 1
        && words < MIN_PART_WORDS
        && let Some(last) = parts.pop()
        && let Some(part) = parts.last_mut()
    {
        part.extend(last);
    }
    parts
        .into_iter()
        .enumerate()
        .map(|(index, blocks)| Chapter {
            title: format!("Part {}", index + 1),
            blocks,
            depth: 0,
            section: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(text: &str) -> Parsed {
        parse_text(text, "Fallback".to_string()).expect("parse")
    }

    fn titles(book: &Parsed) -> Vec<&str> {
        book.chapters.iter().map(|c| c.title.as_str()).collect()
    }

    #[test]
    fn a_chapter_name_under_its_number_may_be_a_question() {
        let prose = "Words enough to stand as a chapter of the book. ".repeat(8);
        let found = book(&format!(
            "CHAPTER I.\nWho Stole the Tarts?\n\n{prose}\n\nCHAPTER II.\n\nWho did?\n\n{prose}"
        ));
        let titles: Vec<_> = found.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["CHAPTER I: Who Stole the Tarts?", "CHAPTER II"]);
    }

    #[test]
    fn a_line_a_paragraph_is_seen_through_short_speech() {
        let long =
            "A long paragraph that runs on well past where any wrapped line would end. ".repeat(3);
        let talk = "\"Yes.\"\n\"No.\"\n\"Then go.\"\n".repeat(2);
        let found = book(&format!("{long}\n{talk}{long}"));
        assert_eq!(found.chapters[0].blocks.len(), 8);
        // Wrapped lines stay one paragraph.
        assert_eq!(
            book(&"a wrapped line of text\n".repeat(9)).chapters[0]
                .blocks
                .len(),
            1
        );
    }

    #[test]
    fn a_hard_wrap_inside_chinese_joins_touching() {
        let parsed = book("我家的猫\n是一只白猫。\n\nOne line\nwrapped here.\n");
        let texts: Vec<&str> = parsed.chapters[0]
            .blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect();
        assert_eq!(texts, ["我家的猫是一只白猫。", "One line wrapped here."]);
    }

    #[test]
    fn decodes_utf8_latin1_bom_and_crlf() {
        assert_eq!(decode(b"caf\xc3\xa9\r\nx\ry").expect("utf8"), "café\nx\ny");
        assert_eq!(decode(b"caf\xe9 \x93q\x94").expect("latin"), "café “q”");
        assert_eq!(decode(b"\xef\xbb\xbfhi").expect("bom"), "hi");
        assert_eq!(decode(b"\xff\xfeh\0i\0").expect("utf16"), "hi");
        assert!(matches!(decode(b"a\0b"), Err(Error::Corrupt(_))));
    }

    #[test]
    fn hard_wrapped_lines_rejoin() {
        let parsed = book("A first line\nwrapped here.\n\n\nA second\nparagraph.\n");
        assert_eq!(parsed.title, "Fallback");
        assert_eq!(titles(&parsed), ["Fallback"]);
        let blocks = &parsed.chapters[0].blocks;
        assert_eq!(blocks[0].text, "A first line wrapped here.");
        assert_eq!(blocks[1].text, "A second paragraph.");
        assert_eq!(parsed.words(), 8);
    }

    #[test]
    fn empty_text_is_refused() {
        assert!(matches!(
            parse_text(" \n\n ", "x".to_string()),
            Err(Error::Unsupported(_))
        ));
    }

    const GUTENBERG: &str = "The Project Gutenberg eBook of Sample\n\n\
Title: Sample Book:
       A Long Subtitle
Author: Jane Doe

Release date: 1 January 2000

*** START OF THE PROJECT GUTENBERG EBOOK SAMPLE ***

Produced by someone

CONTENTS

 CHAPTER I. One
 CHAPTER II. Two

CHAPTER I.
The Beginning

It was the
first day.

[Illustration]

CHAPTER II.

The Middle

It was the second.

*** END OF THE PROJECT GUTENBERG EBOOK SAMPLE ***

The licence goes here.
";

    #[test]
    fn gutenberg_boilerplate_is_stripped() {
        let parsed = book(GUTENBERG);
        assert_eq!(parsed.title, "Sample Book: A Long Subtitle");
        assert_eq!(parsed.author.as_deref(), Some("Jane Doe"));
        assert_eq!(
            titles(&parsed),
            ["CHAPTER I: The Beginning", "CHAPTER II: The Middle"]
        );
        let text: Vec<&str> = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(text, ["CHAPTER I: The Beginning", "It was the first day."]);
        assert_eq!(parsed.chapters[0].blocks[0].kind, BlockKind::Heading);
        let all: String = parsed
            .chapters
            .iter()
            .flat_map(|c| &c.blocks)
            .map(|b| b.text.clone())
            .collect();
        assert!(!all.contains("licence"));
    }

    #[test]
    fn chapter_heading_shapes() {
        for line in [
            "CHAPTER I",
            "Chapter 12",
            "Chapter Three: Name",
            "BOOK II",
            "PART ONE",
            "Chapter XIV.",
            "Chapter Twenty-One",
            "CHAPTER 3. THE END",
        ] {
            assert!(is_named_heading(line), "{line}");
        }
        assert!(!is_named_heading("Part the"));
        assert!(!is_named_heading("Part of the reason was the rain"));
        assert!(!is_named_heading("Book one of them to read"));
        assert!(!is_named_heading("Chapter"));
        for line in ["XIV", "I.", "CC"] {
            assert!(is_roman_heading(line), "{line}");
        }
        for line in ["MIX", "IIII", "iv", "CIVIL", "", "D"] {
            assert!(!is_roman_heading(line), "{line}");
        }
    }

    #[test]
    fn roman_lines_split_only_when_alone() {
        let parsed = book("I\n\nOne here.\n\nII.\n\nTwo here.\n\nI\nsaid so.\n");
        assert_eq!(titles(&parsed), ["I", "II"]);
        assert_eq!(parsed.chapters[1].blocks.len(), 3);
    }

    #[test]
    fn a_single_heading_means_one_chapter() {
        let parsed = book("Chapter 1\n\nSome words.\n\nMore words.");
        assert_eq!(titles(&parsed), ["Fallback"]);
        assert_eq!(parsed.chapters[0].blocks.len(), 3);
    }

    #[test]
    fn book_over_chapter_headings_merge_and_contents_runs_vanish() {
        let parsed = book(
            "CHAPTER I\n\nCHAPTER II\n\nCHAPTER III\n\nBOOK I\n\nCHAPTER I\n\nText one.\n\n\
             CHAPTER II\n\nText two.\n\nCHAPTER III",
        );
        // The first run ends at the real opening, so only BOOK I + CHAPTER I remain.
        assert_eq!(titles(&parsed), ["CHAPTER I", "CHAPTER II"]);
        let parsed = book("BOOK I\n\nCHAPTER I\n\nText one.\n\nCHAPTER II\n\nText two.");
        assert_eq!(titles(&parsed), ["BOOK I, CHAPTER I", "CHAPTER II"]);
    }

    #[test]
    fn long_text_splits_into_parts() {
        let paragraph = "word ".repeat(100);
        let text = vec![paragraph.as_str(); 200].join("\n\n");
        let parsed = book(&text);
        assert_eq!(titles(&parsed), ["Part 1", "Part 2", "Part 3"]);
        assert_eq!(parsed.words(), 20_000);
        assert!(parsed.chapters.iter().all(|c| c.words() >= MIN_PART_WORDS));
    }

    #[test]
    fn one_line_paragraphs_with_no_blanks() {
        let line = "word ".repeat(40);
        let text = format!("{line}\n{line}\n{line}\n");
        assert_eq!(book(&text).chapters[0].blocks.len(), 3);
    }
}
