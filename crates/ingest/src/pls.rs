//! EPUB 3 pronunciation hints: PLS lexicons (`application/pls+xml`) and inline SSML
//! (`ssml:ph`, `<sub alias="...">`).
//!
//! Stored beside `text.json` as `pls.json` (never changing `text.json` or its token stream).
//! Inline hints are anchored to `(chapter, first..=last)` in each chapter's reading tokens
//! (`Chapter::reading_blocks` + `words::pieces`), with `words` holding each chapter's token count
//! so stale hints are never misapplied.

use serde::{Deserialize, Serialize};

use crate::{Chapter, collapse, words};

/// File format version for `pls.json`.
pub const PLS_VERSION: u32 = 1;

/// All pronunciation hints extracted from an EPUB.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pronunciation {
    pub version: u32,
    /// Book-wide PLS lexicon entries (`application/pls+xml`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lexemes: Vec<Lexeme>,
    /// Inline SSML hints (`ssml:ph`, `<sub alias="...">`) placed on chapter reading tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<InlineHint>,
    /// Each chapter's reading token count (`Chapter::words`), to check alignment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<u32>,
}

impl Pronunciation {
    pub fn is_empty(&self) -> bool {
        self.lexemes.is_empty() && self.hints.is_empty()
    }

    /// True when the book's chapters still match the token counts these hints were placed on.
    /// Book-wide lexemes work regardless of token counts; inline hints require exact match.
    pub fn fits(&self, chapters: &[Chapter]) -> bool {
        if self.hints.is_empty() {
            return !self.lexemes.is_empty();
        }
        chapters.len() == self.words.len()
            && chapters
                .iter()
                .zip(&self.words)
                .all(|(chapter, &count)| chapter.words() as u32 == count)
    }
}

/// One `<lexeme>` from a PLS (`application/pls+xml`) file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lexeme {
    /// Written forms (`<grapheme>`).
    pub graphemes: Vec<String>,
    /// Spoken alias (`<alias>`), preferred over phoneme when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Phonemic transcription (`<phoneme>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phoneme: Option<String>,
    /// Phonemic alphabet (`ipa`, `x-sampa`, ...), from `<phoneme>` or `<lexicon>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alphabet: Option<String>,
    /// Lexicon language (`xml:lang`), if given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

/// One inline SSML pronunciation hint placed on a chapter's reading tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineHint {
    pub chapter: u32,
    /// First and last reading token indices (inclusive) in `chapter`.
    pub first: u32,
    pub last: u32,
    /// The exact annotated text inside the element (so surrounding punctuation like `,` in
    /// `<span ssml:ph="nɔrθ">N.</span>,` is preserved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Replacement text from `<sub alias="...">`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Phonemic transcription from `ssml:ph="..."`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phoneme: Option<String>,
    /// Phonemic alphabet from `ssml:alphabet="..."`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alphabet: Option<String>,
}

/// An inline hint collected from a spine XHTML document before placement onto chapter tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawInline {
    pub text: String,
    pub before: Vec<String>,
    pub alias: Option<String>,
    pub phoneme: Option<String>,
    pub alphabet: Option<String>,
}

/// Parses a W3C PLS 1.0 XML document (`application/pls+xml`) into lexemes.
pub fn parse_pls(xml: &str) -> Vec<Lexeme> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let root = doc.root_element();
    let default_alphabet = root
        .attribute("alphabet")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let lang = root
        .attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
        .or_else(|| root.attribute("lang"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut out = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "lexeme")
    {
        let mut graphemes = Vec::new();
        let mut alias = None;
        let mut phoneme = None;
        let mut alphabet = default_alphabet.clone();
        for child in node.children().filter(|c| c.is_element()) {
            match child.tag_name().name() {
                "grapheme" => {
                    let text = collapse(&xml_text(child));
                    if !text.is_empty() {
                        graphemes.push(text);
                    }
                }
                "alias" if alias.is_none() => {
                    let text = collapse(&xml_text(child));
                    if !text.is_empty() {
                        alias = Some(text);
                    }
                }
                "phoneme" if phoneme.is_none() => {
                    let text = collapse(&xml_text(child));
                    if !text.is_empty() {
                        if let Some(a) = child
                            .attribute("alphabet")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            alphabet = Some(a.to_lowercase());
                        }
                        phoneme = Some(text);
                    }
                }
                _ => {}
            }
        }
        if !graphemes.is_empty() && (alias.is_some() || phoneme.is_some()) {
            out.push(Lexeme {
                graphemes,
                alias,
                phoneme,
                alphabet,
                lang: lang.clone(),
            });
        }
    }
    out
}

/// Finds `<link rel="pronunciation" type="application/pls+xml" href="...">` hrefs in an XHTML doc.
pub(crate) fn linked_pls_hrefs(source: &str) -> Vec<String> {
    if !source.contains("pls+xml") && !source.contains("pronunciation") {
        return Vec::new();
    }
    let mut hrefs = Vec::new();
    if let Ok(doc) = roxmltree::Document::parse(source) {
        for node in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "link")
        {
            let is_pls = node
                .attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("application/pls+xml"))
                || node.attribute("rel").is_some_and(|r| {
                    r.split_whitespace()
                        .any(|w| w.eq_ignore_ascii_case("pronunciation"))
                });
            if is_pls
                && let Some(href) = node
                    .attribute("href")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                hrefs.push(href.to_owned());
            }
        }
    }
    hrefs
}

const SSML_NS: &str = "http://www.w3.org/2001/10/synthesis";
const SKIP_ELEMENTS: &[&str] = &["head", "script", "style", "rt", "rp", "nav", "title"];

/// Extracts inline SSML pronunciation hints (`ssml:ph`, `<sub alias="...">`) from an XHTML
/// document in reading order, along with a few preceding context tokens for exact alignment.
pub(crate) fn extract_inline(source: &str) -> Vec<RawInline> {
    if !source.contains("ssml:") && !source.contains("alias=") && !source.contains(":ph=") {
        return Vec::new();
    }
    if let Ok(doc) = roxmltree::Document::parse(source) {
        let mut out = Vec::new();
        let mut context = Vec::new();
        let root_alpha = ssml_alphabet(doc.root_element());
        let body = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "body")
            .unwrap_or_else(|| doc.root_element());
        let alpha = ssml_alphabet(body).or(root_alpha);
        walk_xml(body, alpha.as_deref(), &mut context, &mut out);
        return out;
    }
    // Fallback to HTML parser for non-well-formed XHTML.
    let html = crate::html::parse_document(source);
    let mut out = Vec::new();
    let mut context = Vec::new();
    let root_alpha = html
        .root_element()
        .value()
        .attr("ssml:alphabet")
        .map(str::to_lowercase);
    let body = crate::html::body(&html);
    let alpha = body
        .value()
        .attr("ssml:alphabet")
        .map(str::to_lowercase)
        .or(root_alpha);
    walk_html(body, alpha.as_deref(), &mut context, &mut out);
    out
}

fn ssml_alphabet(node: roxmltree::Node<'_, '_>) -> Option<String> {
    node.attribute((SSML_NS, "alphabet"))
        .or_else(|| node.attribute("ssml:alphabet"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

fn ssml_ph(node: roxmltree::Node<'_, '_>) -> Option<String> {
    node.attribute((SSML_NS, "ph"))
        .or_else(|| node.attribute("ssml:ph"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn sub_alias(node: roxmltree::Node<'_, '_>) -> Option<String> {
    if node.tag_name().name() != "sub" {
        return None;
    }
    node.attribute("alias")
        .map(collapse)
        .filter(|s| !s.is_empty())
}

fn walk_xml(
    node: roxmltree::Node<'_, '_>,
    inherited_alphabet: Option<&str>,
    context: &mut Vec<String>,
    out: &mut Vec<RawInline>,
) {
    let name = node.tag_name().name();
    if SKIP_ELEMENTS.contains(&name) {
        return;
    }
    let local_alpha = ssml_alphabet(node);
    let alphabet = local_alpha.as_deref().or(inherited_alphabet);

    let ph = ssml_ph(node);
    let alias = sub_alias(node);
    if ph.is_some() || alias.is_some() {
        let text = collapse(&xml_text(node));
        if !text.is_empty() {
            let before = tail_context(context);
            out.push(RawInline {
                text: text.clone(),
                before,
                alias,
                phoneme: ph,
                alphabet: alphabet.map(str::to_owned),
            });
            push_context(context, &text);
            return;
        }
    }

    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                push_context(context, t);
            }
        } else if child.is_element() {
            walk_xml(child, alphabet, context, out);
        }
    }
}

fn walk_html(
    el: scraper::ElementRef<'_>,
    inherited_alphabet: Option<&str>,
    context: &mut Vec<String>,
    out: &mut Vec<RawInline>,
) {
    let name = el.value().name();
    if SKIP_ELEMENTS.contains(&name) {
        return;
    }
    let local_alpha = el
        .value()
        .attr("ssml:alphabet")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let alphabet = local_alpha.as_deref().or(inherited_alphabet);
    let ph = el
        .value()
        .attr("ssml:ph")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let alias = (name == "sub")
        .then(|| {
            el.value()
                .attr("alias")
                .map(collapse)
                .filter(|s| !s.is_empty())
        })
        .flatten();

    if ph.is_some() || alias.is_some() {
        let text = collapse(&el.text().collect::<String>());
        if !text.is_empty() {
            let before = tail_context(context);
            out.push(RawInline {
                text: text.clone(),
                before,
                alias,
                phoneme: ph,
                alphabet: alphabet.map(str::to_owned),
            });
            push_context(context, &text);
            return;
        }
    }

    for child in el.children() {
        match child.value() {
            scraper::Node::Text(t) => push_context(context, t),
            scraper::Node::Element(_) => {
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    walk_html(child_el, alphabet, context, out);
                }
            }
            _ => {}
        }
    }
}

fn xml_text(node: roxmltree::Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    out
}

fn push_context(context: &mut Vec<String>, text: &str) {
    for piece in words::split(text) {
        let cleaned = strip_punct(piece);
        if !cleaned.is_empty() {
            context.push(cleaned.to_lowercase());
            if context.len() > 16 {
                context.drain(0..8);
            }
        }
    }
}

fn tail_context(context: &[String]) -> Vec<String> {
    let start = context.len().saturating_sub(4);
    context[start..].to_vec()
}

fn strip_punct(token: &str) -> &str {
    token.trim_matches(|c: char| {
        !c.is_alphanumeric() && c != '"' && c != '\'' && c != '°' && c != '′' && c != '″'
    })
}

/// Matches a chapter token against one token of a raw inline hint, returning the byte offset inside
/// `chapter_tok` where `needle` starts (at or after `min_offset`).
/// Tolerates punctuation or hyphenated neighbours outside the annotated `<span>`
/// (e.g. `<span ssml:ph="nɔrθ">N.</span>,` or `<span ssml:ph="...">N.E.</span>-<span ssml:ph="...">S.W.</span>`).
fn token_match_offset(chapter_tok: &str, needle: &str, min_offset: usize) -> Option<usize> {
    if min_offset == 0 && chapter_tok == needle {
        return Some(0);
    }
    if min_offset >= chapter_tok.len() {
        return None;
    }
    let is_boundary = |c: char| !c.is_alphanumeric() && c != '°' && c != '′' && c != '″';
    let mut from = min_offset;
    while from <= chapter_tok.len() {
        let rel = chapter_tok[from..].find(needle)?;
        let at = from + rel;
        let end = at + needle.len();
        let left_ok = chapter_tok[..at]
            .chars()
            .next_back()
            .is_none_or(is_boundary);
        let right_ok = chapter_tok[end..].chars().next().is_none_or(is_boundary);
        if left_ok && right_ok {
            return Some(at);
        }
        // Advance by one UTF-8 char to keep searching inside this token.
        let step = chapter_tok[at..].chars().next().map_or(1, char::len_utf8);
        from = at + step;
    }
    None
}

/// Places collected lexemes and inline hints onto the assembled `chapters`.
/// Returns `None` if neither lexemes nor inline hints are present.
pub(crate) fn assemble(
    chapters: &[Chapter],
    lexemes: Vec<Lexeme>,
    raw: &[RawInline],
) -> Option<Pronunciation> {
    let hints = place_inline(chapters, raw);
    if lexemes.is_empty() && hints.is_empty() {
        return None;
    }
    let words = chapters.iter().map(|c| c.words() as u32).collect();
    Some(Pronunciation {
        version: PLS_VERSION,
        lexemes,
        hints,
        words,
    })
}

/// Aligns raw inline hints (in document order) onto `(chapter, first..=last)` reading tokens.
pub(crate) fn place_inline(chapters: &[Chapter], raw: &[RawInline]) -> Vec<InlineHint> {
    if raw.is_empty() {
        return Vec::new();
    }
    // Flat reading-token stream: (chapter_idx, token_idx_in_chapter, token_text).
    let mut flat: Vec<(u32, u32, String)> = Vec::new();
    for (ci, chapter) in chapters.iter().enumerate() {
        let mut ti = 0u32;
        for block in chapter.reading_blocks() {
            for piece in words::pieces(&block.text) {
                flat.push((ci as u32, ti, block.text[piece.range].to_owned()));
                ti += 1;
            }
        }
    }
    if flat.is_empty() {
        return Vec::new();
    }

    let mut placed = Vec::new();
    let mut cursor = 0usize;
    let mut cursor_byte = 0usize;
    for hint in raw {
        let needle: Vec<&str> = words::split(&hint.text);
        if needle.is_empty() {
            continue;
        }
        let n = needle.len();
        let start_pos = if n > 1 && cursor_byte > 0 {
            cursor + 1
        } else {
            cursor
        };
        if start_pos + n > flat.len() {
            continue;
        }
        let match_at = |pos: usize| -> Option<usize> {
            let chapter = flat[pos].0;
            if n == 1 {
                let min_off = if pos == cursor { cursor_byte } else { 0 };
                return token_match_offset(&flat[pos].2, needle[0], min_off);
            }
            if (0..n).all(|k| {
                flat[pos + k].0 == chapter
                    && token_match_offset(&flat[pos + k].2, needle[k], 0).is_some()
            }) {
                Some(0)
            } else {
                None
            }
        };
        // Score how well preceding tokens at `pos` match `hint.before`.
        let context_score = |pos: usize| -> usize {
            if hint.before.is_empty() || pos == 0 {
                return 0;
            }
            let mut hits = 0usize;
            let lookback = pos.min(12);
            let window: Vec<String> = flat[pos - lookback..pos]
                .iter()
                .map(|(_, _, t)| strip_punct(t).to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            for want in hint.before.iter().rev() {
                if window.iter().rev().take(6).any(|w| w == want) {
                    hits += 1;
                }
            }
            hits
        };

        // Search forward from `start_pos`. Prefer a match supported by preceding context;
        // never let a zero-context guess teleport the cursor far ahead and starve later hints.
        let mut best: Option<(usize, usize, usize)> = None; // (pos, byte_off, score)
        let max_scan = flat.len().saturating_sub(n);
        for pos in start_pos..=max_scan {
            let Some(off) = match_at(pos) else {
                continue;
            };
            let score = context_score(pos);
            // Same-token continuation (e.g. `S.W.` right after `N.E.` in `N.E.-S.W.`) wins immediately.
            if pos == cursor && cursor_byte > 0 {
                best = Some((pos, off, score.max(2)));
                break;
            }
            if hint.before.is_empty() || score >= hint.before.len().min(2) {
                best = Some((pos, off, score));
                break;
            }
            // Only keep a zero-context candidate if it's close to `start_pos`.
            if score == 0 && pos - start_pos > 60 {
                continue;
            }
            match best {
                None => best = Some((pos, off, score)),
                Some((prev_pos, _, prev_score)) => {
                    if score > prev_score && (prev_score == 0 || pos - prev_pos <= 400) {
                        best = Some((pos, off, score));
                    }
                    if prev_score > 0 && pos - prev_pos > 400 {
                        break;
                    }
                }
            }
        }

        if let Some((pos, off, _)) = best {
            let chapter = flat[pos].0;
            let first = flat[pos].1;
            let last = flat[pos + n - 1].1;
            // Record exact target when a single-token match has extra outer punctuation or
            // hyphenated neighbours (e.g. `N.` inside `N.,` or `N.E.` inside `N.E.-S.W.`),
            // so surrounding characters stay intact when spoken.
            let exact_same = (n == 1 && flat[pos].2 == hint.text)
                || (n > 1 && (0..n).all(|k| flat[pos + k].2 == needle[k]));
            let target = (!exact_same).then(|| hint.text.clone());
            placed.push(InlineHint {
                chapter,
                first,
                last,
                target,
                alias: hint.alias.clone(),
                phoneme: hint.phoneme.clone(),
                alphabet: hint.alphabet.clone(),
            });
            if n == 1 && off + hint.text.len() < flat[pos].2.len() {
                cursor = pos;
                cursor_byte = off + hint.text.len();
            } else {
                cursor = pos + n;
                cursor_byte = 0;
            }
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, BlockKind};

    #[test]
    fn parses_pls_lexemes_with_phonemes_and_aliases() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<lexicon version="1.0" alphabet="ipa" xml:lang="en" xmlns="http://www.w3.org/2005/01/pronunciation-lexicon">
  <lexeme>
    <grapheme>Altamaha</grapheme>
    <phoneme>ˈɔltəməˌhɔ</phoneme>
  </lexeme>
  <lexeme>
    <grapheme>W3C</grapheme>
    <grapheme>W3</grapheme>
    <alias>World Wide Web Consortium</alias>
  </lexeme>
  <lexeme>
    <grapheme>Coosa</grapheme>
    <phoneme alphabet="x-sampa">kus@</phoneme>
  </lexeme>
</lexicon>"#;
        let lexemes = parse_pls(xml);
        assert_eq!(lexemes.len(), 3);
        assert_eq!(lexemes[0].graphemes, ["Altamaha"]);
        assert_eq!(lexemes[0].phoneme.as_deref(), Some("ˈɔltəməˌhɔ"));
        assert_eq!(lexemes[0].alphabet.as_deref(), Some("ipa"));
        assert_eq!(lexemes[0].lang.as_deref(), Some("en"));
        assert_eq!(lexemes[1].graphemes, ["W3C", "W3"]);
        assert_eq!(
            lexemes[1].alias.as_deref(),
            Some("World Wide Web Consortium")
        );
        assert_eq!(lexemes[2].alphabet.as_deref(), Some("x-sampa"));
    }

    #[test]
    fn extracts_inline_ssml_ph_and_sub_alias_and_places_on_tokens() {
        let xhtml = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:ssml="http://www.w3.org/2001/10/synthesis" ssml:alphabet="ipa">
  <head><link rel="pronunciation" type="application/pls+xml" href="lexicon/en.pls"/></head>
  <body>
    <p>Situated between <span ssml:ph="ˈθɜrti dɪˈgriz">30°</span> and <span ssml:ph="nɔrθ">N.</span>, near <sub alias="World Wide Web">WWW</sub>.</p>
    <p>Party: <span ssml:ph="ˌdɛməˈkrætɪk">"</span> then <span ssml:ph="rɪˈpʌblɪkən">"</span>.</p>
  </body>
</html>"#;
        assert_eq!(linked_pls_hrefs(xhtml), ["lexicon/en.pls"]);
        let raw = extract_inline(xhtml);
        assert_eq!(raw.len(), 5);
        assert_eq!(raw[0].text, "30°");
        assert_eq!(raw[0].phoneme.as_deref(), Some("ˈθɜrti dɪˈgriz"));
        assert_eq!(raw[0].alphabet.as_deref(), Some("ipa"));
        assert_eq!(raw[2].text, "WWW");
        assert_eq!(raw[2].alias.as_deref(), Some("World Wide Web"));

        let chapters = vec![Chapter {
            title: "Georgia".into(),
            blocks: vec![
                Block {
                    kind: BlockKind::Paragraph,
                    text: "Situated between 30° and N., near WWW.".into(),
                    ..Default::default()
                },
                Block {
                    kind: BlockKind::Paragraph,
                    text: "Party: \" then \".".into(),
                    ..Default::default()
                },
            ],
            depth: 0,
            section: None,
        }];
        let placed = place_inline(&chapters, &raw);
        assert_eq!(placed.len(), 5);
        assert_eq!(
            (placed[0].chapter, placed[0].first, placed[0].last),
            (0, 2, 2)
        );
        assert_eq!(placed[0].target, None);
        // "N." inside "N.," keeps target = Some("N.") so the comma stays!
        assert_eq!(
            (placed[1].chapter, placed[1].first, placed[1].last),
            (0, 4, 4)
        );
        assert_eq!(placed[1].target.as_deref(), Some("N."));
        // "WWW" inside "WWW."
        assert_eq!(
            (placed[2].chapter, placed[2].first, placed[2].last),
            (0, 6, 6)
        );
        assert_eq!(placed[2].alias.as_deref(), Some("World Wide Web"));
        // Two ditto marks get distinct placements in order.
        assert_eq!(
            (placed[3].first, placed[3].phoneme.as_deref()),
            (8, Some("ˌdɛməˈkrætɪk"))
        );
        assert_eq!(
            (placed[4].first, placed[4].phoneme.as_deref()),
            (10, Some("rɪˈpʌblɪkən"))
        );
    }

    #[test]
    fn places_two_adjacent_spans_inside_one_hyphenated_token() {
        let xhtml = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:ssml="http://www.w3.org/2001/10/synthesis" ssml:alphabet="ipa">
  <body>
    <p>Ridges running in a <span ssml:ph="ˌnɔrθˈist">N.E.</span>-<span ssml:ph="ˌsaʊθˈwɛst">S.W.</span> direction near Sand <span ssml:ph="ˈmaʊntnz">Mts.</span></p>
  </body>
</html>"#;
        let raw = extract_inline(xhtml);
        assert_eq!(raw.len(), 3);
        let chapters = vec![Chapter {
            title: "Georgia".into(),
            blocks: vec![Block {
                kind: BlockKind::Paragraph,
                text: "Ridges running in a N.E.-S.W. direction near Sand Mts.".into(),
                ..Default::default()
            }],
            depth: 0,
            section: None,
        }];
        let placed = place_inline(&chapters, &raw);
        assert_eq!(placed.len(), 3);
        assert_eq!(
            (placed[0].first, placed[0].target.as_deref()),
            (4, Some("N.E."))
        );
        assert_eq!(
            (placed[1].first, placed[1].target.as_deref()),
            (4, Some("S.W."))
        );
        assert_eq!((placed[2].first, placed[2].target.as_deref()), (8, None));
    }
}
