//! Clean-room TeX math parser producing Luce's [`MathNode`] trees (and MathML strings) for
//! web articles that leave formulas as TeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) for MathJax
//! or KaTeX to render in a browser.
//!
//! Pure Rust, zero external crates. Applied to web articles only, leaving EPUB text untouched.

use crate::{Block, BlockKind, MathNode, MathSpan};

/// Maximum recursion depth while parsing TeX expressions.
const MAX_DEPTH: usize = 32;

/// Scans `blocks` (from a web article) and replaces TeX math spans (`$$...$$`, `\[...\]`,
/// `\(...\)`, `$...$`) with readable text plus attached [`MathSpan`] trees for Luce's native math
/// typesetter (`src/reader/math.rs`).
///
/// Preformatted code blocks (`block.code`) and figures are skipped. Display math standing alone
/// as a block gets `display: true` so `Block::formula()` lays it out centered on its own line.
pub fn apply_to_blocks(blocks: &mut Vec<Block>) {
    let mut out = Vec::with_capacity(blocks.len());
    for mut block in blocks.drain(..) {
        if block.code
            || matches!(
                block.kind,
                BlockKind::Figure | BlockKind::Table | BlockKind::Unseen
            )
            || !has_tex_delimiter(&block.text)
        {
            out.push(block);
            continue;
        }
        // Only split out standalone display blocks when the block has no links/ruby/existing math
        // that would need index remapping across multiple blocks.
        let segments = find_segments(&block.text);
        if segments.is_empty() {
            out.push(block);
            continue;
        }
        // Check if the entire block is a single display formula (`$$...$$` or `\[...\]`).
        if segments.len() == 1
            && segments[0].display
            && block.text[..segments[0].start].trim().is_empty()
            && block.text[segments[0].end..].trim().is_empty()
            && let Some(tree) = parse_tex(&segments[0].body)
        {
            let readable = linearize(&tree);
            if !readable.is_empty() {
                let len = readable.len() as u32;
                block.text = readable;
                block.math = vec![MathSpan {
                    start: 0,
                    end: len,
                    display: true,
                    tree,
                }];
                block.links.clear();
                block.styles.clear();
                out.push(block);
                continue;
            }
        }
        // Check if the block contains display formulas mixed with prose (and has no links/ids to
        // preserve across block splits): split display formulas into their own blocks so each
        // renders centered via `Block::formula()`.
        let has_display = segments.iter().any(|s| s.display);
        if has_display
            && block.links.is_empty()
            && block.ids.is_empty()
            && block.ruby.is_empty()
            && block.math.is_empty()
            && block.emphasis.is_empty()
            && block.tcy.is_empty()
            && block.styles.is_empty()
        {
            let original = block.text.clone();
            let mut cursor = 0usize;
            for seg in &segments {
                if !seg.display {
                    continue;
                }
                let before = original[cursor..seg.start].trim();
                if !before.is_empty() {
                    let mut part = Block {
                        kind: block.kind,
                        text: before.to_string(),
                        list: block.list,
                        quote_continue: block.quote_continue,
                        ..Default::default()
                    };
                    apply_inline_to_block(&mut part);
                    out.push(part);
                }
                if let Some(tree) = parse_tex(&seg.body) {
                    let readable = linearize(&tree);
                    if !readable.is_empty() {
                        let len = readable.len() as u32;
                        out.push(Block {
                            kind: BlockKind::Verse,
                            text: readable,
                            math: vec![MathSpan {
                                start: 0,
                                end: len,
                                display: true,
                                tree,
                            }],
                            ..Default::default()
                        });
                    }
                } else {
                    out.push(Block {
                        kind: block.kind,
                        text: original[seg.start..seg.end].to_string(),
                        ..Default::default()
                    });
                }
                cursor = seg.end;
            }
            let tail = original[cursor..].trim();
            if !tail.is_empty() {
                let mut part = Block {
                    kind: block.kind,
                    text: tail.to_string(),
                    ..Default::default()
                };
                apply_inline_to_block(&mut part);
                out.push(part);
            }
            continue;
        }
        apply_inline_to_block(&mut block);
        out.push(block);
    }
    *blocks = out;
}

/// Applies inline TeX replacements to a single block, shifting any existing byte-offset spans
/// (`links`, `styles`, `ruby`, `math`, `emphasis`, `tcy`) to keep every offset exact.
fn apply_inline_to_block(block: &mut Block) {
    let segments = find_segments(&block.text);
    if segments.is_empty() {
        return;
    }
    let old = block.text.clone();
    let mut new_text = String::with_capacity(old.len());
    let mut edits: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut new_math = Vec::new();
    let mut cursor = 0usize;

    for seg in segments {
        // Avoid overlapping an existing MathML span.
        let overlaps_existing = block
            .math
            .iter()
            .any(|m| (m.start as usize) < seg.end && (m.end as usize) > seg.start);
        if overlaps_existing {
            continue;
        }
        let Some(tree) = parse_tex(&seg.body) else {
            continue;
        };
        let readable = linearize(&tree);
        if readable.is_empty() {
            continue;
        }
        new_text.push_str(&old[cursor..seg.start]);
        let new_start = new_text.len();
        new_text.push_str(&readable);
        let new_end = new_text.len();
        edits.push((seg.start, seg.end, new_start, new_end));
        new_math.push(MathSpan {
            start: new_start as u32,
            end: new_end as u32,
            display: false,
            tree,
        });
        cursor = seg.end;
    }
    if edits.is_empty() {
        return;
    }
    new_text.push_str(&old[cursor..]);
    let remap = |pos: u32, is_end: bool| -> u32 {
        let p = pos as usize;
        let mut delta: isize = 0;
        for &(old_s, old_e, new_s, new_e) in &edits {
            if p < old_s {
                break;
            }
            if p >= old_e {
                delta += (new_e as isize - new_s as isize) - (old_e as isize - old_s as isize);
            } else {
                return if is_end { new_e as u32 } else { new_s as u32 };
            }
        }
        ((p as isize + delta).clamp(0, new_text.len() as isize)) as u32
    };
    for link in &mut block.links {
        link.start = remap(link.start, false);
        link.end = remap(link.end, true);
    }
    for span in &mut block.styles {
        span.start = remap(span.start, false);
        span.end = remap(span.end, true);
    }
    for ruby in &mut block.ruby {
        ruby.start = remap(ruby.start, false);
        ruby.end = remap(ruby.end, true);
    }
    for m in &mut block.math {
        m.start = remap(m.start, false);
        m.end = remap(m.end, true);
    }
    for e in &mut block.emphasis {
        e.start = remap(e.start, false);
        e.end = remap(e.end, true);
    }
    for t in &mut block.tcy {
        t.start = remap(t.start, false);
        t.end = remap(t.end, true);
    }
    block.math.extend(new_math);
    block.math.sort_by_key(|m| m.start);
    block.text = new_text;
}

fn has_tex_delimiter(text: &str) -> bool {
    text.contains('$') || text.contains(r"\(") || text.contains(r"\[")
}

#[derive(Debug, Clone)]
struct Segment {
    start: usize,
    end: usize,
    body: String,
    display: bool,
}

/// Finds non-overlapping TeX math segments (`$$...$$`, `\[...\]`, `\(...\)`, `$...$`).
fn find_segments(text: &str) -> Vec<Segment> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < len {
        // Escaped dollar `\$` is literal currency, skip both bytes.
        if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] == b'$' {
            i += 2;
            continue;
        }
        // Display `\[...\]`
        if bytes[i] == b'\\'
            && i + 1 < len
            && bytes[i + 1] == b'['
            && let Some(rel) = text[i + 2..].find(r"\]")
        {
            let end = i + 2 + rel + 2;
            let body = text[i + 2..i + 2 + rel].trim();
            if !body.is_empty() {
                out.push(Segment {
                    start: i,
                    end,
                    body: body.to_string(),
                    display: true,
                });
            }
            i = end;
            continue;
        }
        // Inline `\(...\)`
        if bytes[i] == b'\\'
            && i + 1 < len
            && bytes[i + 1] == b'('
            && let Some(rel) = text[i + 2..].find(r"\)")
        {
            let end = i + 2 + rel + 2;
            let body = text[i + 2..i + 2 + rel].trim();
            if !body.is_empty() {
                out.push(Segment {
                    start: i,
                    end,
                    body: body.to_string(),
                    display: false,
                });
            }
            i = end;
            continue;
        }
        // Display `$$...$$`
        if bytes[i] == b'$' && i + 1 < len && bytes[i + 1] == b'$' {
            if let Some(rel) = find_unescaped(&text[i + 2..], "$$") {
                let end = i + 2 + rel + 2;
                let body = text[i + 2..i + 2 + rel].trim();
                if !body.is_empty() {
                    out.push(Segment {
                        start: i,
                        end,
                        body: body.to_string(),
                        display: true,
                    });
                }
                i = end;
                continue;
            }
            i += 2;
            continue;
        }
        // Inline `$...$`
        if bytes[i] == b'$' {
            // Opening `$` cannot be preceded by an alphanumeric or followed by whitespace.
            let prev_ok = i == 0
                || !text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            let next_ok = i + 1 < len
                && !text[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || c == '$');
            if prev_ok
                && next_ok
                && let Some(rel) = find_inline_dollar_close(&text[i + 1..])
            {
                let body = &text[i + 1..i + 1 + rel];
                let end = i + 1 + rel + 1;
                let after_ok = end == len
                    || !text[end..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit());
                if after_ok && looks_like_inline_tex(body) {
                    out.push(Segment {
                        start: i,
                        end,
                        body: body.to_string(),
                        display: false,
                    });
                    i = end;
                    continue;
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn find_unescaped(s: &str, pat: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = s[from..].find(pat) {
        let at = from + rel;
        let escaped = at > 0 && s.as_bytes()[at - 1] == b'\\';
        if !escaped {
            return Some(at);
        }
        from = at + pat.len();
    }
    None
}

fn find_inline_dollar_close(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return None,
            b'\\' => i += 2,
            b'$' => {
                // Closing `$` cannot be preceded by whitespace.
                if i > 0 && !s[..i].chars().next_back().is_some_and(char::is_whitespace) {
                    return Some(i);
                }
                return None;
            }
            _ => i += 1,
        }
    }
    None
}

/// Guards against currency pairs like `"$50 to $100"` or `"$10 million and $20 million"`.
fn looks_like_inline_tex(body: &str) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.len() > 240 {
        return false;
    }
    // Definitely math if it uses TeX commands, subscripts, superscripts, braces, or relation ops.
    let has_math_syntax = trimmed.contains([
        '\\', '_', '^', '{', '}', '=', '<', '>', '+', '-', '*', '/', '|',
    ]);
    if has_math_syntax {
        // Still reject currency spans like "50 to 100" if only `-` appeared in an English range
        // with plain English words like "50 million - 100".
        let first_digit = trimmed.starts_with(|c: char| c.is_ascii_digit());
        if first_digit && !trimmed.contains(['\\', '_', '^', '=', '<', '>']) {
            let long_words = trimmed
                .split_whitespace()
                .filter(|w| w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphabetic()))
                .count();
            if long_words >= 1 {
                return false;
            }
        }
        return true;
    }
    // Single variable `$x$`, `$N$`, `$f(x)$`, `$(x, y)$`: short, no multi-word prose.
    if trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    words.len() <= 2 && trimmed.chars().count() <= 16
}

// ---------------------------------------------------------------------------
// TeX parser -> MathNode
// ---------------------------------------------------------------------------

/// Parses a TeX math expression into a [`MathNode`] tree.
pub fn parse_tex(input: &str) -> Option<MathNode> {
    let tokens = tokenize(input);
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let node = parser.parse_row(0, None);
    (!is_empty_node(&node)).then_some(node)
}

/// Converts a TeX math expression directly to Presentation MathML XML.
pub fn tex_to_mathml(input: &str, display: bool) -> Option<String> {
    let node = parse_tex(input)?;
    Some(to_mathml(&node, display))
}

/// Serializes a [`MathNode`] into Presentation MathML markup.
pub fn to_mathml(node: &MathNode, display: bool) -> String {
    let mut out = String::new();
    if display {
        out.push_str(r#"<math display="block">"#);
    } else {
        out.push_str("<math>");
    }
    write_mathml(node, &mut out);
    out.push_str("</math>");
    out
}

fn write_mathml(node: &MathNode, out: &mut String) {
    match node {
        MathNode::Row(kids) => {
            out.push_str("<mrow>");
            for k in kids {
                write_mathml(k, out);
            }
            out.push_str("</mrow>");
        }
        MathNode::Ident(s) => {
            out.push_str("<mi>");
            push_xml(s, out);
            out.push_str("</mi>");
        }
        MathNode::Upright(s) => {
            let tag = if s.chars().all(|c| c.is_ascii_digit() || c == '.') {
                "mn"
            } else {
                "mi"
            };
            if tag == "mn" {
                out.push_str("<mn>");
                push_xml(s, out);
                out.push_str("</mn>");
            } else {
                out.push_str(r#"<mi mathvariant="normal">"#);
                push_xml(s, out);
                out.push_str("</mi>");
            }
        }
        MathNode::Op(s) => {
            out.push_str("<mo>");
            push_xml(s, out);
            out.push_str("</mo>");
        }
        MathNode::Text(s) => {
            out.push_str("<mtext>");
            push_xml(s, out);
            out.push_str("</mtext>");
        }
        MathNode::Frac(a, b) => {
            out.push_str("<mfrac>");
            write_mathml(a, out);
            write_mathml(b, out);
            out.push_str("</mfrac>");
        }
        MathNode::Sup(a, b) => {
            out.push_str("<msup>");
            write_mathml(a, out);
            write_mathml(b, out);
            out.push_str("</msup>");
        }
        MathNode::Sub(a, b) => {
            out.push_str("<msub>");
            write_mathml(a, out);
            write_mathml(b, out);
            out.push_str("</msub>");
        }
        MathNode::SubSup(a, b, c) => {
            out.push_str("<msubsup>");
            write_mathml(a, out);
            write_mathml(b, out);
            write_mathml(c, out);
            out.push_str("</msubsup>");
        }
        MathNode::Sqrt(a) => {
            out.push_str("<msqrt>");
            write_mathml(a, out);
            out.push_str("</msqrt>");
        }
        MathNode::Root(base, idx) => {
            out.push_str("<mroot>");
            write_mathml(base, out);
            write_mathml(idx, out);
            out.push_str("</mroot>");
        }
        MathNode::Over(a, b) => {
            out.push_str("<mover>");
            write_mathml(a, out);
            write_mathml(b, out);
            out.push_str("</mover>");
        }
        MathNode::Under(a, b) => {
            out.push_str("<munder>");
            write_mathml(a, out);
            write_mathml(b, out);
            out.push_str("</munder>");
        }
        MathNode::UnderOver(a, b, c) => {
            out.push_str("<munderover>");
            write_mathml(a, out);
            write_mathml(b, out);
            write_mathml(c, out);
            out.push_str("</munderover>");
        }
        MathNode::Fenced(open, close, inner) => {
            out.push_str("<mrow>");
            if !open.is_empty() {
                out.push_str("<mo>");
                push_xml(open, out);
                out.push_str("</mo>");
            }
            write_mathml(inner, out);
            if !close.is_empty() {
                out.push_str("<mo>");
                push_xml(close, out);
                out.push_str("</mo>");
            }
            out.push_str("</mrow>");
        }
        MathNode::Table { rows, left } => {
            if *left {
                out.push_str(r#"<mtable columnalign="left">"#);
            } else {
                out.push_str("<mtable>");
            }
            for r in rows {
                out.push_str("<mtr>");
                for cell in r {
                    out.push_str("<mtd>");
                    write_mathml(cell, out);
                    out.push_str("</mtd>");
                }
                out.push_str("</mtr>");
            }
            out.push_str("</mtable>");
        }
        MathNode::Space(em100) => {
            out.push_str(&format!(
                r#"<mspace width="{:.2}em"/>"#,
                *em100 as f32 / 100.
            ));
        }
    }
}

fn push_xml(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// Linearizes a [`MathNode`] into clean spoken/searchable text matching Luce's `html::linear`.
pub fn linearize(node: &MathNode) -> String {
    let group = |s: &str| {
        if s.chars().count() > 1 && s.contains([' ', '+', '-', '−']) {
            format!("({s})")
        } else {
            s.to_string()
        }
    };
    match node {
        MathNode::Row(kids) => {
            let mut out = String::new();
            for k in kids {
                let piece = linearize(k);
                if piece.is_empty() {
                    continue;
                }
                if !out.is_empty() && needs_space(&out, &piece) {
                    out.push(' ');
                }
                out.push_str(&piece);
            }
            out
        }
        MathNode::Ident(s) | MathNode::Upright(s) | MathNode::Op(s) | MathNode::Text(s) => {
            s.trim().to_string()
        }
        MathNode::Frac(a, b) => format!("{}/{}", group(&linearize(a)), group(&linearize(b))),
        MathNode::Sup(a, b) => format!("{}^{}", linearize(a), group(&linearize(b))),
        MathNode::Sub(a, b) => format!("{}_{}", linearize(a), group(&linearize(b))),
        MathNode::SubSup(a, b, c) => {
            format!(
                "{}_{}^{}",
                linearize(a),
                group(&linearize(b)),
                group(&linearize(c))
            )
        }
        MathNode::Sqrt(a) => format!("√({})", linearize(a)),
        MathNode::Root(base, idx) => format!("√[{}]({})", linearize(idx), linearize(base)),
        MathNode::Over(a, b) => {
            let base = linearize(a);
            let over = linearize(b);
            if matches!(over.as_str(), "~" | "˜" | "^" | "ˆ" | "¯" | "→" | "˙" | "¨") {
                base
            } else {
                format!("{base} {over}")
            }
        }
        MathNode::Under(a, b) => format!("{}_{}", linearize(a), group(&linearize(b))),
        MathNode::UnderOver(a, b, c) => {
            format!(
                "{}_{}^{}",
                linearize(a),
                group(&linearize(b)),
                group(&linearize(c))
            )
        }
        MathNode::Fenced(open, close, inner) => format!("{open}{}{close}", linearize(inner)),
        MathNode::Table { rows, .. } => rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(linearize)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("; "),
        MathNode::Space(_) => String::new(),
    }
}

fn needs_space(prev: &str, next: &str) -> bool {
    let last = prev.chars().next_back().unwrap_or(' ');
    let first = next.chars().next().unwrap_or(' ');
    if matches!(last, '(' | '[' | '{' | '⟨' | '⌈' | '⌊' | ' ')
        || matches!(
            first,
            ')' | ']' | '}' | '⟩' | '⌉' | '⌋' | ',' | '.' | ';' | ':' | '\'' | '′' | ' '
        )
    {
        return false;
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Cmd(String),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Sup,
    Sub,
    Amp,
    Newline,
    Number(String),
    Char(char),
}

fn tokenize(input: &str) -> Vec<Tok> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < len {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '\\' => {
                i += 1;
                if i >= len {
                    break;
                }
                if chars[i] == '\\' {
                    out.push(Tok::Newline);
                    i += 1;
                } else if chars[i].is_ascii_alphabetic() {
                    let start = i;
                    while i < len && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let cmd: String = chars[start..i].iter().collect();
                    // Allow starred variants like `\operatorname*`, `\begin{align*}` handled in args.
                    out.push(Tok::Cmd(cmd));
                } else {
                    let sym = chars[i];
                    i += 1;
                    out.push(Tok::Cmd(sym.to_string()));
                }
            }
            '{' => {
                out.push(Tok::LBrace);
                i += 1;
            }
            '}' => {
                out.push(Tok::RBrace);
                i += 1;
            }
            '[' => {
                out.push(Tok::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBracket);
                i += 1;
            }
            '^' => {
                out.push(Tok::Sup);
                i += 1;
            }
            '_' => {
                out.push(Tok::Sub);
                i += 1;
            }
            '&' => {
                out.push(Tok::Amp);
                i += 1;
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < len
                    && (chars[i].is_ascii_digit()
                        || (chars[i] == '.' && i + 1 < len && chars[i + 1].is_ascii_digit()))
                {
                    i += 1;
                }
                out.push(Tok::Number(chars[start..i].iter().collect()));
            }
            _ => {
                out.push(Tok::Char(c));
                i += 1;
            }
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    RBrace,
    Right,
    EndEnv,
}

struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_row(&mut self, depth: usize, stop: Option<Stop>) -> MathNode {
        if depth > MAX_DEPTH {
            return MathNode::Row(Vec::new());
        }
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            match (stop, tok) {
                (Some(Stop::RBrace), Tok::RBrace) => {
                    self.next();
                    break;
                }
                (Some(Stop::Right), Tok::Cmd(c)) if c == "right" => break,
                (Some(Stop::EndEnv), Tok::Cmd(c)) if c == "end" => break,
                (Some(Stop::EndEnv), Tok::Amp | Tok::Newline) => break,
                (_, Tok::RBrace) => {
                    self.next();
                    break;
                }
                _ => {}
            }
            if let Some(atom) = self.parse_scripted(depth + 1) {
                items.push(atom);
            }
        }
        collapse_row(items)
    }

    fn parse_scripted(&mut self, depth: usize) -> Option<MathNode> {
        let mut base = self.parse_atom(depth)?;
        let mut sub: Option<MathNode> = None;
        let mut sup: Option<MathNode> = None;
        let mut primes = 0usize;

        loop {
            match self.peek() {
                Some(Tok::Sub) if sub.is_none() => {
                    self.next();
                    sub = Some(self.parse_arg(depth + 1));
                }
                Some(Tok::Sup) if sup.is_none() => {
                    self.next();
                    sup = Some(self.parse_arg(depth + 1));
                }
                Some(Tok::Char('\'')) => {
                    self.next();
                    primes += 1;
                }
                _ => break,
            }
        }
        if primes > 0 && sup.is_none() {
            sup = Some(MathNode::Op("′".repeat(primes)));
        }
        let limits = is_big_op(&base);
        base = match (sub, sup, limits) {
            (Some(s), Some(p), true) => {
                MathNode::UnderOver(Box::new(base), Box::new(s), Box::new(p))
            }
            (Some(s), Some(p), false) => MathNode::SubSup(Box::new(base), Box::new(s), Box::new(p)),
            (Some(s), None, true) => MathNode::Under(Box::new(base), Box::new(s)),
            (Some(s), None, false) => MathNode::Sub(Box::new(base), Box::new(s)),
            (None, Some(p), true) => MathNode::Over(Box::new(base), Box::new(p)),
            (None, Some(p), false) => MathNode::Sup(Box::new(base), Box::new(p)),
            (None, None, _) => base,
        };
        Some(base)
    }

    fn parse_arg(&mut self, depth: usize) -> MathNode {
        if depth > MAX_DEPTH {
            return MathNode::Row(Vec::new());
        }
        match self.peek() {
            Some(Tok::LBrace) => {
                self.next();
                self.parse_row(depth + 1, Some(Stop::RBrace))
            }
            _ => self
                .parse_atom(depth + 1)
                .unwrap_or_else(|| MathNode::Row(Vec::new())),
        }
    }

    fn parse_optional_bracket(&mut self, depth: usize) -> Option<MathNode> {
        if self.peek() != Some(&Tok::LBracket) {
            return None;
        }
        self.next();
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            if tok == &Tok::RBracket {
                self.next();
                break;
            }
            if let Some(atom) = self.parse_scripted(depth + 1) {
                items.push(atom);
            }
        }
        Some(collapse_row(items))
    }

    fn read_plain_group(&mut self) -> String {
        if self.peek() != Some(&Tok::LBrace) {
            return match self.next() {
                Some(Tok::Char(c)) => c.to_string(),
                Some(Tok::Number(n)) => n.clone(),
                Some(Tok::Cmd(c)) => c.clone(),
                _ => String::new(),
            };
        }
        self.next();
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(tok) = self.next() {
            match tok {
                Tok::LBrace => depth += 1,
                Tok::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Tok::Char(c) => out.push(*c),
                Tok::Number(n) => out.push_str(n),
                Tok::LBracket => out.push('['),
                Tok::RBracket => out.push(']'),
                Tok::Cmd(c) => {
                    if let Some(sym) = tex_symbol(c) {
                        out.push_str(sym);
                    } else if c == " " {
                        out.push(' ');
                    } else {
                        out.push_str(c);
                    }
                }
                Tok::Sub => out.push('_'),
                Tok::Sup => out.push('^'),
                Tok::Amp => out.push('&'),
                Tok::Newline => out.push(' '),
            }
        }
        out
    }

    fn read_delim(&mut self) -> String {
        match self.next() {
            Some(Tok::Char('.')) | None => String::new(),
            Some(Tok::Char(c)) => c.to_string(),
            Some(Tok::LBracket) => "[".into(),
            Some(Tok::RBracket) => "]".into(),
            Some(Tok::Cmd(c)) => match c.as_str() {
                "{" => "{".into(),
                "}" => "}".into(),
                "|" | "Vert" => "‖".into(),
                "vert" => "|".into(),
                "langle" => "⟨".into(),
                "rangle" => "⟩".into(),
                "lceil" => "⌈".into(),
                "rceil" => "⌉".into(),
                "lfloor" => "⌊".into(),
                "rfloor" => "⌋".into(),
                _ => tex_symbol(c).unwrap_or("").to_string(),
            },
            _ => String::new(),
        }
    }

    fn parse_atom(&mut self, depth: usize) -> Option<MathNode> {
        if depth > MAX_DEPTH {
            self.next();
            return None;
        }
        let tok = self.next()?;
        match tok {
            Tok::LBrace => Some(self.parse_row(depth + 1, Some(Stop::RBrace))),
            Tok::RBrace => None,
            Tok::LBracket => Some(MathNode::Op("[".into())),
            Tok::RBracket => Some(MathNode::Op("]".into())),
            Tok::Number(n) => Some(MathNode::Upright(n.clone())),
            Tok::Char(c) => {
                if c.is_ascii_alphabetic() {
                    Some(MathNode::Ident(c.to_string()))
                } else if *c == '-' {
                    Some(MathNode::Op("−".into()))
                } else {
                    Some(MathNode::Op(c.to_string()))
                }
            }
            Tok::Sup | Tok::Sub | Tok::Amp | Tok::Newline => None,
            Tok::Cmd(cmd) => self.parse_cmd(cmd, depth),
        }
    }

    fn parse_cmd(&mut self, cmd: &str, depth: usize) -> Option<MathNode> {
        match cmd {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_arg(depth + 1);
                let den = self.parse_arg(depth + 1);
                Some(MathNode::Frac(Box::new(num), Box::new(den)))
            }
            "binom" | "dbinom" | "tbinom" => {
                let num = self.parse_arg(depth + 1);
                let den = self.parse_arg(depth + 1);
                Some(MathNode::Fenced(
                    "(".into(),
                    ")".into(),
                    Box::new(MathNode::Table {
                        rows: vec![vec![num], vec![den]],
                        left: false,
                    }),
                ))
            }
            "sqrt" => {
                let idx = self.parse_optional_bracket(depth + 1);
                let base = self.parse_arg(depth + 1);
                Some(match idx {
                    Some(idx) => MathNode::Root(Box::new(base), Box::new(idx)),
                    None => MathNode::Sqrt(Box::new(base)),
                })
            }
            "tilde" | "widetilde" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("˜".into())),
                ))
            }
            "hat" | "widehat" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("ˆ".into())),
                ))
            }
            "bar" | "overline" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("¯".into())),
                ))
            }
            "underline" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Under(
                    Box::new(base),
                    Box::new(MathNode::Op("_".into())),
                ))
            }
            "vec" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("→".into())),
                ))
            }
            "dot" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("˙".into())),
                ))
            }
            "ddot" => {
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(
                    Box::new(base),
                    Box::new(MathNode::Op("¨".into())),
                ))
            }
            "overset" => {
                let over = self.parse_arg(depth + 1);
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Over(Box::new(base), Box::new(over)))
            }
            "underset" => {
                let under = self.parse_arg(depth + 1);
                let base = self.parse_arg(depth + 1);
                Some(MathNode::Under(Box::new(base), Box::new(under)))
            }
            "text" | "textrm" | "textit" | "textbf" | "mbox" => {
                let s = self.read_plain_group();
                Some(MathNode::Text(s))
            }
            "mathrm" | "operatorname" | "mathsf" | "mathtt" | "mathbf" | "boldsymbol" | "bm" => {
                let s = self.read_plain_group();
                Some(MathNode::Upright(s))
            }
            "mathbb" => {
                let s = self.read_plain_group();
                let mapped: String = s.chars().map(blackboard).collect();
                Some(MathNode::Upright(mapped))
            }
            "mathcal" | "mathscr" | "mathit" => {
                let s = self.read_plain_group();
                if s.chars().count() == 1 {
                    Some(MathNode::Ident(s))
                } else {
                    Some(MathNode::Upright(s))
                }
            }
            "left" => {
                let open = self.read_delim();
                let inner = self.parse_row(depth + 1, Some(Stop::Right));
                let close = if matches!(self.peek(), Some(Tok::Cmd(c)) if c == "right") {
                    self.next();
                    self.read_delim()
                } else {
                    String::new()
                };
                Some(MathNode::Fenced(open, close, Box::new(inner)))
            }
            "right" => None,
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" => {
                let d = self.read_delim();
                (!d.is_empty()).then_some(MathNode::Op(d))
            }
            "begin" => {
                let env = self.read_plain_group();
                // Skip optional column alignment spec for `array` (e.g. `{cc}`).
                if env == "array" && self.peek() == Some(&Tok::LBrace) {
                    let _ = self.read_plain_group();
                }
                let mut rows: Vec<Vec<MathNode>> = Vec::new();
                let mut current_row: Vec<MathNode> = Vec::new();
                while self.peek().is_some() {
                    if matches!(self.peek(), Some(Tok::Cmd(c)) if c == "end") {
                        self.next();
                        let _ = self.read_plain_group();
                        break;
                    }
                    let cell = self.parse_row(depth + 1, Some(Stop::EndEnv));
                    current_row.push(cell);
                    match self.peek() {
                        Some(Tok::Amp) => {
                            self.next();
                        }
                        Some(Tok::Newline) => {
                            self.next();
                            rows.push(std::mem::take(&mut current_row));
                        }
                        Some(Tok::Cmd(c)) if c == "end" => {
                            self.next();
                            let _ = self.read_plain_group();
                            break;
                        }
                        _ => break,
                    }
                }
                if !current_row.is_empty() && !current_row.iter().all(is_empty_node) {
                    rows.push(current_row);
                }
                let left = matches!(env.as_str(), "aligned" | "align" | "align*" | "cases");
                let table = MathNode::Table { rows, left };
                let fenced = match env.as_str() {
                    "pmatrix" => Some(("(", ")")),
                    "bmatrix" => Some(("[", "]")),
                    "Bmatrix" => Some(("{", "}")),
                    "vmatrix" => Some(("|", "|")),
                    "Vmatrix" => Some(("‖", "‖")),
                    "cases" => Some(("{", "")),
                    _ => None,
                };
                Some(match fenced {
                    Some((o, c)) => MathNode::Fenced(o.into(), c.into(), Box::new(table)),
                    None => table,
                })
            }
            "end" => {
                let _ = self.read_plain_group();
                None
            }
            "limits" | "nolimits" | "displaystyle" | "textstyle" | "scriptstyle" | "notag" => None,
            "," => Some(MathNode::Space(17)),
            ":" | ">" => Some(MathNode::Space(22)),
            ";" => Some(MathNode::Space(28)),
            " " => Some(MathNode::Space(25)),
            "!" => Some(MathNode::Space(0)),
            "quad" => Some(MathNode::Space(100)),
            "qquad" => Some(MathNode::Space(200)),
            "{" => Some(MathNode::Op("{".into())),
            "}" => Some(MathNode::Op("}".into())),
            "|" => Some(MathNode::Op("‖".into())),
            "%" => Some(MathNode::Op("%".into())),
            "$" => Some(MathNode::Op("$".into())),
            "_" => Some(MathNode::Op("_".into())),
            "&" => Some(MathNode::Op("&".into())),
            "#" => Some(MathNode::Op("#".into())),
            _ => {
                if let Some(op) = upright_func(cmd) {
                    Some(MathNode::Upright(op.to_string()))
                } else if let Some(greek) = greek_letter(cmd) {
                    if cmd.starts_with(|c: char| c.is_ascii_uppercase()) {
                        Some(MathNode::Upright(greek.to_string()))
                    } else {
                        Some(MathNode::Ident(greek.to_string()))
                    }
                } else if let Some(sym) = tex_symbol(cmd) {
                    Some(MathNode::Op(sym.to_string()))
                } else {
                    Some(MathNode::Upright(cmd.to_string()))
                }
            }
        }
    }
}

fn is_big_op(node: &MathNode) -> bool {
    matches!(
        node,
        MathNode::Op(s) if matches!(s.as_str(), "∑" | "∏" | "∫" | "∬" | "∮" | "⋃" | "⋂" | "⋁" | "⋀")
    ) || matches!(
        node,
        MathNode::Upright(s) if matches!(s.as_str(), "lim" | "max" | "min" | "sup" | "inf" | "argmax" | "argmin")
    )
}

fn collapse_row(mut items: Vec<MathNode>) -> MathNode {
    items.retain(|n| !matches!(n, MathNode::Row(k) if k.is_empty()));
    if items.len() == 1 {
        items.remove(0)
    } else {
        MathNode::Row(items)
    }
}

fn is_empty_node(node: &MathNode) -> bool {
    match node {
        MathNode::Row(kids) => kids.iter().all(is_empty_node),
        MathNode::Ident(s) | MathNode::Upright(s) | MathNode::Op(s) => s.is_empty(),
        MathNode::Text(s) => s.trim().is_empty(),
        MathNode::Space(_) => true,
        _ => false,
    }
}

fn blackboard(c: char) -> char {
    match c {
        'C' => 'ℂ',
        'E' => '𝔼',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        _ => c,
    }
}

fn upright_func(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "arcsin" => "arcsin",
        "arccos" => "arccos",
        "arctan" => "arctan",
        "sinh" => "sinh",
        "cosh" => "cosh",
        "tanh" => "tanh",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        "lim" => "lim",
        "limsup" => "lim sup",
        "liminf" => "lim inf",
        "max" => "max",
        "min" => "min",
        "sup" => "sup",
        "inf" => "inf",
        "arg" => "arg",
        "argmax" => "argmax",
        "argmin" => "argmin",
        "det" => "det",
        "dim" => "dim",
        "gcd" => "gcd",
        "ker" => "ker",
        "deg" => "deg",
        "Pr" => "Pr",
        "mod" | "bmod" | "pmod" => "mod",
        "softmax" => "softmax",
        "sigmoid" => "sigmoid",
        _ => return None,
    })
}

fn greek_letter(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        _ => return None,
    })
}

fn tex_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "bigcup" => "⋃",
        "bigcap" => "⋂",
        "bigvee" => "⋁",
        "bigwedge" => "⋀",
        "bigoplus" => "⨁",
        "bigotimes" => "⨂",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        "prec" => "≺",
        "succ" => "≻",
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "cdots" => "⋯",
        "dots" | "ldots" => "…",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "circ" => "∘",
        "bullet" => "•",
        "star" => "⋆",
        "ast" => "∗",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "odot" => "⊙",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "setminus" => "∖",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "top" => "⊤",
        "bot" | "perp" => "⊥",
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "ell" => "ℓ",
        "hbar" => "ℏ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "angle" => "∠",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "mid" | "vert" => "|",
        "Vert" | "parallel" => "‖",
        "dagger" => "†",
        "ddagger" => "‡",
        "prime" => "′",
        "therefore" => "∴",
        "because" => "∵",
        "colon" => ":",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lilianweng_inline_formulas() {
        let mut blocks = vec![Block {
            kind: BlockKind::Paragraph,
            text: "After each action $a_t$, the agent computes $h_t$ and $D_h = \\{(x, y_i)\\}_{i=1}^n$ with $r_n \\geq r_{n-1}$.".into(),
            ..Default::default()
        }];
        apply_to_blocks(&mut blocks);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b.math.len(), 4, "{:?}", b.math);
        assert!(!b.text.contains('$'), "delimiters stripped: {}", b.text);
        assert!(b.text.contains("a_t"));
        assert!(b.text.contains("≥"));
        for m in &b.math {
            assert!((m.end as usize) <= b.text.len());
            assert!(m.start < m.end);
        }
    }

    #[test]
    fn leaves_currency_alone() {
        let mut blocks = vec![Block {
            kind: BlockKind::Paragraph,
            text: "It costs $50 to $100 per month, or $20 million total.".into(),
            ..Default::default()
        }];
        let before = blocks[0].text.clone();
        apply_to_blocks(&mut blocks);
        assert_eq!(blocks[0].text, before);
        assert!(blocks[0].math.is_empty());
    }

    #[test]
    fn parses_fractions_roots_matrices_and_mathml() {
        let frac = parse_tex(r"\frac{a+b}{\sqrt{c}}").unwrap();
        assert!(matches!(frac, MathNode::Frac(_, _)));
        let ml = to_mathml(&frac, false);
        assert!(ml.contains("<mfrac>") && ml.contains("<msqrt>"), "{ml}");

        let mat = parse_tex(r"\begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}").unwrap();
        let MathNode::Fenced(open, close, inner) = mat else {
            panic!("expected fenced matrix: {mat:?}");
        };
        assert_eq!((open.as_str(), close.as_str()), ("(", ")"));
        assert!(matches!(*inner, MathNode::Table { ref rows, .. } if rows.len() == 2));
    }

    #[test]
    fn display_math_becomes_standalone_formula() {
        let mut blocks = vec![Block {
            kind: BlockKind::Paragraph,
            text: r"$$ \sum_{i=1}^{n} x_i^2 $$".into(),
            ..Default::default()
        }];
        apply_to_blocks(&mut blocks);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].formula().is_some());
        assert!(blocks[0].math[0].display);
    }

    #[test]
    fn skips_code_blocks() {
        let mut blocks = vec![Block {
            kind: BlockKind::Verse,
            text: "echo $HOME && echo $PATH".into(),
            code: true,
            ..Default::default()
        }];
        apply_to_blocks(&mut blocks);
        assert!(blocks[0].math.is_empty());
        assert_eq!(blocks[0].text, "echo $HOME && echo $PATH");
    }
}
