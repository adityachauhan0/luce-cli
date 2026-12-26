//! Pasted words as blocks: Markdown where it is some, cells copied from a spreadsheet, and else
//! a block for every line. Nothing pasted is ever left out.

use luce_api::Block;
use serde_json::{Value, json};

use crate::writer::new_id;
use crate::{grid, rich, text};

fn block(kind: &str, words: &str) -> Block {
    Block {
        id: new_id(),
        kind: kind.into(),
        text: words.into(),
        ..Default::default()
    }
}

/// Turns the marks within a block's words into what they mean.
fn within(block: &mut Block) {
    let mut at = 0;
    while at < block.text.len() {
        at = text::after(&block.text, at);
        at = rich::markdown(block, at).unwrap_or(at);
    }
}

/// `|---|:-:|` under a table's heads: how each column lines up.
fn ruler(line: &str) -> Option<Vec<Option<&'static str>>> {
    let cells = grid::piped(line)?;
    cells
        .iter()
        .map(|cell| {
            let cell = cell.trim();
            let bare = cell.trim_matches(':');
            if bare.is_empty() || !bare.bytes().all(|byte| byte == b'-') {
                return None;
            }
            Some(match (cell.starts_with(':'), cell.ends_with(':')) {
                (true, true) => Some("center"),
                (false, true) => Some("right"),
                _ => None,
            })
        })
        .collect()
}

/// `![words](address)` alone on a line.
fn image(line: &str) -> Option<Block> {
    let (words, address) = line
        .strip_prefix("![")?
        .strip_suffix(')')?
        .split_once("](")?;
    let address = address.split(" \"").next()?.trim_matches(['<', '>']);
    if words.contains(']') || address.is_empty() || address.contains(')') {
        return None;
    }
    let mut made = block("image", words);
    made.props.insert("url".into(), json!(address));
    Some(made)
}

struct Reading<'a> {
    lines: Vec<&'a str>,
    at: usize,
    out: Vec<Block>,
    /// The list items lines may stand inside of: how far in each is, and its name.
    open: Vec<(usize, String)>,
}

pub fn blocks(words: &str) -> Vec<Block> {
    if let Some(rows) = grid::tabbed(words) {
        return vec![grid::table(new_id(), rows)];
    }
    let mut reading = Reading {
        lines: words.lines().collect(),
        at: 0,
        out: Vec::new(),
        open: Vec::new(),
    };
    while reading.at < reading.lines.len() {
        reading.next();
    }
    let mut out = reading.out;
    notes(&mut out);
    if out.is_empty() {
        out.push(block("paragraph", ""));
    }
    out
}

impl Reading<'_> {
    /// Lines up to the one that ends them, which is passed. All the rest when none does.
    fn until(&mut self, ends: impl Fn(&str) -> bool) -> String {
        let from = self.at;
        while self.at < self.lines.len() && !ends(self.lines[self.at].trim()) {
            self.at += 1;
        }
        let words = self.lines[from..self.at].join("\n");
        self.at += 1;
        words
    }

    /// Keeps a block, inside the list item it is indented under.
    fn keep(&mut self, mut block: Block, deep: usize) {
        let list = matches!(block.kind.as_str(), "bullet" | "number" | "todo");
        while self.open.last().is_some_and(|(at, _)| *at >= deep) {
            self.open.pop();
        }
        block.parent = self.open.last().map(|(_, id)| id.clone());
        if list {
            self.open.push((deep, block.id.clone()));
        }
        self.out.push(block);
    }

    fn next(&mut self) {
        let line = self.lines[self.at];
        self.at += 1;
        let bare = line.trim();
        if bare.is_empty() {
            return;
        }
        let deep: usize = line
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        // Only under a list does standing further in mean anything.
        let deep = if self.open.is_empty() { 0 } else { deep };
        if let Some(mark) = ["```", "~~~"].iter().find(|mark| bare.starts_with(**mark)) {
            let language = bare.trim_start_matches(['`', '~']).trim();
            let code = self.until(|line| line.starts_with(mark));
            // As far in as the fence was, so is every line of it.
            let code: Vec<String> = code
                .lines()
                .map(|line| {
                    let blank = line.chars().take_while(|c| c.is_whitespace()).count();
                    line.chars().skip(blank.min(deep)).collect()
                })
                .collect();
            let kind = if language == "mermaid" {
                "diagram"
            } else {
                "code"
            };
            let mut made = block(kind, &code.join("\n"));
            if kind == "code" && !language.is_empty() {
                made.props
                    .insert("code".into(), json!({"language": language}));
            }
            return self.keep(made, deep);
        }
        if bare == "$$" {
            let words = self.until(|line| line == "$$");
            return self.keep(block("equation", words.trim()), deep);
        }
        if let Some(words) = bare
            .strip_prefix("$$")
            .and_then(|rest| rest.strip_suffix("$$"))
            .filter(|words| !words.trim().is_empty())
        {
            return self.keep(block("equation", words.trim()), deep);
        }
        if let Some(heads) = grid::piped(bare).filter(|cells| !cells.is_empty())
            && let Some(aligns) = self.lines.get(self.at).and_then(|line| ruler(line.trim()))
            && aligns.len() == heads.len()
        {
            self.at += 1;
            let wide = heads.len();
            let mut rows = vec![heads];
            while let Some(mut cells) = self.lines.get(self.at).and_then(|line| {
                let line = line.trim();
                let bare = line.len() > 1 && line.starts_with('|') && line.ends_with('|');
                grid::piped(line).or(bare.then(Vec::new))
            }) {
                cells.resize(wide.max(cells.len()), String::new());
                rows.push(cells);
                self.at += 1;
            }
            let mut made = grid::table(new_id(), rows);
            for (column, align) in aligns.iter().enumerate() {
                grid::set_align(&mut made, column, *align);
            }
            let mut cells = grid::parts(&made);
            cells.iter_mut().flatten().for_each(within);
            grid::build(&mut made, cells);
            return self.keep(made, deep);
        }
        if let Some(rest) = bare.strip_prefix('>') {
            let mut said = vec![rest.strip_prefix(' ').unwrap_or(rest)];
            while let Some(rest) = self
                .lines
                .get(self.at)
                .and_then(|line| line.trim().strip_prefix('>'))
            {
                said.push(rest.strip_prefix(' ').unwrap_or(rest));
                self.at += 1;
            }
            let callout = said[0].starts_with("[!") && said[0].trim_end().ends_with(']');
            if callout {
                said.remove(0);
            }
            let mut made = block(
                if callout { "callout" } else { "quote" },
                said.join("\n").trim(),
            );
            within(&mut made);
            return self.keep(made, deep);
        }
        if matches!(bare, "---" | "***" | "___" | "* * *" | "- - -") {
            return self.keep(block("divider", ""), 0);
        }
        if let Some(made) = image(bare) {
            return self.keep(made, deep);
        }
        if let Some((label, words)) = bare
            .strip_prefix("[^")
            .and_then(|rest| rest.split_once("]:"))
            .filter(|(label, _)| !label.is_empty() && !label.contains([' ', ']']))
        {
            let mut made = block("footnote", words.trim());
            made.props.insert("label".into(), json!(label));
            within(&mut made);
            return self.keep(made, 0);
        }
        let hashes = bare.bytes().take_while(|byte| *byte == b'#').count();
        let digits = bare.bytes().take_while(u8::is_ascii_digit).count();
        let after = |marks: &[&str]| {
            marks
                .iter()
                .find_map(|mark| bare.strip_prefix(mark))
                .map(str::trim_start)
        };
        let mut made = if (1..=6).contains(&hashes) && bare[hashes..].starts_with(' ') {
            let mut made = block("heading", bare[hashes..].trim());
            made.props.insert("level".into(), json!(hashes.min(3)));
            made
        } else if let Some(rest) = after(&["- [ ] ", "* [ ] ", "[ ] ", "[] ", "☐ "]) {
            block("todo", rest)
        } else if let Some(rest) = after(&["- [x] ", "- [X] ", "* [x] ", "[x] ", "☑ "]) {
            let mut made = block("todo", rest);
            made.props.insert("checked".into(), json!(true));
            made
        } else if let Some(rest) = after(&["- ", "* ", "+ ", "• "]) {
            block("bullet", rest)
        } else if (1..=4).contains(&digits)
            && (bare[digits..].starts_with(". ") || bare[digits..].starts_with(") "))
        {
            block("number", bare[digits + 2..].trim())
        } else {
            block("paragraph", bare)
        };
        within(&mut made);
        let deep = if made.kind == "heading" { 0 } else { deep };
        self.keep(made, deep);
    }
}

/// Points `[^1]` in the words at the footnote of that name.
fn notes(blocks: &mut [Block]) {
    let known: Vec<(String, String)> = blocks
        .iter()
        .filter(|block| block.kind == "footnote")
        .filter_map(|block| {
            let label = block.props.get("label").and_then(Value::as_str)?;
            Some((label.to_string(), block.id.clone()))
        })
        .collect();
    for (label, id) in known {
        let mark = format!("[^{label}]");
        for block in blocks.iter_mut() {
            if matches!(
                block.kind.as_str(),
                "code" | "equation" | "diagram" | "table"
            ) {
                continue;
            }
            while let Some(at) = block.text.find(&mark) {
                rich::replace(block, at..at + mark.len(), &label);
                rich::tie(
                    block,
                    at..at + label.len(),
                    Some(json!({"chapter": 0, "block": id, "note": true})),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(words: &str) -> Vec<String> {
        let made = blocks(words);
        made.iter()
            .map(|block| {
                let up = block
                    .parent
                    .as_ref()
                    .and_then(|id| made.iter().position(|one| one.id == *id))
                    .map_or(String::new(), |up| format!("{up}>"));
                format!("{up}{}:{}", block.kind, block.text)
            })
            .collect()
    }

    #[test]
    fn markdown_becomes_blocks() {
        assert_eq!(
            shown(
                "# Head\nplain **bold**\n\n- one\n  - under\n    more\n- two\n1. first\n- [x] done\n\
                 > said\n> twice\n\n> [!NOTE]\n> look\n\n---\n```rust\nfn a() {\n    b\n}\n```\n\
                 $$\nx^2\n$$\n![A cat](https://x.org/cat.png)"
            ),
            [
                "heading:Head",
                "paragraph:plain bold",
                "bullet:one",
                "2>bullet:under",
                "3>paragraph:more",
                "bullet:two",
                "number:first",
                "todo:done",
                "quote:said\ntwice",
                "callout:look",
                "divider:",
                "code:fn a() {\n    b\n}",
                "equation:x^2",
                "image:A cat",
            ]
        );
    }

    #[test]
    fn tables_keep_their_shape() {
        let made = blocks("| a | **b** |\n|---|--:|\n| 1 | 2 |\n\nafter");
        assert_eq!(made[0].props["rows"], json!([["a", "b"], ["1", "2"]]));
        assert_eq!(grid::align(&made[0], 1), Some("right"));
        grid::check(&made[0]);
        assert_eq!(made[1].text, "after");
        // Without a line under the heads, bars are only bars.
        assert_eq!(shown("a | b\nc | d").len(), 2);
        assert_eq!(blocks("x\ty\n1\t2")[0].kind, "table");
    }

    #[test]
    fn footnotes_find_their_numbers() {
        let made = blocks("Some words[^a] here.\n\n[^a]: The note.");
        assert_eq!(made[0].text, "Some wordsa here.");
        assert_eq!(made[0].props["links"][0]["block"], json!(made[1].id));
        assert_eq!(made[1].text, "The note.");
    }

    #[test]
    fn nothing_is_left_out() {
        for words in [
            "```\nnever shut",
            "$$\nx",
            "> ",
            "|",
            "| a |\n|---|",
            "[^]: x",
            "![](",
            "- ",
        ] {
            let all: String = shown(words).concat();
            for part in words.split(|c: char| !c.is_alphanumeric()) {
                assert!(all.contains(part), "{words:?} gave {all:?}");
            }
        }
    }
}
