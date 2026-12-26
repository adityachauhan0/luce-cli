//! Copied web pages and documents as blocks. Only their shape is taken: headings, lists, tables,
//! bold and links. How it all looked stays behind.

use luce_api::Block;
use serde_json::json;

use crate::flow::face;
use crate::writer::new_id;
use crate::{grid, rich};

#[derive(Default)]
struct Making {
    out: Vec<Block>,
    now: Option<Block>,
    kind: Vec<(String, u8)>,
    /// Styles in force, one for each open tag that has any.
    looks: Vec<(String, u16)>,
    link: Option<(usize, String)>,
    /// The lists it is inside of, and the last item at each depth.
    lists: Vec<(bool, Option<String>)>,
    table: Option<Vec<Vec<Block>>>,
    raw: bool,
    skip: usize,
}

/// `None` when there is no more shape in it than plain words have.
pub fn blocks(html: &str) -> Option<Vec<Block>> {
    // What was chosen, out of the page it came with.
    let html = match (html.find("<!--StartFragment"), html.find("<!--EndFragment")) {
        (Some(from), Some(to)) if from < to => &html[from..to],
        _ => html,
    };
    let mut making = Making::default();
    let mut shape = false;
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |at| &after[at + 3..]);
        } else if rest.starts_with('<')
            && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!'))
        {
            let end = tag_end(rest);
            let tag = &rest[1..end.max(1)];
            rest = rest.get(end + 1..).unwrap_or("");
            let closes = tag.starts_with('/');
            let tag = tag.trim_start_matches('/');
            let name_end = tag
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(tag.len());
            let name = tag[..name_end].to_ascii_lowercase();
            shape |= matches!(
                name.as_str(),
                "h1" | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "li"
                    | "td"
                    | "th"
                    | "a"
                    | "b"
                    | "strong"
                    | "em"
                    | "i"
                    | "code"
                    | "pre"
                    | "blockquote"
                    | "s"
                    | "del"
                    | "hr"
            ) || (name == "span" && look_of(&tag[name_end..]) != 0);
            if closes {
                making.close(&name);
            } else {
                making.open(&name, &tag[name_end..]);
                if tag.ends_with('/') && !is_void(&name) {
                    making.close(&name);
                }
            }
        } else {
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let end = rest[first..].find('<').map_or(rest.len(), |at| at + first);
            making.words(&unescape(&rest[..end]));
            rest = &rest[end..];
        }
    }
    making.end();
    (shape && !making.out.is_empty()).then_some(making.out)
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "br" | "hr" | "img" | "meta" | "link" | "input" | "col" | "wbr"
    )
}

/// The `>` that ends a tag, not one in quotes.
fn tag_end(rest: &str) -> usize {
    let mut quote = None;
    for (at, c) in rest.char_indices().skip(1) {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('"' | '\'', None) => quote = Some(c),
            ('>', None) => return at,
            _ => {}
        }
    }
    rest.len()
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = low[from..].find(name).map(|at| at + from) {
        from = at + name.len();
        let before = low[..at]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        let after = tag[from..].trim_start();
        if let Some(value) = after.strip_prefix('=').filter(|_| before) {
            let value = value.trim_start();
            let words = match value.chars().next()? {
                q @ ('"' | '\'') => value[1..].split(q).next()?,
                _ => value
                    .split(|c: char| c.is_whitespace() || c == '>')
                    .next()?,
            };
            return Some(unescape(words));
        }
    }
    None
}

fn look_of(tag: &str) -> u16 {
    let style = attribute(tag, "style")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace(' ', "");
    let mut look = 0;
    if [
        "font-weight:bold",
        "font-weight:7",
        "font-weight:8",
        "font-weight:6",
    ]
    .iter()
    .any(|one| style.contains(one))
    {
        look |= face::BOLD;
    }
    if style.contains("font-style:italic") {
        look |= face::ITALIC;
    }
    if style.contains("line-through") {
        look |= face::STRUCK;
    }
    look
}

pub fn unescape(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    let mut rest = words;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';');
        let known = end.and_then(|(end, _)| {
            let name = &rest[1..end];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "ndash" => '–',
                "mdash" => '—',
                "hellip" => '…',
                "lsquo" => '‘',
                "rsquo" => '’',
                "ldquo" => '“',
                "rdquo" => '”',
                "bull" => '•',
                "middot" => '·',
                "copy" => '©',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code).filter(|c| !c.is_control() || *c == '\n')?
                }
            };
            Some((c, end + 1))
        });
        match known {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

impl Making {
    fn look(&self) -> u16 {
        self.looks.iter().fold(0, |all, (_, look)| all | look)
    }

    fn block(&mut self) -> &mut Block {
        let (kind, level) = self.kind.last().cloned().unwrap_or(("paragraph".into(), 0));
        self.now.get_or_insert_with(|| {
            let mut block = Block {
                id: new_id(),
                kind,
                ..Default::default()
            };
            if level > 0 {
                block.props.insert("level".into(), json!(level.min(3)));
            }
            block
        })
    }

    fn words(&mut self, words: &str) {
        if self.skip > 0 {
            return;
        }
        let (raw, look) = (self.raw, self.look());
        let empty = self
            .now
            .as_ref()
            .is_none_or(|block| block.text.is_empty() || block.text.ends_with([' ', '\n']));
        let words = if raw {
            words.replace("\r\n", "\n")
        } else {
            // Any run of blanks is one.
            let mut out = String::new();
            for c in words.chars() {
                if !c.is_whitespace() {
                    out.push(c);
                } else if !(out.ends_with(' ') || out.is_empty() && empty) {
                    out.push(' ');
                }
            }
            out
        };
        if words.is_empty() || (words.trim().is_empty() && self.now.is_none()) {
            return;
        }
        let block = self.block();
        let at = block.text.len();
        let look = if raw { 0 } else { look };
        rich::insert(block, at, &words, Some(look));
    }

    /// Ends the block being made and keeps it if there is anything in it.
    fn end(&mut self) {
        self.end_link();
        let Some(mut block) = self.now.take() else {
            return;
        };
        let end = block.text.trim_end().len();
        let len = block.text.len();
        rich::remove(&mut block, end..len);
        if block.text.is_empty() {
            return;
        }
        if let Some(table) = &mut self.table {
            // Several paragraphs in one cell go on in it.
            if let Some(cell) = table.last_mut().and_then(|row| row.last_mut()) {
                if !cell.text.is_empty() {
                    cell.text.push('\n');
                }
                block.props.remove("level");
                rich::join(cell, block);
            }
            return;
        }
        if matches!(block.kind.as_str(), "bullet" | "number") {
            let depth = self.lists.len();
            block.parent = self.lists[..depth.saturating_sub(1)]
                .iter()
                .rev()
                .find_map(|(_, last)| last.clone());
            for (mark, done) in [("[ ] ", false), ("[x] ", true), ("☐ ", false), ("☑ ", true)] {
                if block.text.starts_with(mark) {
                    rich::remove(&mut block, 0..mark.len());
                    block.kind = "todo".into();
                    block.props.insert("checked".into(), json!(done));
                }
            }
            if let Some((_, last)) = self.lists.last_mut() {
                *last = Some(block.id.clone());
            }
            // More of the same item stands under it.
            if let Some(kind) = self.kind.last_mut() {
                kind.0 = "paragraph".into();
            }
        }
        self.out.push(block);
    }

    fn end_link(&mut self) {
        if let Some((from, url)) = self.link.take()
            && let Some(block) = &mut self.now
            && from < block.text.len()
        {
            let to = block.text.len();
            rich::link(block, from..to, Some(&url));
        }
    }

    fn open(&mut self, name: &str, tag: &str) {
        let look = match name {
            // Google wraps everything it copies in a bold that isn't.
            "b" | "strong" if !tag.contains("normal") => face::BOLD,
            "i" | "em" | "cite" => face::ITALIC,
            "code" | "kbd" | "tt" | "samp" if !self.raw => face::CODE,
            "s" | "del" | "strike" => face::STRUCK,
            _ => look_of(tag),
        };
        if !is_void(name) {
            self.looks.push((name.into(), look));
        }
        match name {
            "style" | "script" | "head" | "title" | "template" => self.skip += 1,
            "p" | "div" | "section" | "article" | "main" | "figure" | "header" | "footer" => {
                self.end()
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.end();
                let level = name.as_bytes()[1] - b'0';
                self.kind.push(("heading".into(), level));
            }
            "ul" | "ol" => {
                self.end();
                self.lists.push((name == "ol", None));
            }
            "li" => {
                self.end();
                let number = self.lists.last().is_some_and(|(number, _)| *number);
                if self.lists.is_empty() {
                    self.lists.push((false, None));
                }
                let kind = if number { "number" } else { "bullet" };
                self.kind.push((kind.into(), 0));
            }
            "blockquote" => {
                self.end();
                self.kind.push(("quote".into(), 0));
            }
            "pre" => {
                self.end();
                self.kind.push(("code".into(), 0));
                self.raw = true;
            }
            "br" => {
                if self.now.is_some() {
                    let block = self.block();
                    let at = block.text.trim_end_matches(' ').len();
                    let len = block.text.len();
                    rich::remove(block, at..len);
                    rich::insert(block, at, "\n", Some(0));
                }
            }
            "hr" => {
                self.end();
                self.out.push(Block {
                    id: new_id(),
                    kind: "divider".into(),
                    ..Default::default()
                });
            }
            "a" => {
                self.end_link();
                if let Some(url) = attribute(tag, "href")
                    .filter(|url| url.contains("://") || url.starts_with("mailto:"))
                {
                    let from = self.now.as_ref().map_or(0, |block| block.text.len());
                    self.link = Some((from, url));
                }
            }
            "img" => {
                // The picture itself isn't in what was copied. Where it is, is.
                if let Some(url) = attribute(tag, "src").filter(|url| url.starts_with("http")) {
                    let alt = attribute(tag, "alt").filter(|alt| !alt.trim().is_empty());
                    let words = alt.unwrap_or_else(|| "Picture".into());
                    let block = self.block();
                    let from = block.text.len();
                    rich::insert(block, from, &words, Some(0));
                    rich::link(block, from..from + words.len(), Some(&url));
                }
            }
            "table" => {
                self.end();
                self.table = Some(Vec::new());
            }
            "tr" => {
                self.end();
                if let Some(table) = &mut self.table {
                    table.push(Vec::new());
                }
            }
            "td" | "th" => {
                self.end();
                if let Some(table) = &mut self.table {
                    if table.is_empty() {
                        table.push(Vec::new());
                    }
                    if let Some(row) = table.last_mut() {
                        row.push(Block::default());
                    }
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, name: &str) {
        if let Some(at) = self.looks.iter().rposition(|(one, _)| one == name) {
            self.looks.truncate(at);
        }
        match name {
            "style" | "script" | "head" | "title" | "template" => {
                self.skip = self.skip.saturating_sub(1)
            }
            "p" | "div" | "section" | "article" | "main" | "figure" | "header" | "footer"
            | "tr" | "td" | "th" => self.end(),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "blockquote" => {
                self.end();
                self.kind.pop();
            }
            "ul" | "ol" => {
                self.end();
                self.lists.pop();
            }
            "pre" => {
                self.end();
                self.kind.pop();
                self.raw = false;
            }
            "a" => self.end_link(),
            "table" => {
                self.end();
                if let Some(rows) = self
                    .table
                    .take()
                    .filter(|rows| rows.iter().flatten().any(|cell| !cell.text.is_empty()))
                {
                    let rows: Vec<_> = rows.into_iter().filter(|row| !row.is_empty()).collect();
                    let mut block = Block {
                        id: new_id(),
                        kind: "table".into(),
                        ..Default::default()
                    };
                    grid::build(&mut block, rows);
                    self.out.push(block);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(html: &str) -> Vec<String> {
        blocks(html)
            .unwrap_or_default()
            .iter()
            .map(|block| format!("{}:{}", block.kind, block.text))
            .collect()
    }

    #[test]
    fn shape_is_kept_and_looks_are_not() {
        assert_eq!(
            shown(
                "<html><head><style>p{color:red}</style></head><body><h2>A  title</h2>\n\
                 <p style='color:red'>Some <b>bold</b>\n words &amp; more</p>\
                 <ul><li>one<ul><li>under</li></ul></li><li>two</li></ul>\
                 <pre>a\n  b</pre><hr></body></html>"
            ),
            [
                "heading:A title",
                "paragraph:Some bold words & more",
                "bullet:one",
                "bullet:under",
                "bullet:two",
                "code:a\n  b",
                "divider:",
            ]
        );
        let made = blocks("<ul><li>one<ul><li>under</li></ul></li></ul>").unwrap();
        assert_eq!(made[1].parent.as_ref(), Some(&made[0].id));
    }

    #[test]
    fn links_styles_and_tables() {
        let made = blocks(
            "<p>See <a href=\"https://luce.app/x?a=1&amp;b=2\"><i>this</i></a>.</p>\
             <table><tr><th>A</th><th>B</th></tr><tr><td><b>1</b></td><td></td></tr></table>",
        )
        .unwrap();
        assert_eq!(
            made[0].props["links"][0]["url"],
            "https://luce.app/x?a=1&b=2"
        );
        assert_eq!(made[0].props["styles"][0]["style"], "italic");
        assert_eq!(made[1].props["rows"], json!([["A", "B"], ["1", ""]]));
        grid::check(&made[1]);
        assert!(rich::has(&made[1], 4..5, face::BOLD));
    }

    #[test]
    fn googles_false_bold_and_plain_words() {
        let made = blocks(
            "<b style=\"font-weight:normal;\"><p><span style=\"font-weight:700\">Real</span> \
             <span style=\"font-weight:400\">plain</span></p></b>",
        )
        .unwrap();
        assert!(rich::has(&made[0], 0..4, face::BOLD));
        assert!(!rich::has(&made[0], 5..10, face::BOLD));
        assert_eq!(blocks("<div>only words</div><div>and more</div>"), None);
    }

    #[test]
    fn broken_html_is_no_trouble() {
        for html in [
            "<",
            "<b",
            "<a href=\"",
            "</li></ul><li>x",
            "<td>x</td>",
            "<b>&#x110000;&bad;&",
            "<table><tr><td>é",
            "<!--",
            "a<b>é</i></b></b>c",
            "<li><table><li>x</table>",
        ] {
            let _ = blocks(html);
        }
    }
}
