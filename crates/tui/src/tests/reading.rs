//! Turning pages, finding, marking.

use crossterm::event::{MouseButton, MouseEventKind};
use luce_api::{Code, Error};
use serde_json::json;

use super::rig::Rig;
use crate::app::Screen;
use crate::reader::Reader;

fn book(width: u16, height: u16) -> Rig {
    let mut rig = Rig::new(width, height);
    rig.press("enter");
    rig
}

fn reader(rig: &Rig) -> &Reader {
    match &rig.app.screen {
        Screen::Reader(reader) => reader,
        _ => panic!("nothing is being read"),
    }
}

#[test]
fn a_page_turns_every_way_it_should() {
    let mut rig = book(100, 36);
    rig.press("home");
    let first = rig.seen();
    for (on, back) in [("right", "left"), ("space", "pgup"), ("pgdn", "left")] {
        rig.press(on);
        assert_ne!(rig.seen(), first, "{on}");
        rig.press(back);
        rig.wait(9000);
        let again = rig.seen();
        rig.press("home");
        rig.wait(9000);
        assert_eq!(rig.seen(), again, "{back}");
    }
}

#[test]
fn a_click_never_turns_the_page() {
    for (width, height) in [(100, 36), (150, 40), (60, 16)] {
        let mut rig = book(width, height);
        rig.press("home right");
        rig.wait(9000);
        let page = |rig: &Rig| match &rig.app.screen {
            Screen::Reader(reader) => (reader.chapter, reader.page),
            _ => panic!("left the book"),
        };
        let still = page(&rig);
        for x in [0, 3, width / 3, width / 2, width - 4, width - 1] {
            rig.click((x, height / 2));
            rig.press("esc");
            if !matches!(rig.app.screen, Screen::Reader(_)) {
                rig.press("enter");
            }
            rig.wait(9000);
            assert_eq!(page(&rig), still, "at {x} of {width}");
        }
    }
}

#[test]
fn a_push_of_the_wheel_is_one_page() {
    use crossterm::event::MouseEventKind;
    let mut rig = book(100, 36);
    rig.press("home");
    for _ in 0..20 {
        rig.mouse(MouseEventKind::ScrollDown, (50, 10));
    }
    let Screen::Reader(reader) = &rig.app.screen else {
        panic!()
    };
    assert_eq!(reader.page, 1);
}

#[test]
fn reading_says_its_keys_until_they_are_hidden() {
    let mut rig = book(100, 36);
    assert!(rig.has("← → Turn") && rig.has("v Highlight") && rig.has("? All keys"));
    rig.click_on("v Highlight");
    assert!(rig.has("1 2 3 4 Highlight") && rig.has("n Note"));
    rig.press("esc");
    rig.app.act(crate::keys::Act::Hints);
    rig.wait(9000);
    assert!(!rig.has("v Highlight"));
}

#[test]
fn reading_on_reaches_the_end_and_every_word() {
    let mut rig = book(100, 36);
    rig.press("home");
    let mut read = String::new();
    for _ in 0..200 {
        read.push_str(&rig.seen());
        if matches!(&rig.app.screen, Screen::Reader(reader) if reader.ended) {
            break;
        }
        rig.press("space");
    }
    assert!(rig.has("You finished"), "{}", rig.seen());
    let read: String = read.split_whitespace().collect();
    for blocks in ["alice"].map(|id| rig.luce.blocks(id)) {
        for block in blocks.iter().filter(|block| block.kind == "paragraph") {
            let first: String = block.text.split_whitespace().take(3).collect();
            assert!(read.contains(&first), "never shown: {first}");
        }
    }
}

#[test]
fn the_place_is_kept() {
    let mut rig = book(100, 36);
    rig.press("] right right");
    rig.wait(2000);
    let saved = rig.asked("place.set");
    assert_eq!(saved.last().unwrap()["chapter"], json!(1));
    let here = rig.seen();
    rig.press("esc");
    rig.press("tab enter");
    rig.wait(9000);
    let first = here
        .lines()
        .find(|line| line.trim().len() > 20 && !line.contains("Library"))
        .unwrap()
        .trim()
        .to_string();
    assert!(rig.has(&first), "{first}\n{}", rig.seen());
}

#[test]
fn a_new_width_keeps_the_place() {
    let mut rig = book(100, 36);
    rig.press("] right right");
    let before = reader(&rig).here.clone();
    for (width, height) in [(160, 50), (60, 16), (100, 36)] {
        rig.resize(width, height);
    }
    assert_eq!(reader(&rig).here, before);
}

#[test]
fn contents_go_to_a_chapter() {
    let mut rig = book(120, 36);
    rig.press("1");
    rig.click_on("A Caucus-Race");
    assert_eq!(reader(&rig).chapter, 2);
    assert!(rig.has("A Caucus-Race"));
}

#[test]
fn finding_goes_from_one_to_the_next() {
    let mut rig = book(100, 36);
    rig.press("/");
    rig.write("rabbit");
    rig.press("enter");
    let first = reader(&rig).here.clone();
    rig.press("n n n n n n");
    assert_ne!(
        (reader(&rig).chapter, reader(&rig).here.clone()),
        (0, first)
    );
    assert!(rig.has("for “rabbit”"));
}

#[test]
fn what_was_found_is_what_gets_marked() {
    let mut rig = Rig::new(100, 36);
    rig.press("ctrl-k");
    rig.write("neatly spreads");
    rig.press("enter v 1");
    assert_eq!(rig.luce.marks("alice").last().unwrap().quote, "neatly");
}

#[test]
fn words_are_marked_by_keyboard() {
    let mut rig = book(100, 36);
    rig.press("v w");
    rig.press("2");
    let marks = rig.luce.marks("alice");
    assert_eq!((marks.len(), marks[1].color.as_str()), (2, "moss"));
    assert!(!marks[1].quote.contains(' '), "a word: {}", marks[1].quote);
    rig.press("v p 4");
    assert_eq!(rig.luce.marks("alice")[2].color, "petal");
    assert!(rig.luce.marks("alice")[2].quote.len() > 40);
    rig.press("u");
    assert_eq!(rig.luce.marks("alice").len(), 2);
    rig.press("ctrl-r");
    assert_eq!(rig.luce.marks("alice").len(), 3);
}

#[test]
fn words_are_marked_by_dragging() {
    let mut rig = book(100, 36);
    let from = rig.find("pleasure of making");
    rig.drag(from, (from.0 + 17, from.1));
    assert!(rig.has("Note"), "{}", rig.seen());
    rig.press("3");
    let mark = rig.luce.marks("alice")[1].clone();
    assert_eq!(
        (mark.quote.as_str(), mark.color.as_str()),
        ("pleasure of making", "rain")
    );
    assert_eq!(rig.bg(from), rig.app.theme.mark("rain"));
    // A double click takes a word, and the tray is for clicking too.
    let word = rig.find("daisies");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        rig.mouse(kind, (word.0 + 2, word.1));
    }
    rig.click_on("Copy");
    assert!(
        rig.app
            .room
            .out
            .iter()
            .any(|out| matches!(out, crate::room::Out::Copy(words) if words == "daisies")),
        "{:?}",
        rig.app.room.out
    );
}

#[test]
fn a_note_is_written_changed_and_removed() {
    let mut rig = book(120, 36);
    rig.press("v s n");
    rig.write("So true.");
    rig.press("ctrl-s");
    if rig.luce.marks("alice").len() < 2 {
        rig.press("enter");
    }
    assert_eq!(rig.luce.marks("alice")[1].note, "So true.");
    rig.press("3");
    assert!(rig.has("So true."));
    rig.press("down x");
    assert_eq!(rig.luce.marks("alice").len(), 1);
    rig.press("u");
    assert_eq!(rig.luce.marks("alice").len(), 2);
}

#[test]
fn a_link_is_followed_from_the_keyboard() {
    let mut rig = Rig::new(100, 40);
    rig.press("down enter tab enter");
    assert!(
        matches!(rig.app.room.out.as_slice(), [crate::room::Out::Browse(url)] if url == "https://example.org/forecast"),
        "{:?}",
        rig.app.room.out
    );
}

#[test]
fn a_chapter_that_cannot_be_read_says_so() {
    let mut rig = book(100, 36);
    rig.luce.lose_chapter(
        "alice",
        2,
        Error::new(Code::Unreadable, "This chapter is damaged."),
    );
    rig.press("] ]");
    assert!(rig.has("This chapter is damaged."), "{}", rig.seen());
    rig.press("[");
    assert!(rig.has("The Pool of Tears"));
}
