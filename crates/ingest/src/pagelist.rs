//! Print page numbers (`page-list`): EPUB 3 `<nav epub:type="page-list">` and EPUB 2 NCX
//! `<pageList>`, laid onto the reader's tokens. Kept apart from the text in `pagelist.json`, so
//! `text.json` and every token are untouched.

use std::collections::HashMap;

use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};

use crate::{Chapter, collapse, words};

/// The shape of `pagelist.json`. Raised only if what's there changes meaning.
pub const PAGELIST_VERSION: u32 = 1;

/// A book's print page numbers, laid onto its tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageList {
    pub version: u32,
    /// In reading order: each print page label and the `(chapter, token)` where it begins.
    pub pages: Vec<PrintPage>,
    /// Each chapter's words (`Chapter::words`) in the text the page list was laid on: a text that
    /// doesn't match doesn't use it.
    #[serde(default)]
    pub words: Vec<u32>,
}

/// One print page marker in the book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintPage {
    pub label: String,
    pub chapter: u32,
    /// Token index in the chapter's `reading_blocks`.
    pub token: u32,
}

impl PageList {
    /// Whether this page list was laid on `chapters`.
    pub fn fits(&self, chapters: &[Chapter]) -> bool {
        self.words.len() == chapters.len()
            && chapters
                .iter()
                .zip(&self.words)
                .all(|(chapter, words)| chapter.words() as u32 == *words)
    }

    /// The print page active at `(chapter, token)`: the last marker at or before that place.
    pub fn page_at(&self, chapter: usize, token: usize) -> Option<&str> {
        let key = (chapter as u32, token as u32);
        let after = self
            .pages
            .partition_point(|page| (page.chapter, page.token) <= key);
        after
            .checked_sub(1)
            .and_then(|index| self.pages.get(index))
            .map(|page| page.label.as_str())
    }

    /// The print page(s) covered by a leaf spanning `first..=last` in `chapter`: `"p. 194"` for
    /// one page, `"p. 194–195"` when a break falls inside the leaf, or `None` before the first
    /// print page.
    pub fn leaf_label(&self, chapter: usize, first: usize, last: usize) -> Option<String> {
        let start = self.page_at(chapter, first);
        let end = self.page_at(chapter, last.max(first));
        match (start, end) {
            (Some(a), Some(b)) if a == b => Some(format!("p. {a}")),
            (Some(a), Some(b)) => Some(format!("p. {a}\u{2013}{b}")),
            (None, Some(b)) => Some(format!("p. {b}")),
            (Some(a), None) => Some(format!("p. {a}")),
            (None, None) => None,
        }
    }

    /// Finds a print page matching `query` (case-insensitive; strips an optional `"p."` / `"p "`
    /// / `"page "` prefix).
    pub fn find_label(&self, query: &str) -> Option<&PrintPage> {
        let needle = strip_page_prefix(query);
        if needle.is_empty() {
            return None;
        }
        self.pages
            .iter()
            .find(|page| page.label.eq_ignore_ascii_case(needle))
    }
}

fn strip_page_prefix(query: &str) -> &str {
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["page ", "pp. ", "pp.", "p. ", "p.", "p "] {
        if lower.starts_with(prefix) {
            return trimmed[prefix.len()..].trim();
        }
    }
    trimmed
}

/// Where a raw page-list entry points before assembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RawTarget {
    /// Normal fragment or document path: `path#id` or `path`.
    Href(String),
    /// EPUB CFI targeting a spine document, optional element id assertions (outer to inner),
    /// optional character offset, and optional `(before, after)` text assertion.
    Cfi {
        doc_path: String,
        ids: Vec<String>,
        char_offset: Option<usize>,
        text_assertion: Option<(String, String)>,
    },
}

/// One entry read from `<nav epub:type="page-list">` or NCX `<pageList>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawPage {
    pub label: String,
    pub target: RawTarget,
}

/// Parses an EPUB 3 navigation document's `<nav epub:type="page-list">`.
pub(crate) fn parse_nav_pagelist(
    document: &Document<'_>,
    resolve: &dyn Fn(&str) -> RawTarget,
) -> Vec<RawPage> {
    let nav = document
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "nav")
        .find(|n| {
            n.attributes()
                .find(|a| a.name() == "type")
                .is_some_and(|a| a.value().split_whitespace().any(|t| t == "page-list"))
                || n.attribute("role") == Some("doc-pagelist")
        });
    let Some(nav) = nav else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for link in nav
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "a")
    {
        let Some(href) = link
            .attribute("href")
            .map(str::trim)
            .filter(|h| !h.is_empty())
        else {
            continue;
        };
        let label = node_text(link);
        if label.is_empty() {
            continue;
        }
        out.push(RawPage {
            label,
            target: resolve(href),
        });
    }
    out
}

/// Parses an EPUB 2 NCX `<pageList>`.
pub(crate) fn parse_ncx_pagelist(
    document: &Document<'_>,
    resolve: &dyn Fn(&str) -> RawTarget,
) -> Vec<RawPage> {
    let Some(list) = document
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "pageList")
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for target in list
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "pageTarget")
    {
        let label = target
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "navLabel")
            .map(node_text)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                target
                    .attribute("value")
                    .map(collapse)
                    .filter(|s| !s.is_empty())
            });
        let href = target
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "content")
            .and_then(|n| n.attribute("src"))
            .map(str::trim)
            .filter(|h| !h.is_empty());
        if let (Some(label), Some(href)) = (label, href) {
            out.push(RawPage {
                label,
                target: resolve(href),
            });
        }
    }
    out
}

/// Parses an intra-publication EPUB CFI fragment (`epubcfi(/6/4[ct]!/4/2[d10e42]/.../1:1552[a,b])`).
/// `spine_item` maps `(optional_itemref_id, 0_based_spine_index)` to the document's entry path.
pub(crate) fn parse_cfi(
    fragment: &str,
    spine_item: &dyn Fn(Option<&str>, Option<usize>) -> Option<String>,
) -> Option<RawTarget> {
    let inner = fragment
        .strip_prefix("epubcfi(")
        .and_then(|s| s.strip_suffix(')'))?;
    let (spine_part, doc_part) = inner.split_once('!')?;
    // Spine path: e.g. `/6/4[ct]` — the last step after `/6` names the `<itemref>`.
    let spine_steps = parse_steps(spine_part);
    let last_spine = spine_steps.last()?;
    let spine_index = (last_spine.0 >= 2 && last_spine.0 % 2 == 0).then(|| (last_spine.0 / 2) - 1);
    let doc_path = spine_item(last_spine.1.as_deref(), spine_index)?;

    // Content document path: element steps before any `:offset`, plus optional `:offset[before,after]`.
    let (path_part, offset_part) = match doc_part.split_once(':') {
        Some((before, after)) => (before, Some(after)),
        None => (doc_part, None),
    };
    let ids: Vec<String> = parse_steps(path_part)
        .into_iter()
        .filter_map(|(num, id)| (num % 2 == 0).then_some(id).flatten())
        .collect();
    let (char_offset, text_assertion) = match offset_part {
        Some(rest) => parse_offset(rest),
        None => (None, None),
    };
    Some(RawTarget::Cfi {
        doc_path,
        ids,
        char_offset,
        text_assertion,
    })
}

/// Splits `/6/4[ct]` into `[(6, None), (4, Some("ct"))]`.
fn parse_steps(path: &str) -> Vec<(usize, Option<String>)> {
    let mut out = Vec::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        let (num_str, bracket) = match segment.split_once('[') {
            Some((n, rest)) => (n, rest.strip_suffix(']').map(unescape_cfi)),
            None => (segment, None),
        };
        if let Ok(num) = num_str.parse::<usize>() {
            out.push((num, bracket.filter(|s| !s.is_empty())));
        }
    }
    out
}

/// Parses `1552[Bryan,and]` or `35` into `(Some(1552), Some(("Bryan", "and")))`.
fn parse_offset(rest: &str) -> (Option<usize>, Option<(String, String)>) {
    let (num_str, assertion) = match rest.split_once('[') {
        Some((n, tail)) => (n, tail.strip_suffix(']')),
        None => (rest, None),
    };
    let offset = num_str.parse::<usize>().ok();
    let text = assertion.and_then(|raw| {
        // Strip any trailing parameters (`;s=b`).
        let core = raw.split(';').next().unwrap_or(raw);
        let (before, after) = match core.split_once(',') {
            Some((a, b)) => (unescape_cfi(a), unescape_cfi(b)),
            None => (unescape_cfi(core), String::new()),
        };
        (!before.is_empty() || !after.is_empty()).then_some((before, after))
    });
    (offset, text)
}

fn unescape_cfi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '^'
            && let Some(next) = chars.next()
        {
            out.push(next);
        } else {
            out.push(c);
        }
    }
    out
}

fn node_text(node: Node<'_, '_>) -> String {
    let text: String = node
        .descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    collapse(&text)
}

#[derive(Clone, Copy)]
struct Landing {
    chapter: usize,
    block: usize,
    byte: Option<usize>,
}

/// Lays raw page-list entries onto the assembled chapters' tokens. Call before `resolve_links`
/// clears `block.ids` and `block.spans`. Returns `None` when no entries land.
pub(crate) fn place(chapters: &[Chapter], raw: &[RawPage]) -> Option<PageList> {
    if raw.is_empty() {
        return None;
    }
    let mut at: HashMap<&str, Landing> = HashMap::new();
    // Exact mid-block offsets from `spans` take precedence over block-level `ids`.
    for (chapter, found) in chapters.iter().enumerate() {
        for (block, found) in found.blocks.iter().enumerate() {
            for span in &found.spans {
                at.entry(span.id.as_str()).or_insert(Landing {
                    chapter,
                    block,
                    byte: Some(span.start as usize),
                });
            }
        }
    }
    for (chapter, found) in chapters.iter().enumerate() {
        for (block, found) in found.blocks.iter().enumerate() {
            for id in &found.ids {
                at.entry(id.as_str()).or_insert(Landing {
                    chapter,
                    block,
                    byte: None,
                });
            }
        }
    }

    // Precompute token starts for each block in each chapter's `reading_blocks`.
    let token_starts: Vec<(usize, Vec<usize>)> = chapters
        .iter()
        .map(|chapter| {
            let skipped = chapter.blocks.len() - chapter.reading_blocks().len();
            let mut starts = vec![0usize; chapter.blocks.len()];
            let mut count = 0usize;
            for (index, block) in chapter.blocks.iter().enumerate() {
                starts[index] = count;
                if index >= skipped {
                    count += words::count(&block.text);
                }
            }
            (skipped, starts)
        })
        .collect();

    let mut pages: Vec<(usize, PrintPage)> = Vec::new();
    for (order, entry) in raw.iter().enumerate() {
        let resolved = match &entry.target {
            RawTarget::Href(href) => {
                let whole = href.split('#').next().unwrap_or_default();
                at.get(href.as_str())
                    .or_else(|| at.get(whole))
                    .map(|landing| (*landing, None, None))
            }
            RawTarget::Cfi {
                doc_path,
                ids,
                char_offset,
                text_assertion,
            } => {
                // Walk from innermost element id assertion outward, then fall back to document start.
                let landing = ids
                    .iter()
                    .rev()
                    .find_map(|id| {
                        let key = format!("{doc_path}#{id}");
                        at.get(key.as_str()).copied()
                    })
                    .or_else(|| at.get(doc_path.as_str()).copied());
                landing.map(|landing| (landing, *char_offset, text_assertion.as_ref()))
            }
        };
        let Some((landing, cfi_offset, cfi_text)) = resolved else {
            continue;
        };
        let chapter = &chapters[landing.chapter];
        let (skipped, starts) = &token_starts[landing.chapter];
        let token = if landing.block < *skipped {
            0
        } else {
            let block = &chapter.blocks[landing.block];
            let base = starts[landing.block];
            let byte = if cfi_offset.is_some() || cfi_text.is_some() {
                let start = landing.byte.unwrap_or(0).min(block.text.len());
                cfi_byte_in_block(&block.text[start..], cfi_offset, cfi_text)
                    .map(|rel| start + rel)
                    .or(landing.byte)
            } else {
                landing.byte
            };
            match byte {
                Some(byte) => {
                    let pieces = words::pieces(&block.text);
                    let within = pieces.partition_point(|piece| piece.range.end <= byte);
                    base + within
                }
                None => base,
            }
        };
        pages.push((
            order,
            PrintPage {
                label: entry.label.clone(),
                chapter: landing.chapter as u32,
                token: token as u32,
            },
        ));
    }
    if pages.is_empty() {
        return None;
    }
    pages.sort_by_key(|(order, page)| (page.chapter, page.token, *order));
    let mut deduped: Vec<PrintPage> = Vec::with_capacity(pages.len());
    for (_, page) in pages {
        if deduped.last().is_some_and(|prev| {
            prev.label == page.label && prev.chapter == page.chapter && prev.token == page.token
        }) {
            continue;
        }
        deduped.push(page);
    }
    Some(PageList {
        version: PAGELIST_VERSION,
        pages: deduped,
        words: chapters
            .iter()
            .map(|chapter| chapter.words() as u32)
            .collect(),
    })
}

/// Finds a byte offset inside `text` for a CFI's optional text assertion or character offset.
fn cfi_byte_in_block(
    text: &str,
    char_offset: Option<usize>,
    assertion: Option<&(String, String)>,
) -> Option<usize> {
    if let Some((before, after)) = assertion {
        let joined = format!("{before}{after}");
        if !joined.is_empty()
            && let Some(pos) = text.find(&joined)
        {
            return Some(pos + before.len());
        }
        if !after.is_empty()
            && let Some(pos) = text.find(after.as_str())
        {
            return Some(pos);
        }
        if !before.is_empty()
            && let Some(pos) = text.find(before.as_str())
        {
            return Some(pos + before.len());
        }
    }
    let offset = char_offset?;
    if offset == 0 {
        return Some(0);
    }
    text.char_indices()
        .nth(offset)
        .map(|(byte, _)| byte)
        .or(Some(text.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_epub_cfi_with_ids_offset_and_text_assertion() {
        let target = parse_cfi(
            "epubcfi(/6/4[ct]!/4/2[d10e42]/12[d10e85]/6[d10e93]/1:1552[Bryan, and])",
            &|id, idx| {
                assert_eq!(id, Some("ct"));
                assert_eq!(idx, Some(1));
                Some("EPUB/georgia.xhtml".into())
            },
        )
        .expect("cfi");
        assert_eq!(
            target,
            RawTarget::Cfi {
                doc_path: "EPUB/georgia.xhtml".into(),
                ids: vec!["d10e42".into(), "d10e85".into(), "d10e93".into()],
                char_offset: Some(1552),
                text_assertion: Some(("Bryan".into(), " and".into())),
            }
        );
    }

    #[test]
    fn pagelist_lookup_and_leaf_labels() {
        let list = PageList {
            version: PAGELIST_VERSION,
            pages: vec![
                PrintPage {
                    label: "iv".into(),
                    chapter: 0,
                    token: 10,
                },
                PrintPage {
                    label: "1".into(),
                    chapter: 1,
                    token: 0,
                },
                PrintPage {
                    label: "2".into(),
                    chapter: 1,
                    token: 120,
                },
                PrintPage {
                    label: "3".into(),
                    chapter: 1,
                    token: 250,
                },
            ],
            words: vec![50, 400],
        };
        assert_eq!(list.page_at(0, 0), None);
        assert_eq!(list.page_at(0, 10), Some("iv"));
        assert_eq!(list.page_at(1, 50), Some("1"));
        assert_eq!(list.leaf_label(0, 0, 9), None);
        assert_eq!(list.leaf_label(0, 0, 20), Some("p. iv".into()));
        assert_eq!(list.leaf_label(1, 0, 100), Some("p. 1".into()));
        assert_eq!(list.leaf_label(1, 80, 150), Some("p. 1\u{2013}2".into()));
        assert_eq!(list.find_label("p. iv").map(|p| p.token), Some(10));
        assert_eq!(list.find_label("Page 2").map(|p| p.token), Some(120));
        assert_eq!(list.find_label("3").map(|p| p.token), Some(250));
    }
}
