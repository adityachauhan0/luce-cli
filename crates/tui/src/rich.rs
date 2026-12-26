//! Changing a block's text without losing what lies over it. Styles, links and whatever else
//! names bytes of the text move with the words they are on.

use std::ops::Range;

use luce_api::Block;
use serde_json::{Map, Value, json};

use crate::flow::{face, faces, number};

/// Moves every `{start, end}` in every prop, and drops those left with nothing.
fn shift(props: &mut Map<String, Value>, change: impl Fn(usize, usize) -> (usize, usize)) {
    let mut empty = Vec::new();
    for (name, value) in props.iter_mut() {
        let Some(list) = value.as_array_mut() else {
            continue;
        };
        if list.is_empty()
            || !list
                .iter()
                .all(|span| span.get("start").is_some() && span.get("end").is_some())
        {
            continue;
        }
        list.retain_mut(|span| {
            let (start, end) = change(number(span, "start"), number(span, "end"));
            span["start"] = json!(start);
            span["end"] = json!(end);
            start < end
        });
        if list.is_empty() {
            empty.push(name.clone());
        }
    }
    for name in empty {
        props.remove(&name);
    }
}

/// Adds words at `at`. They take the styles in `look`; a link never grows at its end.
pub fn insert(block: &mut Block, at: usize, words: &str, look: Option<u16>) {
    let look = look.unwrap_or_else(|| look_at(block, at));
    block.text.insert_str(at, words);
    let n = words.len();
    shift(&mut block.props, |start, end| {
        (
            if start >= at { start + n } else { start },
            if end > at { end + n } else { end },
        )
    });
    let mut faces = faces(block);
    let new = at..at + n;
    if faces[new.clone()]
        .iter()
        .any(|face| face & STYLES != look & STYLES)
    {
        faces[new].iter_mut().for_each(|face| *face = look);
        put_faces(block, &faces);
    }
}

const STYLES: u16 = face::BOLD | face::ITALIC | face::CODE | face::STRUCK | face::MATH;

/// The styles typing at `at` goes on with: those of the letter before. Mathematics goes on only
/// in the middle of some.
pub fn look_at(block: &Block, at: usize) -> u16 {
    let faces = faces(block);
    let before = at
        .checked_sub(1)
        .and_then(|at| faces.get(at).copied())
        .unwrap_or(0);
    let next = faces.get(at).copied().unwrap_or(0);
    before & STYLES & (next | !face::MATH)
}

/// Some of a block's words, with their styles and links, as a block of its own.
pub fn slice(block: &Block, range: Range<usize>) -> Block {
    let mut out = Block {
        text: block.text[range.clone()].to_string(),
        ..Block::default()
    };
    for name in ["styles", "links"] {
        let some: Vec<Value> = crate::flow::spans(block, name)
            .filter(|(span, _)| span.start < range.end && span.end > range.start)
            .map(|(span, value)| {
                let mut value = value.clone();
                value["start"] = json!(span.start.max(range.start) - range.start);
                value["end"] = json!(span.end.min(range.end) - range.start);
                value
            })
            .collect();
        if !some.is_empty() {
            out.props.insert(name.into(), Value::Array(some));
        }
    }
    out
}

pub fn remove(block: &mut Block, range: Range<usize>) {
    block.text.replace_range(range.clone(), "");
    let n = range.len();
    let moved = |at: usize| {
        if at >= range.end {
            at - n
        } else {
            at.min(range.start)
        }
    };
    shift(&mut block.props, |start, end| (moved(start), moved(end)));
}

/// Cuts the block at `at` and gives what came after, as a block of the same kind.
pub fn split(block: &mut Block, at: usize) -> Block {
    let mut rest = block.clone();
    rest.id = String::new();
    let len = block.text.len();
    remove(&mut rest, 0..at);
    remove(block, at..len);
    rest
}

/// Puts another block's words, and what lies over them, at this one's end.
pub fn join(block: &mut Block, mut other: Block) {
    let at = block.text.len();
    let all: Vec<u16> = faces(block).into_iter().chain(faces(&other)).collect();
    block.text.push_str(&other.text);
    shift(&mut other.props, |start, end| (start + at, end + at));
    for (name, value) in other.props {
        let spans = value
            .as_array()
            .is_some_and(|list| list.iter().all(|span| span.get("start").is_some()));
        if !spans {
            continue;
        }
        match block.props.get_mut(&name).and_then(Value::as_array_mut) {
            Some(mine) => mine.extend(value.as_array().cloned().unwrap_or_default()),
            None => drop(block.props.insert(name, value)),
        }
    }
    put_faces(block, &all);
}

/// Whether the whole range has a style.
pub fn has(block: &Block, range: Range<usize>, style: u16) -> bool {
    !range.is_empty() && faces(block)[range].iter().all(|face| face & style != 0)
}

pub fn style(block: &mut Block, range: Range<usize>, style: u16, on: bool) {
    let mut faces = faces(block);
    for face in &mut faces[range] {
        if on { *face |= style } else { *face &= !style }
    }
    put_faces(block, &faces);
}

/// Puts other words in place of some. What lay over exactly those lies over the new ones.
pub fn replace(block: &mut Block, range: Range<usize>, words: &str) {
    block.text.replace_range(range.clone(), words);
    let end = range.start + words.len();
    let moved = |at: usize| {
        if at >= range.end {
            at - range.end + end
        } else {
            at.min(range.start)
        }
    };
    shift(&mut block.props, |start, end| (moved(start), moved(end)));
}

/// Points the range at an address, or at nothing.
pub fn link(block: &mut Block, range: Range<usize>, url: Option<&str>) {
    tie(block, range, url.map(|url| json!({"url": url})));
}

/// Makes the range a link of any kind: to an address, or to a block of the same page.
pub fn tie(block: &mut Block, range: Range<usize>, to: Option<Value>) {
    let old = block
        .props
        .remove("links")
        .and_then(|links| links.as_array().cloned())
        .unwrap_or_default();
    let mut links = Vec::new();
    for span in old {
        let (start, end) = (number(&span, "start"), number(&span, "end"));
        for part in [start..end.min(range.start), start.max(range.end)..end] {
            if part.start < part.end {
                let mut span = span.clone();
                span["start"] = json!(part.start);
                span["end"] = json!(part.end);
                links.push(span);
            }
        }
    }
    if let Some(mut to) = to {
        to["start"] = json!(range.start);
        to["end"] = json!(range.end);
        links.push(to);
    }
    links.sort_by_key(|span| number(span, "start"));
    if !links.is_empty() {
        block.props.insert("links".into(), Value::Array(links));
    }
}

const KNOWN: [&str; 7] = [
    "bold",
    "italic",
    "bolditalic",
    "code",
    "strike",
    "strikethrough",
    "math",
];

fn put_faces(block: &mut Block, faces: &[u16]) {
    // A style this Luce doesn't know stays as it is.
    let mut spans: Vec<Value> = block
        .props
        .get("styles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|span| {
            let name = span.get("style").and_then(Value::as_str).unwrap_or("");
            !KNOWN.contains(&name.to_ascii_lowercase().as_str())
        })
        .cloned()
        .collect();
    let runs = |of: &dyn Fn(u16) -> Option<&'static str>, spans: &mut Vec<Value>| {
        let mut at = 0;
        while at < faces.len() {
            let name = of(faces[at]);
            let end = (at..faces.len())
                .find(|next| of(faces[*next]) != name)
                .unwrap_or(faces.len());
            if let Some(name) = name {
                spans.push(json!({"start": at, "end": end, "style": name}));
            }
            at = end;
        }
    };
    runs(
        &|look| match (look & face::BOLD != 0, look & face::ITALIC != 0) {
            (true, true) => Some("bolditalic"),
            (true, false) => Some("bold"),
            (false, true) => Some("italic"),
            _ => None,
        },
        &mut spans,
    );
    runs(
        &|look| (look & face::CODE != 0).then_some("code"),
        &mut spans,
    );
    runs(
        &|look| (look & face::STRUCK != 0).then_some("strike"),
        &mut spans,
    );
    runs(
        &|look| (look & face::MATH != 0).then_some("math"),
        &mut spans,
    );
    spans.sort_by_key(|span| number(span, "start"));
    if spans.is_empty() {
        block.props.remove("styles");
    } else {
        block.props.insert("styles".into(), Value::Array(spans));
    }
}

/// Turns the Markdown just finished at `at` into what it means: `**bold**`, `*it*`, `` `code` ``,
/// `[words](address)`. Gives where the caret goes.
pub fn markdown(block: &mut Block, at: usize) -> Option<usize> {
    let before = &block.text[..at];
    if before.ends_with(')')
        && let Some(open) = before.rfind("](")
        && let Some(start) = before[..open].rfind('[')
    {
        let url = before[open + 2..at - 1].to_string();
        let words = start + 1..open;
        if !words.is_empty() && !url.is_empty() && !url.contains(char::is_whitespace) {
            remove(block, open..at);
            remove(block, start..start + 1);
            link(block, start..open - 1, Some(&url));
            return Some(open - 1);
        }
    }
    for (mark, add) in [
        ("***", face::BOLD | face::ITALIC),
        ("**", face::BOLD),
        ("__", face::BOLD),
        ("~~", face::STRUCK),
        ("*", face::ITALIC),
        ("_", face::ITALIC),
        ("`", face::CODE),
        ("$", face::MATH),
    ] {
        let Some(body) = before.strip_suffix(mark) else {
            continue;
        };
        let Some(start) = body.rfind(mark) else {
            continue;
        };
        let words = &body[start + mark.len()..];
        let edge = mark.chars().next().unwrap_or('*');
        let opens =
            !body[..start].ends_with(|c: char| c == edge || (c.is_alphanumeric() && edge == '_'));
        if words.is_empty()
            || words.starts_with([' ', edge])
            || words.ends_with([' ', edge])
            || !opens
            // "$5 and $6" is money.
            || (mark == "$" && words.starts_with(|c: char| c.is_ascii_digit()) && words.contains(' '))
        {
            // `**` still waiting for its second star isn't italic.
            if mark.len() == 1 {
                continue;
            } else {
                return None;
            };
        }
        if faces(block)[start..at]
            .iter()
            .any(|face| face & (face::CODE | face::MATH) != 0)
        {
            return None;
        }
        let end = start + words.len();
        remove(block, at - mark.len()..at);
        remove(block, start..start + mark.len());
        style(block, start..end, add, true);
        return Some(end);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str) -> Block {
        Block {
            id: "a".into(),
            kind: "paragraph".into(),
            text: text.into(),
            ..Default::default()
        }
    }

    fn styled(block: &Block) -> String {
        block
            .props
            .get("styles")
            .map(Value::to_string)
            .unwrap_or_default()
    }

    /// Types a string one letter at a time, as a person does.
    fn typed(text: &str) -> Block {
        let mut block = block("");
        let (mut at, mut look) = (0, None);
        for c in text.chars() {
            insert(&mut block, at, &c.to_string(), look.take());
            at += c.len_utf8();
            if let Some(to) = markdown(&mut block, at) {
                (at, look) = (to, Some(0));
            }
        }
        block
    }

    #[test]
    fn markdown_becomes_the_thing() {
        let got = typed("a **b c** d");
        assert_eq!(
            (got.text.as_str(), styled(&got).as_str()),
            ("a b c d", r#"[{"end":5,"start":2,"style":"bold"}]"#)
        );
        let got = typed("*é* and `x`!");
        assert_eq!(got.text, "é and x!");
        assert_eq!(
            styled(&got),
            r#"[{"end":2,"start":0,"style":"italic"},{"end":8,"start":7,"style":"code"}]"#
        );
        let got = typed("see [Luce](https://a.b) now");
        assert_eq!(got.text, "see Luce now");
        assert_eq!(
            got.props["links"],
            json!([{"start": 4, "end": 8, "url": "https://a.b"}])
        );
        for plain in [
            "2 * 3 * 4",
            "snake_case_name",
            "****",
            "a ** b ** c",
            "[]()",
        ] {
            assert_eq!(typed(plain).text, plain);
        }
    }

    #[test]
    fn styles_move_with_their_words() {
        let mut one = block("one two three");
        style(&mut one, 4..7, face::BOLD, true);
        link(&mut one, 8..13, Some("https://a.b"));
        insert(&mut one, 0, ">> ", None);
        assert!(has(&one, 7..10, face::BOLD) && !has(&one, 6..10, face::BOLD));
        let rest = split(&mut one, 8);
        assert_eq!(
            (one.text.as_str(), rest.text.as_str()),
            (">> one t", "wo three")
        );
        assert!(has(&one, 7..8, face::BOLD) && has(&rest, 0..2, face::BOLD));
        join(&mut one, rest);
        assert_eq!(styled(&one), r#"[{"end":10,"start":7,"style":"bold"}]"#);
        assert_eq!(
            one.props["links"],
            json!([{"start": 11, "end": 16, "url": "https://a.b"}])
        );
        remove(&mut one, 5..12);
        assert_eq!(one.text, ">> onhree");
        assert_eq!(styled(&one), "");
    }

    #[test]
    fn typing_goes_on_in_bold_but_not_in_a_link() {
        let mut one = block("ab");
        style(&mut one, 0..2, face::BOLD, true);
        link(&mut one, 0..2, Some("https://a.b"));
        insert(&mut one, 2, "c", None);
        assert!(has(&one, 0..3, face::BOLD));
        assert_eq!(
            one.props["links"],
            json!([{"start": 0, "end": 2, "url": "https://a.b"}])
        );
    }
}
