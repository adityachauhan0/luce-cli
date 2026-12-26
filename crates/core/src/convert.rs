//! Blocks to and from Markdown, HTML and plain text. None of these is how Luce keeps text; each
//! is a copy going out or coming in.

use luce_api::{Block, Mark};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value, json};

/// A run of styled or linked bytes in a block's text.
struct Run {
    start: usize,
    end: usize,
    /// What opens and closes it.
    open: String,
    close: String,
}

fn span(value: &Value) -> Option<(usize, usize)> {
    Some((
        value["start"].as_u64()? as usize,
        value["end"].as_u64()? as usize,
    ))
}

fn list<'a>(block: &'a Block, name: &str) -> impl Iterator<Item = &'a Value> {
    block
        .props
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Text with its runs' marks put in, each run properly inside or outside every other.
fn woven(text: &str, mut runs: Vec<Run>, escape: impl Fn(&str) -> String) -> String {
    runs.retain(|run| {
        run.start < run.end && text.is_char_boundary(run.start) && text.is_char_boundary(run.end)
    });
    let mut cuts: Vec<usize> = runs
        .iter()
        .flat_map(|run| [run.start, run.end])
        .chain([0, text.len()])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    runs.sort_by_key(|run| (run.start, std::cmp::Reverse(run.end)));
    let mut out = String::new();
    let mut open: Vec<usize> = Vec::new();
    for pair in cuts.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        // Close down to the first run that ends here; what stood inside it opens again after.
        if let Some(at) = open.iter().position(|&run| runs[run].end <= from) {
            for run in open.drain(at..).rev().collect::<Vec<_>>() {
                out.push_str(&runs[run].close);
            }
        }
        for (at, run) in runs.iter().enumerate() {
            if run.start <= from && run.end > from && !open.contains(&at) {
                out.push_str(&run.open);
                open.push(at);
            }
        }
        out.push_str(&escape(&text[from..to]));
    }
    for run in open.into_iter().rev() {
        out.push_str(&runs[run].close);
    }
    out
}

/// A block's text as Markdown. Markdown can't always say where a style ends (`**「名前」**は` isn't
/// bold), so what is written is read back, and said with tags when it came out as something else.
fn markdown_text(block: &Block) -> String {
    let stars = inline(block, false);
    let plain = list(block, "styles")
        .all(|style| matches!(style["style"].as_str(), Some("code" | "math")))
        && !list(block, "links").any(|link| link["url"].is_string());
    if plain || looks(&from_markdown(&stars)) == looks(std::slice::from_ref(block)) {
        stars
    } else {
        inline(block, true)
    }
}

/// Every letter with its styles, to compare two texts by what a reader sees.
fn looks(blocks: &[Block]) -> Vec<(char, u8)> {
    let mut out = Vec::new();
    for block in blocks {
        let bit = |style: &Value| match style["style"].as_str() {
            Some("bold") => 1,
            Some("italic") => 2,
            Some("bolditalic") => 3,
            Some("strike") => 4,
            _ => 0,
        };
        let runs: Vec<(usize, usize, u8)> = list(block, "styles")
            .filter_map(|style| span(style).map(|(start, end)| (start, end, bit(style))))
            .chain(
                list(block, "links")
                    .filter(|link| link["url"].is_string())
                    .filter_map(|link| span(link).map(|(start, end)| (start, end, 8))),
            )
            .collect();
        let look = |at: usize| {
            runs.iter()
                .filter(|run| run.0 <= at && at < run.1)
                .fold(0, |all, run| all | run.2)
        };
        out.extend(
            block
                .text
                .char_indices()
                .filter(|(_, c)| !c.is_whitespace())
                .map(|(at, c)| (c, look(at))),
        );
    }
    out
}

fn inline(block: &Block, tags: bool) -> String {
    let text = &block.text;
    let trimmed = |(start, end): (usize, usize)| {
        // `** bold**` isn't bold: the marks must touch the words.
        let part = text.get(start..end)?;
        let start = start + (part.len() - part.trim_start().len());
        Some((start, start + part.trim().len())).filter(|(start, end)| start < end)
    };
    // Nothing else can start or end inside code or a formula, and neither can go over a line's end.
    let mut code: Vec<(usize, usize)> = Vec::new();
    let formula = |style: &Value| style["style"] == "math";
    let formulas: Vec<(usize, usize)> = list(block, "styles")
        .filter(|style| formula(style))
        .filter_map(span)
        .collect();
    for (start, end) in list(block, "styles")
        .filter(|style| style["style"] == "code" || formula(style))
        .filter_map(span)
    {
        let mut at = start;
        for line in text.get(start..end).unwrap_or("").split('\n') {
            code.extend(trimmed((at, at + line.len())));
            at += line.len() + 1;
        }
    }
    code.sort_unstable();
    code.dedup_by(|next, last| {
        next.0 <= last.1 && {
            last.1 = last.1.max(next.1);
            true
        }
    });
    // What a note's mark says is its number; in Markdown that is the note's name.
    let notes: Vec<(usize, usize)> = list(block, "links")
        .filter(|link| link["note"] == true)
        .filter_map(span)
        .collect();
    let mut runs: Vec<Run> = code
        .iter()
        .map(|&(start, end)| Run {
            start,
            end,
            open: String::new(),
            close: String::new(),
        })
        .collect();
    // Without marks of its own, but the text is cut there.
    runs.extend(notes.iter().map(|&(start, end)| Run {
        start,
        end,
        open: String::new(),
        close: String::new(),
    }));
    let mut add = |at: (usize, usize), open: &str, close: &str| {
        if let Some((mut start, mut end)) = trimmed(at) {
            for code in &code {
                start = if start > code.0 && start < code.1 {
                    code.0
                } else {
                    start
                };
                end = if end > code.0 && end < code.1 {
                    code.1
                } else {
                    end
                };
            }
            runs.push(Run {
                start,
                end,
                open: open.into(),
                close: close.into(),
            });
        }
    };
    let mut links = Vec::new();
    for link in list(block, "links") {
        if let (Some(at), Some(url)) = (span(link).and_then(trimmed), link["url"].as_str()) {
            links.push(at.0);
            let url = escape_entities(
                &url.replace('\\', "\\\\")
                    .replace('<', "%3C")
                    .replace('>', "%3E")
                    .replace('\n', ""),
            );
            add(at, "[", &format!("](<{url}>)"));
        }
    }
    for style in list(block, "styles") {
        let (open, close) = match (style["style"].as_str(), tags) {
            (Some("bold"), false) => ("**", "**"),
            (Some("italic"), false) => ("*", "*"),
            (Some("bolditalic"), false) => ("***", "***"),
            (Some("strike"), false) => ("~~", "~~"),
            (Some("bold"), true) => ("<strong>", "</strong>"),
            (Some("italic"), true) => ("<em>", "</em>"),
            (Some("bolditalic"), true) => ("<strong><em>", "</em></strong>"),
            (Some("strike"), true) => ("<s>", "</s>"),
            _ => continue,
        };
        if let Some(at) = span(style) {
            add(at, open, close);
        }
    }
    let out = woven(text, runs, |part| {
        let from = part.as_ptr() as usize - text.as_ptr() as usize;
        if code.iter().any(|&(start, end)| from >= start && from < end) {
            // A formula that `$` can't hold goes as code, which loses no letter.
            if formulas
                .iter()
                .any(|&(start, end)| from >= start && from < end)
                && !part.contains(['$', '|'])
                && !part.ends_with('\\')
            {
                return format!("${part}$");
            }
            let fence = "`".repeat(longest_ticks(part) + 1);
            let pad = if part.starts_with('`') || part.ends_with('`') {
                " "
            } else {
                ""
            };
            // In a table even code has its bars escaped.
            let part = if block.kind == "cell" {
                part.replace('|', "\\|")
            } else {
                part.to_string()
            };
            return format!("{fence}{pad}{part}{pad}{fence}");
        }
        if notes.contains(&(from, from + part.len())) {
            return format!("[^{}]", note_name(part));
        }
        let mut out = escape_markdown(part);
        // `!` before a link would make it a picture.
        if part.ends_with('!') && links.contains(&(from + part.len())) {
            out.insert(out.len() - 1, '\\');
        }
        out
    });
    let lines: Vec<String> = out
        .trim_matches([' ', '\t', '\n'])
        .split('\n')
        .map(line_start)
        .collect();
    let mut out = String::new();
    for (at, line) in lines.iter().enumerate() {
        // An empty line would end the paragraph.
        out.push_str(if line.is_empty() && at + 1 < lines.len() && at > 0 {
            "\\"
        } else {
            line
        });
        if at + 1 < lines.len() {
            out.push_str(if line.is_empty() { "\n" } else { "  \n" });
        }
    }
    out
}

/// A line that would start a list, a heading or code by accident.
fn line_start(line: &str) -> String {
    let mut out = line.trim_start_matches([' ', '\t']).to_string();
    let digits = out.len() - out.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if out.starts_with(['#', '+', '-', '>', '=']) {
        out.insert(0, '\\');
    } else if digits > 0 && out[digits..].starts_with(['.', ')']) {
        out.insert(digits, '\\');
    }
    out
}

/// A footnote's name, as Markdown can hold one.
fn note_name(label: &str) -> String {
    let name: String = label
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    if name.is_empty() { "0".into() } else { name }
}

/// How a table's columns line up, as many as it has.
fn aligns(block: &Block, columns: usize) -> Vec<&str> {
    let held = block.props.get("align").and_then(Value::as_array);
    (0..columns)
        .map(|at| {
            held.and_then(|all| all.get(at))
                .and_then(Value::as_str)
                .unwrap_or("")
        })
        .collect()
}

fn longest_ticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// One line, and `#`s at its end that aren't taken for the heading's own.
fn heading_text(block: &Block) -> String {
    let mut out = markdown_text(&Block {
        text: block.text.replace('\n', " "),
        ..block.clone()
    });
    if out.ends_with('#') && !out.ends_with("\\#") {
        out.insert(out.len() - 1, '\\');
    }
    out
}

/// A page's title as Markdown's first line.
pub fn markdown_title(title: &str) -> String {
    format!(
        "# {}",
        heading_text(&Block {
            text: title.into(),
            ..Block::default()
        })
    )
}

fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '~' | '$' | '|'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    escape_entities(&out)
}

/// `&amp;` written in a text is those five letters, and not `&`.
fn escape_entities(text: &str) -> String {
    let mut parts = text.split('&');
    let mut out = parts.next().unwrap_or("").to_string();
    for part in parts {
        let name = part.trim_start_matches(|c: char| c == '#' || c.is_ascii_alphanumeric());
        out.push_str(if name.len() < part.len() && name.starts_with(';') {
            "\\&"
        } else {
            "&"
        });
        out.push_str(part);
    }
    out
}

fn level(block: &Block) -> usize {
    block
        .props
        .get("level")
        .and_then(Value::as_u64)
        .unwrap_or(2)
        .clamp(1, 6) as usize
}

fn prop<'a>(block: &'a Block, name: &str) -> &'a str {
    block.props.get(name).and_then(Value::as_str).unwrap_or("")
}

fn is_list(block: &Block) -> bool {
    matches!(block.kind.as_str(), "bullet" | "number" | "todo")
}

fn cells(block: &Block) -> Vec<String> {
    if block.kind == "table" {
        return Vec::new();
    }
    let found: Vec<String> = block
        .props
        .get("table")
        .and_then(|table| table["cells"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|cell| {
            block
                .text
                .get(cell["start"].as_u64()? as usize..cell["end"].as_u64()? as usize)
        })
        .map(String::from)
        .collect();
    if found.is_empty() {
        vec![block.text.clone()]
    } else {
        found
    }
}

/// How deep a block sits in lists above it.
fn depths(blocks: &[Block]) -> Vec<usize> {
    let at: std::collections::HashMap<&str, usize> = blocks
        .iter()
        .enumerate()
        .map(|(n, block)| (block.id.as_str(), n))
        .collect();
    let mut out = vec![0; blocks.len()];
    for (n, block) in blocks.iter().enumerate() {
        let own = block
            .props
            .get("list")
            .and_then(|list| list["depth"].as_u64())
            .unwrap_or(0) as usize;
        let above = block
            .parent
            .as_deref()
            .and_then(|parent| at.get(parent))
            .filter(|&&parent| parent < n);
        out[n] = own
            + above.map_or(0, |&parent| {
                out[parent]
                    + usize::from(is_list(&blocks[parent]) || blocks[parent].kind == "toggle")
            });
    }
    out
}

pub fn to_markdown(blocks: &[Block], marks: &[Mark]) -> String {
    let depths = depths(blocks);
    // What is inside a list's item stands under its words, after its mark: `- ` or `100. `.
    let mut indents: std::collections::HashMap<&str, usize> = Default::default();
    let mut out = String::new();
    let mut before = "";
    let mut count: Vec<u64> = Vec::new();
    for (n, block) in blocks.iter().enumerate() {
        let kind = block.kind.as_str();
        let depth = depths[n];
        let listed = is_list(block) || block.props.contains_key("list");
        // A numbered list straight after a bulleted one is another list.
        let other = n > 0
            && depth == 0
            && depths[n - 1] == 0
            && (kind == "number") != (blocks[n - 1].kind == "number");
        let joined = (listed && before == "list" && !other)
            || (kind == "table_row" && before == "table_row");
        // After an item without words, an empty line would end the list.
        let held = n > 0
            && depth > depths[n - 1]
            && is_list(&blocks[n - 1])
            && blocks[n - 1].text.is_empty();
        if n > 0 {
            // And a lone `-` under words would make a heading of them.
            let lone = kind == "bullet" && block.text.is_empty() && !held;
            out.push_str(if (joined && !lone) || held {
                "\n"
            } else {
                "\n\n"
            });
        }
        let own = block
            .props
            .get("list")
            .and_then(|list| list["depth"].as_u64())
            .unwrap_or(0) as usize
            * 4;
        let indent = own
            + block
                .parent
                .as_deref()
                .and_then(|parent| indents.get(parent))
                .copied()
                .unwrap_or(0);
        let text = match kind {
            "heading" => heading_text(block),
            "code" | "diagram" | "equation" | "table" => String::new(),
            _ => markdown_text(block),
        };
        count.truncate(depth + 1);
        count.resize(depth + 1, 0);
        if kind != "number" {
            count[depth] = 0;
        }
        let line = match kind {
            "heading" => format!("{} {text}", "#".repeat(level(block))),
            "bullet" | "toggle" => format!("- {text}"),
            "number" => {
                count[depth] += 1;
                format!("{}. {text}", count[depth])
            }
            "todo" => {
                let done = block
                    .props
                    .get("checked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                format!("- [{}] {text}", if done { "x" } else { " " })
            }
            "quote" => format!("> {}", text.replace('\n', "\n> ")),
            "callout" => format!("> [!NOTE]\n> {}", text.replace('\n', "\n> ")),
            "footnote" => format!(
                "[^{}]: {}",
                note_name(prop(block, "label")),
                text.replace('\n', "\n    ")
            ),
            "subpage" if !prop(block, "item").is_empty() => {
                format!(
                    "[{}](<luce:{}>)",
                    if text.is_empty() { "Page".into() } else { text },
                    prop(block, "item")
                )
            }
            "verse" => format!("{text}  "),
            "divider" => "---".into(),
            "code" | "diagram" => {
                let fence = "`".repeat(longest_ticks(&block.text).max(2) + 1);
                let lang = if kind == "diagram" {
                    "mermaid".into()
                } else {
                    prop(block, "lang").replace(['`', '\n'], "")
                };
                format!("{fence}{lang}\n{}\n{fence}", block.text)
            }
            // An empty line would end it, and means nothing in a formula.
            "equation" => format!(
                "$$\n{}\n$$",
                block
                    .text
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
            "figure" | "image" => {
                let picture = block.props.get("picture").cloned().unwrap_or(Value::Null);
                let alt = picture["alt"].as_str().unwrap_or("");
                let file = picture["file"]
                    .as_str()
                    .or(picture["url"].as_str())
                    .unwrap_or("");
                format!("![{}](<{file}>)", escape_markdown(alt).replace('\n', " "))
            }
            "table_row" => {
                let cells: Vec<String> = cells(block)
                    .iter()
                    .map(|cell| escape_markdown(cell).replace('\n', " "))
                    .collect();
                let row = format!("| {} |", cells.join(" | "));
                if before == "table_row" {
                    row
                } else {
                    format!("{row}\n|{}", " --- |".repeat(cells.len()))
                }
            }
            "table" => {
                let rows = rows(block);
                let whole = rows
                    .iter()
                    .map(|row| row.join(" "))
                    .collect::<Vec<_>>()
                    .join("\n");
                // The text is the cells one after another, which says where each one's styles are.
                let styled = whole.trim_end() == block.text;
                let mut from = 0;
                let mut lines = Vec::new();
                let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
                let ruler: String = aligns(block, columns)
                    .iter()
                    .map(|align| match *align {
                        "left" => " :--- |",
                        "center" => " :---: |",
                        "right" => " ---: |",
                        _ => " --- |",
                    })
                    .collect();
                // Markdown has no table without a heading row, so an empty one says there is none.
                let headless = block.props.get("heading") == Some(&json!(false));
                if headless {
                    lines.push(format!("|{}\n|{ruler}", "  |".repeat(columns)));
                }
                for (at, row) in rows.iter().enumerate() {
                    let mut cell = |cell: &String| {
                        let cell_block = if styled {
                            piece(block, from, cell)
                        } else {
                            Block {
                                text: cell.clone(),
                                ..Block::default()
                            }
                        };
                        from += cell.len() + 1;
                        markdown_text(&Block {
                            kind: "cell".into(),
                            text: cell.replace('\n', " "),
                            ..cell_block
                        })
                    };
                    let row: Vec<String> = row.iter().map(&mut cell).collect();
                    if row.is_empty() {
                        from += 1;
                    }
                    lines.push(format!("| {} |", row.join(" | ")));
                    if at == 0 && !headless {
                        lines.push(format!("|{ruler}"));
                    }
                }
                lines.join("\n")
            }
            "video" | "audio" | "file" | "pdf" if !prop(block, "file").is_empty() => {
                let name = [
                    text.as_str(),
                    &escape_markdown(prop(block, "name")),
                    prop(block, "file"),
                ]
                .into_iter()
                .find(|name| !name.is_empty())
                .unwrap_or("")
                .to_string();
                format!("[{name}](<{}>)", prop(block, "file"))
            }
            "bookmark" | "embed" | "video" | "audio" | "file" | "pdf"
                if !prop(block, "url").is_empty() =>
            {
                let name = if text.is_empty() {
                    escape_markdown(prop(block, "url"))
                } else {
                    text
                };
                format!("[{name}](<{}>)", prop(block, "url"))
            }
            _ if block.props.contains_key("list") => {
                let ordinal = block.props["list"]["ordinal"].as_u64().unwrap_or(0);
                if ordinal > 0 {
                    format!("{ordinal}. {text}")
                } else {
                    format!("- {text}")
                }
            }
            _ => text,
        };
        let mark = match kind {
            "number" => 4.max(count[depth].to_string().len() + 2),
            _ if is_list(block) || kind == "toggle" => 4,
            _ => 0,
        };
        indents.insert(&block.id, indent + mark);
        let indent = " ".repeat(indent);
        for (at, part) in line.split('\n').enumerate() {
            if at > 0 {
                out.push('\n');
            }
            if !part.is_empty() {
                out.push_str(&indent);
            }
            if at > 0 && listed {
                out.push_str("  ");
            }
            out.push_str(part);
        }
        before = if listed { "list" } else { kind };
        for mark in marks.iter().filter(|mark| mark.end.block == block.id) {
            let words = escape_markdown(&mark.quote).replace('\n', " ");
            out.push_str(&format!("\n\n> **Highlight:** {words}"));
            if !mark.note.is_empty() {
                out.push_str(&format!("\n>\n> {}", mark.note.replace('\n', "\n> ")));
            }
            before = "mark";
        }
    }
    out.push('\n');
    out
}

/// Some of a block's text, with the styles and links that are in it.
fn piece(block: &Block, from: usize, text: &str) -> Block {
    let mut props = Map::new();
    for name in ["styles", "links"] {
        let inside = list(block, name).filter_map(|run| {
            let (start, end) = span(run)?;
            let (start, end) = (
                start.max(from) - from,
                end.min(from + text.len()).checked_sub(from)?,
            );
            let mut run = run.clone();
            run["start"] = json!(start);
            run["end"] = json!(end);
            (start < end).then_some(run)
        });
        props.insert(name.into(), inside.collect());
    }
    Block {
        text: text.into(),
        props,
        ..Block::default()
    }
}

fn rows(block: &Block) -> Vec<Vec<String>> {
    let rows = block
        .props
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    rows.map(|row| {
        row.as_array()
            .into_iter()
            .flatten()
            .map(|cell| cell.as_str().unwrap_or("").to_string())
            .collect()
    })
    .collect()
}

pub fn to_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block.kind.as_str() {
            "divider" | "figure" | "image" => continue,
            "table_row" => out.push_str(&cells(block).join("\t")),
            "table" => out.push_str(
                &rows(block)
                    .iter()
                    .map(|row| row.join("\t"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => out.push_str(&block.text),
        }
        out.push_str(if block.kind == "table_row" {
            "\n"
        } else {
            "\n\n"
        });
    }
    out.trim_end().to_string() + "\n"
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Only addresses that open something, never ones that run something.
fn safe_url(url: &str) -> &str {
    let lower = url.trim_start().to_ascii_lowercase();
    let fine = ["http://", "https://", "mailto:", "luce:", "#", "/", "./"]
        .iter()
        .any(|start| lower.starts_with(start));
    if fine || !lower.contains(':') {
        url
    } else {
        ""
    }
}

pub fn to_html(title: &str, blocks: &[Block]) -> String {
    let mut body = String::new();
    let mut before = "";
    let close = |before: &str| match before {
        "bullet" | "todo" => "</ul>\n",
        "number" => "</ol>\n",
        "table_row" => "</table>\n",
        _ => "",
    };
    for block in blocks {
        let kind = block.kind.as_str();
        let same = |a: &str, b: &str| {
            a == b || (matches!(a, "bullet" | "todo") && matches!(b, "bullet" | "todo"))
        };
        if !same(before, kind) {
            body.push_str(close(before));
            body.push_str(match kind {
                "bullet" | "todo" => "<ul>\n",
                "number" => "<ol>\n",
                "table_row" => "<table>\n",
                _ => "",
            });
        }
        let mut runs = Vec::new();
        for link in list(block, "links") {
            if let (Some((start, end)), Some(url)) = (span(link), link["url"].as_str()) {
                runs.push(Run {
                    start,
                    end,
                    open: format!("<a href=\"{}\">", escape_html(safe_url(url))),
                    close: "</a>".into(),
                });
            } else if let (Some((start, end)), Some(note)) = (
                span(link),
                link["block"].as_str().filter(|_| link["note"] == true),
            ) {
                runs.push(Run {
                    start,
                    end,
                    open: format!("<sup><a href=\"#{}\">", escape_html(note)),
                    close: "</a></sup>".into(),
                });
            }
        }
        for style in list(block, "styles") {
            let (open, close) = match style["style"].as_str() {
                Some("bold") => ("<strong>", "</strong>"),
                Some("italic") => ("<em>", "</em>"),
                Some("bolditalic") => ("<strong><em>", "</em></strong>"),
                Some("code" | "math") => ("<code>", "</code>"),
                Some("strike") => ("<s>", "</s>"),
                _ => continue,
            };
            if let Some((start, end)) = span(style) {
                runs.push(Run {
                    start,
                    end,
                    open: open.into(),
                    close: close.into(),
                });
            }
        }
        let text = woven(&block.text, runs, escape_html).replace('\n', "<br>");
        body.push_str(&match kind {
            "heading" => format!("<h{0}>{text}</h{0}>\n", level(block)),
            "bullet" | "number" => format!("<li>{text}</li>\n"),
            "todo" => {
                let done = block
                    .props
                    .get("checked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                format!(
                    "<li><input type=\"checkbox\" disabled{}> {text}</li>\n",
                    if done { " checked" } else { "" }
                )
            }
            "quote" | "callout" => format!("<blockquote><p>{text}</p></blockquote>\n"),
            "divider" => "<hr>\n".into(),
            "code" | "diagram" | "equation" => {
                format!("<pre><code>{}</code></pre>\n", escape_html(&block.text))
            }
            "table_row" => {
                let cells: String = cells(block)
                    .iter()
                    .map(|cell| format!("<td>{}</td>", escape_html(cell)))
                    .collect();
                format!("<tr>{cells}</tr>\n")
            }
            "table" => {
                let rows: String = rows(block)
                    .iter()
                    .enumerate()
                    .map(|(at, row)| {
                        let tag = if at == 0 && block.props.get("heading") != Some(&json!(false)) {
                            "th"
                        } else {
                            "td"
                        };
                        let cells =
                            row.iter()
                                .zip(aligns(block, row.len()))
                                .map(|(cell, align)| {
                                    let align = if matches!(align, "left" | "center" | "right") {
                                        format!(" style=\"text-align:{align}\"")
                                    } else {
                                        String::new()
                                    };
                                    format!("<{tag}{align}>{}</{tag}>", escape_html(cell))
                                });
                        format!("<tr>{}</tr>\n", cells.collect::<String>())
                    })
                    .collect();
                format!("<table>\n{rows}</table>\n")
            }
            "figure" | "image" => {
                let picture = block.props.get("picture").cloned().unwrap_or(Value::Null);
                let alt = escape_html(picture["alt"].as_str().unwrap_or(""));
                let from = picture["file"]
                    .as_str()
                    .or(picture["url"].as_str())
                    .unwrap_or("");
                format!(
                    "<p><img src=\"{}\" alt=\"{alt}\"></p>\n",
                    escape_html(safe_url(from))
                )
            }
            "footnote" => format!(
                "<p id=\"{}\"><sup>{}</sup> {text}</p>\n",
                escape_html(&block.id),
                escape_html(prop(block, "label"))
            ),
            "video" | "audio" | "file" | "pdf" | "bookmark" | "embed"
                if !(prop(block, "file").is_empty() && prop(block, "url").is_empty()) =>
            {
                let from = [prop(block, "file"), prop(block, "url")]
                    .into_iter()
                    .find(|from| !from.is_empty())
                    .unwrap_or("");
                let name = [&block.text, prop(block, "name"), from]
                    .into_iter()
                    .find(|name| !name.is_empty())
                    .unwrap_or("");
                format!(
                    "<p><a href=\"{}\">{}</a></p>\n",
                    escape_html(safe_url(from)),
                    escape_html(name)
                )
            }
            _ => format!("<p>{text}</p>\n"),
        });
        before = kind;
    }
    body.push_str(close(before));
    let title = escape_html(title);
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{title}</title></head><body>\n{body}</body></html>\n"
    )
}

/// Reads Markdown into a page's blocks. Every block has an id, and its parent's.
pub fn from_markdown(text: &str) -> Vec<Block> {
    let mut read = Reading::default();
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_MATH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM;
    for event in Parser::new_ext(text, options) {
        read.take(event);
    }
    read.end();
    // Marks were read before the notes they lead to.
    let notes: std::collections::HashMap<String, String> = read
        .out
        .iter()
        .filter(|block| block.kind == "footnote")
        .map(|block| (prop(block, "label").to_string(), block.id.clone()))
        .collect();
    for block in &mut read.out {
        if let Some(Value::Array(links)) = block.props.get_mut("links") {
            for link in links.iter_mut().filter(|link| link["note"] == true) {
                if let Some(id) = link["block"].as_str().and_then(|label| notes.get(label)) {
                    link["block"] = json!(id);
                }
            }
        }
        // A line that is only a link to a page is that page's place here.
        let whole = |link: &Value| link["start"] == 0 && link["end"] == block.text.len();
        if block.kind == "paragraph"
            && let Some([link]) = block
                .props
                .get("links")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
            && whole(link)
            && let Some(item) = link["url"]
                .as_str()
                .and_then(|url| url.strip_prefix("luce:"))
                .map(String::from)
        {
            block.kind = "subpage".into();
            block.props.remove("links");
            block.props.insert("item".into(), json!(item));
        }
    }
    read.out
}

/// A formula inside a list comes with the list's indent on every line.
fn level_left(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let indent = lines
        .iter()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = lines
        .iter()
        .enumerate()
        .map(|(at, line)| {
            if at == 0 {
                *line
            } else {
                line.get(indent..).unwrap_or("")
            }
        })
        .collect();
    lines.join("\n").trim().to_string()
}

#[derive(Default)]
struct Reading {
    out: Vec<Block>,
    /// The block being written.
    now: Option<Block>,
    /// The list items we are inside, by id, and each list's kind.
    items: Vec<String>,
    lists: Vec<bool>,
    /// The quotes we are inside; true for one that is a callout.
    quotes: Vec<bool>,
    /// A footnote's own first words come next.
    note: bool,
    bold: Option<usize>,
    italic: Option<usize>,
    strike: Option<usize>,
    link: Option<(usize, String)>,
    image: Option<(String, String)>,
    /// A table's cells, as places in its text, while we are in one.
    rows: Option<Vec<Vec<(usize, usize)>>>,
}

impl Reading {
    fn start(&mut self, kind: &str) -> &mut Block {
        self.end();
        let parent = self.items.last().cloned();
        self.now.insert(Block {
            id: crate::new_id(),
            kind: kind.into(),
            parent,
            ..Block::default()
        })
    }

    /// What words by themselves are here.
    fn plain(&self) -> &'static str {
        match self.quotes.last() {
            Some(true) => "callout",
            Some(false) => "quote",
            None => "paragraph",
        }
    }

    fn end(&mut self) {
        if let Some(mut block) = self.now.take() {
            if block.kind != "code" && block.kind != "equation" {
                block.text.truncate(block.text.trim_end().len());
            }
            self.out.push(block);
        }
    }

    /// Before something that stands by itself: an empty paragraph goes. An empty list item stays,
    /// it is what the thing stands in.
    fn drop_empty(&mut self) {
        self.now.take_if(|block| {
            block.text.is_empty()
                && matches!(block.kind.as_str(), "paragraph" | "quote" | "callout")
        });
    }

    fn at(&self) -> usize {
        self.now.as_ref().map_or(0, |block| block.text.len())
    }

    fn style(&mut self, from: Option<usize>, style: &str) {
        let end = self.at();
        if let (Some(start), Some(block)) = (from, &mut self.now)
            && start < end
        {
            let all = block.props.entry("styles").or_insert_with(|| json!([]));
            let all = all.as_array_mut().expect("made as a list");
            // `***both***` closes as italic inside bold.
            match all
                .iter_mut()
                .find(|old| old["start"] == start && old["end"] == end)
            {
                Some(old)
                    if (old["style"] == "italic" && style == "bold")
                        || (old["style"] == "bold" && style == "italic") =>
                {
                    old["style"] = json!("bolditalic");
                }
                _ => all.push(json!({ "start": start, "end": end, "style": style })),
            }
        }
    }

    fn link(&mut self, start: usize, url: &str) {
        let end = self.at();
        if let Some(block) = &mut self.now
            && start < end
        {
            let all = block.props.entry("links").or_insert_with(|| json!([]));
            all.as_array_mut()
                .expect("made as a list")
                .push(json!({ "start": start, "end": end, "url": url }));
        }
    }

    fn text(&mut self, text: &str) {
        if let Some((_, alt)) = &mut self.image {
            alt.push_str(text);
        } else {
            if self.now.is_none() {
                let kind = self.plain();
                self.start(kind);
            }
            self.now.as_mut().expect("just started").text.push_str(text);
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    // A list item's first paragraph is the item's own text.
                    // So is a footnote's.
                    if !std::mem::take(&mut self.note)
                        && self.now.as_ref().is_none_or(|block| !block.text.is_empty())
                    {
                        let kind = self.plain();
                        self.start(kind);
                    }
                }
                Tag::Heading { level, .. } => {
                    self.start("heading")
                        .props
                        .insert("level".into(), json!(level as u8));
                }
                Tag::BlockQuote(callout) => {
                    self.end();
                    self.quotes.push(callout.is_some());
                }
                Tag::FootnoteDefinition(label) => {
                    self.start("footnote")
                        .props
                        .insert("label".into(), json!(label.to_string()));
                    self.note = true;
                }
                Tag::CodeBlock(kind) => {
                    let lang = match &kind {
                        CodeBlockKind::Fenced(lang) => {
                            lang.split_whitespace().next().unwrap_or("").to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    let block = self.start(if lang == "mermaid" { "diagram" } else { "code" });
                    if !lang.is_empty() && lang != "mermaid" {
                        block.props.insert("lang".into(), json!(lang));
                    }
                }
                Tag::List(first) => {
                    self.end();
                    self.lists.push(first.is_some());
                }
                Tag::Item => {
                    let kind = if self.lists.last() == Some(&true) {
                        "number"
                    } else {
                        "bullet"
                    };
                    let id = self.start(kind).id.clone();
                    self.items.push(id);
                }
                Tag::Strong => self.bold = Some(self.at()),
                Tag::Emphasis => self.italic = Some(self.at()),
                Tag::Strikethrough => self.strike = Some(self.at()),
                Tag::Link { dest_url, .. } => self.link = Some((self.at(), dest_url.to_string())),
                Tag::Image { dest_url, .. } => {
                    self.image = Some((dest_url.to_string(), String::new()))
                }
                Tag::Table(aligns) => {
                    let aligns: Vec<Option<&str>> = aligns
                        .iter()
                        .map(|align| match align {
                            Alignment::None => None,
                            Alignment::Left => Some("left"),
                            Alignment::Center => Some("center"),
                            Alignment::Right => Some("right"),
                        })
                        .collect();
                    let block = self.start("table");
                    if aligns.iter().any(Option::is_some) {
                        block.props.insert("align".into(), json!(aligns));
                    }
                    self.rows = Some(Vec::new());
                }
                Tag::TableHead | Tag::TableRow => {
                    if self.rows.as_ref().is_some_and(|rows| !rows.is_empty()) {
                        self.text("\n");
                    }
                    self.rows.get_or_insert_default().push(Vec::new());
                }
                Tag::TableCell => {
                    if self
                        .rows
                        .as_ref()
                        .and_then(|rows| rows.last())
                        .is_some_and(|row| !row.is_empty())
                    {
                        self.text(" ");
                    }
                    let at = self.at();
                    if let Some(row) = self.rows.as_mut().and_then(|rows| rows.last_mut()) {
                        row.push((at, at));
                    }
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Heading(_) => self.end(),
                TagEnd::CodeBlock => {
                    if let Some(block) = &mut self.now
                        && block.text.ends_with('\n')
                    {
                        block.text.pop();
                    }
                    self.end();
                }
                TagEnd::BlockQuote(_) => {
                    self.end();
                    self.quotes.pop();
                }
                TagEnd::List(_) => {
                    self.end();
                    self.lists.pop();
                }
                TagEnd::Item => {
                    self.end();
                    self.items.pop();
                }
                TagEnd::Strong => {
                    let from = self.bold.take();
                    self.style(from, "bold");
                }
                TagEnd::Emphasis => {
                    let from = self.italic.take();
                    self.style(from, "italic");
                }
                TagEnd::Strikethrough => {
                    let from = self.strike.take();
                    self.style(from, "strike");
                }
                TagEnd::Link => {
                    if let Some((start, url)) = self.link.take() {
                        self.link(start, &url);
                    }
                }
                TagEnd::Image => {
                    let Some((url, alt)) = self.image.take() else {
                        return;
                    };
                    if self.rows.is_some() {
                        // A cell holds only words.
                        let start = self.at();
                        self.text(if alt.is_empty() { &url } else { &alt });
                        return self.link(start, &url);
                    }
                    self.drop_empty();
                    let mut props = Map::new();
                    props.insert("picture".into(), json!({ "url": url, "alt": alt }));
                    self.start("image").props = props;
                    self.end();
                }
                TagEnd::TableCell => {
                    let end = self.at();
                    if let Some(cell) = self
                        .rows
                        .as_mut()
                        .and_then(|rows| rows.last_mut())
                        .and_then(|row| row.last_mut())
                    {
                        cell.1 = end;
                    }
                }
                TagEnd::FootnoteDefinition => {
                    self.end();
                    self.note = false;
                }
                TagEnd::Table => {
                    let mut rows = self.rows.take().unwrap_or_default();
                    // Nothing in the heading row means there is none.
                    if rows.len() > 1
                        && rows[0].iter().all(|&(start, end)| start == end)
                        && let Some(block) = &mut self.now
                    {
                        rows.remove(0);
                        let gone = rows[0].first().map_or(0, |cell| cell.0);
                        block.text.drain(..gone);
                        for cell in rows.iter_mut().flatten() {
                            *cell = (cell.0 - gone, cell.1 - gone);
                        }
                        for name in ["styles", "links"] {
                            for run in block
                                .props
                                .get_mut(name)
                                .and_then(Value::as_array_mut)
                                .into_iter()
                                .flatten()
                            {
                                run["start"] =
                                    json!(run["start"].as_u64().unwrap_or(0) as usize - gone);
                                run["end"] =
                                    json!(run["end"].as_u64().unwrap_or(0) as usize - gone);
                            }
                        }
                        block.props.insert("heading".into(), json!(false));
                    }
                    if let Some(block) = &mut self.now {
                        let rows: Vec<Vec<&str>> = rows
                            .iter()
                            .map(|row| {
                                row.iter()
                                    .map(|&(start, end)| &block.text[start..end])
                                    .collect()
                            })
                            .collect();
                        let rows = json!(rows);
                        block.props.insert("rows".into(), rows);
                    }
                    self.end();
                }
                _ => {}
            },
            Event::InlineHtml(tag) if self.image.is_none() => {
                match tag.to_ascii_lowercase().as_str() {
                    "<strong>" | "<b>" => self.bold = Some(self.at()),
                    "<em>" | "<i>" => self.italic = Some(self.at()),
                    "<s>" | "<del>" => self.strike = Some(self.at()),
                    "</strong>" | "</b>" => self.take(Event::End(TagEnd::Strong)),
                    "</em>" | "</i>" => self.take(Event::End(TagEnd::Emphasis)),
                    "</s>" | "</del>" => self.take(Event::End(TagEnd::Strikethrough)),
                    _ => self.text(&tag),
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => self.text(&text),
            Event::FootnoteReference(label) => {
                let start = self.at();
                self.text(&label);
                let end = self.at();
                if let Some(block) = &mut self.now
                    && start < end
                {
                    let all = block.props.entry("links").or_insert_with(|| json!([]));
                    all.as_array_mut().expect("made as a list").push(json!({ "start": start, "end": end, "chapter": 0, "block": label.to_string(), "note": true }));
                }
            }
            Event::Code(text) => {
                let from = self.at();
                self.text(&text);
                self.style(Some(from), "code");
            }
            Event::InlineMath(text) => {
                let from = self.at();
                self.text(&text);
                self.style(Some(from), "math");
            }
            Event::DisplayMath(text) if self.rows.is_some() => self.take(Event::InlineMath(text)),
            Event::DisplayMath(text) => {
                self.drop_empty();
                self.start("equation").text = level_left(&text);
                self.end();
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => {
                self.start("divider");
                self.end();
            }
            Event::TaskListMarker(done) => {
                if let Some(block) = &mut self.now {
                    block.kind = "todo".into();
                    block.props.insert("checked".into(), json!(done));
                }
            }
        }
    }
}
