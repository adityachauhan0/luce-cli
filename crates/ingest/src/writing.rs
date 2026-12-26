//! Which way a book's lines run, from its own stylesheets: CSS `writing-mode` (and the
//! `-epub-` and `-webkit-` spellings EPUB 3.0 books use) set on the page itself (`html`, `:root`,
//! `body`, a class or id either carries, or the wrapper the body opens with). Only stylesheets a
//! document links as its own count: kusamakura and mymedia_lite also link a horizontal sheet as
//! an `alternate stylesheet`, which a reader offers but doesn't apply.

use scraper::{ElementRef, Selector};

use crate::Writing;
use crate::fonts::strip_comments;

/// A document's own styles: the sheets it links (by path, resolved by the caller), what its
/// `style` elements hold, and the page's elements (`html`, `body`, the body's first child) with
/// their tag, classes, id and inline style.
#[derive(Debug, Default)]
pub(crate) struct PageStyle {
    pub linked: Vec<String>,
    pub inline: Vec<String>,
    pub elements: Vec<PageElement>,
}

#[derive(Debug, Default)]
pub(crate) struct PageElement {
    pub tag: String,
    pub classes: Vec<String>,
    pub id: Option<String>,
    pub style: Option<String>,
}

/// Reads a document's own styles.
pub(crate) fn page_style(source: &str) -> PageStyle {
    let document = crate::html::parse_document(source);
    let mut style = PageStyle::default();
    let links = Selector::parse("link[rel]").expect("selector");
    for link in document.select(&links) {
        let rel = link.value().attr("rel").unwrap_or("").to_ascii_lowercase();
        let words: Vec<&str> = rel.split_whitespace().collect();
        if words.contains(&"stylesheet")
            && !words.contains(&"alternate")
            && let Some(href) = link.value().attr("href")
        {
            style.linked.push(href.to_string());
        }
    }
    let styles = Selector::parse("style").expect("selector");
    for sheet in document.select(&styles) {
        style.inline.push(sheet.text().collect());
    }
    let element = |found: ElementRef| PageElement {
        tag: found.value().name().to_ascii_lowercase(),
        classes: found.value().classes().map(str::to_string).collect(),
        id: found.value().attr("id").map(str::to_string),
        style: found.value().attr("style").map(str::to_string),
    };
    let root = document.root_element();
    style.elements.push(element(root));
    if let Some(body) = root
        .child_elements()
        .find(|child| child.value().name() == "body")
    {
        style.elements.push(element(body));
        if let Some(first) = body.child_elements().next() {
            style.elements.push(element(first));
        }
    }
    style
}

/// The writing mode a value of `writing-mode` names: `vertical-rl` and the old `tb-rl`, `tb`
/// run down, columns right to left; `vertical-lr` down, columns left to right; anything else
/// (`horizontal-tb`, `lr-tb`, `inherit`) across.
fn mode_of(value: &str) -> Option<Writing> {
    let value = value.trim().to_ascii_lowercase();
    let value = value.trim_end_matches("!important").trim();
    match value {
        "vertical-rl" | "tb-rl" | "tb" => Some(Writing::DownRtl),
        "vertical-lr" | "tb-lr" => Some(Writing::DownLtr),
        "horizontal-tb" | "lr-tb" | "lr" | "rl-tb" | "rl" => Some(Writing::Across),
        _ => None,
    }
}

/// The writing mode a declaration block sets, the last spelling given.
fn declared(body: &str) -> Option<Writing> {
    body.split(';')
        .filter_map(|declaration| declaration.split_once(':'))
        .filter(|(key, _)| {
            let key = key.trim().to_ascii_lowercase();
            key == "writing-mode" || key == "-epub-writing-mode" || key == "-webkit-writing-mode"
        })
        .filter_map(|(_, value)| mode_of(value))
        .next_back()
}

/// Whether a simple selector (`html`, `body.vrtl`, `.main`, `#text`, `:root`) picks one of the
/// page's elements. Selectors with combinators or pseudo-classes other than `:root` don't.
fn picks(selector: &str, elements: &[PageElement]) -> bool {
    let selector = selector.trim();
    if selector == ":root" || selector == "*" {
        return true;
    }
    if selector.is_empty() || selector.contains([' ', '>', '+', '~', '[', ':']) {
        return false;
    }
    // Split into a tag and its .class and #id parts.
    let mut tag = String::new();
    let mut classes = Vec::new();
    let mut ids = Vec::new();
    let mut current = String::new();
    let mut kind = 't';
    for ch in selector.chars().chain(std::iter::once('.')) {
        if ch == '.' || ch == '#' {
            match kind {
                't' => tag = current.clone(),
                '.' => classes.push(current.clone()),
                _ => ids.push(current.clone()),
            }
            current.clear();
            kind = ch;
        } else {
            current.push(ch);
        }
    }
    let tag = tag.to_ascii_lowercase();
    elements.iter().any(|element| {
        (tag.is_empty() || tag == element.tag)
            && classes.iter().all(|class| element.classes.contains(class))
            && ids
                .iter()
                .all(|id| element.id.as_deref() == Some(id.as_str()))
            && !(tag.is_empty() && classes.is_empty() && ids.is_empty())
    })
}

/// The writing mode the page's own rules set, the last that applies (rules in order across the
/// sheets, then the elements' inline styles, the innermost last). None when nothing says.
pub(crate) fn page_mode(sheets: &[&str], page: &PageStyle) -> Option<Writing> {
    let mut found = None;
    for sheet in sheets
        .iter()
        .copied()
        .chain(page.inline.iter().map(String::as_str))
    {
        let css = strip_comments(sheet);
        let mut rest = css.as_str();
        while let Some(open) = rest.find('{') {
            let head = &rest[..open];
            let Some(close) = rest[open..].find('}') else {
                break;
            };
            let body = &rest[open + 1..open + close];
            let selector = head.rsplit(';').next().unwrap_or(head);
            let selector = selector.rsplit('{').next().unwrap_or(selector).trim();
            if !selector.starts_with('@')
                && let Some(mode) = declared(body)
                && selector.split(',').any(|one| picks(one, &page.elements))
            {
                found = Some(mode);
            }
            rest = &rest[open + close + 1..];
        }
    }
    for element in &page.elements {
        if let Some(mode) = element.style.as_deref().and_then(declared) {
            found = Some(mode);
        }
    }
    found
}

/// The book's writing mode from its documents' modes, each weighed by its size: down the page
/// when more than half of the text is.
pub(crate) fn book_mode(documents: &[(usize, Option<Writing>)]) -> Writing {
    let total: usize = documents.iter().map(|(size, _)| size).sum();
    let down = |wanted: Writing| -> usize {
        documents
            .iter()
            .filter(|(_, mode)| *mode == Some(wanted))
            .map(|(size, _)| size)
            .sum()
    };
    let (rl, lr) = (down(Writing::DownRtl), down(Writing::DownLtr));
    if total > 0 && (rl + lr) * 2 > total {
        if rl >= lr {
            Writing::DownRtl
        } else {
            Writing::DownLtr
        }
    } else {
        Writing::Across
    }
}

/// A parsed simple CSS selector (`tag`, `.class`, `tag.c1.c2`, `#id`) for inline dress matching.
#[derive(Debug, Clone, Default)]
struct SimpleSelector {
    tag: String,
    classes: Vec<String>,
    ids: Vec<String>,
}

impl SimpleSelector {
    fn parse(selector: &str) -> Option<Self> {
        let selector = selector.trim();
        if selector.is_empty() || selector.contains([' ', '>', '+', '~', '[', ':']) {
            return None;
        }
        let mut tag = String::new();
        let mut classes = Vec::new();
        let mut ids = Vec::new();
        let mut current = String::new();
        let mut kind = 't';
        for ch in selector.chars().chain(std::iter::once('.')) {
            if ch == '.' || ch == '#' {
                match kind {
                    't' => tag = current.clone(),
                    '.' if !current.is_empty() => classes.push(current.clone()),
                    '#' if !current.is_empty() => ids.push(current.clone()),
                    _ => {}
                }
                current.clear();
                kind = ch;
            } else {
                current.push(ch);
            }
        }
        let tag = tag.to_ascii_lowercase();
        if tag.is_empty() && classes.is_empty() && ids.is_empty() {
            return None;
        }
        Some(Self { tag, classes, ids })
    }

    fn matches(&self, el: &scraper::node::Element) -> bool {
        let name = el.name().rsplit(':').next().unwrap_or(el.name());
        (self.tag.is_empty() || self.tag.eq_ignore_ascii_case(name))
            && self
                .classes
                .iter()
                .all(|class| el.classes().any(|found| found == class))
            && self.ids.iter().all(|id| el.attr("id") == Some(id.as_str()))
    }
}

/// Inline typographic dress rules extracted from a document's non-alternate CSS sheets:
/// `text-emphasis` / `-epub-text-emphasis` (sesame dots), `text-combine-upright` /
/// `-epub-text-combine` (`span.tcy`), `font-weight` (bold), and `font-style` (italic).
#[derive(Debug, Clone, Default)]
pub(crate) struct InlineCss {
    emphasis: Vec<(SimpleSelector, Option<crate::EmphasisStyle>)>,
    tcy: Vec<(SimpleSelector, bool)>,
    bold: Vec<(SimpleSelector, bool)>,
    italic: Vec<(SimpleSelector, bool)>,
}

fn parse_emphasis_value(value: &str) -> Option<Option<crate::EmphasisStyle>> {
    let value = value.trim().to_ascii_lowercase();
    let value = value.trim_end_matches("!important").trim();
    let words: Vec<&str> = value.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    if words.contains(&"none") {
        return Some(None);
    }
    let open = words.contains(&"open");
    let style = if words.contains(&"sesame") {
        if open {
            crate::EmphasisStyle::OpenSesame
        } else {
            crate::EmphasisStyle::Sesame
        }
    } else if words.contains(&"double-circle") {
        if open {
            crate::EmphasisStyle::OpenDoubleCircle
        } else {
            crate::EmphasisStyle::DoubleCircle
        }
    } else if words.contains(&"circle") {
        if open {
            crate::EmphasisStyle::OpenCircle
        } else {
            crate::EmphasisStyle::Circle
        }
    } else if words.contains(&"triangle") {
        if open {
            crate::EmphasisStyle::OpenTriangle
        } else {
            crate::EmphasisStyle::Triangle
        }
    } else if words.contains(&"dot") || words.contains(&"filled") || open {
        if open {
            crate::EmphasisStyle::OpenDot
        } else {
            crate::EmphasisStyle::Dot
        }
    } else {
        return None;
    };
    Some(Some(style))
}

fn declared_emphasis(body: &str) -> Option<Option<crate::EmphasisStyle>> {
    body.split(';')
        .filter_map(|decl| decl.split_once(':'))
        .filter(|(key, _)| {
            matches!(
                key.trim().to_ascii_lowercase().as_str(),
                "text-emphasis"
                    | "text-emphasis-style"
                    | "-epub-text-emphasis"
                    | "-epub-text-emphasis-style"
                    | "-webkit-text-emphasis"
                    | "-webkit-text-emphasis-style"
            )
        })
        .filter_map(|(_, value)| parse_emphasis_value(value))
        .next_back()
}

fn declared_tcy(body: &str) -> Option<bool> {
    body.split(';')
        .filter_map(|decl| decl.split_once(':'))
        .filter(|(key, _)| {
            matches!(
                key.trim().to_ascii_lowercase().as_str(),
                "text-combine-upright"
                    | "-epub-text-combine"
                    | "-webkit-text-combine"
                    | "-ms-text-combine-horizontal"
            )
        })
        .filter_map(|(_, value)| {
            let v = value.trim().to_ascii_lowercase();
            let v = v.trim_end_matches("!important").trim();
            if v == "none" {
                Some(false)
            } else if v == "all" || v == "horizontal" || v.starts_with("digits") {
                Some(true)
            } else {
                None
            }
        })
        .next_back()
}

fn declared_bold(body: &str) -> Option<bool> {
    body.split(';')
        .filter_map(|decl| decl.split_once(':'))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case("font-weight"))
        .filter_map(|(_, value)| {
            let v = value.trim().to_ascii_lowercase();
            let v = v.trim_end_matches("!important").trim();
            if matches!(v, "bold" | "bolder") {
                Some(true)
            } else if matches!(v, "normal" | "lighter") {
                Some(false)
            } else if let Ok(n) = v.parse::<u16>() {
                Some(n >= 600)
            } else {
                None
            }
        })
        .next_back()
}

fn declared_italic(body: &str) -> Option<bool> {
    body.split(';')
        .filter_map(|decl| decl.split_once(':'))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case("font-style"))
        .filter_map(|(_, value)| {
            let v = value.trim().to_ascii_lowercase();
            let v = v.trim_end_matches("!important").trim();
            if v == "italic" || v.starts_with("oblique") {
                Some(true)
            } else if v == "normal" {
                Some(false)
            } else {
                None
            }
        })
        .next_back()
}

impl InlineCss {
    /// Parses inline dress rules from `<style>` elements inside an HTML document (web articles).
    pub(crate) fn from_document(document: &scraper::Html) -> Self {
        let mut inline = Vec::new();
        for el in document
            .root_element()
            .descendants()
            .filter_map(scraper::ElementRef::wrap)
        {
            if el.value().name().eq_ignore_ascii_case("style") {
                let text: String = el.text().collect();
                if !text.trim().is_empty() {
                    inline.push(text);
                }
            }
        }
        Self::from_sheets(&[], &inline)
    }

    /// Parses emphasis, tate-chu-yoko, bold, and italic rules from the document's CSS sheets (comments stripped).
    pub(crate) fn from_sheets(sheets: &[&str], inline: &[String]) -> Self {
        let mut out = Self::default();
        for sheet in sheets
            .iter()
            .copied()
            .chain(inline.iter().map(String::as_str))
        {
            let css = strip_comments(sheet);
            let mut rest = css.as_str();
            while let Some(open) = rest.find('{') {
                let head = &rest[..open];
                let Some(close) = rest[open..].find('}') else {
                    break;
                };
                let body = &rest[open + 1..open + close];
                let selector = head.rsplit(';').next().unwrap_or(head);
                let selector = selector.rsplit('{').next().unwrap_or(selector).trim();
                if !selector.starts_with('@') {
                    let emph = declared_emphasis(body);
                    let tcy = declared_tcy(body);
                    let bold = declared_bold(body);
                    let italic = declared_italic(body);
                    if emph.is_some() || tcy.is_some() || bold.is_some() || italic.is_some() {
                        for one in selector.split(',') {
                            if let Some(parsed) = SimpleSelector::parse(one) {
                                if let Some(style) = emph {
                                    out.emphasis.push((parsed.clone(), style));
                                }
                                if let Some(on) = tcy {
                                    out.tcy.push((parsed.clone(), on));
                                }
                                if let Some(on) = bold {
                                    out.bold.push((parsed.clone(), on));
                                }
                                if let Some(on) = italic {
                                    out.italic.push((parsed, on));
                                }
                            }
                        }
                    }
                }
                rest = &rest[open + close + 1..];
            }
        }
        out
    }

    /// Whether CSS rules or inline `style` explicitly set bold weight on `el`.
    pub(crate) fn bold_of(&self, el: &scraper::node::Element) -> Option<bool> {
        let mut found = None;
        for (selector, on) in &self.bold {
            if selector.matches(el) {
                found = Some(*on);
            }
        }
        if let Some(inline) = el.attr("style").and_then(declared_bold) {
            found = Some(inline);
        }
        found
    }

    /// Whether CSS rules or inline `style` explicitly set italic style on `el`.
    pub(crate) fn italic_of(&self, el: &scraper::node::Element) -> Option<bool> {
        let mut found = None;
        for (selector, on) in &self.italic {
            if selector.matches(el) {
                found = Some(*on);
            }
        }
        if let Some(inline) = el.attr("style").and_then(declared_italic) {
            found = Some(inline);
        }
        found
    }

    /// Emphasis mark declared for `el` (CSS rules then inline `style`), if any.
    pub(crate) fn emphasis_of(
        &self,
        el: &scraper::node::Element,
    ) -> Option<Option<crate::EmphasisStyle>> {
        let mut found = None;
        for (selector, style) in &self.emphasis {
            if selector.matches(el) {
                found = Some(*style);
            }
        }
        if let Some(inline) = el.attr("style").and_then(declared_emphasis) {
            found = Some(inline);
        }
        found
    }

    /// Whether `el` is explicitly combined upright (`tate-chu-yoko`: CSS rule, inline style, or
    /// class `tcy` unless CSS turned it off).
    pub(crate) fn tcy_of(&self, el: &scraper::node::Element) -> bool {
        let mut found = None;
        for (selector, on) in &self.tcy {
            if selector.matches(el) {
                found = Some(*on);
            }
        }
        if let Some(inline) = el.attr("style").and_then(declared_tcy) {
            found = Some(inline);
        }
        found.unwrap_or_else(|| el.classes().any(|class| class == "tcy"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KUSAMAKURA_HEAD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="ja"><head><title>一</title>
<link rel="alternate stylesheet" type="text/css" href="../css/horizontal.css" class="horizontal"/>
<link rel="stylesheet" type="text/css" href="../css/vertical.css" class="vertical"/>
</head><body class="bodymatter"><p>吾輩は猫である。</p></body></html>"#;

    #[test]
    fn only_the_documents_own_sheets_count() {
        let page = page_style(KUSAMAKURA_HEAD);
        assert_eq!(page.linked, vec!["../css/vertical.css"]);
        let vertical = "html { -epub-writing-mode: vertical-rl; }";
        assert_eq!(page_mode(&[vertical], &page), Some(Writing::DownRtl));
        let across =
            "html { -epub-writing-mode: horizontal-tb; -webkit-writing-mode: horizontal-tb }";
        assert_eq!(page_mode(&[across], &page), Some(Writing::Across));
        assert_eq!(page_mode(&[], &page), None);
    }

    #[test]
    fn a_class_on_the_page_or_its_wrapper_counts_and_a_class_elsewhere_doesnt() {
        let page = page_style(
            r#"<html class="vrtl"><head></head><body><div id="main" class="text"><p>本文</p></div></body></html>"#,
        );
        let sheet = |css: &str| page_mode(&[css], &page);
        assert_eq!(
            sheet(".vrtl { writing-mode: vertical-rl }"),
            Some(Writing::DownRtl)
        );
        assert_eq!(
            sheet("html.vrtl { writing-mode: tb-rl }"),
            Some(Writing::DownRtl)
        );
        assert_eq!(
            sheet("div.text { writing-mode: vertical-lr }"),
            Some(Writing::DownLtr)
        );
        assert_eq!(
            sheet("#main { -webkit-writing-mode: vertical-rl }"),
            Some(Writing::DownRtl)
        );
        assert_eq!(sheet(".tcy { writing-mode: horizontal-tb }"), None);
        assert_eq!(sheet("p span { writing-mode: vertical-rl }"), None);
        assert_eq!(
            sheet("/* html { writing-mode: vertical-rl } */ body { color: red }"),
            None
        );
        // The later rule wins; an inline style beats the sheets.
        assert_eq!(
            sheet("html { writing-mode: vertical-rl } body { writing-mode: horizontal-tb }"),
            Some(Writing::Across)
        );
        let inline = page_style(
            r#"<html><head><style>body { writing-mode: horizontal-tb }</style></head><body style="writing-mode: vertical-rl"><p>本文</p></body></html>"#,
        );
        assert_eq!(page_mode(&[], &inline), Some(Writing::DownRtl));
    }

    #[test]
    fn a_book_runs_down_the_page_when_most_of_its_text_does() {
        let down = Some(Writing::DownRtl);
        assert_eq!(book_mode(&[(900, down), (100, None)]), Writing::DownRtl);
        assert_eq!(book_mode(&[(100, down), (900, None)]), Writing::Across);
        assert_eq!(
            book_mode(&[(100, Some(Writing::DownLtr)), (50, None)]),
            Writing::DownLtr
        );
        assert_eq!(book_mode(&[]), Writing::Across);
    }

    #[test]
    fn inline_css_finds_sesame_and_tcy_and_ignores_commented_rules() {
        let css = r#"
            strong.sesame_dot {
                -epub-text-emphasis-style: sesame;
                -epub-text-emphasis-color: #FF0000;
            }
            span.tcy {
                -epub-text-combine: horizontal;
                /* --
                -epub-text-emphasis-style: sesame;
                -- */
            }
            em.open-dot { text-emphasis: open dot; }
        "#;
        let inline = InlineCss::from_sheets(&[css], &[]);
        let doc = crate::html::parse_document(
            r#"<html><body><p>A<strong class="sesame_dot">人の世</strong><span class="tcy">12</span><em class="open-dot">あ</em></p></body></html>"#,
        );
        let found = crate::html::extract_styled(
            crate::html::body(&doc),
            &std::collections::HashSet::new(),
            &|_| false,
            &inline,
        );
        assert_eq!(found.blocks.len(), 1);
        let block = &found.blocks[0];
        assert_eq!(block.text, "A人の世12あ");
        assert_eq!(block.emphasis.len(), 2);
        assert_eq!(
            &block.text[block.emphasis[0].start as usize..block.emphasis[0].end as usize],
            "人の世"
        );
        assert_eq!(block.emphasis[0].style, crate::EmphasisStyle::Sesame);
        assert_eq!(
            &block.text[block.emphasis[1].start as usize..block.emphasis[1].end as usize],
            "あ"
        );
        assert_eq!(block.emphasis[1].style, crate::EmphasisStyle::OpenDot);
        assert_eq!(block.tcy.len(), 1);
        assert_eq!(
            &block.text[block.tcy[0].start as usize..block.tcy[0].end as usize],
            "12"
        );
    }
}
