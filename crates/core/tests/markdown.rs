//! A page that goes out as Markdown and comes back in is the same page.

use luce_api::Block;
use luce_core::convert::{from_markdown, to_markdown};
use serde_json::{Value, json};

/// Kind, depth, text and props of each block; ids are new every time.
fn shape(blocks: &[Block]) -> Vec<(String, usize, String, Value)> {
    let depth = |block: &Block| {
        let mut depth = 0;
        let mut up = block.parent.clone();
        while let Some(id) = up {
            depth += 1;
            up = blocks
                .iter()
                .find(|block| block.id == id)
                .expect("its holder is in the page")
                .parent
                .clone();
        }
        depth
    };
    let props = |block: &Block| {
        let mut props = block.props.clone();
        for name in ["styles", "links"] {
            if let Some(Value::Array(all)) = props.get_mut(name) {
                all.sort_by_key(|run| {
                    (
                        run["start"].as_u64(),
                        run["end"].as_u64(),
                        run["style"].to_string(),
                    )
                });
            }
        }
        json!(props)
    };
    blocks
        .iter()
        .map(|block| {
            (
                block.kind.clone(),
                depth(block),
                block.text.clone(),
                props(block),
            )
        })
        .collect()
}

fn block(kind: &str, text: &str, props: Value) -> Block {
    let Value::Object(props) = props else {
        panic!()
    };
    Block {
        id: luce_core::new_id(),
        kind: kind.into(),
        text: text.into(),
        props,
        parent: None,
    }
}

fn same(blocks: &[Block]) {
    let out = to_markdown(blocks, &[]);
    assert_eq!(shape(&from_markdown(&out)), shape(blocks), "\n{out}");
}

fn style(start: usize, end: usize, style: &str) -> Value {
    json!({ "start": start, "end": end, "style": style })
}

#[test]
fn words_that_look_like_markdown_stay_words() {
    for text in [
        "a\n# b",
        "a\n- b",
        "a\n1. b",
        "a\n> b",
        "a\n---",
        "a\n===",
        "a\n\nb",
        "&amp; &#35; &copy AT&T",
        "wow![x](y)",
        "1) one",
        "2\\. two",
        "    four spaces",
        "a\\",
        "a\\\nb",
        "***",
        "___",
        "~~~",
        "```",
        "|a|b|",
        "$x$",
        "<b>x</b>",
        "<!-- x -->",
        "https://a.b/c_d_e",
        "[x]: y",
        "[ ] x",
        "+",
        "-",
        "#",
        "a #",
        "*a*",
        "`a`",
        "~a~",
    ] {
        for kind in ["paragraph", "bullet", "number", "quote"] {
            same(&[
                block("paragraph", "before", json!({})),
                block(kind, text.trim_start(), json!({})),
                block("paragraph", "after", json!({})),
            ]);
        }
        let line = text.trim_start().replace('\n', " ");
        same(&[block(
            "heading",
            line.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .as_str(),
            json!({ "level": 2 }),
        )]);
    }
    // Spaces in front would make it code. The words matter more than the spaces.
    assert_eq!(
        shape(&from_markdown(&to_markdown(
            &[block("paragraph", "    four", json!({}))],
            &[]
        )))[0]
            .0,
        "paragraph"
    );
}

#[test]
fn styles_anywhere_come_back() {
    for (text, styles) in [
        ("「名前」は猫", vec![style(0, 12, "bold")]),
        ("これは「名前」です", vec![style(9, 21, "bold")]),
        ("a.b", vec![style(0, 2, "bold")]),
        ("a.b", vec![style(1, 3, "italic")]),
        ("abcdef", vec![style(0, 3, "bold"), style(3, 6, "italic")]),
        ("abcdef", vec![style(0, 3, "italic"), style(3, 6, "bold")]),
        (
            "abcdef",
            vec![style(0, 3, "bold"), style(3, 6, "bolditalic")],
        ),
        ("abcdef", vec![style(0, 6, "bold"), style(2, 4, "italic")]),
        ("abcdef", vec![style(0, 6, "strike"), style(2, 4, "code")]),
        ("a ` b", vec![style(0, 5, "code")]),
        ("``", vec![style(0, 2, "code")]),
        ("x `a` y", vec![style(2, 5, "code")]),
        ("a*b_c\\d&amp;", vec![style(0, 11, "code")]),
        ("a, b", vec![style(0, 4, "code"), style(0, 4, "bold")]),
    ] {
        same(&[block("paragraph", text, json!({ "styles": styles }))]);
    }
    for (text, start) in [("wow!link", 4), ("link", 0), ("a link", 2)] {
        same(&[block(
            "paragraph",
            text,
            json!({ "links": [{ "start": start, "end": text.len(), "url": "https://a.b/c d(e)" }] }),
        )]);
    }
}

#[test]
fn a_style_that_ends_inside_code_or_another_style_breaks_no_words() {
    for (a, b) in [
        ("bold", "code"),
        ("code", "bold"),
        ("bold", "italic"),
        ("strike", "bold"),
        ("bolditalic", "code"),
    ] {
        let block = block(
            "paragraph",
            "one two three",
            json!({ "styles": [style(0, 7, a), style(4, 13, b)] }),
        );
        let back = from_markdown(&to_markdown(std::slice::from_ref(&block), &[]));
        assert_eq!(
            (back.len(), back[0].text.as_str()),
            (1, "one two three"),
            "{a} over {b}"
        );
    }
}

#[test]
fn lists_and_what_is_in_them_come_back() {
    let long: String = (1..=120)
        .map(|n| format!("{n}. item {n}\n"))
        .collect::<String>()
        + "     - inside the last\n";
    for source in [
        "- a\n\n    second part\n- b",
        "- ![alt](<x.png>)\n- b",
        "- a\n\n    ```rs\n    fn a() {\n        1\n    }\n    ```\n- b",
        "- a\n    > said\n- b",
        "- a\n    1. b\n        - [ ] c\n        - [x] d",
        "- \n    - under nothing",
        "> one\n>\n> two",
        "- a\n\n1. b\n\n- c",
        long.as_str(),
    ] {
        let blocks = from_markdown(source);
        shape(&blocks);
        same(&blocks);
    }
}

#[test]
fn tables_keep_their_links_and_styles() {
    let blocks = from_markdown(
        "| a | **b** |\n| --- | --- |\n| [c](https://a.b) | `d\\|e` *f* |\n|  | x |\n",
    );
    assert_eq!(
        blocks[0].props["rows"],
        json!([["a", "b"], ["c", "d|e f"], ["", "x"]])
    );
    assert_eq!(blocks[0].props["links"][0]["url"], "https://a.b");
    same(&blocks);
}

#[test]
fn a_title_with_marks_in_it_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let luce = luce_core::connect(dir.path(), luce_api::Caller::Cli, false).unwrap();
    for title in [
        "2 * 3 * 4",
        "Learning C #",
        "[Draft] a_b_c",
        "1. First",
        "a & b &amp; c",
    ] {
        let item = luce
            .call("page.create", json!({ "title": title, "markdown": "x" }))
            .unwrap();
        let out = luce
            .call(
                "item.export",
                json!({ "id": item["id"], "format": "markdown" }),
            )
            .unwrap();
        let back = luce
            .call("page.create", json!({ "markdown": out["text"] }))
            .unwrap();
        assert_eq!(back["title"], title);
    }
}

/// Random words, styles and lists. What comes back must be what went out.
#[test]
fn random_pages_come_back() {
    let mut state = 1u64;
    let mut roll = |sides: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % sides
    };
    let bits = [
        "a",
        "b.",
        " ",
        "é",
        "猫",
        "「",
        "」",
        "*",
        "_",
        "`",
        "[",
        "](",
        ")",
        "!",
        "#",
        "-",
        "1.",
        "&lt;",
        "<i>",
        "\\",
        "~",
        "$",
        "|",
        "\n",
        ">",
        "word",
        "👩‍👩‍👧",
    ];
    let tidy = |text: String| {
        text.split('\n')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for turn in 0..6000 {
        let mut blocks: Vec<Block> = Vec::new();
        for _ in 0..=roll(3) {
            let text = tidy((0..=roll(8)).map(|_| bits[roll(bits.len())]).collect());
            let kind = [
                "paragraph",
                "bullet",
                "number",
                "todo",
                "quote",
                "heading",
                "code",
            ][roll(7)];
            if text.is_empty() {
                continue;
            }
            let text = if kind == "heading" {
                text.replace('\n', " ")
            } else {
                text
            };
            let mut props = match kind {
                "heading" => json!({ "level": 1 + roll(6) }),
                "todo" => json!({ "checked": roll(2) == 0 }),
                _ => json!({}),
            };
            if kind != "code" && roll(2) == 0 && !text.contains('\n') {
                let (a, b) = (
                    text.floor_char_boundary(roll(text.len() + 1)),
                    text.floor_char_boundary(roll(text.len() + 1)),
                );
                let (a, b) = (a.min(b), a.max(b));
                if a < b && text[a..b].trim() == &text[a..b] {
                    props["styles"] = json!([style(
                        a,
                        b,
                        ["bold", "italic", "strike", "code", "bolditalic"][roll(5)]
                    )]);
                }
            }
            let mut new = block(kind, &text, props);
            new.parent = blocks
                .last()
                .filter(|last| {
                    ["bullet", "number", "todo"].contains(&last.kind.as_str()) && roll(2) == 0
                })
                .map(|last| last.id.clone());
            blocks.push(new);
        }
        let out = to_markdown(&blocks, &[]);
        assert_eq!(
            shape(&from_markdown(&out)),
            shape(&blocks),
            "turn {turn}\n{out}"
        );
    }
}

/// Whatever a Markdown file holds: once it is a page, that page survives going out and in.
#[test]
fn any_markdown_settles() {
    let mut state = 7u64;
    let mut roll = |sides: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % sides
    };
    let bits = [
        "a",
        "word ",
        "猫",
        "\n",
        "\n\n",
        "- ",
        "1. ",
        "    ",
        "> ",
        "# ",
        "**",
        "*",
        "***",
        "~~",
        "`",
        "``",
        "[a](u)",
        "![p](q)",
        "$x$",
        "$$y$$",
        "\n```\ncode\n```\n",
        "---\n",
        "- [x] ",
        "<b>",
        "</b>",
        "<div>",
        "\n| a | b |\n| --- | --- |\n| *c* | [d](e) |\n\n",
        "\\",
        "&amp;",
        "  \n",
    ];
    let mut bad: Vec<(String, String)> = Vec::new();
    for _ in 0..20_000 {
        let source: String = (0..=roll(12)).map(|_| bits[roll(bits.len())]).collect();
        let blocks = from_markdown(&source);
        let words = |blocks: &[Block]| {
            blocks
                .iter()
                .filter(|block| {
                    !(matches!(block.kind.as_str(), "paragraph" | "quote") && block.text.is_empty())
                })
                .map(|block| {
                    (
                        block.kind.clone(),
                        block
                            .text
                            .split('\n')
                            .map(str::trim)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .trim()
                            .replace('\n', if block.kind == "heading" { " " } else { "\n" }),
                    )
                })
                .collect::<Vec<_>>()
        };
        let out = to_markdown(&blocks, &[]);
        let back = from_markdown(&out);
        shape(&back);
        if words(&back) != words(&blocks) {
            bad.push((
                source,
                format!("{:?}\n{out}\n{:?}", shape(&blocks), shape(&back)),
            ));
        }
    }
    bad.sort_by_key(|(source, _)| source.len());
    assert!(
        bad.is_empty(),
        "{} settle elsewhere, such as\n{}",
        bad.len(),
        bad.iter()
            .take(5)
            .map(|(source, how)| format!("{source:?}\n{how}"))
            .collect::<Vec<_>>()
            .join("\n====\n")
    );
}

#[test]
fn formulas_notes_files_and_pages_come_back() {
    same(&[block(
        "paragraph",
        "so x^2_a* is",
        json!({ "styles": [style(3, 9, "math")] }),
    )]);
    same(&[
        block("callout", "Look out\nand again", json!({})),
        block("quote", "said", json!({})),
        block("subpage", "Other [page]", json!({ "item": "abc" })),
    ]);
    for (heading, align) in [
        (false, json!([null, "right"])),
        (true, json!(["left", "center"])),
    ] {
        let mut props = json!({ "rows": [["a", "b"], ["c", "d"]], "align": align, "styles": [style(4, 5, "bold")] });
        if !heading {
            props["heading"] = json!(false);
        }
        same(&[block("table", "a b\nc d", props)]);
    }
    let note = block(
        "footnote",
        "The *note*\nin two lines",
        json!({ "label": "1" }),
    );
    let mark = json!({ "start": 4, "end": 5, "chapter": 0, "block": note.id, "note": true });
    let page = [
        block("paragraph", "word1 goes on", json!({ "links": [mark] })),
        note,
    ];
    let back = from_markdown(&to_markdown(&page, &[]));
    assert_eq!(
        (back.len(), back[1].kind.as_str(), &back[1].text),
        (2, "footnote", &page[1].text)
    );
    assert_eq!(
        (&back[0].text, back[0].props["links"][0]["block"].as_str()),
        (&page[0].text, Some(back[1].id.as_str()))
    );
    let file = block(
        "pdf",
        "",
        json!({ "file": "ab12.pdf", "name": "My [letter].pdf" }),
    );
    assert_eq!(
        to_markdown(&[file], &[]),
        "[My \\[letter\\].pdf](<ab12.pdf>)\n"
    );
}
