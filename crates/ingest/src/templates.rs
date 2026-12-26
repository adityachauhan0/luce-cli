//! Layer 1 — Declarative, self-healing platform templates for high-volume reading sources.
//!
//! Each template either:
//! - strips known site chrome and normalizes metadata before generic extraction (`prepare`), or
//! - extracts platform-specific multi-container structure (`extract`), cleanly returning `None`
//!   to fall through to generic `article.rs` extraction whenever expected markup is missing.

use std::collections::HashSet;

use scraper::{ElementRef, Html, Selector};

use crate::article::{OUTSIDE, absolute, host_of};
use crate::{ArticleMeta, Block, BlockKind, EmbedCard, TextLink, collapse, count_words, html};

/// Extra metadata or blocks produced by a platform template.
pub(crate) struct TemplateHit {
    pub blocks: Vec<Block>,
    pub title: Option<String>,
    pub author: Option<String>,
    /// Minimum word floor (arXiv abstract pages can be ~100 words; default is `article::MIN_WORDS`).
    pub min_words: usize,
}

/// Normalizes platform metadata and strips known site chrome from `document` before generic
/// extraction runs. Safe and idempotent; never removes prose if a site changes its DOM.
pub(crate) fn prepare(
    document: &mut Html,
    url: &str,
    meta: &mut ArticleMeta,
    author: &mut Option<String>,
) {
    let host = host_of(url).unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.");

    // Normalize X / Twitter site name.
    if is_x_host(host)
        || meta
            .site
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("x (formerly twitter)"))
    {
        meta.site = Some("X".to_string());
    }

    // X Articles author + @handle enrichment.
    if is_x_host(host) && url.contains("/article/") {
        if let Some(combined) = x_author(document, author.as_deref()) {
            *author = Some(combined);
        }
        if let Some(cover) = x_cover_url(document, url, meta.lead.as_deref()) {
            meta.lead = Some(cover);
        }
    }

    // Ghost chrome: breadcrumbs ("Resources → Start publishing • 7 min read"), signup cards.
    if is_ghost(document) {
        remove_selectors(
            document,
            &[
                ".gh-post-meta",
                ".gh-post-meta-crumb",
                ".kg-signup-card",
                ".gh-post-upgrade-cta",
                ".gh-read-next",
                ".gh-cta",
            ],
        );
    }

    // Substack chrome: subscribe widgets, footers, UFI action bars, custom-domain dt-* CTAs.
    if is_substack(document, host) {
        remove_selectors(
            document,
            &[
                ".subscription-widget",
                ".subscription-widget-wrap",
                ".subscription-widget-wrap-editor",
                r#"[data-component-name="SubscribeFooter"]"#,
                r#"[data-component-name="SubscribeWidget"]"#,
                r#"[data-component-name="SubscribeWidgetToDOM"]"#,
                ".subscribe-widget",
                ".post-ufi",
                ".captioned-button-wrap",
                ".button-wrapper",
                ".header-anchor-parent",
                ".dt-subscribe-footer-cta",
                ".dt-header-cta-group",
                ".dt-header-subscribe",
                ".like-button-container",
                ".footer-wrap",
                "p.cta-caption",
                r#"button[data-testid="noncontributor-cta-button"]"#,
                ".comments-section",
            ],
        );
    }

    // Wikipedia chrome: short descriptions, top-right indicators, maintenance boxes.
    if host.ends_with("wikipedia.org") {
        remove_selectors(
            document,
            &[
                ".shortdescription",
                ".mw-indicators",
                ".portalbox",
                ".mw-empty-elt",
                ".ambox",
                ".mbox-small",
            ],
        );
    }

    // GitHub README chrome: heading anchor icons, copy buttons, repo sidebar.
    if host == "github.com" {
        remove_selectors(
            document,
            &[
                ".anchor",
                "clipboard-copy",
                ".zeroclipboard-container",
                ".Box-header",
                ".BorderGrid",
            ],
        );
    }
}

/// Attempts platform-specific structural extraction. Returns `None` if the page doesn't match a
/// known platform or if its DOM no longer matches expected markers (self-healing fallback).
pub(crate) fn extract(
    document: &Html,
    url: &str,
    targets: &HashSet<String>,
    meta: &mut ArticleMeta,
    author: &mut Option<String>,
) -> Option<TemplateHit> {
    let host = host_of(url).unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.");

    if is_x_host(host)
        && (url.contains("/article/") || has_selector(document, "[data-article-body-html]"))
        && let Some(hit) = extract_x_article(document, url, meta, author)
    {
        return Some(hit);
    }

    if has_selector(document, "d-article, dt-article")
        && let Some(hit) = extract_distill(document, targets)
    {
        return Some(hit);
    }

    if host.ends_with("arxiv.org")
        && url.contains("/abs/")
        && let Some(hit) = extract_arxiv_abs(document, meta, author)
    {
        return Some(hit);
    }

    if host == "github.com"
        && has_selector(document, "article.markdown-body")
        && let Some(hit) = extract_github_readme(document)
    {
        return Some(hit);
    }

    None
}

fn is_x_host(host: &str) -> bool {
    host == "x.com"
        || host == "twitter.com"
        || host.ends_with(".x.com")
        || host.ends_with(".twitter.com")
}

fn is_ghost(document: &Html) -> bool {
    has_selector(
        document,
        r#"meta[name="generator"][content*="Ghost" i], .gh-article, .gh-content"#,
    )
}

fn is_substack(document: &Html, host: &str) -> bool {
    host.ends_with("substack.com")
        || has_selector(
            document,
            r#".available-content, .body.markup, [data-component-name="SubscribeFooter"], [data-component-name="SubscribeWidget"], link[href*="substackcdn.com"], script[src*="substackcdn.com"], meta[content*="substackcdn.com"], meta[content*="substack.com"]"#,
        )
}

// ---------------------------------------------------------------------------
// 1. X Articles (x.com / twitter.com /article/)
// ---------------------------------------------------------------------------

fn x_author(document: &Html, existing: Option<&str>) -> Option<String> {
    let root = document.root_element();
    let name = existing
        .map(collapse)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            select_first(
                root,
                r#"[data-article-part="byline"] a span.font-bold, [data-article-part="byline"] a"#,
            )
            .map(|el| collapse(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty())
        });
    let handle = select_first(root, r#"meta[name="twitter:creator"]"#)
        .and_then(|el| el.attr("content"))
        .map(collapse)
        .filter(|h| h.starts_with('@') && h.len() > 1)
        .or_else(|| {
            select_first(root, r#"[data-article-part="byline"]"#).and_then(|byline| {
                let text = collapse(&byline.text().collect::<String>());
                text.split_whitespace()
                    .find(|w| w.starts_with('@') && w.len() > 1)
                    .map(|h| {
                        h.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '_')
                            .to_string()
                    })
            })
        });
    match (name, handle) {
        (Some(n), Some(h)) if !n.to_lowercase().contains(&h.to_lowercase()) => {
            Some(format!("{n} ({h})"))
        }
        (Some(n), _) => Some(n),
        (None, Some(h)) => Some(h),
        (None, None) => None,
    }
}

fn x_cover_url(document: &Html, url: &str, og_image: Option<&str>) -> Option<String> {
    let root = document.root_element();
    let cover_img = select_first(
        root,
        r#"img[alt="Article cover image"], [data-article-part="cover"] img"#,
    )
    .and_then(|img| html::picture_source(img))
    .and_then(|src| absolute(url, &src));
    // Prefer full-res `og:image` when it refers to the same Twitter media ID as the WebP cover img.
    match (cover_img, og_image) {
        (Some(c), Some(og)) if same_pbs_media(&c, og) => Some(og.to_string()),
        (Some(c), _) => Some(c),
        (None, Some(og)) => Some(og.to_string()),
        (None, None) => None,
    }
}

/// Checks if two pbs.twimg.com URLs refer to the same media asset (ignoring `?format=webp&name=…`
/// vs `.jpg`).
pub(crate) fn same_pbs_media(a: &str, b: &str) -> bool {
    fn media_id(url: &str) -> Option<&str> {
        let rest = url.split("pbs.twimg.com/media/").nth(1)?;
        let stem = rest.split(['?', '#', '.']).next()?;
        (stem.len() >= 8).then_some(stem)
    }
    matches!((media_id(a), media_id(b)), (Some(x), Some(y)) if x == y)
}

fn extract_x_article(
    document: &Html,
    url: &str,
    meta: &mut ArticleMeta,
    author: &mut Option<String>,
) -> Option<TemplateHit> {
    let root = document.root_element();
    let body_parts = select(root, "[data-article-body-html]");
    if body_parts.is_empty() {
        return None;
    }

    meta.site = Some("X".to_string());
    if let Some(combined) = x_author(document, author.as_deref()) {
        *author = Some(combined);
    }
    if let Some(cover) = x_cover_url(document, url, meta.lead.as_deref()) {
        meta.lead = Some(cover);
    }

    let title = select_first(root, r#"h1[data-article-part="title"], h1"#)
        .map(|h| collapse(&h.text().collect::<String>()))
        .filter(|t| !t.is_empty());

    // Walk the parent container of `[data-article-body-html]` so sibling body sections AND
    // interjected standalone embed link cards (`<a href="https://x.ai/bot/...">`) stay in exact
    // document order while engagement bars, Subscribe chrome, and the author-bio footer outside
    // `.x-article-body` are excluded cleanly.
    let mut blocks = Vec::new();
    let no_skip = |_: ElementRef<'_>| false;
    let anchors = HashSet::new();
    let inline_css = crate::writing::InlineCss::from_document(document);

    if let Some(parent) = body_parts[0].parent().and_then(ElementRef::wrap) {
        let sibling_bodies = parent
            .child_elements()
            .filter(|c| c.value().attr("data-article-body-html").is_some())
            .count();
        if sibling_bodies == body_parts.len() {
            for child in parent.child_elements() {
                if child.value().attr("data-article-body-html").is_some() {
                    let extracted = html::extract_styled(child, &anchors, &no_skip, &inline_css);
                    blocks.extend(extracted.blocks);
                } else if let Some(card_block) = standalone_embed_block(child, url) {
                    blocks.push(card_block);
                }
            }
        } else {
            for part in body_parts {
                blocks.extend(html::extract_styled(part, &anchors, &no_skip, &inline_css).blocks);
            }
        }
    } else {
        for part in body_parts {
            blocks.extend(html::extract_styled(part, &anchors, &no_skip, &inline_css).blocks);
        }
    }

    if count_words(&blocks) < 40 {
        return None;
    }

    Some(TemplateHit {
        blocks,
        title,
        author: author.clone(),
        min_words: 40,
    })
}

/// Turns a standalone interjected link element (`<a href="https://...">...</a>` or wrapper around
/// one) into a compact [`EmbedCard`] block so it survives link-list filtering and renders as a
/// calm clickable card.
fn standalone_embed_block(el: ElementRef<'_>, base_url: &str) -> Option<Block> {
    let anchor = if el.value().name().eq_ignore_ascii_case("a") {
        Some(el)
    } else {
        let links = select(el, "a[href]");
        (links.len() == 1).then(|| links[0])
    }?;
    let raw_href = anchor.value().attr("href")?;
    let href = absolute(base_url, raw_href)?;
    let host = host_of(&href)?.trim_start_matches("www.").to_string();
    let text = collapse(&anchor.text().collect::<String>());
    // If the link text is just the raw URL, keep `title` empty so live enrichment can fetch the
    // page's `og:title` (and display a clean host + path fallback if offline).
    let is_raw_url = text.is_empty()
        || text.starts_with("http://")
        || text.starts_with("https://")
        || text == href;
    let title = if is_raw_url { String::new() } else { text };
    let display_text = embed_display_text(&title, &host, &href);
    let len = display_text.len() as u32;
    Some(Block {
        kind: BlockKind::Paragraph,
        text: display_text,
        links: vec![TextLink {
            start: 0,
            end: len,
            chapter: OUTSIDE,
            block: 0,
            note: false,
            href: href.clone(),
        }],
        embed: Some(Box::new(EmbedCard {
            url: href,
            title,
            host,
            description: String::new(),
        })),
        ..Default::default()
    })
}

/// Plain-text representation of an embed card (for Find).
pub(crate) fn embed_display_text(title: &str, host: &str, url: &str) -> String {
    if !title.is_empty() && !host.is_empty() {
        format!("{title} · From {host}")
    } else if !title.is_empty() {
        title.to_string()
    } else if !host.is_empty() {
        let path = url
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/').map(|(_, p)| p))
            .unwrap_or("")
            .trim_end_matches('/');
        if path.is_empty() {
            format!("From {host}")
        } else {
            format!("{host}/{path}")
        }
    } else {
        url.to_string()
    }
}

// ---------------------------------------------------------------------------
// 2. Distill (d-article / dt-article + d-appendix / dt-appendix + d-footnote / dt-fn)
// ---------------------------------------------------------------------------

fn extract_distill(document: &Html, targets: &HashSet<String>) -> Option<TemplateHit> {
    let root = document.root_element();
    let article_el = select_first(root, "d-article, dt-article")?;
    let appendix_el = select_first(root, "d-appendix, dt-appendix");

    // Rewrite `<d-footnote>` and `<dt-fn>` inline custom elements into standard EPUB-style
    // noteref links + footnote asides so Luce displays them as clickable notes instead of inline
    // prose interruptions.
    let mut combined_html = String::from("<html><body><div id=\"luce-distill-root\">");
    combined_html.push_str(&article_el.html());
    if let Some(app) = appendix_el {
        combined_html.push_str(&app.html());
    }
    combined_html.push_str("</div></body></html>");

    let rewritten = rewrite_distill_footnotes(&combined_html);
    let parsed_doc = Html::parse_document(&rewritten);
    let container = select_first(parsed_doc.root_element(), "#luce-distill-root")?;

    let skip = |el: ElementRef<'_>| {
        let name = el.value().name();
        matches!(
            name,
            "dt-byline"
                | "d-byline"
                | "dt-header"
                | "d-header"
                | "dt-footer"
                | "d-footer"
                | "nav"
                | "form"
        ) || el.value().classes().any(|c| {
            matches!(
                c,
                "katex-html" | "MathJax_Preview" | "mjx-chtml" | "citation-number"
            )
        }) || (name == "aside"
            && el.value().attr("epub:type") != Some("footnote")
            && !targets.is_empty()
            && el.value().id().is_none_or(|id| !targets.contains(id)))
    };

    let inline_css = crate::writing::InlineCss::from_document(document);
    let blocks = html::extract_styled(container, &HashSet::new(), &skip, &inline_css).blocks;
    if count_words(&blocks) < 80 {
        return None;
    }

    Some(TemplateHit {
        blocks,
        title: None,
        author: None,
        min_words: 80,
    })
}

/// Replaces `<d-footnote>...</d-footnote>` and `<dt-fn>...</dt-fn>` with `[N]` noteref links
/// pointing to `<aside id="luce-distill-fn-N" epub:type="footnote">...</aside>` appended at the
/// end of the container.
fn rewrite_distill_footnotes(html_src: &str) -> String {
    let mut out = String::with_capacity(html_src.len() + 256);
    let mut footnotes: Vec<(usize, String)> = Vec::new();
    let lower = html_src.to_ascii_lowercase();
    let mut at = 0usize;

    while at < html_src.len() {
        let next_d = lower[at..].find("<d-footnote");
        let next_dt = lower[at..].find("<dt-fn");
        let found = match (next_d, next_dt) {
            (Some(a), Some(b)) => {
                if a <= b {
                    Some((at + a, "d-footnote"))
                } else {
                    Some((at + b, "dt-fn"))
                }
            }
            (Some(a), None) => Some((at + a, "d-footnote")),
            (None, Some(b)) => Some((at + b, "dt-fn")),
            (None, None) => None,
        };
        let Some((open_pos, tag)) = found else {
            out.push_str(&html_src[at..]);
            break;
        };
        // Ensure tag boundary (followed by whitespace or `>`).
        let after_name = open_pos + 1 + tag.len();
        let boundary_ok = html_src
            .as_bytes()
            .get(after_name)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
        if !boundary_ok {
            out.push_str(&html_src[at..after_name]);
            at = after_name;
            continue;
        }
        let Some(open_end_rel) = html_src[after_name..].find('>') else {
            out.push_str(&html_src[at..]);
            break;
        };
        let content_start = after_name + open_end_rel + 1;
        let close_tag = format!("</{tag}>");
        let Some(close_rel) = lower[content_start..].find(&close_tag) else {
            out.push_str(&html_src[at..]);
            break;
        };
        let content_end = content_start + close_rel;
        let body = html_src[content_start..content_end].trim().to_string();
        out.push_str(&html_src[at..open_pos]);
        if !body.is_empty() {
            let n = footnotes.len() + 1;
            out.push_str(&format!(
                r##"<sup><a href="#luce-distill-fn-{n}" epub:type="noteref">[{n}]</a></sup>"##
            ));
            footnotes.push((n, body));
        }
        at = content_end + close_tag.len();
    }

    if !footnotes.is_empty() {
        let mut notes_html = String::new();
        for (n, body) in footnotes {
            notes_html.push_str(&format!(
                r#"<aside id="luce-distill-fn-{n}" epub:type="footnote"><p>{body}</p></aside>"#
            ));
        }
        if let Some(pos) = out.rfind("</div></body>") {
            out.insert_str(pos, &notes_html);
        } else {
            out.push_str(&notes_html);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 3. arXiv abstract pages (arxiv.org/abs/...)
// ---------------------------------------------------------------------------

fn extract_arxiv_abs(
    document: &Html,
    meta: &mut ArticleMeta,
    author: &mut Option<String>,
) -> Option<TemplateHit> {
    let root = document.root_element();
    let abs = select_first(root, "#abs")?;

    meta.site = Some("arXiv".to_string());

    let title = select_first(abs, "h1.title")
        .map(|h| {
            let raw = collapse(&h.text().collect::<String>());
            raw.strip_prefix("Title:")
                .map_or(raw.as_str(), str::trim)
                .to_string()
        })
        .filter(|t| !t.is_empty());

    let extracted_author = select_first(abs, ".authors")
        .map(|a| {
            let raw = collapse(&a.text().collect::<String>());
            raw.strip_prefix("Authors:")
                .or_else(|| raw.strip_prefix("Author:"))
                .map_or(raw.as_str(), str::trim)
                .to_string()
        })
        .filter(|a| !a.is_empty());
    if extracted_author.is_some() {
        *author = extracted_author.clone();
    }

    if meta.published.is_none() {
        meta.published = select_first(root, r#"meta[name="citation_date"]"#)
            .and_then(|m| m.attr("content"))
            .map(|d| d.trim().replace('/', "-"))
            .filter(|d| !d.is_empty());
    }

    // Extract only `#abs` (skipping download buttons, descriptors, and everything in
    // `.extra-services` / `#labstabs` tool sidebars!).
    let skip = |el: ElementRef<'_>| {
        let e = el.value();
        e.classes().any(|c| {
            matches!(
                c,
                "mobile-submission-download"
                    | "extra-services"
                    | "labstabs"
                    | "abs-button"
                    | "subheader"
                    | "header-breadcrumbs-mobile"
            )
        }) || e
            .id()
            .is_some_and(|id| matches!(id, "download-button-info" | "labstabs" | "abs-button"))
    };
    let inline_css = crate::writing::InlineCss::from_document(document);
    let mut blocks = html::extract_styled(abs, &HashSet::new(), &skip, &inline_css).blocks;
    // arXiv wraps its abstract in `<blockquote class="abstract">` — turn the abstract itself into
    // a clean body paragraph (stripping leading `"Abstract:"` label) rather than an italic quote.
    for block in &mut blocks {
        if block.kind == BlockKind::Quote {
            if let Some(rest) = block.text.strip_prefix("Abstract:") {
                block.text = rest.trim().to_string();
                block.kind = BlockKind::Paragraph;
            }
        } else if let Some(rest) = block.text.strip_prefix("Title:") {
            block.text = rest.trim().to_string();
        } else if let Some(rest) = block.text.strip_prefix("Authors:") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() && !rest.starts_with(' ') {
                let shift = (block.text.len() - trimmed.len()) as i64 - "Authors: ".len() as i64;
                block.text = format!("Authors: {trimmed}");
                for link in &mut block.links {
                    link.start = (link.start as i64 - shift).max(0) as u32;
                    link.end = (link.end as i64 - shift).max(0) as u32;
                }
            }
        }
    }
    blocks.retain(|b| !b.text.is_empty());

    if count_words(&blocks) < 25 {
        return None;
    }

    Some(TemplateHit {
        blocks,
        title,
        author: extracted_author,
        min_words: 25,
    })
}

// ---------------------------------------------------------------------------
// 4. GitHub READMEs (github.com/owner/repo)
// ---------------------------------------------------------------------------

fn extract_github_readme(document: &Html) -> Option<TemplateHit> {
    let root = document.root_element();
    let readme = select_first(root, "article.markdown-body")?;
    let skip = |el: ElementRef<'_>| {
        let e = el.value();
        e.classes()
            .any(|c| matches!(c, "anchor" | "zeroclipboard-container"))
            || e.name() == "clipboard-copy"
    };
    let inline_css = crate::writing::InlineCss::from_document(document);
    let blocks = html::extract_styled(readme, &HashSet::new(), &skip, &inline_css).blocks;
    if count_words(&blocks) < 80 {
        return None;
    }
    Some(TemplateHit {
        blocks,
        title: None,
        author: None,
        min_words: 80,
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn select<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    match Selector::parse(selector) {
        Ok(sel) => root.select(&sel).collect(),
        Err(_) => Vec::new(),
    }
}

fn select_first<'a>(root: ElementRef<'a>, selector: &str) -> Option<ElementRef<'a>> {
    let sel = Selector::parse(selector).ok()?;
    root.select(&sel).next()
}

fn has_selector(document: &Html, selector: &str) -> bool {
    Selector::parse(selector)
        .ok()
        .is_some_and(|sel| document.root_element().select(&sel).next().is_some())
}

fn remove_selectors(document: &mut Html, selectors: &[&str]) {
    let mut gone = Vec::new();
    for sel_str in selectors {
        if let Ok(sel) = Selector::parse(sel_str) {
            for el in document.root_element().select(&sel) {
                gone.push(el.id());
            }
        }
    }
    for id in gone {
        if let Some(mut node) = document.tree.get_mut(id) {
            node.detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_article_html;

    #[test]
    fn x_article_merges_bodies_embed_card_cover_and_strips_chrome() {
        let prose = "Automation can be surprisingly hard to get right, even for people who do it every day. ".repeat(5);
        let html = format!(
            r#"<!doctype html><html lang="en"><head>
            <meta property="og:site_name" content="X (formerly Twitter)"/>
            <meta property="og:title" content="Automate Anything with Grok Bot"/>
            <meta name="author" content="lauren"/>
            <meta name="twitter:creator" content="@poteto"/>
            <meta property="og:image" content="https://pbs.twimg.com/media/HXYiI7zWwAAmsyD.jpg"/>
            <meta property="article:published_time" content="2026-11-18T21:00:54.000Z"/>
            </head><body>
            <a data-article-part="cover"><img alt="Article cover image" src="https://pbs.twimg.com/media/HXYiI7zWwAAmsyD?format=webp&name=medium"/></a>
            <h1 data-article-part="title">Automate Anything with Grok Bot</h1>
            <div data-article-part="byline"><a><span>lauren</span></a><span>@poteto</span></div>
            <div role="group">1.2K 2.5K 17K 2.9M Subscribe</div>
            <div class="x-article-body">
              <div data-article-body-html="">
                <p>{prose}</p>
                <h3><b><strong>A way of thinking</strong></b></h3>
                <p><b><strong>Start with the goal</strong></b></p>
                <ul><li value="1">Save money</li><li value="2">Build features</li></ul>
                <blockquote><span>First quote line.</span><br><br><span>Second quote line.</span></blockquote>
              </div>
              <a href="https://x.ai/bot/rJW52lmFLtCvy2tSHcIag">https://x.ai/bot/rJW52lmFLtCvy2tSHcIag</a>
              <div data-article-body-html="">
                <p>Thanks for reading!</p>
              </div>
            </div>
            <div class="author-footer">lauren @poteto Following grok @bot at @SpaceXSI</div>
            </body></html>"#
        );
        let parsed = parse_article_html(&html, "https://x.com/poteto/article/2123159537016533493")
            .expect("parse");
        let meta = parsed.article.as_ref().unwrap();
        assert_eq!(meta.site.as_deref(), Some("X"));
        assert_eq!(parsed.author.as_deref(), Some("lauren (@poteto)"));
        assert_eq!(
            meta.lead.as_deref(),
            Some("https://pbs.twimg.com/media/HXYiI7zWwAAmsyD.jpg")
        );

        let blocks = &parsed.chapters[0].blocks;
        // Opening hero figure inserted from cover/og:image.
        assert_eq!(blocks[0].kind, BlockKind::Figure);
        assert_eq!(
            blocks[0].picture.as_deref().unwrap().file,
            "https://pbs.twimg.com/media/HXYiI7zWwAAmsyD.jpg"
        );

        let all: String = blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Thanks for reading!"), "{all}");
        assert!(!all.contains("1.2K"), "engagement stripped: {all}");
        assert!(!all.contains("SpaceXSI"), "bio footer stripped: {all}");
        // Embed card survived.
        assert!(
            blocks
                .iter()
                .any(|b| b.embed.as_ref().is_some_and(|e| e.host == "x.ai"))
        );
        // List items preserved as unordered bullets (ordinal == 0 even with <li value="1">).
        let list_blocks: Vec<_> = blocks.iter().filter(|b| b.list.is_some()).collect();
        assert_eq!(list_blocks.len(), 2);
        assert_eq!(list_blocks[0].list.unwrap().ordinal, 0);
        // Bold span preserved on "Start with the goal".
        let bold_block = blocks
            .iter()
            .find(|b| b.text == "Start with the goal")
            .unwrap();
        assert!(!bold_block.styles.is_empty());
        // Multi-paragraph blockquote has quote_continue on second paragraph.
        let quotes: Vec<_> = blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Quote)
            .collect();
        assert_eq!(quotes.len(), 2);
        assert!(!quotes[0].quote_continue);
        assert!(quotes[1].quote_continue);
    }

    #[test]
    fn distill_merges_appendix_and_turns_footnotes_into_notes() {
        let prose = "Neural networks with attention mechanisms align sequences cleanly across long contexts. ".repeat(10);
        let html = format!(
            r#"<!doctype html><html><head><title>Distill Paper</title></head><body>
            <d-article>
              <p>{prose} Here is a claim.<d-footnote>Important side note.</d-footnote></p>
            </d-article>
            <d-appendix>
              <h3>Acknowledgments</h3>
              <p>Thanks to everyone who helped review this work.</p>
            </d-appendix>
            </body></html>"#
        );
        let parsed = parse_article_html(&html, "https://distill.pub/2018/test/").expect("parse");
        let blocks = &parsed.chapters[0].blocks;
        let all: String = blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Thanks to everyone"), "appendix merged: {all}");
        let claim = blocks
            .iter()
            .find(|b| b.text.contains("Here is a claim."))
            .unwrap();
        assert!(
            !claim.text.contains("Important side note"),
            "footnote moved out of inline prose"
        );
        let note_link = claim.links.iter().find(|l| l.note).expect("noteref link");
        assert!(
            blocks[note_link.block as usize]
                .text
                .contains("Important side note")
        );
    }

    #[test]
    fn arxiv_strips_tool_sidebar_and_keeps_abstract_and_meta() {
        let html = r#"<!doctype html><html><head>
            <title>[1706.03762] Attention Is All You Need</title>
            <meta name="citation_date" content="2017/06/12"/>
            </head><body>
            <div id="abs-outer">
              <div class="leftcolumn">
                <div class="subheader"><h1>Computer Science &gt; Computation and Language</h1></div>
                <div id="abs">
                  <div class="dateline">[Submitted on 12 Jun 2017]</div>
                  <h1 class="title"><span class="descriptor">Title:</span>Attention Is All You Need</h1>
                  <div class="authors"><span class="descriptor">Authors:</span><a>Ashish Vaswani</a>, <a>Noam Shazeer</a></div>
                  <blockquote class="abstract"><span class="descriptor">Abstract:</span>The dominant sequence transduction models are based on complex recurrent or convolutional neural networks in an encoder-decoder configuration. We propose a new simple network architecture, the Transformer, based solely on attention mechanisms.</blockquote>
                  <div class="metatable"><table><tr><td>Subjects:</td><td>Computation and Language (cs.CL)</td></tr></table></div>
                </div>
              </div>
              <div class="extra-services"><h2>Access Paper:</h2><ul><li>Download PDF</li></ul></div>
              <div id="labstabs"><div>Bibliographic Explorer Toggle</div><div>Code, Data, Media</div></div>
            </div>
            </body></html>"#;
        let parsed = parse_article_html(html, "https://arxiv.org/abs/1706.03762").expect("parse");
        assert_eq!(parsed.title, "Attention Is All You Need");
        assert_eq!(
            parsed.author.as_deref(),
            Some("Ashish Vaswani, Noam Shazeer")
        );
        assert_eq!(
            parsed.article.as_ref().unwrap().site.as_deref(),
            Some("arXiv")
        );
        let all: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("dominant sequence transduction"), "{all}");
        assert!(all.contains("Computation and Language"), "{all}");
        assert!(
            !all.contains("Bibliographic Explorer"),
            "sidebar stripped: {all}"
        );
        assert!(
            !all.contains("Code, Data, Media"),
            "sidebar stripped: {all}"
        );
    }

    #[test]
    fn ghost_breadcrumb_is_stripped() {
        let prose =
            "Smart formatting makes long posts much easier to read for everyone on the web. "
                .repeat(10);
        let html = format!(
            r#"<!doctype html><html><head><meta name="generator" content="Ghost 5.0"><title>Format Guide</title></head><body>
            <article class="gh-article">
              <header class="gh-header">
                <span class="gh-post-meta"><a class="gh-post-meta-crumb" href="/resources/">Resources</a> → Start publishing • 7 min read</span>
                <h1>Format Guide</h1>
              </header>
              <div class="gh-content"><p>{prose}</p></div>
            </article></body></html>"#
        );
        let parsed =
            parse_article_html(&html, "https://ghost.org/resources/format/").expect("parse");
        let all: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!all.contains("7 min read"), "{all}");
        assert!(!all.contains("Start publishing"), "{all}");
    }

    #[test]
    fn substack_custom_domain_strips_subscribe_callout_and_dummy_subtitle() {
        let prose = "Thinking carefully before speaking makes every argument clearer and more persuasive for listeners. ".repeat(10);
        let html = format!(
            r#"<!doctype html><html><head>
            <link rel="stylesheet" href="https://substackcdn.com/bundle/assets/app.css"/>
            <meta property="og:title" content='Escaping The "Outside" Trap'/>
            <meta name="author" content="Scott"/>
            </head><body>
            <article>
              <h1 class="post-title">Escaping The “Outside” Trap</h1>
              <h3 class="subtitle">...</h3>
              <div class="available-content"><div class="body markup">
                <p>{prose}</p>
                <div class="subscription-widget-wrap">
                  <div class="preamble"><p>If you’re enjoying this, consider joining the 20,000+ readers who are loving it:</p></div>
                  <div class="subscribe-widget" data-component-name="SubscribeWidget"><form><input type="email"/></form></div>
                </div>
                <p>Closing paragraph of the essay with clear prose.</p>
              </div></div>
            </article></body></html>"#
        );
        let parsed =
            parse_article_html(&html, "https://www.customdomain.com/p/trap").expect("parse");
        let all: String = parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !all.contains("20,000+ readers"),
            "subscribe CTA stripped: {all}"
        );
        assert!(
            !parsed.chapters[0].blocks.iter().any(|b| b.text == "..."),
            "dummy subtitle dropped"
        );
        assert!(all.contains("Closing paragraph"), "real prose kept: {all}");
    }
}
