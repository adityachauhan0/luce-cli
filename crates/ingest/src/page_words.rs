//! The words a fixed layout's drawn page (SVG) sets itself, as paragraphs: so Find and marks
//! reach a page that is a drawing of type. The page still draws them;
//! these are kept after its figure as `Block::page_words`, which the book view doesn't set.

/// At most this much of a page's words, in characters.
const MAX_CHARS: usize = 20_000;
/// A line starting this much further in than the text's other lines opens a paragraph.
const INDENT: f64 = 4.;

/// The paragraphs an SVG's `text` elements say, in document order: lines by their `tspan`s' y,
/// a paragraph at each `text` element and each line indented past the others; a word broken at
/// a line's end by a hyphen ("res-" over "tait") joined whole. Empty when it has no words or
/// isn't SVG.
pub fn read(svg: &[u8]) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(svg) else {
        return Vec::new();
    };
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(doc) = roxmltree::Document::parse_with_options(text, options) else {
        return Vec::new();
    };
    let mut paragraphs = Vec::new();
    let mut total = 0;
    for element in doc.descendants().filter(|n| n.tag_name().name() == "text") {
        // A text inside another's (rare) is read with it.
        if element
            .ancestors()
            .skip(1)
            .any(|n| n.tag_name().name() == "text")
        {
            continue;
        }
        if element
            .ancestors()
            .any(|n| matches!(n.tag_name().name(), "defs" | "symbol" | "clipPath" | "mask"))
        {
            continue;
        }
        for paragraph in text_element(element) {
            total += paragraph.chars().count();
            if total > MAX_CHARS {
                return paragraphs;
            }
            paragraphs.push(paragraph);
        }
    }
    paragraphs
}

/// One line of a `text` element: where it starts across, and what it says.
struct Line {
    x: f64,
    words: String,
}

fn first_number(value: Option<&str>) -> Option<f64> {
    value?
        .split(|c: char| c == ',' || c.is_whitespace())
        .find(|part| !part.is_empty())?
        .parse()
        .ok()
}

/// The text a node holds, its own and its children's.
fn said(node: roxmltree::Node) -> String {
    node.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect()
}

fn text_element(element: roxmltree::Node) -> Vec<String> {
    let mut lines: Vec<Line> = Vec::new();
    let mut y: Option<f64> = None;
    let start = |lines: &mut Vec<Line>, x: f64| {
        lines.push(Line {
            x,
            words: String::new(),
        })
    };
    for child in element.children() {
        if child.is_text() {
            if lines.is_empty() {
                start(
                    &mut lines,
                    first_number(element.attribute("x")).unwrap_or(0.),
                );
            }
            lines
                .last_mut()
                .unwrap()
                .words
                .push_str(child.text().unwrap_or(""));
            continue;
        }
        if !child.is_element() {
            continue;
        }
        let words = said(child);
        let at = first_number(child.attribute("y"));
        let new_line = match (at, y) {
            (Some(at), Some(was)) => (at - was).abs() > 0.5,
            (Some(_), None) => true,
            (None, _) => lines.is_empty(),
        };
        if at.is_some() {
            y = at;
        }
        if new_line {
            // A line of nothing but space (a spacer tspan) is no line.
            if words.trim().is_empty() {
                continue;
            }
            start(&mut lines, first_number(child.attribute("x")).unwrap_or(0.));
        }
        if let Some(line) = lines.last_mut() {
            line.words.push_str(&words);
        }
    }
    lines.retain(|line| !line.words.trim().is_empty());
    let Some(least) = lines.iter().map(|line| line.x).reduce(f64::min) else {
        return Vec::new();
    };
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 && line.x > least + INDENT && !current.is_empty() {
            paragraphs.push(std::mem::take(&mut current));
        }
        let words = line.words.split_whitespace().collect::<Vec<_>>().join(" ");
        join_line(&mut current, &words);
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    paragraphs
}

/// Puts a line after what came before: with a space, or whole onto a word a hyphen broke at the
/// line's end (the next line going on in lower case).
fn join_line(into: &mut String, line: &str) {
    if into.is_empty() {
        into.push_str(line);
        return;
    }
    let broken = into.ends_with('-')
        && !into.ends_with(" -")
        && into.chars().rev().nth(1).is_some_and(char::is_alphabetic)
        && line.chars().next().is_some_and(char::is_lowercase);
    if broken {
        into.pop();
    } else {
        into.push(' ');
    }
    into.push_str(line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_by_their_y_paragraphs_by_indent_broken_words_whole() {
        let svg = r#"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 368 581"><title>Page 11</title><style>.a{}</style>
<g><text transform="matrix(1 0 0 1 69 226)">
  <tspan x="0,7.5" y="0" class="a">Il en avait souvent rêvé, au moins depuis la </tspan>
  <tspan x="-13" y="15.2">communale.</tspan>
  <tspan xml:space="preserve" x="0" y="20"> </tspan>
  <tspan x="0" y="30.5">Dans la petite école, l’histoire res-</tspan>
  <tspan x="-13" y="45.7">tait toujours l’histoire-</tspan>
  <tspan x="-13" y="61">Géo.</tspan>
</text>
<text x="40" y="500">Sous le vent</text>
<defs><text>not this</text></defs></g></svg>"#;
        assert_eq!(
            read(svg.as_bytes()),
            vec![
                "Il en avait souvent rêvé, au moins depuis la communale.".to_string(),
                "Dans la petite école, l’histoire restait toujours l’histoire- Géo.".to_string(),
                "Sous le vent".to_string(),
            ]
        );
    }

    #[test]
    fn a_drawing_with_no_words_or_no_svg_has_none() {
        let picture = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 1100 1700"><image width="1100" height="1700" xlink:href="flyer.jpg"/></svg>"#;
        assert!(read(picture.as_bytes()).is_empty());
        assert!(read(b"not svg").is_empty());
        assert!(read(b"\xff\xfe").is_empty());
    }
}
