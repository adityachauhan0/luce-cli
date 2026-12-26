//! Presentation MathML as a `MathNode` tree, for the reader to set. The text keeps the formula
//! read as words (`html::linear`); this is drawn in its place.

use scraper::ElementRef;

use crate::{MathNode, collapse};

/// Deeper than this, a formula's rest is read as its symbols in a row.
const MAX_DEPTH: usize = 48;

/// The tree of a `math` element, or None when it holds nothing to set.
pub(crate) fn math_tree(el: ElementRef<'_>) -> Option<MathNode> {
    let tree = node(el, 0);
    (!is_empty(&tree)).then_some(tree)
}

fn local(el: &ElementRef<'_>) -> String {
    let name = el.value().name();
    name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase()
}

fn is_empty(node: &MathNode) -> bool {
    match node {
        MathNode::Row(children) => children.iter().all(is_empty),
        MathNode::Ident(text) | MathNode::Upright(text) | MathNode::Op(text) => text.is_empty(),
        MathNode::Text(text) => text.trim().is_empty(),
        MathNode::Space(_) => true,
        _ => false,
    }
}

/// The children that are presentation, not annotations.
fn kids(el: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    el.child_elements()
        .filter(|child| !matches!(local(child).as_str(), "annotation" | "annotation-xml"))
        .collect()
}

fn row(children: Vec<MathNode>) -> MathNode {
    let mut children: Vec<MathNode> = children.into_iter().filter(|c| !is_empty_row(c)).collect();
    if children.len() == 1 {
        children.remove(0)
    } else {
        MathNode::Row(children)
    }
}

fn is_empty_row(node: &MathNode) -> bool {
    matches!(node, MathNode::Row(children) if children.is_empty())
}

fn boxed(node: MathNode) -> Box<MathNode> {
    Box::new(node)
}

/// A length in ems from an attribute: "0.5em", "1ex" (half an em), "6px" (at 16 px to the em),
/// "thinmathspace" and friends.
fn ems(value: &str) -> f32 {
    let value = value.trim();
    let named = match value {
        "veryverythinmathspace" => Some(1. / 18.),
        "verythinmathspace" => Some(2. / 18.),
        "thinmathspace" => Some(3. / 18.),
        "mediummathspace" => Some(4. / 18.),
        "thickmathspace" => Some(5. / 18.),
        "verythickmathspace" => Some(6. / 18.),
        "veryverythickmathspace" => Some(7. / 18.),
        _ => None,
    };
    if let Some(named) = named {
        return named;
    }
    let (number, unit) = value
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .map_or((value, ""), |at| value.split_at(at));
    let number: f32 = number.trim().parse().unwrap_or(0.);
    let em = match unit {
        "em" | "" => number,
        "ex" => number / 2.,
        "px" => number / 16.,
        "pt" => number / 12.,
        _ => 0.,
    };
    em.clamp(0., 20.)
}

fn node(el: ElementRef<'_>, depth: usize) -> MathNode {
    let name = local(&el);
    let text = || collapse(&el.text().collect::<String>());
    if depth > MAX_DEPTH {
        return MathNode::Upright(text());
    }
    let parts = || -> Vec<MathNode> {
        kids(el)
            .into_iter()
            .map(|child| node(child, depth + 1))
            .collect()
    };
    let attr = |key: &str| el.value().attr(key);
    match name.as_str() {
        "mi" => {
            let said = text();
            let upright = attr("mathvariant").is_some_and(|v| v == "normal");
            if said.chars().count() == 1 && !upright {
                MathNode::Ident(said)
            } else {
                MathNode::Upright(said)
            }
        }
        "mn" => MathNode::Upright(text()),
        "mo" => MathNode::Op(text()),
        "mtext" | "ms" => {
            // Spaces at its edges are part of how it sits.
            let raw: String = el.text().collect();
            let inner = collapse(&raw);
            let lead = if raw.starts_with(char::is_whitespace) && !inner.is_empty() {
                " "
            } else {
                ""
            };
            let tail = if raw.ends_with(char::is_whitespace) && !inner.is_empty() {
                " "
            } else {
                ""
            };
            MathNode::Text(format!("{lead}{inner}{tail}"))
        }
        "mspace" => {
            let width = attr("width").map_or(0., ems);
            MathNode::Space((width * 100.).round() as u16)
        }
        "mphantom" => MathNode::Space(0),
        "mfrac" => {
            let mut p = parts();
            if p.len() == 2 {
                let den = p.pop().unwrap_or(MathNode::Row(Vec::new()));
                let num = p.pop().unwrap_or(MathNode::Row(Vec::new()));
                MathNode::Frac(boxed(num), boxed(den))
            } else {
                row(p)
            }
        }
        "msup" | "msub" | "mover" | "munder" | "mroot" => {
            let mut p = parts();
            if p.len() != 2 {
                return row(p);
            }
            let second = boxed(p.pop().unwrap_or(MathNode::Row(Vec::new())));
            let first = boxed(p.pop().unwrap_or(MathNode::Row(Vec::new())));
            match name.as_str() {
                "msup" => MathNode::Sup(first, second),
                "msub" => MathNode::Sub(first, second),
                "mover" => MathNode::Over(first, second),
                "munder" => MathNode::Under(first, second),
                _ => MathNode::Root(first, second),
            }
        }
        "msubsup" | "munderover" => {
            let mut p = parts();
            if p.len() != 3 {
                return row(p);
            }
            let third = boxed(p.pop().unwrap_or(MathNode::Row(Vec::new())));
            let second = boxed(p.pop().unwrap_or(MathNode::Row(Vec::new())));
            let first = boxed(p.pop().unwrap_or(MathNode::Row(Vec::new())));
            if name == "msubsup" {
                MathNode::SubSup(first, second, third)
            } else {
                MathNode::UnderOver(first, second, third)
            }
        }
        "msqrt" => MathNode::Sqrt(boxed(row(parts()))),
        "mfenced" => {
            let open = attr("open").unwrap_or("(").trim().to_owned();
            let close = attr("close").unwrap_or(")").trim().to_owned();
            let separators: Vec<char> = attr("separators")
                .unwrap_or(",")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let mut inner = Vec::new();
            for (index, part) in parts().into_iter().enumerate() {
                if index > 0
                    && let Some(sep) = separators.get(index - 1).or(separators.last()).copied()
                {
                    inner.push(MathNode::Op(sep.to_string()));
                }
                inner.push(part);
            }
            MathNode::Fenced(open, close, boxed(row(inner)))
        }
        "mtable" => {
            let left =
                attr("columnalign").is_some_and(|align| align.trim_start().starts_with("left"));
            let rows = kids(el)
                .into_iter()
                .filter(|child| matches!(local(child).as_str(), "mtr" | "mlabeledtr"))
                .map(|tr| {
                    let labelled = local(&tr) == "mlabeledtr";
                    kids(tr)
                        .into_iter()
                        .filter(|td| local(td) == "mtd")
                        .skip(usize::from(labelled))
                        .map(|td| row(kids(td).into_iter().map(|c| node(c, depth + 2)).collect()))
                        .collect()
                })
                .collect();
            MathNode::Table { rows, left }
        }
        // The first of `semantics` is the presentation; the rest annotates it.
        "semantics" => kids(el)
            .into_iter()
            .next()
            .map_or(MathNode::Row(Vec::new()), |first| node(first, depth + 1)),
        "none" | "mprescripts" | "maligngroup" | "malignmark" => MathNode::Row(Vec::new()),
        // mrow, mstyle, mpadded, menclose, merror, math and anything unknown: a row.
        _ => row(parts()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scraper::Html;

    fn tree(source: &str) -> MathNode {
        let html = Html::parse_document(&format!("<html><body>{source}</body></html>"));
        let math = html
            .root_element()
            .descendants()
            .filter_map(ElementRef::wrap)
            .find(|el| el.value().name() == "math")
            .unwrap();
        math_tree(math).unwrap()
    }

    #[test]
    fn a_fraction_a_power_and_a_root() {
        use MathNode::*;
        let found = tree(
            "<math><mfrac><mi>a</mi><mi>b</mi></mfrac><mo>+</mo>\
             <msup><mi>x</mi><mn>2</mn></msup><msqrt><mi>y</mi></msqrt></math>",
        );
        assert_eq!(
            found,
            Row(vec![
                Frac(Box::new(Ident("a".into())), Box::new(Ident("b".into()))),
                Op("+".into()),
                Sup(Box::new(Ident("x".into())), Box::new(Upright("2".into()))),
                Sqrt(Box::new(Ident("y".into()))),
            ])
        );
    }

    #[test]
    fn a_matrix_in_brackets() {
        let found = tree(
            "<math><mfenced open='[' close=']' separators=''><mtable>\
             <mtr><mtd><mn>1</mn></mtd><mtd><mn>0</mn></mtd></mtr>\
             <mtr><mtd><mn>0</mn></mtd><mtd><mn>1</mn></mtd></mtr></mtable></mfenced></math>",
        );
        let MathNode::Fenced(open, close, inner) = found else {
            panic!("{found:?}")
        };
        assert_eq!((open.as_str(), close.as_str()), ("[", "]"));
        let MathNode::Table { rows, .. } = *inner else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][1], MathNode::Upright("1".into()));
    }

    #[test]
    fn annotations_are_passed_over() {
        let found = tree(
            "<math><semantics><mi>x</mi><annotation encoding='TeX'>x</annotation></semantics></math>",
        );
        assert_eq!(found, MathNode::Ident("x".into()));
    }
}
