//! An old Mobipocket book (MOBI 6, `.mobi`, `.azw`, `.prc`): one stream of HTML with byte
//! positions for links (`filepos`), pictures by record (`recindex`) and `<mbp:pagebreak/>`
//! between chapters. Laid out as documents split at the page breaks, anchors at every place
//! something points.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::indx;
use super::markup::{self, attribute, find, outside_tag, replace_attribute, tag_end, tag_name};
use super::pack::{self, Book, Point};
use super::pdb::{Header, NONE, Pdb};

/// What the stream holds that a document must answer: a place something points to, or a break
/// between pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    /// Ordered before an anchor at the same place, so the anchor opens the next page.
    Break(usize, usize),
    Anchor(usize),
}

impl Event {
    fn at(self) -> usize {
        match self {
            Event::Break(at, _) | Event::Anchor(at) => at,
        }
    }
}

pub(crate) fn book(pdb: &Pdb<'_>, header: &Header, raw: &[u8], resources: usize) -> Book {
    let mut targets: BTreeSet<usize> = BTreeSet::new();
    let mut at = 0;
    while let Some(found) = find(raw, b"filepos=", at) {
        let digits: String = raw[found + 8..]
            .iter()
            .skip_while(|c| **c == b'"' || **c == b'\'')
            .take_while(|c| c.is_ascii_digit())
            .map(|&c| c as char)
            .collect();
        if let Ok(position) = digits.parse::<usize>() {
            targets.insert(position);
        }
        at = found + 8;
    }

    // Contents: the book's NCX, else its headings.
    let mut toc: Vec<(String, usize, u8)> = Vec::new();
    if header.ncx_index != NONE {
        let index = indx::read(pdb, header.ncx_index as usize);
        for (entry, depth) in super::toc_order(&index) {
            let (Some(position), Some(label)) = (entry.tag(1, 0), entry.tag(3, 0)) else {
                continue;
            };
            let title = super::label(&index, header, label);
            if !title.is_empty() {
                toc.push((title, position as usize, depth));
            }
        }
    }

    let mut breaks = Vec::new();
    let mut at = 0;
    while let Some(found) = find(raw, b"<mbp:pagebreak", at) {
        let end = tag_end(raw, found);
        breaks.push((found, end));
        at = end;
    }
    if toc.is_empty() && breaks.len() < 2 {
        toc = headings(header, raw);
    }
    for (_, position, _) in &toc {
        targets.insert(*position);
    }

    let mut events: Vec<Event> = breaks
        .iter()
        .map(|&(start, end)| Event::Break(start, end))
        .collect();
    let mut moved: HashMap<usize, usize> = HashMap::new();
    if let Some(at) = guide_toc(raw) {
        targets.insert(at);
    }
    for &target in &targets {
        if target > raw.len() {
            continue;
        }
        let place = outside_tag(raw, target);
        moved.insert(target, place);
        events.push(Event::Anchor(target));
    }
    events.sort_by_key(|event| {
        let place = match *event {
            Event::Anchor(target) => moved[&target],
            Event::Break(start, _) => start,
        };
        (place, matches!(event, Event::Anchor(_)), event.at())
    });

    // Split into pages, anchors placed.
    let mut pages: Vec<Vec<u8>> = vec![Vec::new()];
    let mut anchor_page: HashMap<usize, usize> = HashMap::new();
    let mut done = 0;
    for event in events {
        match event {
            Event::Break(start, end) => {
                if start >= done {
                    pages
                        .last_mut()
                        .unwrap()
                        .extend_from_slice(&raw[done..start]);
                    done = end;
                    pages.push(Vec::new());
                }
            }
            Event::Anchor(target) => {
                let place = moved[&target].max(done);
                pages
                    .last_mut()
                    .unwrap()
                    .extend_from_slice(&raw[done..place]);
                done = place;
                pages
                    .last_mut()
                    .unwrap()
                    .extend_from_slice(format!("<a id=\"filepos{target}\"></a>").as_bytes());
                anchor_page.insert(target, pages.len() - 1);
            }
        }
    }
    pages
        .last_mut()
        .unwrap()
        .extend_from_slice(&raw[done.min(raw.len())..]);

    let name = |page: usize| format!("part{page:04}.xhtml");
    let mut book = Book::default();
    let mut used_images: HashSet<usize> = HashSet::new();
    let mut image_names: HashMap<usize, Option<String>> = HashMap::new();
    let mut image_name = |n: usize| -> Option<String> {
        image_names
            .entry(n)
            .or_insert_with(|| {
                let bytes = pdb.record(resources + n.checked_sub(1)?);
                let (_, extension) = pack::image_type(bytes)?;
                Some(format!("image{n:05}.{extension}"))
            })
            .clone()
    };
    let title = super::title(pdb, header);
    let kept: Vec<(usize, Vec<u8>)> = pages.into_iter().enumerate().collect();
    for (page, bytes) in kept {
        let body = rewrite(&bytes, page, &anchor_page, &name, &mut |n| {
            let found = image_name(n);
            if found.is_some() {
                used_images.insert(n);
            }
            found
        });
        let text = header.decode(&headings_from_fonts(&body));
        // A page with nothing in it (a break right after a break) still holds its anchors.
        book.documents
            .push((name(page), pack::page(&title, &[], &text)));
    }
    let mut images: Vec<usize> = used_images.into_iter().collect();
    images.sort();
    for n in images {
        if let Some(name) = image_name(n) {
            book.files
                .push((name, pdb.record(resources + n - 1).to_vec()));
        }
    }
    book.toc = toc
        .into_iter()
        .filter_map(|(title, position, depth)| {
            let page = anchor_page.get(&position)?;
            Some(Point {
                title,
                href: format!("{}#filepos{position}", name(*page)),
                depth,
            })
        })
        .collect();
    // The Contents page a converter wrote (the guide's `toc`), when Contents doesn't list it
    // and it's links: Luce has its own, and the EPUB it came from didn't have it.
    if let Some(page) = guide_toc(raw).and_then(|at| anchor_page.get(&at))
        && let Some((name, markup)) = book.documents.get(*page)
        && !book.listed(name)
        && markup::link_share(markup) >= 0.7
        && book.documents.len() > 1
    {
        book.documents.remove(*page);
    }
    book.merge_unlisted();
    book
}

/// Where the head's guide says the book's own Contents page is.
fn guide_toc(raw: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(found) = find(raw, b"<reference", at) {
        let end = tag_end(raw, found);
        let tag = &raw[found..end];
        at = end;
        if attribute(tag, "type").is_some_and(|(_, _, kind)| kind.eq_ignore_ascii_case("toc")) {
            return attribute(tag, "filepos")
                .and_then(|(_, _, v)| v.trim_matches(['"', '\'']).parse().ok());
        }
    }
    None
}

/// Contents from the headings, when the book has no NCX and no page breaks: the highest level
/// used more than once.
fn headings(header: &Header, raw: &[u8]) -> Vec<(String, usize, u8)> {
    let mut found: Vec<(u8, usize, usize)> = Vec::new();
    let mut at = 0;
    while let Some(start) = find(raw, b"<h", at) {
        at = start + 2;
        let Some(&level) = raw.get(start + 2) else {
            break;
        };
        if !(b'1'..=b'3').contains(&level)
            || !raw
                .get(start + 3)
                .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
        {
            continue;
        }
        let open_end = tag_end(raw, start);
        let close = [b'<', b'/', b'h', level];
        let Some(end) = find(raw, &close, open_end) else {
            continue;
        };
        found.push((level - b'0', start, end));
        at = end;
    }
    let Some(level) = (1..=3).find(|l| found.iter().filter(|(f, _, _)| f == l).count() >= 2) else {
        return Vec::new();
    };
    found
        .into_iter()
        .filter(|(l, _, _)| *l == level)
        .filter_map(|(_, start, end)| {
            let text = markup::plain(&header.decode(&raw[start..end]));
            (!text.is_empty() && text.chars().count() <= 200).then_some((text, start, 0))
        })
        .collect()
}

/// The words a line may hold and still be a heading set in a large font.
const HEADING_WORDS: usize = 25;

/// Old Mobipocket books (Calibre's among them) set headings as a paragraph in a large `font`
/// (`<p><font size="7">CHAPTER I.</font></p>`): such a paragraph, short, every word of it in a
/// font of size 5 or more (or `+2` and up), becomes a heading, so it reads as the EPUB's does
/// and the chapter's opener takes it.
fn headings_from_fonts(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(open) = find(bytes, b"<p", i) {
        let after = bytes.get(open + 2).copied().unwrap_or(b'>');
        if !(after == b'>' || after.is_ascii_whitespace()) {
            out.extend_from_slice(&bytes[i..open + 2]);
            i = open + 2;
            continue;
        }
        out.extend_from_slice(&bytes[i..open]);
        let start_end = tag_end(bytes, open);
        let close = find(bytes, b"</p", start_end);
        let next_open = find(bytes, b"<p", start_end).filter(|&n| {
            bytes
                .get(n + 2)
                .is_some_and(|c| *c == b'>' || c.is_ascii_whitespace())
        });
        let Some(close) = close.filter(|&c| next_open.is_none_or(|n| c < n)) else {
            out.extend_from_slice(&bytes[open..start_end]);
            i = start_end;
            continue;
        };
        let inner = &bytes[start_end..close];
        let close_end = tag_end(bytes, close);
        if in_large_font(inner) {
            out.extend_from_slice(b"<h2");
            out.extend_from_slice(&bytes[open + 2..start_end]);
            out.extend_from_slice(inner);
            out.extend_from_slice(b"</h2>");
        } else {
            out.extend_from_slice(&bytes[open..close_end]);
        }
        i = close_end;
    }
    out.extend_from_slice(&bytes[i..]);
    out
}

/// Whether markup has words, few of them, and all inside a large `font`.
fn in_large_font(inner: &[u8]) -> bool {
    let mut stack: Vec<bool> = Vec::new();
    let mut words = 0;
    let mut in_word = false;
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == b'<' {
            let end = tag_end(inner, i);
            let tag = &inner[i..end];
            if tag_name(tag) == "font" {
                if markup::is_closing(tag) {
                    stack.pop();
                } else {
                    let size = attribute(tag, "size")
                        .map(|(_, _, v)| v)
                        .unwrap_or_default();
                    let size = size.trim();
                    let large = match size.strip_prefix('+') {
                        Some(up) => up.parse::<u32>().is_ok_and(|n| n >= 2),
                        None => size.parse::<u32>().is_ok_and(|n| n >= 5),
                    };
                    let inherited = stack.last().copied().unwrap_or(false);
                    stack.push(large || (inherited && !size.starts_with('-') && size.is_empty()));
                }
            } else if matches!(
                tag_name(tag).as_str(),
                "img" | "table" | "div" | "blockquote"
            ) {
                return false;
            }
            in_word = false;
            i = end;
            continue;
        }
        let c = inner[i];
        if c.is_ascii_whitespace() {
            in_word = false;
        } else {
            if !stack.last().copied().unwrap_or(false) {
                return false;
            }
            if !in_word {
                words += 1;
                in_word = true;
            }
        }
        i += 1;
    }
    words > 0 && words <= HEADING_WORDS
}

/// A page's markup with Mobipocket's own made ordinary: links to places, pictures by file,
/// its `mbp:` tags and the head's guide gone.
fn rewrite(
    bytes: &[u8],
    page: usize,
    anchor_page: &HashMap<usize, usize>,
    name: &dyn Fn(usize) -> String,
    image: &mut dyn FnMut(usize) -> Option<String>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let next = bytes[i..]
                .iter()
                .position(|&c| c == b'<')
                .map_or(bytes.len(), |p| i + p);
            out.extend_from_slice(&bytes[i..next]);
            i = next;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find(bytes, b"-->", i + 4).map_or(bytes.len(), |end| end + 3);
            continue;
        }
        let end = tag_end(bytes, i);
        let tag = &bytes[i..end];
        let tag_name = tag_name(tag);
        i = end;
        match tag_name.as_str() {
            _ if tag_name.starts_with("mbp:") => {}
            "html" | "body" | "?xml" | "!doctype" => {}
            "head" | "guide" if !markup::is_closing(tag) => {
                let close = format!("</{tag_name}");
                i = find(bytes, close.as_bytes(), i).map_or(i, |at| tag_end(bytes, at));
            }
            "head" | "guide" => {}
            "a" if attribute(tag, "filepos").is_some() => {
                let (_, _, value) = attribute(tag, "filepos").unwrap_or_default();
                let position: usize = value
                    .trim_matches(|c| c == '"' || c == '\'')
                    .parse()
                    .unwrap_or(usize::MAX);
                let href = match anchor_page.get(&position) {
                    Some(&p) if p == page => format!("href=\"#filepos{position}\""),
                    Some(&p) => format!("href=\"{}#filepos{position}\"", name(p)),
                    None => String::new(),
                };
                out.extend(replace_attribute(tag, "filepos", &href));
            }
            "img" => {
                let index = ["recindex", "hirecindex", "lorecindex"]
                    .iter()
                    .find_map(|key| {
                        attribute(tag, key).and_then(|(_, _, v)| v.trim().parse::<usize>().ok())
                    });
                match index.and_then(&mut *image) {
                    Some(file) => {
                        let mut rewritten = tag.to_vec();
                        for key in ["src", "hirecindex", "lorecindex"] {
                            rewritten = replace_attribute(&rewritten, key, "");
                        }
                        out.extend(replace_attribute(
                            &rewritten,
                            "recindex",
                            &format!("src=\"{file}\""),
                        ));
                    }
                    // A picture the book doesn't have: dropped, as a broken one would show
                    // nothing.
                    None => {}
                }
            }
            _ => out.extend_from_slice(tag),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paragraph_in_a_large_font_is_a_heading() {
        let page = b"<p align=\"center\"><font size=\"7\">CHAPTER I.</font><br/><font size=7> Down</font></p><p>Alice <font size=7>was</font> tired.</p>";
        let out = String::from_utf8(headings_from_fonts(page)).unwrap();
        assert!(
            out.starts_with("<h2 align=\"center\"><font size=\"7\">CHAPTER I."),
            "{out}"
        );
        assert!(out.contains("Down</font></h2><p>Alice"), "{out}");
        assert!(in_large_font(b"<font size=\"+3\"><b>Part One</b></font>"));
        assert!(!in_large_font(b"<font size=\"3\">Part</font>"));
        assert!(!in_large_font(b""));
    }
}
