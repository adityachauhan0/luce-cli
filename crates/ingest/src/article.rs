//! Web articles.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use scraper::{ElementRef, Html, Selector};

use crate::{
    ArticleMeta, Block, BlockKind, Chapter, Error, Kind, Parsed, Picture, collapse, count_words,
    decode_markup, html, templates, tex,
};

const TIMEOUT: Duration = Duration::from_secs(20);
const USER_AGENT: &str = "Luce/0.1";
const MAX_BYTES: u64 = 15 * 1024 * 1024;
/// Largest direct PDF or EPUB downloaded from a URL (100 MB).
const MAX_BOOK_BYTES: u64 = 100 * 1024 * 1024;
/// Pages with fewer words than this have no article in them.
const MIN_WORDS: usize = 80;
/// Paragraphs shorter than this say little about where the content is.
const MIN_PARAGRAPH_CHARS: usize = 25;

const CHROME_TAGS: &[&str] = &["nav", "header", "footer", "aside", "form"];
/// Words in a class or id that name furniture (Readability's "unlikely candidates", in part):
/// dropped when the element holds less than half the candidate's text.
const CHROME_WORDS: &[&str] = &[
    "comment",
    "sidebar",
    "share",
    "social",
    "promo",
    "related",
    "recirc",
    "more-stories",
    "newsletter",
    "subscribe",
    "signup",
    "sign-up",
    "cookie",
    "consent",
    "gdpr",
    "sponsor",
    "advert",
    "outbrain",
    "taboola",
    "breadcrumb",
    "byline",
    "toolbar",
    "popup",
    "modal",
    "banner",
    "pagination",
    "most-popular",
    "mostpopular",
    "read-next",
    "author-bio",
    "article-footer",
    "tags",
];
const TITLE_SEPARATORS: &[&str] = &[" | ", " - ", " – ", " — ", " · ", " :: "];

/// Downloads a web page and reads it as an article. Blocks until done.
pub fn fetch_article(url: &str) -> Result<Parsed, Error> {
    let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(Error::Unsupported(
            "Luce reads links that start with http:// or https://.".to_string(),
        ));
    }
    fetch_with(agent_config().build().into(), url)
}

fn agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
}

fn fetch_with(agent: ureq::Agent, url: &str) -> Result<Parsed, Error> {
    let (status, content_type, bytes, url) = fetch_page(&agent, url)?;
    if (200..300).contains(&status)
        && let Some(ext) = direct_book_ext(&content_type, &url, &bytes)
    {
        return parse_downloaded_book(ext, bytes, &url);
    }
    let mut parsed = read_response(status, &content_type, &bytes, &url)?;
    let html = decode_page(&bytes, &content_type);
    fetch_following_with(&agent, &mut parsed, &html, &url);
    fetch_pictures_with(&agent, &mut parsed);
    fetch_embeds_with(&agent, &mut parsed);
    Ok(parsed)
}

/// Recognises a direct PDF or EPUB response by `Content-Type`, magic bytes, or URL extension.
fn direct_book_ext(content_type: &str, url: &str, bytes: &[u8]) -> Option<&'static str> {
    if content_type.contains("application/pdf") {
        return Some("pdf");
    }
    if content_type.contains("application/epub+zip") {
        return Some("epub");
    }
    if content_type.is_empty() || content_type.contains("octet-stream") {
        let path = url
            .split(['?', '#'])
            .next()
            .unwrap_or(url)
            .to_ascii_lowercase();
        if path.ends_with(".pdf") || bytes.starts_with(b"%PDF-") {
            return Some("pdf");
        }
        if path.ends_with(".epub") {
            return Some("epub");
        }
    }
    None
}

/// Imports a PDF or EPUB downloaded directly from a URL through Luce's standard file pipeline,
/// keeping `original_file` bytes so `shelve` saves `original.<ext>` in the book folder.
fn parse_downloaded_book(ext: &str, bytes: Vec<u8>, url: &str) -> Result<Parsed, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    // A file with no title of its own is named after its file, so it keeps the address's name.
    let folder = std::env::temp_dir().join(format!("luce-url-book-{pid}-{n}"));
    std::fs::create_dir_all(&folder)?;
    let file = folder.join(format!("{}.{ext}", download_name(url)));
    let read =
        std::fs::write(&file, &bytes)
            .map_err(Error::from)
            .and_then(|()| match crate::parse(&file) {
                Err(Error::Scanned) if ext == "pdf" => crate::parse_scan(&file),
                read => read,
            });
    std::fs::remove_dir_all(&folder).ok();
    let mut parsed = read?;
    parsed.original_file = Some((ext.to_string(), bytes));
    Ok(parsed)
}

/// The last part of an address as a plain file name, without its extension.
fn download_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let last = percent_encoding::percent_decode_str(last).decode_utf8_lossy();
    let stem = last
        .rsplit_once('.')
        .map_or(last.as_ref(), |(stem, _)| stem);
    let name: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') {
                c
            } else {
                ' '
            }
        })
        .take(80)
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() {
        "Download".to_string()
    } else {
        name.to_string()
    }
}

/// One page as the site answered: status, content type, body (empty unless it is the page),
/// and where it ended up after redirects, which its links and pictures are taken against.
fn fetch_page(agent: &ureq::Agent, url: &str) -> Result<(u16, String, Vec<u8>, String), Error> {
    let mut response = agent
        .get(url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/pdf,application/epub+zip;q=0.9,*/*;q=0.5",
        )
        .call()
        .map_err(network_error)?;
    let status = response.status().as_u16();
    let landed = ureq::ResponseExt::get_uri(&response).to_string();
    let url = if landed.starts_with("http") {
        landed
    } else {
        url.to_string()
    };
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !(200..300).contains(&status) {
        return Ok((status, content_type, Vec::new(), url));
    }
    let is_book = content_type.contains("application/pdf")
        || content_type.contains("application/epub+zip")
        || (content_type.contains("octet-stream") && {
            let path = url
                .split(['?', '#'])
                .next()
                .unwrap_or(&url)
                .to_ascii_lowercase();
            path.ends_with(".pdf") || path.ends_with(".epub")
        });
    if !content_type.is_empty() && !content_type.contains("html") && !is_book {
        return Err(Error::Unsupported(
            "This link is to a file, not a web page. Download it, then add the file.".to_string(),
        ));
    }
    let limit = if is_book { MAX_BOOK_BYTES } else { MAX_BYTES };
    let bytes = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => {
                Error::Unsupported("This web page is too large for Luce to read.".to_string())
            }
            error => network_error(error),
        })?;
    Ok((status, content_type, bytes, url))
}

/// Most pages of one article followed.
const MAX_PAGES: usize = 12;

/// Fetches the rest of an article set over several pages (a review in five parts), from the
/// first page's `html` at `url`, and adds each page's blocks after the last. Stops at a page that
/// doesn't come, repeats one, or reads as no article. Public for the benchmark.
pub fn fetch_following_pages(parsed: &mut Parsed, bytes: &[u8], content_type: &str, url: &str) {
    let agent: ureq::Agent = agent_config().build().into();
    let html = decode_page(bytes, &content_type.to_ascii_lowercase());
    fetch_following_with(&agent, parsed, &html, url);
}

fn fetch_following_with(agent: &ureq::Agent, parsed: &mut Parsed, html: &str, url: &str) {
    let mut seen = vec![url.trim_end_matches('/').to_string()];
    let mut html = html.to_string();
    let mut at = url.to_string();
    while seen.len() < MAX_PAGES {
        let Some(next) = next_page(&html, &at, url) else {
            return;
        };
        if seen.contains(&next.trim_end_matches('/').to_string()) {
            return;
        }
        seen.push(next.trim_end_matches('/').to_string());
        let Ok((status, content_type, bytes, landed)) = fetch_page(agent, &next) else {
            return;
        };
        let Ok(more) = read_response(status, &content_type, &bytes, &landed) else {
            return;
        };
        append_page(parsed, more);
        html = decode_page(&bytes, &content_type);
        at = landed;
    }
}

/// The next page of an article set over several, when its page links one: `rel="next"`, or a
/// page number's link to the page after this one. Only a page of the same article: on the same
/// site, at the first page's address with a page's number after it (`/2/`, `?page=2`,
/// `/page/2`), so a blog's link to its next post is never followed.
fn next_page(html: &str, url: &str, first: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let first_base = first
        .split(['?', '#'])
        .next()
        .unwrap_or(first)
        .trim_end_matches('/');
    let same_article = |candidate: &str| {
        let rest = candidate.strip_prefix(first_base)?;
        let rest = rest.trim_end_matches('/');
        let number = rest
            .trim_start_matches(['/', '?', '&'])
            .trim_start_matches("page")
            .trim_start_matches(['/', '=', '-'])
            .trim_start_matches("p=");
        (!rest.is_empty()
            && rest.len() <= 12
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit()))
        .then(|| candidate.to_string())
    };
    let linked = select(root, r#"link[rel="next"], a[rel="next"]"#)
        .iter()
        .filter_map(|el| el.attr("href"))
        .filter_map(|href| absolute(url, href))
        .find_map(|href| same_article(&href));
    linked.or_else(|| {
        let here = page_number(url, first_base);
        select(
            root,
            "a.post-page-numbers, .page-links a, .pagination a, nav[aria-label*=agination] a",
        )
        .iter()
        .filter_map(|a| absolute(url, a.attr("href")?))
        .filter_map(|href| same_article(&href))
        .find(|href| page_number(href, first_base) == here + 1)
    })
}

/// Which page of an article an address is: 1 for the first.
fn page_number(url: &str, first_base: &str) -> u32 {
    url.strip_prefix(first_base)
        .and_then(|rest| {
            let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        })
        .unwrap_or(1)
}

/// Adds a later page's blocks after an article's: its in-page links move with them, and a
/// picture the first pages already show isn't shown again.
fn append_page(parsed: &mut Parsed, more: Parsed) {
    let Some(chapter) = parsed.chapters.first_mut() else {
        return;
    };
    let shown: HashSet<String> = chapter
        .blocks
        .iter()
        .filter_map(|b| b.picture.as_deref().map(|p| p.file.clone()))
        .collect();
    let offset = chapter.blocks.len() as u32;
    let mut again = Vec::new();
    for mut block in more.chapters.into_iter().flat_map(|c| c.blocks) {
        if block
            .picture
            .as_deref()
            .is_some_and(|p| shown.contains(&p.file))
        {
            again.push(chapter.blocks.len());
        }
        for link in &mut block.links {
            if link.chapter == 0 {
                link.block += offset;
            }
        }
        chapter.blocks.push(block);
    }
    remove_blocks(chapter, &again);
}

/// Reads a page as the site answered it: its status, `Content-Type` and body. Public for the
/// article benchmark (`examples/article_bench.rs`), which reads saved pages the same way.
pub fn read_response(
    status: u16,
    content_type: &str,
    bytes: &[u8],
    url: &str,
) -> Result<Parsed, Error> {
    if !(200..300).contains(&status) {
        return Err(status_error(status));
    }
    let html = decode_page(bytes, &content_type.to_ascii_lowercase());
    parse_article_html(&html, url).map_err(|error| match error {
        Error::Empty => why_empty(&html),
        error => error,
    })
}

/// Why a page couldn't be fetched, said calmly: nothing went wrong in Luce, and the reader can
/// usually do something (check the link, the connection, or read it in a browser).
fn network_error(error: ureq::Error) -> Error {
    Error::Network(
        match error {
            ureq::Error::Timeout(_) => "This site took too long to answer. Try again later.",
            ureq::Error::HostNotFound => {
                "Luce couldn't find this site. Check the link, and that you're online."
            }
            ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => {
                "This link goes round in circles, so there's no page at the end of it."
            }
            ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
                "Luce couldn't make a safe connection to this site."
            }
            _ => "Luce couldn't reach this site. Check that you're online.",
        }
        .to_string(),
    )
}

/// What a site's answer means, when it isn't the page.
fn status_error(status: u16) -> Error {
    Error::Network(match status {
        401 | 403 => {
            "This site turns away apps like Luce, so its pages can only be read in a browser."
                .to_string()
        }
        404 | 410 => "This page isn't there. The link may be old, or mistyped.".to_string(),
        429 => "This site asked for fewer visits just now. Try again in a while.".to_string(),
        451 => "This page isn't offered where you are.".to_string(),
        500..=599 => "This site is having trouble just now. Try again later.".to_string(),
        status => format!("This site answered with error {status}, not the page."),
    })
}

/// Decodes a page using the charset from its header, else from its markup.
fn decode_page(bytes: &[u8], content_type: &str) -> String {
    let declared = content_type
        .split_once("charset=")
        .map(|(_, value)| value.trim_matches(['"', '\'', ' ']))
        .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()));
    match declared {
        Some(encoding) => encoding.decode(bytes).0.into_owned(),
        None => decode_markup(bytes),
    }
}

/// Reads a downloaded page as an article. `url` is where it came from: it names the page when
/// it has no title of its own, and its links and pictures are taken against it.
pub fn parse_article_html(html: &str, url: &str) -> Result<Parsed, Error> {
    let mut document = Html::parse_document(html);
    let mut meta = page_meta(&document, url);
    let mut author = page_author(&document);
    // Layer 1: normalize platform metadata and strip known site chrome before extraction.
    templates::prepare(&mut document, url, &mut meta, &mut author);
    let title = page_title(&document, url, meta.site.as_deref());
    let language = page_language(&document);
    let rtl_page = page_rtl(&document);
    let targets = link_targets(&document);
    clean(&mut document, &targets);

    let inline_css = crate::writing::InlineCss::from_document(&document);
    // Layer 1: declarative, self-healing platform template extraction.
    if let Some(hit) = templates::extract(&document, url, &targets, &mut meta, &mut author) {
        let final_title = hit.title.unwrap_or_else(|| title.clone());
        let final_author = hit.author.or_else(|| author.clone());
        let blocks = tidy(hit.blocks, &final_title, final_author.as_deref(), &meta);
        if count_words(&blocks) >= hit.min_words {
            return Ok(finish_article(
                blocks,
                final_title,
                final_author,
                language,
                rtl_page,
                meta,
                html,
            ));
        }
    }

    for root in content_candidates(&document) {
        let total = text_len(root);
        let decisions = crate::decisions::classify_subtree(root, &targets);
        let skip = |el: ElementRef<'_>| {
            el.id() != root.id()
                && !decisions.is_protected(el)
                && (is_chrome(el, &targets)
                    || ((is_chrome_named(el) || is_link_list(el, &targets))
                        && text_len(el) * 2 < total)
                    || decisions.should_drop(el))
        };
        let blocks = html::extract_styled(root, &HashSet::new(), &skip, &inline_css).blocks;
        let blocks = tidy(blocks, &title, author.as_deref(), &meta);
        if count_words(&blocks) >= MIN_WORDS {
            return Ok(finish_article(
                blocks, title, author, language, rtl_page, meta, html,
            ));
        }
    }
    Err(Error::Empty)
}

/// Reads a piece of a page as an article, however short: a reader's selection, a newsletter's
/// body. Nothing in it is taken for the page's furniture. `Empty` when it holds no words and no
/// pictures.
pub fn parse_fragment(html: &str, title: &str, url: &str) -> Result<Parsed, Error> {
    let mut document = Html::parse_document(html);
    let targets = link_targets(&document);
    clean(&mut document, &targets);
    let css = crate::writing::InlineCss::from_document(&document);
    let blocks =
        html::extract_styled(html::body(&document), &HashSet::new(), &|_| false, &css).blocks;
    if blocks
        .iter()
        .all(|b| b.text.trim().is_empty() && b.picture.is_none())
    {
        return Err(Error::Empty);
    }
    let meta = ArticleMeta {
        url: url.to_string(),
        ..Default::default()
    };
    Ok(finish_article(
        blocks,
        title.to_string(),
        None,
        None,
        None,
        meta,
        html,
    ))
}

fn finish_article(
    mut blocks: Vec<Block>,
    title: String,
    author: Option<String>,
    language: Option<String>,
    rtl_page: Option<bool>,
    meta: ArticleMeta,
    html: &str,
) -> Parsed {
    insert_hero_figure(&mut blocks, &meta, &title);
    tex::apply_to_blocks(&mut blocks);
    let language = language.or_else(|| script_language(&blocks));
    let rtl = rtl_page.unwrap_or_else(|| language.as_deref().is_some_and(crate::rtl_language));
    let mut chapter = Chapter {
        title,
        blocks,
        depth: 0,
        section: None,
    };
    resolve_links(&mut chapter, &meta.url);
    Parsed {
        kind: Kind::Article,
        title: chapter.title.clone(),
        author,
        language,
        chapters: vec![chapter],
        cover: None,
        sheets: Vec::new(),
        pictures: Vec::new(),
        face: None,
        fonts: Vec::new(),
        rtl,
        writing: crate::Writing::Across,
        overlay: None,
        article: Some(meta),
        pls: None,
        regions: None,
        pagelist: None,
        renditions: None,
        original_html: Some(html.to_string()),
        original_file: None,
    }
}

/// Inserts the article's lead / hero image (`og:image` or platform cover) as an opening banner
/// figure when it is not already present in the body (deduped by exact URL, filename stem, or
/// Twitter PBS media ID).
fn insert_hero_figure(blocks: &mut Vec<Block>, meta: &ArticleMeta, title: &str) {
    let Some(lead) = meta.lead.as_deref() else {
        return;
    };
    let lower = lead.to_ascii_lowercase();
    let substack_social_card = (lower.contains("substackcdn.com")
        || lower.contains("substack.com"))
        && (lower.contains("post_preview")
            || lower.contains("og_image")
            || lower.contains("og-image")
            || lower.contains("open-graph")
            || lower.contains("open_graph"));
    let auto_social_card = substack_social_card
        || lower.contains("opengraph.githubassets.com")
        || lower.contains("/sharing/default")
        || lower.contains("default-og")
        || lower.contains("default_og");
    let branded_when_body_opens_with_figure =
        blocks.first().is_some_and(|b| b.kind == BlockKind::Figure)
            && (lower.contains("/branded_news/") || lower.contains("overlay-base64="));
    if lower.contains("favicon")
        || lower.ends_with(".ico")
        || lower.starts_with("data:")
        || lower.contains("arxiv-logo")
        || lower.contains("/logo.")
        || lower.contains("-logo.")
        || auto_social_card
        || branded_when_body_opens_with_figure
    {
        return;
    }
    let already = blocks.iter().filter_map(|b| b.picture.as_deref()).any(|p| {
        let resolved = absolute(&meta.url, &p.file).unwrap_or_else(|| p.file.clone());
        resolved == lead
            || p.file == lead
            || same_picture(&resolved, lead)
            || templates::same_pbs_media(&resolved, lead)
    });
    if already {
        return;
    }
    blocks.insert(
        0,
        Block::figure(Picture {
            file: lead.to_string(),
            alt: title.to_string(),
            width: 0,
            height: 0,
            page: None,
        }),
    );
}

/// Titles of the pages sites show instead of the one asked for, while they check for a person.
const CHECKS: &[&str] = &[
    "just a moment",
    "checking your browser",
    "human verification",
    "are you a robot",
    "attention required",
    "access denied",
    "please verify you are a human",
    "security check",
];

/// Why a page that answered has no article: the site showed a check for a person instead, or
/// the page is put together by scripts as it opens, or it simply has too few words.
fn why_empty(html: &str) -> Error {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let title = select(root, "title")
        .first()
        .map(|t| element_text(*t).to_lowercase())
        .unwrap_or_default();
    if CHECKS.iter().any(|check| title.contains(check)) {
        return Error::Unreadable(
            "This site wants to check for a person first, so its pages can only be read in a browser."
                .to_string(),
        );
    }
    let body = html::body(&document);
    let words: usize = body
        .text()
        .map(crate::words_in)
        .sum::<usize>()
        .saturating_sub(
            select(body, "script, style, noscript")
                .iter()
                .map(|el| el.text().map(crate::words_in).sum::<usize>())
                .sum(),
        );
    let scripts: usize = select(root, "script")
        .iter()
        .map(|el| el.text().map(str::len).sum::<usize>() + 1)
        .sum();
    if words < MIN_WORDS && (scripts > 20_000 || !select(body, "noscript").is_empty()) {
        return Error::Unreadable(
            "This page puts itself together with scripts as it opens, so there's no article in it for Luce to read."
                .to_string(),
        );
    }
    Error::Empty
}

/// Lines a page's furniture says, never an article's words: kept out wherever they stand
/// alone as a block. Compared lowercased, without trailing punctuation.
const FURNITURE: &[&str] = &[
    "advertisement",
    "skip to content",
    "skip to main content",
    "link copied",
    "copy link",
    "copy url",
    "share",
    "share this",
    "share this article",
    "share this story",
    "share on facebook",
    "share on twitter",
    "reuse this content",
    "explore more on these topics",
    "keep exploring",
    "related",
    "related articles",
    "related stories",
    "more on this story",
    "most read",
    "most popular",
    "read more",
    "read later",
    "comments",
    "show comments",
    "sign up",
    "subscribe",
    "upgrade to paid",
    "listen to this article",
    "table of contents",
    "contents",
    "toggle",
    "close",
    "advertisement - scroll to continue",
    "skip advertisement",
    "already a subscriber? log in",
];

/// How lines a paywall or a player sets begin: kept out where they stand alone.
const FURNITURE_OPENINGS: &[&str] = &[
    "listen to this article",
    "listen to this story",
    "you have a preview view of this article",
    "thank you for your patience while we verify access",
    "already a subscriber",
    "want all of the times",
    "subscribe to continue",
    "to continue reading",
    "create a free account",
    "this article is for subscribers",
    "sign up for our",
    "get our newsletter",
    "upgrade to paid",
    "click to tell google to prioritize",
    "advertisement",
];

/// Normalizes smart quotes, dashes, and non-breaking/thin spaces for title & furniture matching.
fn fold_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{00a0}' | '\u{2007}' | '\u{2009}' | '\u{202f}' => normalized.push(' '),
            '“' | '”' | '„' | '«' | '»' => normalized.push('"'),
            '‘' | '’' | '‚' | 'ʼ' => normalized.push('\''),
            '—' | '–' | '−' => normalized.push('-'),
            _ => normalized.push(c),
        }
    }
    collapse(&normalized)
        .trim_end_matches(['.', ':', '!', '…'])
        .to_lowercase()
}

/// The blocks as an article reads: furniture lines gone, the title's own heading and the byline
/// and date the page sets under it gone (the shelf and the opener say them), figures whose
/// pictures can't be fetched gone, and text set as one preformatted run of prose read as the
/// paragraphs it is.
fn tidy(blocks: Vec<Block>, title: &str, author: Option<&str>, meta: &ArticleMeta) -> Vec<Block> {
    let title_folded = fold_text(title);
    let author_folded = author.map(fold_text).filter(|a| !a.is_empty());
    let first_long = blocks
        .iter()
        .position(|b| b.kind == BlockKind::Paragraph && crate::words_in(&b.text) >= 25)
        .unwrap_or(blocks.len());
    // A picture a page shows three times or more is a placeholder or an icon, not a figure.
    let mut shown: HashMap<String, usize> = HashMap::new();
    for picture in blocks.iter().filter_map(|b| b.picture.as_deref()) {
        *shown.entry(picture.file.clone()).or_insert(0) += 1;
    }
    let mut last_picture: Option<(String, usize)> = None;
    let mut kept: Vec<Block> = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.into_iter().enumerate() {
        if let Some(picture) = &block.picture {
            // The same picture again straight after itself (a page's copy for small screens).
            // Or the same picture cut another way, straight after (`x_w1920.webp`, `x_w1040.webp`).
            let again = last_picture.as_ref().is_some_and(|(file, at)| {
                (*file == picture.file && kept.len() - at <= 2)
                    || (kept.len() - at == 1 && same_picture(file, &picture.file))
            });
            if again || shown.get(&picture.file).is_some_and(|n| *n >= 3) {
                continue;
            }
            last_picture = Some((picture.file.clone(), kept.len()));
        }
        let folded = fold_text(&block.text);
        // Drop punctuation-only / dummy headings (e.g. Substack's empty `<h3>...</h3>` subtitle).
        if block.kind == BlockKind::Heading && !block.text.chars().any(char::is_alphanumeric) {
            continue;
        }
        // The head of the article, where a byline and a date stand: before its first long
        // paragraph, or among its first dozen blocks.
        let head = index < first_long.max(12);
        let opening = |line: &str| {
            line.split_whitespace().count() <= 40
                && FURNITURE_OPENINGS
                    .iter()
                    .any(|start| line.starts_with(start))
        };
        if block.kind != BlockKind::Figure
            && (FURNITURE.contains(&folded.as_str()) || opening(&folded))
        {
            continue;
        }
        // The same line again straight after itself (a caption a page sets twice, for two
        // screen sizes).
        if matches!(block.kind, BlockKind::Caption | BlockKind::Paragraph)
            && !block.code
            && block.table.is_none()
            && kept
                .last()
                .is_some_and(|last| last.kind == block.kind && last.text == block.text)
        {
            continue;
        }
        if head && block.kind == BlockKind::Heading && folded == title_folded {
            continue;
        }
        if head
            && block.kind != BlockKind::Figure
            && is_byline(&folded, author_folded.as_deref(), meta)
        {
            continue;
        }
        if let Some(picture) = &block.picture
            && !wanted_picture(picture)
        {
            continue;
        }
        kept.push(block);
    }
    reflow_preformatted(kept)
}

/// Fewest lines in a preformatted run that may be prose set with hard line ends.
const PROSE_RUN_LINES: usize = 12;

/// A long run of preformatted lines that is prose (a text file served as a page: lib.ru, old
/// mailing lists), read as paragraphs: a paragraph ends at a line well short of the run's usual
/// width. Code and verse (short lines, symbols) stay as they are.
fn reflow_preformatted(blocks: Vec<Block>) -> Vec<Block> {
    let preformatted = |b: &Block| b.code && b.kind == BlockKind::Verse && b.links.is_empty();
    let mut out = Vec::with_capacity(blocks.len());
    let mut run: Vec<Block> = Vec::new();
    let flush = |run: &mut Vec<Block>, out: &mut Vec<Block>| {
        if is_prose(run) {
            out.extend(reflow(run));
        } else {
            out.append(run);
        }
        run.clear();
    };
    for block in blocks {
        if preformatted(&block) {
            run.push(block);
        } else {
            flush(&mut run, &mut out);
            out.push(block);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// The usual width of a run's lines: the median length in characters.
fn usual_width(run: &[Block]) -> usize {
    let mut lengths: Vec<usize> = run.iter().map(|b| b.text.chars().count()).collect();
    lengths.sort_unstable();
    lengths.get(lengths.len() / 2).copied().unwrap_or(0)
}

fn is_prose(run: &[Block]) -> bool {
    if run.len() < PROSE_RUN_LINES {
        return false;
    }
    let chars: usize = run.iter().map(|b| b.text.chars().count()).sum();
    let symbols = run
        .iter()
        .flat_map(|b| b.text.chars())
        .filter(|c| "{}();=<>[]$#|\\/_".contains(*c))
        .count();
    let letters = run
        .iter()
        .flat_map(|b| b.text.chars())
        .filter(|c| c.is_alphabetic())
        .count();
    let words: usize = run.iter().map(|b| crate::words_in(&b.text)).sum();
    usual_width(run) >= 50 && words >= 200 && symbols * 100 < chars && letters * 100 >= chars * 70
}

fn reflow(run: &[Block]) -> Vec<Block> {
    let width = usual_width(run);
    let mut paragraphs = Vec::new();
    let mut line = String::new();
    for block in run {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(block.text.trim());
        if block.text.chars().count() * 4 < width * 3 {
            paragraphs.extend(Block::new(BlockKind::Paragraph, &std::mem::take(&mut line)));
        }
    }
    paragraphs.extend(Block::new(BlockKind::Paragraph, &line));
    paragraphs
}

/// Two addresses for one picture in two sizes or crops:
/// - the same filename stem before `_` (at least 12 characters),
/// - the same Wikimedia thumbnail filename after stripping `\d+px-`,
/// - a shared high-entropy hex/UUID media-ID path segment (Guardian, New Yorker, etc.), or
/// - the same directory with a shared >= 20-char filename prefix at `-`/`_` (e.g. `-Social` vs `-Lede`).
fn same_picture(a: &str, b: &str) -> bool {
    fn path_of(src: &str) -> &str {
        src.split(['?', '#']).next().unwrap_or(src)
    }
    fn name_of(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }
    fn stem_u(name: &str) -> &str {
        name.split('_').next().unwrap_or(name)
    }
    fn strip_px(name: &str) -> &str {
        if let Some((digits, rest)) = name.split_once("px-")
            && !digits.is_empty()
            && digits.chars().all(|c| c.is_ascii_digit())
        {
            rest
        } else {
            name
        }
    }
    fn strip_ext(name: &str) -> &str {
        name.rsplit_once('.').map_or(name, |(s, _)| s)
    }
    fn dir_of(path: &str) -> Option<&str> {
        path.rsplit_once('/').map(|(d, _)| d)
    }

    let (pa, pb) = (path_of(a), path_of(b));
    let (na, nb) = (name_of(pa), name_of(pb));

    // 1. Existing stem-before-`_` rule (>= 12 chars).
    let (ua, ub) = (stem_u(na), stem_u(nb));
    if ua.len() >= 12 && ua == ub {
        return true;
    }

    // 2. Wikimedia thumbnail width prefix (`1280px-FullMoon2010.jpg` vs `960px-FullMoon2010.jpg`).
    let (wa, wb) = (strip_ext(strip_px(na)), strip_ext(strip_px(nb)));
    if wa.len() >= 8
        && wa == wb
        && !matches!(
            wa.to_ascii_lowercase().as_str(),
            "master" | "original" | "default" | "image" | "thumbnail" | "thumb" | "index"
        )
        && !wa.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }

    // 3. Shared high-entropy hex/UUID media ID path segment (e.g. Guardian 40-hex, New Yorker 24-hex).
    let is_media_id = |seg: &str| {
        seg.len() >= 20
            && seg.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
            && seg.bytes().filter(u8::is_ascii_digit).count() >= 4
            && seg.bytes().filter(u8::is_ascii_alphabetic).count() >= 4
    };
    let ids_a: Vec<&str> = pa.split('/').filter(|s| is_media_id(s)).collect();
    if !ids_a.is_empty() && pb.split('/').any(|s| ids_a.contains(&s)) {
        return true;
    }

    // 4. Same host + directory with a shared >= 20-char filename prefix at a `-`/`_` boundary.
    if let (Some(da), Some(db)) = (dir_of(pa), dir_of(pb))
        && da == db
    {
        let (sa, sb) = (strip_ext(na), strip_ext(nb));
        let common = sa
            .bytes()
            .zip(sb.bytes())
            .take_while(|(x, y)| x == y)
            .count();
        if common >= 20 {
            let at_boundary = |s: &str, n: usize| {
                n == s.len()
                    || matches!(s.as_bytes().get(n), Some(b'-' | b'_' | b'.'))
                    || matches!(s.as_bytes().get(n.saturating_sub(1)), Some(b'-' | b'_'))
            };
            if at_boundary(sa, common) && at_boundary(sb, common) {
                return true;
            }
        }
    }

    false
}

/// A short line at the head of an article that only says who wrote it or when.
fn is_byline(folded: &str, author: Option<&str>, meta: &ArticleMeta) -> bool {
    let words: Vec<&str> = folded
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .collect();
    if words.len() > 16 {
        return false;
    }
    let has_meta_cue = folded.contains("reading time")
        || folded.contains("min read")
        || folded.contains("author:")
        || folded.contains("date:");
    if words.len() > 12 && !has_meta_cue {
        return false;
    }
    let bare = folded.strip_prefix("by ").unwrap_or(folded).trim();
    if let Some(author) = author
        && (bare == author
            || (bare.starts_with(&format!("{author} ")) && bare.len() < author.len() + 12)
            || (has_meta_cue && folded.contains(author)))
    {
        return true;
    }
    looks_like_date(folded) && (meta.published.is_some() || words.len() <= 6 || has_meta_cue)
}

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// "November 6, 2026", "6 Nov 2026", "2026-11-06", "Updated 3 hours ago" and the like.
fn looks_like_date(folded: &str) -> bool {
    let words: Vec<&str> = folded
        .split(|c: char| c.is_whitespace() || c == ',' || c == '·' || c == '|')
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 10 {
        return false;
    }
    let year = words.iter().any(|w| {
        let digits: String = w.chars().take(4).collect();
        digits.len() == 4
            && digits.chars().all(|c| c.is_ascii_digit())
            && (digits.starts_with("20") || digits.starts_with("19"))
    });
    let month = words
        .iter()
        .any(|w| MONTHS.iter().any(|m| w.starts_with(m) && w.len() <= 10));
    let ago = folded.ends_with(" ago");
    // 2026-11-06, 15.11.2026, 11/15/2026: a run of digits in three parts.
    let numeric = words.iter().any(|w| {
        let parts: Vec<&str> = w.trim_end_matches(',').split(['-', '.', '/']).collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 4 && p.chars().all(|c| c.is_ascii_digit()))
            && parts.iter().any(|p| p.len() == 4)
    });
    (year && month) || ago || numeric
}

/// A figure worth fetching: a picture the page means as one, not a drawing kept inline (an
/// icon set in SVG) or a picture too small to be more than an icon.
fn wanted_picture(picture: &crate::Picture) -> bool {
    if let Some(markup) = picture.file.strip_prefix(html::INLINE_SVG) {
        let (w, h) = crate::epub::svg_size(markup.as_bytes());
        return w >= 160 && h >= 80;
    }
    let tiny = |n: u32| n > 0 && n < 48;
    !(tiny(picture.width) || tiny(picture.height))
}

/// The page's address and what its markup says of it: site, date, lead picture, summary.
fn page_meta(document: &Html, url: &str) -> ArticleMeta {
    let root = document.root_element();
    let canonical = select(root, r#"link[rel="canonical"]"#)
        .iter()
        .filter_map(|el| el.attr("href"))
        .find_map(|href| absolute(url, href))
        .filter(|canonical| canonical.starts_with("http"));
    let site = meta_content(document, r#"meta[property="og:site_name"]"#)
        .or_else(|| meta_content(document, r#"meta[name="application-name"]"#))
        .or_else(|| host_of(url).map(|host| host.trim_start_matches("www.").to_string()));
    let published = meta_content(document, r#"meta[property="article:published_time"]"#)
        .or_else(|| meta_content(document, r#"meta[name="date"]"#))
        .or_else(|| meta_content(document, r#"meta[itemprop="datePublished"]"#))
        .or_else(|| {
            select(root, r#"script[type="application/ld+json"]"#)
                .iter()
                .find_map(|el| json_ld_string(&el.text().collect::<String>(), "datePublished"))
        })
        .or_else(|| {
            select(root, "time[datetime]")
                .first()
                .and_then(|el| el.attr("datetime"))
                .map(collapse)
        })
        .filter(|date| !date.is_empty());
    let lead = meta_content(document, r#"meta[property="og:image"]"#)
        .or_else(|| meta_content(document, r#"meta[name="twitter:image"]"#))
        .and_then(|src| absolute(url, &src));
    let summary = meta_content(document, r#"meta[property="og:description"]"#)
        .or_else(|| meta_content(document, r#"meta[name="description"]"#));
    let partial = select(root, r#"script[type="application/ld+json"]"#)
        .iter()
        .any(|el| {
            let json: String = el.text().collect::<String>().split_whitespace().collect();
            json.contains(r#""isAccessibleForFree":false"#)
                || json
                    .to_ascii_lowercase()
                    .contains(r#""isaccessibleforfree":"false""#)
        })
        || meta_content(document, r#"meta[property="article:content_tier"]"#)
            .is_some_and(|tier| tier.eq_ignore_ascii_case("locked"));
    ArticleMeta {
        url: canonical.unwrap_or_else(|| url.to_string()),
        site,
        published,
        lead,
        summary,
        partial,
    }
}

/// The host of an http or https address.
pub(crate) fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

/// `href` taken against the page at `base`: an absolute http(s) address, or None for anything
/// else (`javascript:`, `mailto:`, a fragment alone).
pub(crate) fn absolute(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_string());
    }
    // Another scheme (`mailto:`, `javascript:`, `tel:`): a colon before any slash.
    let colon = lower.find(':');
    if colon.is_some_and(|c| lower.find(['/', '?', '#']).is_none_or(|slash| c < slash)) {
        return None;
    }
    let (scheme, rest) = base.split_once("://")?;
    if href.starts_with('?') {
        return Some(format!(
            "{}{href}",
            base.split(['?', '#']).next().unwrap_or(base)
        ));
    }
    if let Some(protocol_relative) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{protocol_relative}"));
    }
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..host_end]);
    if href.starts_with('/') {
        return Some(format!("{origin}{href}"));
    }
    let path = rest[host_end..].split(['?', '#']).next().unwrap_or("");
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    let (href_path, tail) = match href.find(['?', '#']) {
        Some(at) => (&href[..at], &href[at..]),
        None => (href, ""),
    };
    for part in href_path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let trailing = if href_path.ends_with('/') && !parts.is_empty() {
        "/"
    } else {
        ""
    };
    Some(format!("{origin}/{}{trailing}{tail}", parts.join("/")))
}

/// The page's language: its root's `lang`, else what its head declares.
fn page_language(document: &Html) -> Option<String> {
    let root = document.root_element();
    root.attr("lang")
        .or_else(|| root.attr("xml:lang"))
        .map(collapse)
        .or_else(|| meta_content(document, r#"meta[http-equiv="content-language" i]"#))
        .or_else(|| {
            meta_content(document, r#"meta[property="og:locale"]"#).map(|l| l.replace('_', "-"))
        })
        .map(|lang| lang.split(',').next().unwrap_or("").trim().to_string())
        .filter(|lang| !lang.is_empty() && lang.len() <= 20)
}

/// Which way the page's lines run, when its root or body says (`dir`).
fn page_rtl(document: &Html) -> Option<bool> {
    let root = document.root_element();
    [Some(root), Some(html::body(document))]
        .into_iter()
        .flatten()
        .find_map(|el| el.attr("dir"))
        .and_then(|dir| match dir.trim().to_ascii_lowercase().as_str() {
            "rtl" => Some(true),
            "ltr" => Some(false),
            _ => None,
        })
}

/// A page that names no language, by the script most of its letters are in: only the scripts
/// that say the language plainly (kana is Japanese, Hangul Korean, Thai, Arabic, Hebrew; Han
/// with no kana, Chinese).
fn script_language(blocks: &[Block]) -> Option<String> {
    let mut counts = [0usize; 7];
    let mut letters = 0usize;
    for c in blocks.iter().flat_map(|b| b.text.chars()).take(20_000) {
        if !c.is_alphabetic() {
            continue;
        }
        letters += 1;
        let slot = match c as u32 {
            0x3040..=0x30FF => 0,
            0xAC00..=0xD7AF | 0x1100..=0x11FF => 1,
            0x0E00..=0x0E7F => 2,
            0x0600..=0x06FF | 0x0750..=0x077F => 3,
            0x0590..=0x05FF => 4,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => 5,
            _ => 6,
        };
        counts[slot] += 1;
    }
    if letters == 0 {
        return None;
    }
    let share = |n: usize| n * 100 / letters;
    let tag = if share(counts[0]) >= 5 && share(counts[0] + counts[5]) >= 30 {
        "ja"
    } else if share(counts[1]) >= 30 {
        "ko"
    } else if share(counts[2]) >= 30 {
        "th"
    } else if share(counts[3]) >= 30 {
        "ar"
    } else if share(counts[4]) >= 30 {
        "he"
    } else if share(counts[5]) >= 30 {
        "zh"
    } else {
        return None;
    };
    Some(tag.to_string())
}

/// Anchor ids that point to page chrome rather than footnotes or article sections.
const CHROME_ANCHOR_IDS: &[&str] = &[
    "comments",
    "comment",
    "respond",
    "disqus_thread",
    "feedback",
    "footer",
    "header",
    "sidebar",
    "subscribe",
    "newsletter",
    "nav",
    "navigation",
    "menu",
    "search",
    "top",
    "main",
    "content",
    "skip",
];

/// Every id an in-page link points at (`href="#id"`): where notes and sections stand, which
/// cleaning must keep.
fn link_targets(document: &Html) -> HashSet<String> {
    select(document.root_element(), "a[href]")
        .iter()
        .filter_map(|a| a.attr("href"))
        .filter_map(|href| href.trim().strip_prefix('#'))
        .filter(|id| !id.is_empty())
        .map(|id| {
            percent_encoding::percent_decode_str(id)
                .decode_utf8_lossy()
                .into_owned()
        })
        .filter(|id| !CHROME_ANCHOR_IDS.contains(&id.to_ascii_lowercase().as_str()))
        .collect()
}

/// Classes whose elements are a page's machinery, never its text: edit links, navigation boxes,
/// what a page leaves out of print, text only a screen reader is given, pagers.
const MACHINERY: &[&str] = &[
    "mw-editsection",
    "navbox",
    "vertical-navbox",
    "navbox-styles",
    "noprint",
    "catlinks",
    "printfooter",
    "sistersitebox",
    "mw-jump-link",
    "mw-authority-control",
    "authority-control",
    "u-hidden",
    "is-hidden",
    "katex-html",
    "MathJax_Preview",
    "mjx-chtml",
];

/// Classes of words given only to a screen reader.
const SCREEN_READER: &[&str] = &[
    "sr-only",
    "visually-hidden",
    "visuallyhidden",
    "screen-reader-text",
    "screen-reader-only",
    "a11y-hidden",
];

/// Elements that sit inside a line of text.
const INLINE: &[&str] = &[
    "span", "a", "em", "strong", "b", "i", "small", "abbr", "sup", "sub", "label",
];

/// Ids of the same.
const MACHINERY_IDS: &[&str] = &["siteSub", "contentSub", "jump-to-nav", "catlinks", "toc"];

/// Takes out what no reading of the page would keep, wherever it stands: a page's machinery,
/// text hidden from sight, pictures too small to be more than icons (a flag in a table's cell
/// would keep the table from reading as a grid), and drawings that are icons.
fn clean(document: &mut Html, targets: &HashSet<String>) {
    let mut gone = Vec::new();
    for el in document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
    {
        let e = el.value();
        let name = e.name();
        let holds_target = || {
            el.descendants()
                .filter_map(ElementRef::wrap)
                .filter_map(|d| d.value().id())
                .any(|id| targets.contains(id))
        };
        // Words given only to a screen reader go when they stand as a line or say what a link
        // does ("opens in a new tab"); inline, they may be the text's own ("1/2" sets its
        // slash so).
        let unseen = e.classes().any(|class| SCREEN_READER.contains(&class))
            && (!INLINE.contains(&name)
                || el
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .take(4)
                    .any(|a| matches!(a.value().name(), "a" | "button")));
        let machinery = unseen
            || e.classes().any(|class| MACHINERY.contains(&class))
            || e.id().is_some_and(|id| MACHINERY_IDS.contains(&id));
        let hidden =
            e.attr("aria-hidden") == Some("true") && text_len(el) < 300 && !has_picture(el);
        let icon = matches!(name, "img" | "amp-img") && {
            let size = |attr: &str| e.attr(attr).map_or(0, html::css_pixels);
            let (w, h) = (size("width"), size("height"));
            let in_cell = el
                .ancestors()
                .filter_map(ElementRef::wrap)
                .any(|a| matches!(a.value().name(), "td" | "th"));
            let image_map = e.attr("usemap").is_some();
            image_map || (w > 0 && w < 48) || (h > 0 && h < 48) || (in_cell && w.max(h) <= 64)
        };
        let role = e.attr("role").unwrap_or("").to_ascii_lowercase();
        let furniture_role = matches!(
            role.as_str(),
            "navigation"
                | "menu"
                | "menubar"
                | "search"
                | "alert"
                | "alertdialog"
                | "dialog"
                | "banner"
                | "contentinfo"
                | "tooltip"
        ) && !holds_target();
        // A recording or film on a web page isn't fetched, so it can't be played: it goes,
        // rather than being named where it stood as a book's is.
        let media = matches!(name, "audio" | "video");
        if machinery || hidden || icon || furniture_role || media {
            gone.push(el.id());
        }
    }
    for id in gone {
        if let Some(mut node) = document.tree.get_mut(id) {
            node.detach();
        }
    }
}

fn has_picture(el: ElementRef<'_>) -> bool {
    el.descendants()
        .filter_map(ElementRef::wrap)
        .any(|d| matches!(d.value().name(), "img" | "picture" | "figure"))
}

/// Furniture by tag: navigation, forms, asides, a page's footer; a header that holds navigation
/// or is mostly links (the site's, not the article's own header with its title and standfirst).
fn is_chrome(el: ElementRef<'_>, targets: &HashSet<String>) -> bool {
    match el.value().name() {
        "nav" | "form" | "footer" | "aside" => !holds_note(el, targets),
        "header" => !select(el, "nav").is_empty() || link_share(el) * 2 > text_len(el).max(1),
        _ => false,
    }
}

/// Whether an element holds where an in-page link points: a footnote, an endnote.
fn holds_note(el: ElementRef<'_>, targets: &HashSet<String>) -> bool {
    el.descendants()
        .filter_map(ElementRef::wrap)
        .filter_map(|d| d.value().id())
        .any(|id| targets.contains(id))
        && select(el, "nav").is_empty()
}

/// How much of an element's text is the text of its links.
fn link_share(el: ElementRef<'_>) -> usize {
    select(el, "a").iter().map(|a| text_len(*a)).sum()
}

/// A list, box or table that is mostly links with no prose of its own: a menu, a set of
/// related stories, a box of other pages. A list holding notes is kept.
fn is_link_list(el: ElementRef<'_>, targets: &HashSet<String>) -> bool {
    if !matches!(
        el.value().name(),
        "ul" | "ol" | "div" | "section" | "table" | "dl" | "p"
    ) {
        return false;
    }
    let total = text_len(el);
    if total == 0 || link_share(el) * 10 < total * 6 {
        return false;
    }
    // A paragraph that is all link is part of the text unless it is short (a "Read more" line).
    if el.value().name() == "p" {
        return total < 80 && link_share(el) * 10 >= total * 9;
    }
    let prose = select(el, "p")
        .iter()
        .any(|p| text_len(*p).saturating_sub(link_share(*p)) >= 120);
    !prose && !holds_note(el, targets)
}

/// Points each link at where it goes: a place in the article for `#id` (a note when it lands in
/// a footnote or reads like a note's mark), else the page it names, kept by its address with
/// no place (`chapter` past the book's end, which every Luce passes over), to open in a browser.
fn resolve_links(chapter: &mut Chapter, url: &str) {
    let mut at: HashMap<String, (u32, bool)> = HashMap::new();
    for (index, block) in chapter.blocks.iter().enumerate() {
        let note = block
            .ids
            .iter()
            .any(|id| id == html::NOTE_ID || is_note_id(id));
        for id in &block.ids {
            at.entry(id.clone()).or_insert((index as u32, note));
        }
    }
    let page = url.split('#').next().unwrap_or(url);
    for block in &mut chapter.blocks {
        block.ids = Vec::new();
        block.spans = Vec::new();
        let text = block.text.clone();
        block.links.retain_mut(|link| {
            let href = link.href.trim().to_string();
            let fragment = match href.split_once('#') {
                Some((before, id))
                    if before.is_empty() || absolute(url, before).as_deref() == Some(page) =>
                {
                    Some(id)
                }
                _ => None,
            };
            if let Some(id) = fragment {
                let id = percent_encoding::percent_decode_str(id).decode_utf8_lossy();
                let Some(&(target, note)) = at.get(id.as_ref()) else {
                    return false;
                };
                let words = text
                    .get(link.start as usize..link.end as usize)
                    .unwrap_or("");
                link.chapter = 0;
                link.block = target;
                link.note |= note || reads_like_note_mark(words);
                link.href = String::new();
                return true;
            }
            match absolute(url, &href) {
                Some(address) => {
                    link.chapter = OUTSIDE;
                    link.block = 0;
                    link.note = false;
                    link.href = address;
                    true
                }
                None => false,
            }
        });
    }
}

/// A link's `chapter` when it leaves the article for another page: past any book's end, so a
/// Luce that doesn't open pages passes over it.
pub const OUTSIDE: u32 = u32::MAX;

/// Ids pages give their notes: `fn1`, `cite_note-3`, `footnote-2`, `easy-footnote-bottom-1`.
fn is_note_id(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    [
        "fn",
        "cite_note",
        "footnote",
        "endnote",
        "easy-footnote",
        "ftn",
        "note-",
        "en",
    ]
    .iter()
    .any(|prefix| {
        id.strip_prefix(prefix).is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '_' || c == ':')
        })
    })
}

/// A link whose words are a note's mark: "1", "[12]", "*", "†", "a".
fn reads_like_note_mark(words: &str) -> bool {
    let bare = words.trim().trim_matches(['[', ']', '(', ')']);
    !bare.is_empty()
        && bare.chars().count() <= 4
        && bare
            .chars()
            .all(|c| c.is_ascii_digit() || "*†‡§¶".contains(c) || c.is_ascii_lowercase())
}

/// Most pictures fetched for one article; figures past them go.
const MAX_PICTURES: usize = 80;
/// Largest picture fetched, in bytes.
const MAX_PICTURE_BYTES: u64 = 12 * 1024 * 1024;
/// Most bytes of pictures kept for one article.
const MAX_PICTURES_BYTES: usize = 80 * 1024 * 1024;
/// A picture smaller than this on either side is an icon or a tracker, not a figure.
const MIN_FIGURE: u32 = 48;
/// Pictures fetched at once.
const PICTURE_FETCHES: usize = 6;

/// Fetches the pictures an article's figures show, from where its page is (`Parsed::article`),
/// as an import does: each once, at most `MAX_PICTURES`, kept as `p<n>.<ext>` in
/// `Parsed::pictures` with their sizes. A figure whose picture can't be fetched or shown (gone,
/// too big, a format Luce doesn't draw, an icon after all) goes, and links past it move back.
pub fn fetch_pictures(parsed: &mut Parsed) {
    let agent: ureq::Agent = agent_config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    fetch_pictures_with(&agent, parsed);
}

fn fetch_pictures_with(agent: &ureq::Agent, parsed: &mut Parsed) {
    let Some(base) = parsed.article.as_ref().map(|meta| meta.url.clone()) else {
        return;
    };
    let mut sources: Vec<String> = Vec::new();
    for picture in parsed
        .chapters
        .iter()
        .flat_map(|c| &c.blocks)
        .filter_map(|b| b.picture.as_deref())
    {
        if !sources.contains(&picture.file) && sources.len() < MAX_PICTURES {
            sources.push(picture.file.clone());
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found: Vec<std::sync::Mutex<Option<Fetched>>> = sources
        .iter()
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    std::thread::scope(|scope| {
        for _ in 0..PICTURE_FETCHES.min(sources.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(source) = sources.get(at) else {
                        return;
                    };
                    let got = picture_bytes(agent, &base, source).and_then(Fetched::of);
                    if let Ok(mut slot) = found[at].lock() {
                        *slot = got;
                    }
                }
            });
        }
    });
    let mut named: HashMap<&str, (String, u32, u32)> = HashMap::new();
    let mut kept_bytes = 0usize;
    for (source, slot) in sources.iter().zip(found) {
        let Some(fetched) = slot.into_inner().ok().flatten() else {
            continue;
        };
        if kept_bytes + fetched.bytes.len() > MAX_PICTURES_BYTES {
            continue;
        }
        kept_bytes += fetched.bytes.len();
        let name = format!("p{}.{}", parsed.pictures.len() + 1, fetched.extension);
        named.insert(source, (name.clone(), fetched.width, fetched.height));
        parsed.pictures.push((name, fetched.bytes));
    }
    for chapter in &mut parsed.chapters {
        let mut gone = Vec::new();
        for (index, block) in chapter.blocks.iter_mut().enumerate() {
            let Some(picture) = block.picture.as_deref_mut() else {
                continue;
            };
            let Some((name, width, height)) = named.get(picture.file.as_str()) else {
                gone.push(index);
                continue;
            };
            picture.file = name.clone();
            // The markup's size wins, as a book's does; a side it leaves out keeps the shape.
            match (picture.width, picture.height) {
                (0, 0) => (picture.width, picture.height) = (*width, *height),
                (w, 0) if *width > 0 => {
                    picture.height = (w as u64 * *height as u64 / *width as u64) as u32
                }
                (0, h) if *height > 0 => {
                    picture.width = (h as u64 * *width as u64 / *height as u64) as u32
                }
                _ => {}
            }
        }
        remove_blocks(chapter, &gone);
    }
    // Populate `Parsed.cover` from the article's lead/hero picture (or first fetched raster image)
    // so the Library shelf shows real cover art!
    if parsed.cover.is_none() {
        let lead = parsed.article.as_ref().and_then(|m| m.lead.clone());
        let cover_name = lead.as_deref().and_then(|lead_url| {
            named.iter().find_map(|(src, (name, _, _))| {
                let resolved = absolute(&base, src).unwrap_or_else(|| (*src).to_string());
                (resolved == lead_url
                    || *src == lead_url
                    || same_picture(&resolved, lead_url)
                    || templates::same_pbs_media(&resolved, lead_url))
                .then(|| name.clone())
            })
        });
        if let Some(name) = cover_name
            && !name.ends_with(".svg")
            && let Some((_, bytes)) = parsed.pictures.iter().find(|(n, _)| n == &name)
        {
            parsed.cover = Some(bytes.clone());
        } else if let Some(lead_url) = lead
            && let Some(fetched) = picture_bytes(agent, &base, &lead_url).and_then(Fetched::of)
            && fetched.extension != "svg"
        {
            parsed.cover = Some(fetched.bytes);
        } else if let Some((_, bytes)) = parsed.pictures.iter().find(|(n, _)| !n.ends_with(".svg"))
        {
            parsed.cover = Some(bytes.clone());
        }
    }
}

/// Enriches standalone [`crate::EmbedCard`] blocks whose title is empty (e.g. X Articles' raw
/// `https://x.ai/bot/...` embed links) by fetching `og:title` / `<title>` / `og:description`
/// with a short timeout and 64 KB cap. Fails silently offline, keeping the clean host fallback.
fn fetch_embeds_with(agent: &ureq::Agent, parsed: &mut Parsed) {
    const MAX_EMBEDS: usize = 6;
    const MAX_HEAD_BYTES: u64 = 64 * 1024;
    let short: ureq::Agent = agent_config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();
    let _ = agent;
    let mut fetched = 0usize;
    for block in parsed.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
        if fetched >= MAX_EMBEDS {
            break;
        }
        let Some(card) = block.embed.as_deref_mut() else {
            continue;
        };
        if !card.title.is_empty() {
            continue;
        }
        fetched += 1;
        let Ok(mut resp) = short
            .get(&card.url)
            .header("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.5")
            .call()
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ct.is_empty() && !ct.contains("html") {
            continue;
        }
        let Ok(bytes) = resp
            .body_mut()
            .with_config()
            .limit(MAX_HEAD_BYTES)
            .read_to_vec()
        else {
            continue;
        };
        let html_str = decode_page(&bytes, &ct);
        let doc = Html::parse_document(&html_str);
        let title = meta_content(&doc, r#"meta[property="og:title"]"#)
            .or_else(|| meta_content(&doc, r#"meta[name="twitter:title"]"#))
            .or_else(|| {
                select(doc.root_element(), "title")
                    .first()
                    .map(|el| element_text(*el))
                    .filter(|t| !t.is_empty())
            });
        let description = meta_content(&doc, r#"meta[property="og:description"]"#)
            .or_else(|| meta_content(&doc, r#"meta[name="description"]"#))
            .unwrap_or_default();
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            card.title = title;
            card.description = description;
            let text = templates::embed_display_text(&card.title, &card.host, &card.url);
            let len = text.len() as u32;
            block.text = text;
            for link in &mut block.links {
                link.start = 0;
                link.end = len;
            }
        }
    }
}

/// Takes blocks out of an article's one chapter, moving links that land past them back.
fn remove_blocks(chapter: &mut Chapter, gone: &[usize]) {
    if gone.is_empty() {
        return;
    }
    let mut index = 0;
    chapter.blocks.retain(|_| {
        let keep = !gone.contains(&index);
        index += 1;
        keep
    });
    for link in chapter.blocks.iter_mut().flat_map(|b| b.links.iter_mut()) {
        if link.chapter == 0 {
            link.block -= gone.iter().filter(|g| (**g as u32) < link.block).count() as u32;
        }
    }
}

/// A picture as fetched: its bytes, what kind it is, its own size.
struct Fetched {
    bytes: Vec<u8>,
    extension: &'static str,
    width: u32,
    height: u32,
}

impl Fetched {
    /// A picture Luce draws, from its bytes (never its name or the site's word for it): PNG,
    /// JPEG, GIF, WebP, BMP or SVG, big enough to be a figure.
    fn of(bytes: Vec<u8>) -> Option<Fetched> {
        let extension = picture_kind(&bytes)?;
        let (width, height) = if extension == "svg" {
            crate::epub::svg_size(&bytes)
        } else {
            image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()?
        };
        let small = |n: u32| n > 0 && n < MIN_FIGURE;
        if small(width) || small(height) || (extension != "svg" && (width == 0 || height == 0)) {
            return None;
        }
        Some(Fetched {
            bytes,
            extension,
            width,
            height,
        })
    }
}

/// What kind of picture bytes are, by their first bytes.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(512)];
    if head.starts_with(b"\x89PNG") {
        Some("png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if head.starts_with(b"GIF8") {
        Some("gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("webp")
    } else if head.starts_with(b"BM") {
        Some("bmp")
    } else {
        let text = String::from_utf8_lossy(head).to_ascii_lowercase();
        let text = text.trim_start_matches('\u{feff}').trim_start();
        (text.starts_with("<svg")
            || (text.starts_with("<?xml") || text.starts_with("<!--")) && text.contains("<svg"))
        .then_some("svg")
    }
}

/// Standard or URL-safe base64, padding and white space allowed.
fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u8);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

/// A figure's picture's bytes: fetched from the web, read from a `data:` address, or a drawing
/// the page set inline (kept as its markup).
fn picture_bytes(agent: &ureq::Agent, base: &str, source: &str) -> Option<Vec<u8>> {
    if let Some(markup) = source.strip_prefix(html::INLINE_SVG) {
        return Some(markup.as_bytes().to_vec());
    }
    if let Some(data) = source.strip_prefix("data:") {
        let (head, body) = data.split_once(',')?;
        return if head.ends_with(";base64") {
            unbase64(body)
        } else {
            Some(percent_encoding::percent_decode_str(body).collect())
        };
    }
    let url = absolute(base, source)?;
    let mut response = agent
        .get(&url)
        .header(
            "Accept",
            "image/webp,image/png,image/jpeg,image/gif,image/svg+xml;q=0.9,*/*;q=0.5",
        )
        .header("Referer", base)
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response
        .body_mut()
        .with_config()
        .limit(MAX_PICTURE_BYTES)
        .read_to_vec()
        .ok()
}

/// Selectors here are constants, so a failure is a bug and gives an empty match.
fn select<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    match Selector::parse(selector) {
        Ok(selector) => root.select(&selector).collect(),
        Err(_) => Vec::new(),
    }
}

fn meta_content(document: &Html, selector: &str) -> Option<String> {
    select(document.root_element(), selector)
        .iter()
        .filter_map(|el| el.attr("content"))
        .map(collapse)
        .find(|value| !value.is_empty())
}

fn element_text(el: ElementRef<'_>) -> String {
    collapse(&el.text().collect::<String>())
}

/// Content `<h1>` headings on the page, excluding site-header / nav / wordmark `<h1>`s
/// (like Substack's `<h1 ...><a href="/">Astral Codex Ten</a></h1>` or Simon Willison's blog masthead).
fn content_h1s(document: &Html, site: Option<&str>) -> Vec<String> {
    let root = document.root_element();
    let site_folded = site.map(fold_text).filter(|s| !s.is_empty());
    let is_site_wordmark = |el: ElementRef<'_>, text: &str| {
        if let Some(site_f) = site_folded.as_deref()
            && fold_text(text) == site_f
        {
            return true;
        }
        // Inside nav/footer/aside or a site-chrome header (holds nav or mostly links).
        let in_site_chrome = el
            .ancestors()
            .filter_map(ElementRef::wrap)
            .filter(|a| !matches!(a.value().name(), "html" | "body"))
            .any(|a| {
                matches!(a.value().name(), "nav" | "footer" | "aside")
                    || (a.value().name() == "header"
                        && (!select(a, "nav").is_empty() || link_share(a) * 2 > text_len(a).max(1)))
                    || a.value().classes().any(|c| {
                        let lo = c.to_ascii_lowercase();
                        lo.contains("navbar")
                            || lo.contains("site-header")
                            || lo.contains("menu-bar")
                            || lo.contains("nav-wrapper")
                    })
            });
        if in_site_chrome {
            return true;
        }
        // An `<h1>` whose entire text is a single link pointing to `"/"` (site logo/wordmark).
        let links = select(el, "a[href]");
        if links.len() == 1
            && let Some(href) = links[0].attr("href")
            && matches!(href.trim(), "/" | "./" | "#")
            && element_text(links[0]) == text
        {
            return true;
        }
        // `menu-title` class (e.g. mdBook / Rust Book header bar).
        el.value()
            .classes()
            .any(|c| c.eq_ignore_ascii_case("menu-title"))
    };

    // Prefer `<h1>`s inside `<article>`, `<main>`, or `[role="main"]` when any exist there.
    let scopes: Vec<ElementRef<'_>> = {
        let mut s = select(root, "article");
        s.sort_by_key(|el| std::cmp::Reverse(paragraph_text_len(*el)));
        let mut out = Vec::new();
        if let Some(a) = s.first().copied() {
            out.push(a);
        }
        out.extend(select(root, r#"[role="main"]"#).first().copied());
        out.extend(select(root, "main").first().copied());
        out
    };

    let collect_from = |scope: ElementRef<'_>| -> Vec<String> {
        select(scope, "h1")
            .into_iter()
            .filter_map(|h| {
                let text = collapse(&element_text(h).replace('\u{00a0}', " "));
                if text.is_empty()
                    || !text.chars().any(char::is_alphanumeric)
                    || is_site_wordmark(h, &text)
                {
                    None
                } else {
                    Some(text)
                }
            })
            .collect()
    };

    for (idx, scope) in scopes.iter().enumerate() {
        let found = collect_from(*scope);
        if !found.is_empty() {
            return found;
        }
        // Some news sites (e.g. Der Spiegel) put a sticky SEO `<h1>` outside `<article>` and set
        // the article's actual visual headline as the single `<h2>` inside `<article><header>`.
        if idx == 0 && scope.value().name() == "article" {
            let header_h2s: Vec<String> = select(*scope, "header h2")
                .into_iter()
                .filter_map(|h| {
                    let text = collapse(&element_text(h).replace('\u{00a0}', " "));
                    if text.split_whitespace().count() >= 4 && !is_site_wordmark(h, &text) {
                        Some(text)
                    } else {
                        None
                    }
                })
                .collect();
            if header_h2s.len() == 1 {
                return header_h2s;
            }
        }
    }
    collect_from(root)
}

fn page_title(document: &Html, url: &str, site: Option<&str>) -> String {
    let root = document.root_element();
    let host = host_of(url).unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    let content_headings = content_h1s(document, site);
    let heading = content_headings.first().cloned().or_else(|| {
        select(root, "h1")
            .into_iter()
            .map(element_text)
            .find(|h| !h.is_empty())
    });
    // When a page has a single real content `<h1>` (excluding site-header wordmarks), prefer it
    // over an SEO `og:title` so the opener matches the page and never stacks two headlines.
    if let [h1] = content_headings.as_slice()
        && host != "github.com"
        && let Some(shared) = meta_content(document, r#"meta[property="og:title"]"#)
    {
        let multi_word = h1.split_whitespace().count() >= 2;
        if !h1.is_empty()
            && (multi_word || close_titles(h1, &shared) || fold_text(h1) == fold_text(&shared))
        {
            return without_site(h1, None, site);
        }
    }
    let title = meta_content(document, r#"meta[property="og:title"]"#)
        .or_else(|| {
            let title = select(root, "title").first().map(|el| element_text(*el))?;
            Some(strip_site_name(&title).to_string()).filter(|t| !t.is_empty())
        })
        .or_else(|| heading.clone());
    match title {
        Some(title) => without_site(&title, heading.as_deref(), site),
        None => title_from_url(url),
    }
}

/// Two titles for one article: most of the headline's words are in the other.
fn close_titles(headline: &str, other: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        fold_text(text)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (mine, theirs) = (words(headline), words(other));
    if mine.len() < 3 {
        return false;
    }
    let shared = mine.iter().filter(|w| theirs.contains(w)).count();
    shared * 10 >= mine.len() * 8
}

/// A title without the site's name round it: "Moon - Wikipedia" is "Moon" when the page's
/// heading says "Moon", "Consciousness (Stanford Encyclopedia of Philosophy)" is
/// "Consciousness", "GitHub - x/y: z" is "x/y: z" for a site called GitHub, and
/// "Essay | Aeon Essays" is "Essay" when `site` is "Aeon" or "aeon.co".
fn without_site(title: &str, heading: Option<&str>, site: Option<&str>) -> String {
    if let Some(heading) = heading
        && heading != title
        && heading.len() >= 2
        && let Some(at) = title.find(heading)
    {
        let rest = format!("{} {}", &title[..at], &title[at + heading.len()..]);
        let rest = rest.trim_matches(|c: char| c.is_whitespace() || "|-–—·:()[]".contains(c));
        let site_like = site.is_some_and(|site| rest.eq_ignore_ascii_case(site))
            || rest.split_whitespace().count() <= 5;
        if rest.is_empty() || site_like {
            return heading.to_string();
        }
    }
    if let Some(site) = site.filter(|site| !site.is_empty()) {
        let mut site_names = vec![site.to_lowercase()];
        if let Some((stem, _)) = site.split_once('.')
            && stem.len() >= 3
        {
            let stem_lo = stem.to_lowercase();
            if !site_names.contains(&stem_lo) {
                site_names.push(stem_lo);
            }
        }
        let matches_site_prefix = |segment: &str| {
            let seg_lo = segment.trim().to_lowercase();
            site_names.iter().any(|cand| {
                if let Some(tail) = seg_lo.strip_prefix(cand.as_str()) {
                    tail.is_empty()
                        || tail.starts_with(|c: char| {
                            c.is_whitespace()
                                || matches!(c, ':' | '-' | '–' | '—' | '·' | '/' | '.')
                        })
                } else {
                    false
                }
            })
        };
        for separator in TITLE_SEPARATORS {
            if let Some((before, after)) = title.split_once(separator)
                && !after.trim().is_empty()
                && before.split_whitespace().count() <= 5
                && matches_site_prefix(before)
            {
                return after.trim().to_string();
            }
            if let Some((before, after)) = title.rsplit_once(separator)
                && !before.trim().is_empty()
                && after.split_whitespace().count() <= 5
                && matches_site_prefix(after)
            {
                return before.trim().to_string();
            }
        }
    }
    title.to_string()
}

/// Drops a trailing " | Site" or " - Site".
fn strip_site_name(title: &str) -> &str {
    let cut = TITLE_SEPARATORS
        .iter()
        .filter_map(|separator| title.rfind(separator))
        .max();
    match cut {
        Some(at) if at > 0 && title[at..].split_whitespace().count() <= 6 => title[..at].trim(),
        _ => title,
    }
}

fn title_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = path.split_once("://").map_or(path, |(_, rest)| rest);
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let name = collapse(&last.replace(['-', '_', '+'], " "));
    if name.is_empty() {
        "Untitled".to_string()
    } else {
        name
    }
}

fn page_author(document: &Html) -> Option<String> {
    meta_content(document, r#"meta[name="author"]"#)
        .or_else(|| {
            meta_content(document, r#"meta[property="article:author"]"#)
                .filter(|author| !author.contains("://"))
        })
        .or_else(|| {
            select(
                document.root_element(),
                r#"script[type="application/ld+json"]"#,
            )
            .iter()
            .find_map(|el| json_ld_author(&el.text().collect::<String>()))
        })
}

/// Finds the author's name in JSON-LD. The crate has no JSON parser, and only
/// this one value is wanted, so this scans for the key.
fn json_ld_author(json: &str) -> Option<String> {
    let mut rest = json;
    while let Some(at) = rest.find("\"author\"") {
        rest = &rest[at + "\"author\"".len()..];
        let Some(value) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let value = value.trim_start();
        let names = if value.starts_with('"') {
            read_string(value)
                .map(|(name, _)| vec![name])
                .unwrap_or_default()
        } else {
            names_in(value)
        };
        let names: Vec<String> = names
            .iter()
            .map(|n| collapse(n))
            .filter(|n| !n.is_empty())
            .collect();
        if !names.is_empty() {
            return Some(names.join(", "));
        }
    }
    None
}

/// The first string a JSON-LD key holds, such as `datePublished`.
fn json_ld_string(json: &str, key: &str) -> Option<String> {
    let quoted = format!("\"{key}\"");
    let at = json.find(&quoted)?;
    let value = json[at + quoted.len()..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    read_string(value)
        .map(|(text, _)| collapse(&text))
        .filter(|t| !t.is_empty())
}

/// Reads the `name` of the object at the front of `value`, or of each object in
/// an array. Names in objects nested deeper belong to something else.
fn names_in(value: &str) -> Vec<String> {
    let wanted = if value.starts_with('[') { 2 } else { 1 };
    let mut names = Vec::new();
    let mut depth = 0;
    let mut rest = value;
    while let Some(c) = rest.chars().next() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            '"' => {
                let Some((text, after)) = read_string(rest) else {
                    break;
                };
                rest = after;
                let value = after.trim_start().strip_prefix(':').map(str::trim_start);
                if let (true, Some(value)) = (depth == wanted && text == "name", value)
                    && let Some((name, after)) = read_string(value)
                {
                    names.push(name);
                    rest = after;
                }
                continue;
            }
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
    names
}

/// Reads the JSON string at the front of `text`. Gives it and what follows.
fn read_string(text: &str) -> Option<(String, &str)> {
    let mut chars = text.strip_prefix('"')?.char_indices();
    let mut out = String::new();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((out, &text[at + 2..])),
            '\\' => match chars.next()?.1 {
                'n' | 't' | 'r' => out.push(' '),
                'u' => {
                    let code: String = (0..4)
                        .filter_map(|_| chars.next().map(|(_, c)| c))
                        .collect();
                    let code = u32::from_str_radix(&code, 16).ok()?;
                    out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// Where the content may be, best guess first.
fn content_candidates(document: &Html) -> Vec<ElementRef<'_>> {
    let root = document.root_element();
    let mut candidates = Vec::new();
    let mut articles = select(root, "article");
    articles.sort_by_key(|el| std::cmp::Reverse(paragraph_text_len(*el)));
    candidates.extend(articles.first().copied());
    candidates.extend(select(root, r#"[role="main"]"#).first().copied());
    candidates.extend(select(root, "main").first().copied());
    candidates.extend(densest_container(document));
    candidates.push(html::body(document));
    candidates
}

fn text_len(el: ElementRef<'_>) -> usize {
    el.text().map(|text| text.trim().len()).sum()
}

fn paragraph_text_len(el: ElementRef<'_>) -> usize {
    select(el, "p").iter().map(|p| text_len(*p)).sum()
}

/// Scores each element by the paragraph text directly under it, and half of that
/// for its parent, so a wrapper of many sections can still win.
fn densest_container(document: &Html) -> Option<ElementRef<'_>> {
    let mut scores = HashMap::new();
    for paragraph in select(document.root_element(), "p") {
        let len = text_len(paragraph);
        if len < MIN_PARAGRAPH_CHARS || in_chrome(paragraph) {
            continue;
        }
        let mut ancestors = paragraph.ancestors().filter_map(ElementRef::wrap);
        if let Some(parent) = ancestors.next() {
            *scores.entry(parent.id()).or_insert(0) += len * 2;
        }
        if let Some(grandparent) = ancestors.next() {
            *scores.entry(grandparent.id()).or_insert(0) += len;
        }
    }
    let best = scores.into_iter().max_by_key(|&(_, score)| score)?.0;
    document.tree.get(best).and_then(ElementRef::wrap)
}

/// True when the element sits inside page furniture.
fn in_chrome(el: ElementRef<'_>) -> bool {
    el.ancestors()
        .filter_map(ElementRef::wrap)
        .filter(|a| !matches!(a.value().name(), "html" | "body"))
        .any(|a| is_chrome_tag(a) || is_chrome_named(a))
}

fn is_chrome_tag(el: ElementRef<'_>) -> bool {
    CHROME_TAGS.contains(&el.value().name())
}

fn is_chrome_named(el: ElementRef<'_>) -> bool {
    if matches!(el.value().name(), "img" | "picture") {
        return false;
    }
    [el.attr("class"), el.attr("id")]
        .into_iter()
        .flatten()
        .map(str::to_lowercase)
        .any(|value| CHROME_WORDS.iter().any(|word| value.contains(word)))
}

/// Extracts Layer-2 candidate DOM features using the exact same cleaning & candidate selection
/// pipeline as `parse_article_html`, ensuring zero train/serve skew for offline training.
pub fn article_candidates_for_training(
    html: &str,
    include_body: bool,
) -> Vec<crate::decisions::CandidateRecord> {
    let mut document = Html::parse_document(html);
    let targets = link_targets(&document);
    clean(&mut document, &targets);
    let root = if include_body {
        html::body(&document)
    } else {
        content_candidates(&document)
            .into_iter()
            .next()
            .unwrap_or_else(|| html::body(&document))
    };
    crate::decisions::extract_candidates(root, &targets)
        .iter()
        .map(crate::decisions::CandidateRecord::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockKind;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn prose(tag: &str) -> String {
        let sentence = "This sentence is here to give the page a body of real words to read. ";
        format!("<p>{tag} {}</p>", sentence.repeat(5))
    }

    fn page(head: &str, body: &str) -> String {
        format!("<!doctype html><html lang='en-GB'><head>{head}</head><body>{body}</body></html>")
    }

    fn all_text(parsed: &Parsed) -> String {
        parsed.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn prefers_the_article_element() {
        let body = format!(
            "<nav><p>menu</p></nav><article><header><h1>The Story</h1></header><h2>Sub</h2>\
             {}{}<blockquote><p>Said so.</p></blockquote>\
             <div class='share-tools'>share this</div><aside>aside</aside>\
             <form><p>sign up</p></form><footer>foot</footer></article>{}",
            prose("one"),
            prose("two"),
            prose("outside"),
        );
        let html = page("<title>The Story | Example News</title>", &body);
        let parsed = parse_article_html(&html, "https://example.com/a").expect("parse");
        assert_eq!(parsed.kind, Kind::Article);
        assert_eq!(parsed.title, "The Story");
        assert_eq!(parsed.language.as_deref(), Some("en-GB"));
        assert_eq!(parsed.chapters.len(), 1);
        assert_eq!(parsed.chapters[0].title, "The Story");
        assert!(parsed.cover.is_none());
        let text = all_text(&parsed);
        assert!(text.contains("one This") && text.contains("two This"));
        // The article's own header stays, but its heading is the title, which the opener says.
        assert!(
            !parsed.chapters[0]
                .blocks
                .iter()
                .any(|b| b.text == "The Story")
        );
        for missing in ["menu", "share this", "aside", "sign up", "foot", "outside"] {
            assert!(!text.contains(missing), "{missing}");
        }
        let kinds: Vec<_> = parsed.chapters[0].blocks.iter().map(|b| b.kind).collect();
        assert_eq!(kinds[0], BlockKind::Heading);
        assert_eq!(kinds[3], BlockKind::Quote);
    }

    #[test]
    fn falls_back_to_main_and_then_density() {
        let main = format!("<div>skip</div><main>{}{}</main>", prose("a"), prose("b"));
        let parsed =
            parse_article_html(&page("", &main), "https://x.io/some-long_post/").expect("main");
        assert_eq!(parsed.title, "some long post");
        assert!(!all_text(&parsed).contains("skip"));

        let dense = format!(
            "<div class='menu'><p>Home</p><p>About</p></div>\
             <div class='sidebar'>{}</div><div class='story'>{}{}{}</div>\
             <div class='comments'>{}</div>",
            prose("side"),
            prose("a"),
            prose("b"),
            prose("c"),
            prose("rude"),
        );
        let parsed = parse_article_html(&page("", &dense), "https://x.io/").expect("dense");
        let text = all_text(&parsed);
        assert!(text.contains("a This") && text.contains("c This"));
        assert!(!text.contains("side") && !text.contains("rude") && !text.contains("Home"));
    }

    #[test]
    fn a_wrapper_named_like_chrome_is_not_dropped() {
        let body = format!(
            "<article><div class='has-sidebar'>{}{}</div><div class='related'>more</div></article>",
            prose("a"),
            prose("b")
        );
        let parsed = parse_article_html(&page("", &body), "https://x.io/p").expect("parse");
        let text = all_text(&parsed);
        assert!(text.contains("a This") && !text.contains("more"));
    }

    #[test]
    fn short_pages_are_empty() {
        let html = page(
            "<title>Hi</title>",
            "<article><p>Too short to read.</p></article>",
        );
        assert!(matches!(
            parse_article_html(&html, "https://x.io"),
            Err(Error::Empty)
        ));
        assert!(matches!(
            parse_article_html("", "https://x.io"),
            Err(Error::Empty)
        ));
    }

    #[test]
    fn titles_and_authors() {
        let body = format!("<article>{}{}</article>", prose("a"), prose("b"));
        let head = "<meta property='og:title' content='Open Graph - Title'><title>No | Site</title>\
                    <meta name='author' content='Ann Author'>";
        let parsed = parse_article_html(&page(head, &body), "https://x.io").expect("parse");
        assert_eq!(parsed.title, "Open Graph - Title");
        assert_eq!(parsed.author.as_deref(), Some("Ann Author"));

        let head = "<title>Rust - A Language - The Blog</title>\
                    <meta property='article:author' content='https://x.io/ann'>\
                    <script type='application/ld+json'>{\"@type\":\"Article\",\
                    \"publisher\":{\"name\":\"Pub\"},\
                    \"author\":[{\"@type\":\"Person\",\"name\":\"Bo \\u00e9\",\"worksFor\":{\"name\":\"Co\"}},\
                    {\"name\":\"Cy\"}]}</script>";
        let parsed = parse_article_html(&page(head, &body), "https://x.io").expect("parse");
        assert_eq!(parsed.title, "Rust - A Language");
        assert_eq!(parsed.author.as_deref(), Some("Bo é, Cy"));
    }

    #[test]
    fn json_ld_shapes() {
        assert_eq!(
            json_ld_author(r#"{"author":"Plain Name"}"#).as_deref(),
            Some("Plain Name")
        );
        assert_eq!(
            json_ld_author(r#"{"author" : {"name":"Obj","x":{"name":"No"}}}"#).as_deref(),
            Some("Obj")
        );
        assert_eq!(json_ld_author(r##"{"author":{"@id":"#ann"}}"##), None);
        assert_eq!(json_ld_author(r#"{"author":{"name":"#), None);
        assert_eq!(json_ld_author("not json"), None);
    }

    /// Fetches past any proxy set in the environment, to reach the local server.
    fn fetch_local(url: &str) -> Result<Parsed, Error> {
        fetch_with(agent_config().proxy(None).build().into(), url)
    }

    /// Serves one canned response on a local port.
    fn serve(response: String) -> String {
        serve_and_record(response).0
    }

    /// Like `serve`, and also hands back the request it received.
    fn serve_and_record(response: String) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0; 2048];
                let size = stream.read(&mut request).unwrap_or(0);
                let _ = sender.send(String::from_utf8_lossy(&request[..size]).into_owned());
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}/story"), receiver)
    }

    fn response(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn fetches_html_over_http() {
        let body = page(
            "<title>Served</title>",
            &format!("<article>{}{}</article>", prose("a"), prose("b")),
        );
        let (url, request) =
            serve_and_record(response("200 OK", "text/html; charset=utf-8", &body));
        assert_eq!(fetch_local(&url).expect("fetch").title, "Served");
        let request = request.recv().expect("request").to_lowercase();
        assert!(request.contains("user-agent: luce/0.1"), "{request}");
    }

    #[test]
    fn oversized_pages_are_refused() {
        let body = "x".repeat(MAX_BYTES as usize + 1);
        let url = serve(response("200 OK", "text/html", &body));
        assert!(matches!(fetch_local(&url), Err(Error::Unsupported(_))));
    }

    #[test]
    fn refuses_what_is_not_html() {
        let url = serve(response("200 OK", "image/png", "PNG"));
        assert!(matches!(fetch_local(&url), Err(Error::Unsupported(_))));
        assert!(matches!(
            fetch_article("file:///etc/passwd"),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            fetch_article("ftp://x.io/a"),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn fetches_epub_url_through_book_pipeline() {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, body) in [
                (
                    "META-INF/container.xml",
                    r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
                ),
                (
                    "OEBPS/content.opf",
                    r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Direct EPUB</dc:title><dc:creator>Author</dc:creator></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
                ),
                (
                    "OEBPS/c1.xhtml",
                    r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>One</h1><p>Hello from a direct EPUB URL.</p></body></html>"#,
                ),
            ] {
                zip.start_file(name, opts).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let epub_bytes = buf.into_inner();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let served = epub_bytes.clone();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0; 1024];
                let _ = stream.read(&mut req);
                let mut resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/epub+zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    served.len()
                )
                .into_bytes();
                resp.extend_from_slice(&served);
                let _ = stream.write_all(&resp);
            }
        });
        let parsed = fetch_local(&format!("http://127.0.0.1:{port}/book.epub")).expect("epub url");
        assert_eq!(parsed.kind, Kind::Epub);
        assert_eq!(parsed.title, "Direct EPUB");
        assert_eq!(
            parsed
                .original_file
                .as_ref()
                .map(|(e, b)| (e.as_str(), b.len())),
            Some(("epub", epub_bytes.len()))
        );
    }

    #[test]
    fn http_errors_are_network_errors() {
        let url = serve(response("404 Not Found", "text/html", "gone"));
        assert!(matches!(fetch_local(&url), Err(Error::Network(_))));
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let url = format!("http://127.0.0.1:{port}/");
        assert!(matches!(fetch_local(&url), Err(Error::Network(_))));
    }

    #[test]
    fn errors_say_why_calmly() {
        let said = |status| status_error(status).to_string();
        assert!(said(403).contains("turns away apps"), "{}", said(403));
        assert!(said(404).contains("isn't there"));
        assert!(said(503).contains("Try again later"));
        let challenge = page("<title>Just a moment...</title>", "<p>Checking.</p>");
        assert!(matches!(
            read_response(200, "text/html", challenge.as_bytes(), "https://x.io"),
            Err(Error::Unreadable(_))
        ));
        let app = page(
            "<title>App</title><script>var app = 1;</script>",
            "<noscript>Turn on scripts.</noscript><div id='root'></div>",
        );
        let found = read_response(200, "text/html", app.as_bytes(), "https://x.io");
        assert!(
            matches!(&found, Err(Error::Unreadable(why)) if why.contains("scripts")),
            "{found:?}"
        );
        let short = page("<title>Hi</title>", "<article><p>Too short.</p></article>");
        assert!(matches!(
            read_response(200, "text/html", short.as_bytes(), "https://x.io"),
            Err(Error::Empty)
        ));
    }

    #[test]
    fn titles_lose_the_site_round_them() {
        assert_eq!(
            without_site("Moon - Wikipedia", Some("Moon"), Some("Wikipedia")),
            "Moon"
        );
        assert_eq!(
            without_site(
                "Consciousness (Stanford Encyclopedia of Philosophy)",
                Some("Consciousness"),
                None
            ),
            "Consciousness"
        );
        assert_eq!(
            without_site("GitHub - x/y: grep fast", Some("y"), Some("GitHub")),
            "x/y: grep fast"
        );
        assert_eq!(
            without_site(
                "A long title about things",
                Some("Something else"),
                Some("Site")
            ),
            "A long title about things"
        );
    }

    #[test]
    fn addresses_are_taken_against_the_page() {
        let base = "https://x.io/a/b/page.html?q=1";
        assert_eq!(
            absolute(base, "c.png").as_deref(),
            Some("https://x.io/a/b/c.png")
        );
        assert_eq!(
            absolute(base, "../c.png").as_deref(),
            Some("https://x.io/a/c.png")
        );
        assert_eq!(
            absolute(base, "/c.png").as_deref(),
            Some("https://x.io/c.png")
        );
        assert_eq!(
            absolute(base, "//cdn.io/c.png").as_deref(),
            Some("https://cdn.io/c.png")
        );
        assert_eq!(
            absolute(base, "https://y.io/").as_deref(),
            Some("https://y.io/")
        );
        assert_eq!(absolute(base, "mailto:a@x.io"), None);
        assert_eq!(absolute(base, "javascript:void(0)"), None);
        assert_eq!(absolute(base, "#top"), None);
        assert_eq!(
            absolute(base, "c.html#n1").as_deref(),
            Some("https://x.io/a/b/c.html#n1")
        );
    }

    #[test]
    fn furniture_and_link_lists_go_but_notes_stay() {
        let body = format!(
            "<article><h1>Story</h1><p class='byline'>By Ann Author</p><p>November 6, 2026</p>\
             {}<p>A claim.<sup><a href='#fn1'>1</a></sup> See <a href='/other'>this</a>.</p>{}\
             <div><a href='/a'>Another story here</a> <a href='/b'>And another one</a></div>\
             <p>Link copied</p><span class='mw-editsection'>[edit]</span>\
             <ol class='footnotes'><li id='fn1'>The note itself. <a href='#ref1'>↩</a></li></ol>\
             <audio src='a.mp3'></audio></article>",
            prose("a"),
            prose("b")
        );
        let head = "<meta name='author' content='Ann Author'>\
                    <meta property='article:published_time' content='2026-11-06'>";
        let parsed = parse_article_html(&page(head, &body), "https://x.io/s/story").expect("parse");
        let text = all_text(&parsed);
        for gone in [
            "By Ann Author",
            "November 6",
            "Another story",
            "Link copied",
            "[edit]",
            "A recording",
        ] {
            assert!(!text.contains(gone), "{gone} in {text}");
        }
        assert!(text.contains("The note itself."));
        let blocks = &parsed.chapters[0].blocks;
        let claim = blocks
            .iter()
            .find(|b| b.text.starts_with("A claim."))
            .expect("claim");
        let note = &claim.links[0];
        assert!(note.note, "{note:?}");
        assert!(
            blocks[note.block as usize]
                .text
                .starts_with("The note itself.")
        );
        let out = &claim.links[1];
        assert_eq!(
            (out.chapter, out.href.as_str()),
            (OUTSIDE, "https://x.io/other")
        );
        let meta = parsed.article.as_ref().expect("meta");
        assert_eq!(meta.published.as_deref(), Some("2026-11-06"));
        assert_eq!(meta.site.as_deref(), Some("x.io"));
        assert_eq!(meta.url, "https://x.io/s/story");
    }

    #[test]
    fn pictures_a_page_loads_late_are_found() {
        let body = format!(
            "<article>{}<figure><img src='data:image/gif;base64,R0lGOD' data-src='/big.jpg'>\
             <figcaption>Late</figcaption></figure>\
             <figure><img src='small.jpg' srcset='s.jpg 400w, l.jpg 1200w, xl.jpg 3000w'></figure>\
             <figure><picture><source srcset='w.webp 800w, ww.webp 1600w'><img src='p.jpg'></picture></figure>\
             <p><img src='icon.png' width='16' height='16'></p>\
             <figure><img src='ph.png'></figure><figure><img src='ph.png'></figure><figure><img src='ph.png'></figure>\
             {}</article>",
            prose("a"),
            prose("b")
        );
        let parsed = parse_article_html(&page("", &body), "https://x.io/s/").expect("parse");
        let files: Vec<&str> = parsed.chapters[0]
            .blocks
            .iter()
            .filter_map(|b| b.picture.as_deref())
            .map(|p| p.file.as_str())
            .collect();
        assert_eq!(files, ["/big.jpg", "l.jpg", "ww.webp"]);
    }

    #[test]
    fn right_to_left_and_language_by_script() {
        let arabic = "هذا نص عربي طويل بما يكفي ليكون مقالة حقيقية فيها كلمات كثيرة. ".repeat(12);
        let html = format!(
            "<!doctype html><html lang='ar' dir='rtl'><body><article><p>{arabic}</p></article></body></html>"
        );
        let parsed = parse_article_html(&html, "https://x.io").expect("parse");
        assert!(parsed.rtl);
        let html =
            format!("<!doctype html><html><body><article><p>{arabic}</p></article></body></html>");
        let parsed = parse_article_html(&html, "https://x.io").expect("parse");
        assert_eq!(parsed.language.as_deref(), Some("ar"));
        assert!(parsed.rtl);
        let japanese =
            "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。".repeat(10);
        let html = format!(
            "<!doctype html><html><body><article><p>{japanese}</p></article></body></html>"
        );
        assert_eq!(
            parse_article_html(&html, "https://x.io")
                .expect("parse")
                .language
                .as_deref(),
            Some("ja")
        );
    }

    #[test]
    fn a_text_file_in_pre_reads_as_paragraphs() {
        let line = "This line of a hard wrapped text runs on to the usual width of its file";
        let mut text = String::new();
        for n in 0..6 {
            text.push_str(&format!(
                "     {line}\n{line}\n{line}\nand ends short {n}.\n"
            ));
        }
        let html = page("<title>Text</title>", &format!("<pre>{text}</pre>"));
        let parsed = parse_article_html(&html, "https://x.io").expect("parse");
        let blocks = &parsed.chapters[0].blocks;
        assert_eq!(blocks.len(), 6, "{blocks:?}");
        assert!(
            blocks
                .iter()
                .all(|b| b.kind == BlockKind::Paragraph && !b.code)
        );
        let code = page(
            "<title>Code</title>",
            &format!("{}<pre>fn main() {{\n    let x = 1;\n}}</pre>", prose("a")),
        );
        let parsed = parse_article_html(&code, "https://x.io").expect("parse");
        assert!(parsed.chapters[0].blocks.iter().any(|b| b.code));
    }

    #[test]
    fn pictures_are_fetched_and_figures_without_one_go() {
        let mut png = Vec::new();
        image::RgbImage::new(200, 100)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("png");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        thread::spawn(move || {
            for stream in listener.incoming().take(2).flatten() {
                let mut stream = stream;
                let mut request = [0; 2048];
                let size = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..size]).into_owned();
                let answer = if request.starts_with("GET /good.png") {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(&png);
                    out
                } else {
                    response("404 Not Found", "text/html", "gone").into_bytes()
                };
                let _ = stream.write_all(&answer);
            }
        });
        let body = format!(
            "<article>{}<figure><img src='/good.png'></figure><figure><img src='/gone.png'></figure>\
             <p>See <a href='#end'>the end</a>.</p>{}<p id='end'>The end of it all, said plainly.</p></article>",
            prose("a"),
            prose("b")
        );
        let mut parsed =
            parse_article_html(&page("", &body), &format!("http://127.0.0.1:{port}/s"))
                .expect("parse");
        let agent: ureq::Agent = agent_config().proxy(None).build().into();
        fetch_pictures_with(&agent, &mut parsed);
        let blocks = &parsed.chapters[0].blocks;
        let figures: Vec<_> = blocks.iter().filter_map(|b| b.picture.as_deref()).collect();
        assert_eq!(figures.len(), 1);
        assert_eq!(
            (
                figures[0].file.as_str(),
                figures[0].width,
                figures[0].height
            ),
            ("p1.png", 200, 100)
        );
        assert_eq!(parsed.pictures.len(), 1);
        let link = blocks.iter().flat_map(|b| &b.links).next().expect("link");
        assert!(
            blocks[link.block as usize]
                .text
                .starts_with("The end of it all")
        );
    }

    #[test]
    fn only_the_same_articles_next_page_is_followed() {
        let first = "https://x.io/review/";
        let html = |links: &str| format!("<html><head>{links}</head><body></body></html>");
        assert_eq!(
            next_page(
                &html("<link rel='next' href='https://x.io/review/2/'>"),
                first,
                first
            )
            .as_deref(),
            Some("https://x.io/review/2/")
        );
        assert_eq!(
            next_page(
                &html("<link rel='next' href='/another-post/'>"),
                first,
                first
            ),
            None
        );
        let numbers = "<body><div class='page-links'><a class='post-page-numbers' href='/review/'>1</a>\
                       <a class='post-page-numbers' href='/review/2/'>2</a>\
                       <a class='post-page-numbers' href='/review/3/'>3</a></div></body>";
        let at_two = "https://x.io/review/2/";
        assert_eq!(
            next_page(numbers, at_two, first).as_deref(),
            Some("https://x.io/review/3/")
        );
        assert_eq!(
            next_page(numbers, first, first).as_deref(),
            Some("https://x.io/review/2/")
        );
        assert_eq!(
            next_page(
                &html("<link rel='next' href='?page=2'>"),
                "https://x.io/story",
                "https://x.io/story"
            )
            .as_deref(),
            Some("https://x.io/story?page=2")
        );
    }

    #[test]
    fn a_later_pages_blocks_follow_with_their_links() {
        let page_of = |words: &str, extra: &str| {
            let body = format!(
                "<article>{}{}<p>{words} <a href='#end'>to the end</a>.</p>{extra}<p id='end'>{words} ends.</p></article>",
                prose("a"),
                prose("b")
            );
            parse_article_html(&page("", &body), "https://x.io/r/").expect("parse")
        };
        let mut first = page_of("First", "<figure><img src='/same.jpg'></figure>");
        let second = page_of("Second", "<figure><img src='/same.jpg'></figure>");
        let before = first.chapters[0].blocks.len();
        append_page(&mut first, second);
        let blocks = &first.chapters[0].blocks;
        assert_eq!(
            blocks.iter().filter(|b| b.picture.is_some()).count(),
            1,
            "shown once"
        );
        let link = blocks[before..]
            .iter()
            .flat_map(|b| &b.links)
            .next()
            .expect("link");
        assert_eq!(blocks[link.block as usize].text, "Second ends.");
    }

    #[test]
    fn smart_quotes_and_dummy_headings_are_cleaned() {
        let head = r#"<meta property="og:title" content='Escaping The "Outside Criticism" Trap'/>"#;
        let body = format!(
            r#"<header><h1><a href="/">Astral Codex Ten</a></h1></header>
               <article>
                 <h1 class="post-title">Escaping The “Outside Criticism” Trap</h1>
                 <h3 class="subtitle">...</h3>
                 {}{}</article>"#,
            prose("a"),
            prose("b")
        );
        let parsed =
            parse_article_html(&page(head, &body), "https://www.astralcodexten.com/p/trap")
                .expect("parse");
        assert_eq!(parsed.title, "Escaping The “Outside Criticism” Trap");
        let headings: Vec<&str> = parsed.chapters[0]
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Heading)
            .map(|b| b.text.as_str())
            .collect();
        assert!(
            headings.is_empty(),
            "duplicate smart-quote h1 and dummy '...' heading dropped: {headings:?}"
        );
    }

    #[test]
    fn site_prefix_suffix_and_single_content_h1_win_over_seo_og_title() {
        assert_eq!(
            without_site(
                "How to use physics to make sense of the messiness of life | Aeon Essays",
                None,
                Some("Aeon")
            ),
            "How to use physics to make sense of the messiness of life"
        );
        assert_eq!(
            without_site(
                "How to use physics to make sense of the messiness of life | Aeon Essays",
                None,
                Some("aeon.co")
            ),
            "How to use physics to make sense of the messiness of life"
        );
        // Ghost-style SEO og:title vs real article <h1>: single content h1 wins and doesn't stack.
        let head = r#"<meta property="og:title" content="How to format a blog post that readers love"/>
                      <meta property="og:site_name" content="Ghost Resources"/>"#;
        let body = format!(
            r#"<article><h1>How to format a blog post: A complete guide for new writers</h1>{}{}</article>"#,
            prose("a"),
            prose("b")
        );
        let parsed = parse_article_html(&page(head, &body), "https://ghost.org/resources/format/")
            .expect("parse");
        assert_eq!(
            parsed.title,
            "How to format a blog post: A complete guide for new writers"
        );
        assert!(
            !parsed.chapters[0]
                .blocks
                .iter()
                .any(|b| b.kind == BlockKind::Heading && b.text.contains("How to format")),
            "no stacked duplicate h1"
        );
        // Spiegel-style sticky-bar SEO <h1> outside <article> with real headline in <article><header><h2>.
        let head = r#"<meta property="og:title" content="Donald Trump: Richterin untersagt vorerst Umbauarbeiten an Golfplatz in Washington"/>"#;
        let body = format!(
            r#"<div class="sticky"><h1>Donald Trump: Richterin untersagt vorerst Umbauarbeiten an Golfplatz in Washington</h1></div>
               <article><header><h2>Anlage in Washington Richterin stoppt Trumps Umbau von Golfplatz – vorerst</h2></header>{}{}</article>"#,
            prose("a"),
            prose("b")
        );
        let parsed = parse_article_html(&page(head, &body), "https://www.spiegel.de/ausland/golf")
            .expect("parse");
        assert_eq!(
            parsed.title,
            "Anlage in Washington Richterin stoppt Trumps Umbau von Golfplatz – vorerst"
        );
        assert!(
            !parsed.chapters[0]
                .blocks
                .iter()
                .any(|b| b.kind == BlockKind::Heading && b.text.contains("Richterin stoppt")),
            "no stacked duplicate h2"
        );
    }

    #[test]
    fn hero_dedup_and_social_card_filtering() {
        // Guardian 40-hex hash
        assert!(same_picture(
            "https://i.guim.co.uk/img/media/5bdb2471a5767826c1725b205b85b8d90e4b4f77/480_0_4800_3840/master/4800.jpg?width=1200",
            "https://i.guim.co.uk/img/media/5bdb2471a5767826c1725b205b85b8d90e4b4f77/480_0_4800_3840/master/4800.jpg?width=620"
        ));
        // New Yorker 24-hex ID
        assert!(same_picture(
            "https://media.newyorker.com/photos/6ae0ee3aa1dfb9a92cd4009d/16:9/w_1280,c_limit/r50331.jpg",
            "https://media.newyorker.com/photos/6ae0ee3aa1dfb9a92cd4009d/master/w_2560,c_limit/r50331.jpg"
        ));
        // Wikimedia px- prefix
        assert!(same_picture(
            "https://thumb.wikimedia.org/wikipedia/commons/thumb/e/e1/FullMoon2010.jpg/1280px-FullMoon2010.jpg",
            "https://thumb.wikimedia.org/wikipedia/commons/thumb/e/e1/FullMoon2010.jpg/960px-FullMoon2010.jpg"
        ));
        // Quanta -Social vs -Lede
        assert!(same_picture(
            "https://www.quantamagazine.org/wp-content/uploads/2026/11/Death-of-Reality-cr.Samuel-Velasco-Social.jpg",
            "https://www.quantamagazine.org/wp-content/uploads/2026/11/Death-of-Reality-cr.Samuel-Velasco-Lede-1720x968.webp"
        ));
        // Substack auto-generated social card is skipped, real cover image is kept.
        let head_card = r#"<meta property="og:image" content="https://substackcdn.com/image/fetch/f_auto/https%3A%2F%2Ffoo.substack.com%2Fapi%2Fv1%2Fpost_preview%2F123%2Ftwitter.jpg"/>"#;
        let body = format!("<article>{}{}</article>", prose("a"), prose("b"));
        let parsed = parse_article_html(&page(head_card, &body), "https://foo.substack.com/p/bar")
            .expect("parse");
        assert!(
            parsed.chapters[0]
                .blocks
                .iter()
                .all(|b| b.kind != BlockKind::Figure),
            "auto card dropped"
        );

        let head_cover = r#"<meta property="og:image" content="https://substackcdn.com/image/fetch/w_1200/https%3A%2F%2Fsubstack-post-media.s3.amazonaws.com%2Fpublic%2Fimages%2F11d369ab_1200x630.png"/>"#;
        let parsed = parse_article_html(&page(head_cover, &body), "https://foo.substack.com/p/bar")
            .expect("parse");
        assert_eq!(
            parsed.chapters[0].blocks[0].kind,
            BlockKind::Figure,
            "real cover kept"
        );
    }

    #[test]
    fn tooltips_chrome_anchors_modal_images_and_bylines_handled_cleanly() {
        let head = r#"<meta name="author" content="Lilian Weng"/>"#;
        let body = format!(
            r##"<article>
                 <div class="post-meta">Date: June 23, 2023 | Estimated Reading Time: 31 min | Author: Lilian Weng</div>
                 <a href="#comments">Jump to comments</a>
                 <div role="tooltip"><p>Read Later</p></div>
                 <figure><img class="entry-thumb td-modal-image" src="/hero.jpg" width="696" height="464"><figcaption>Hero</figcaption></figure>
                 <img src="/nav.gif" width="69" height="357" usemap="#nav">
                 {}{}
                 <section id="comments" class="comments"><h2>Comment on this article</h2></section>
               </article>"##,
            prose("a"),
            prose("b")
        );
        let parsed =
            parse_article_html(&page(head, &body), "https://example.com/post").expect("parse");
        let text = all_text(&parsed);
        assert!(
            !text.contains("Estimated Reading Time"),
            "reading time byline stripped: {text}"
        );
        assert!(!text.contains("Read Later"), "tooltip stripped: {text}");
        assert!(
            !text.contains("Comment on this article"),
            "comments section stripped despite #comments link: {text}"
        );
        let figs: Vec<&str> = parsed.chapters[0]
            .blocks
            .iter()
            .filter_map(|b| b.picture.as_deref().map(|p| p.file.as_str()))
            .collect();
        assert_eq!(
            figs,
            ["/hero.jpg"],
            "modal lightbox photo kept and usemap nav gif dropped"
        );
    }
}
