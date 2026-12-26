//! Anything at all, pressed in any order. It never trips, the page Luce keeps is the page on
//! screen, what isn't asked to delete deletes nothing, and undoing all of it gives the start.
//!
//! `LUCE_SEED=7 cargo test -p luce-tui fuzz` runs one seed and says each step.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use luce_api::Block;
use serde_json::Value;

use super::rig::Rig;
use crate::app::Screen;
use crate::keys::{Act, On, TABLE};
use crate::writer::{KINDS, Writer};

/// A small, steady source of chance, so a seed always does the same.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) as usize) % sides
    }

    fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.roll(list.len())]
    }
}

const WORDS: &[&str] = &[
    "a",
    "Rain ",
    "é",
    "👩‍👩‍👧 ",
    "שלום ",
    "ﬁ",
    " ",
    "**b**",
    "*i* ",
    "`c`",
    "$x^2$",
    "~~s~~",
    "# ",
    "- ",
    "1. ",
    "[] ",
    "> ",
    "```",
    "---",
    "| a | b |\n",
    "$$",
    "[a](b.c)",
    "\\frac{a}{b}",
    "漢字",
    "e\u{301}",
];

const MOVES: &[&str] = &[
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "ctrl-left",
    "ctrl-right",
    "ctrl-up",
    "ctrl-down",
    "pgup",
    "pgdn",
    "ctrl-home",
    "ctrl-end",
    "shift-left",
    "shift-right",
    "shift-up",
    "shift-down",
    "ctrl-shift-left",
    "shift-end",
    "shift-home",
    "ctrl-a",
    "esc-not",
];

const CUTS: &[&str] = &["backspace", "delete", "ctrl-w", "ctrl-u", "ctrl-x"];

const PASTES: &[&str] = &[
    "one\ntwo\n\nthree",
    "x\ty\n1\t2",
    "- a\n  - b\n    c\n1. d",
    "| h | i |\n|--|:-:|\n| 1 | **2** |",
    "https://luce.app/a",
    "words[^1]\n\n[^1]: note",
    "> [!NOTE]\n> x\n> y",
    "\u{7}\u{1b}[31mred",
];

fn writer(rig: &Rig) -> &Writer {
    match &rig.app.screen {
        Screen::Writer(writer) => writer,
        _ => panic!("left the page"),
    }
}

/// The letters of a page, each with how many there are.
fn letters(blocks: &[Block]) -> BTreeMap<char, usize> {
    let mut out = BTreeMap::new();
    // Names a tab was given when it was made aren't anyone's words, nor are a note's numbers.
    for c in blocks.iter().flat_map(|block| block.text.chars()) {
        if c.is_alphabetic() {
            *out.entry(c).or_insert(0) += 1;
        }
    }
    out
}

fn bare(blocks: &[Block]) -> Vec<(String, String, Value, Option<usize>)> {
    blocks
        .iter()
        .map(|block| {
            let up = block
                .parent
                .as_ref()
                .and_then(|id| blocks.iter().position(|one| one.id == *id));
            (
                block.kind.clone(),
                block.text.clone(),
                Value::Object(block.props.clone()),
                up,
            )
        })
        .collect()
}

fn check(rig: &Rig) {
    let writer = writer(rig);
    let blocks = &writer.blocks;
    for (at, spot) in std::iter::once(writer.caret).chain(writer.anchor) {
        assert!(at < blocks.len(), "the caret is in no block");
        assert!(
            blocks[at].text.is_char_boundary(spot),
            "the caret is inside a letter"
        );
    }
    for line in &writer.flow.lines {
        assert!(
            line.block < blocks.len() && line.end <= blocks[line.block].text.len(),
            "a line of a page that is gone: {}..{} of block {} ({}), which has {:?}",
            line.start,
            line.end,
            line.block,
            blocks.len(),
            blocks.get(line.block)
        );
    }
    let mut seen = std::collections::HashSet::new();
    for block in blocks {
        if let Some(parent) = &block.parent {
            assert!(
                seen.contains(parent.as_str()),
                "a block before what holds it"
            );
        }
        assert!(seen.insert(block.id.as_str()), "two blocks of one name");
        if block.kind == "table" {
            crate::grid::check(block);
        }
        for name in ["styles", "links"] {
            for span in block
                .props
                .get(name)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let at = |side: &str| span[side].as_u64().unwrap_or(u64::MAX) as usize;
                assert!(
                    at("start") < at("end")
                        && block.text.is_char_boundary(at("start"))
                        && block.text.is_char_boundary(at("end")),
                    "{name} {span} over {:?}",
                    block.text
                );
            }
        }
    }
}

/// Closes whatever opened over the page.
fn close(rig: &mut Rig) {
    for _ in 0..4 {
        if rig.app.room.sheet.is_some() || rig.app.bar.is_some() {
            rig.press("esc");
        }
    }
}

fn step(rig: &mut Rig, dice: &mut Dice, say: bool) {
    let before = letters(&writer(rig).blocks);
    let chosen = writer(rig).range().is_some();
    let table = writer(rig).blocks[writer(rig).caret.0].kind == "table";
    let finding = rig.has("Esc Done");
    let mut keeps = false;
    let what = match dice.roll(20) {
        0..=6 => {
            let words = *dice.pick(WORDS);
            rig.write(words);
            format!("write {words:?}")
        }
        7..=10 => {
            let name = *dice.pick(MOVES);
            if name != "esc-not" {
                rig.press(name);
            }
            keeps = true;
            format!("press {name}")
        }
        11 => {
            let name = *dice.pick(CUTS);
            rig.press(name);
            format!("press {name}")
        }
        12 | 13 => {
            let name = *dice.pick(&["enter", "tab", "shift-tab", "shift-enter"]);
            rig.press(name);
            keeps = !chosen;
            format!("press {name}")
        }
        14 | 15 => {
            let name = dice.pick(&KINDS).0.to_lowercase();
            if !finding {
                rig.press("ctrl-end");
                rig.write("/");
                rig.write(&name);
                rig.press("enter");
                if rig.app.room.sheet.is_some() && dice.roll(2) == 0 {
                    rig.press("down enter");
                }
            }
            format!("add {name}")
        }
        16 => {
            let words = *dice.pick(PASTES);
            rig.paste(words);
            // A table pasted into a table fills its cells, as it does everywhere.
            keeps = !chosen && !table;
            format!("paste {words:?}")
        }
        17 | 18 => {
            let all: Vec<&Act> = TABLE
                .iter()
                .filter(|entry| matches!(entry.on, On::Writer | On::Table | On::Words))
                .map(|entry| &entry.act)
                .filter(|act| {
                    !matches!(
                        act,
                        Act::Close | Act::Follow | Act::Copy | Act::Undo | Act::Redo
                    )
                })
                .collect();
            let act = (*dice.pick(&all)).clone();
            let name = format!("{act:?}");
            keeps = !matches!(
                act,
                Act::Cut | Act::DropBlock | Act::ReplaceAll | Act::Paste
            ) && !(chosen && matches!(act, Act::Footnote));
            if say {
                let writer = writer(rig);
                eprintln!("at {:?} from {:?}: {name}", writer.caret, writer.anchor);
            }
            rig.app.act(act);
            rig.settle();
            if rig.app.room.sheet.is_some() && dice.roll(2) == 0 {
                keeps = false;
                for _ in 0..dice.roll(24) {
                    rig.press("down");
                }
                rig.press("enter");
            }
            format!("act {name}")
        }
        _ => {
            let at = (dice.roll(100) as u16, dice.roll(35) as u16);
            if at.1 > 0 && at.1 < 34 {
                if dice.roll(3) == 0 {
                    let to = (dice.roll(100) as u16, 1 + dice.roll(33) as u16);
                    rig.drag(at, to);
                } else {
                    rig.click(at);
                }
            }
            keeps = true;
            format!("click {at:?}")
        }
    };
    if say {
        eprintln!("{what}");
    }
    close(rig);
    check(rig);
    if keeps && !finding {
        let after = letters(&writer(rig).blocks);
        for (c, count) in before {
            // A new table's own cells are empty, so only words can go.
            assert!(
                after.get(&c).copied().unwrap_or(0) >= count,
                "{what} lost a “{c}”"
            );
        }
    }
    if dice.roll(4) == 0 {
        rig.wait(3000);
        let kept = rig.luce.blocks(&writer(rig).item.id);
        let mut mine = bare(&writer(rig).blocks[1..]);
        if kept.is_empty() && mine.len() == 1 && mine[0].1.is_empty() {
            // The empty line shown on an empty page.
            mine.clear();
        }
        assert_eq!(
            bare(&kept),
            mine,
            "{what}: Luce has another page than the screen"
        );
    }
}

fn run(seed: u64, say: bool) {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut rig = Rig::new(100, 36);
    // A page with a bit of everything in it already, or an empty one.
    rig.press(if seed.is_multiple_of(2) {
        "down down enter"
    } else {
        "tab n"
    });
    let id = writer(&rig).item.id.clone();
    let start = bare(&rig.luce.blocks(&id));
    for _ in 0..STEPS {
        step(&mut rig, &mut dice, say);
    }
    if rig.has("Esc Done") {
        rig.press("esc");
    }
    rig.wait(3000);
    let end = bare(&rig.luce.blocks(&id));
    let most = rig.luce.calls().len();
    let mut back = 0;
    loop {
        rig.press("ctrl-z");
        if rig.has("Nothing to undo") {
            break;
        }
        back += 1;
        check(&rig);
        assert!(back <= most, "undo never ends");
    }
    assert_eq!(bare(&rig.luce.blocks(&id)), start, "undone all the way");
    for _ in 0..back {
        rig.press("ctrl-y");
    }
    rig.wait(3000);
    assert_eq!(bare(&rig.luce.blocks(&id)), end, "and redone");
}

/// Side by side, and no more than half of what a small computer has.
const LANES: u64 = 4;
const STEPS: usize = 60;

#[test]
fn fuzz_the_writer() {
    if let Some(seed) = std::env::var("LUCE_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
    {
        return run(seed, true);
    }
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let first = number("LUCE_FROM").unwrap_or(0);
    let seeds = first + number("LUCE_SEEDS").unwrap_or(48);
    let threads: Vec<_> = (0..LANES)
        .map(|lane| {
            std::thread::spawn(move || {
                (first + lane..seeds)
                    .step_by(LANES as usize)
                    .filter(|seed| catch_unwind(AssertUnwindSafe(|| run(*seed, false))).is_err())
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let bad: Vec<u64> = threads
        .into_iter()
        .flat_map(|thread| thread.join().unwrap())
        .collect();
    assert!(
        bad.is_empty(),
        "tripped on seeds {bad:?}: LUCE_SEED=n says how"
    );
}
