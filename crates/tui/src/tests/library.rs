//! Finding, adding, arranging, deleting.

use crossterm::event::MouseEventKind;
use luce_api::{Code, Error, ItemKind};
use serde_json::json;

use super::rig::Rig;
use crate::app::Screen;

fn library() -> Rig {
    let mut rig = Rig::new(110, 36);
    rig.press("tab");
    rig
}

#[test]
fn going_on_reading_takes_one_key() {
    let mut rig = Rig::new(100, 32);
    assert!(rig.has("Continue"));
    rig.press("enter");
    assert!(matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.id == "alice"));
    rig.press("esc");
    assert!(matches!(rig.app.screen, Screen::Library));
}

#[test]
fn typing_on_home_is_writing_a_page() {
    let mut rig = Rig::new(100, 32);
    rig.write("Rain, again?");
    let Screen::Writer(writer) = &rig.app.screen else {
        panic!("no page opened")
    };
    let id = writer.item.id.clone();
    rig.write("\nYes.");
    assert!(rig.has("Ctrl-B Bold") && rig.has("/ Add"), "{}", rig.seen());
    rig.wait(3000);
    assert_eq!(rig.luce.blocks(&id)[0].text, "Yes.");
    rig.press("esc 4");
    assert!(rig.has("Rain, again?"));
}

#[test]
fn a_page_is_started_from_anywhere() {
    for keys in [
        "ctrl-n",
        "tab ctrl-n",
        "tab n",
        "enter ctrl-n",
        "down down enter ctrl-n",
    ] {
        let mut rig = Rig::new(100, 32);
        let before = rig.app.shelf.items.len();
        rig.press(keys);
        assert!(matches!(&rig.app.screen, Screen::Writer(_)), "{keys}");
        rig.write("A new one\nand its words");
        rig.wait(3000);
        rig.press("esc");
        rig.wait(3000);
        assert_eq!(rig.app.shelf.items.len(), before + 1, "{keys}");
    }
    let mut rig = library();
    rig.click_on("+ New page");
    assert!(matches!(&rig.app.screen, Screen::Writer(_)));
}

#[test]
fn arrows_go_between_books_articles_and_writing() {
    let mut rig = library();
    let mut seen = vec![rig.app.shelf.filter];
    for key in [
        "right",
        "right",
        "right",
        "right",
        "left",
        "tab",
        "tab",
        "shift-tab",
    ] {
        rig.press(key);
        seen.push(rig.app.shelf.filter);
    }
    assert_eq!(
        seen,
        [0, 1, 2, 3, 3, 3, 3, 0, 0],
        "free books come after writing"
    );
    assert!(matches!(rig.app.screen, Screen::Free));
    rig.press("tab left");
    assert!(rig.app.shelf.on_folders);
    rig.press("right g right right");
    assert_eq!(
        (rig.app.shelf.filter, rig.app.shelf.at),
        (0, 2),
        "among covers they choose a cover"
    );
    rig.press("t left right esc esc");
    assert!(matches!(rig.app.screen, Screen::Home));
}

#[test]
fn everything_opens_by_a_click() {
    let mut rig = library();
    rig.click_on("Moby-Dick");
    let opened =
        |rig: &Rig| matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.id == "moby");
    if !opened(&rig) {
        rig.click_on("Moby-Dick");
    }
    assert!(opened(&rig));
    rig.click_on("‹ Library");
    rig.click_on("Writing");
    assert!(rig.has("Winter notes") && !rig.has("Moby-Dick"));
    rig.click_on("All");
    rig.click_on("For winter");
    assert!(rig.has("Walden") && !rig.has("Yellow"));
    rig.click_on("Everything");
    rig.click_on("Covers");
    assert!(rig.app.shelf.grid);
    rig.click_on("? All keys");
    assert!(rig.has("Bring back what you just deleted"));
    rig.click((0, 0));
    assert!(rig.app.room.sheet.is_none());
}

#[test]
fn the_wheel_moves_through_the_list() {
    let mut rig = library();
    rig.mouse(MouseEventKind::ScrollDown, (50, 10));
    rig.mouse(MouseEventKind::ScrollDown, (50, 10));
    assert_eq!(rig.app.shelf.at, 2);
    rig.mouse(MouseEventKind::ScrollUp, (50, 10));
    assert_eq!(rig.app.shelf.at, 1);
}

#[test]
fn a_dropped_file_is_added() {
    let mut rig = library();
    rig.paste("'/books/Middle March.epub' ");
    assert_eq!(
        rig.asked("import.file")[0]["path"],
        json!("/books/Middle March.epub")
    );
    assert!(rig.has("Added “Middle March”."), "{}", rig.seen());
    rig.click_on("Open");
    assert!(
        matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.title == "Middle March")
    );
}

#[test]
fn a_link_typed_is_added() {
    let mut rig = library();
    rig.press("a");
    rig.write("https://example.org/essays/rain");
    rig.press("enter");
    assert_eq!(
        rig.asked("import.url")[0]["url"],
        json!("https://example.org/essays/rain")
    );
    assert!(rig.has("Added “rain”."));
}

#[test]
fn a_damaged_file_says_so() {
    let mut rig = library();
    rig.paste("/books/broken.epub");
    assert!(rig.has("This file is damaged and can’t be read."));
}

#[test]
fn the_same_book_again_is_a_question() {
    for (keys, how) in [
        ("enter", None),
        ("right enter", Some("keep_both")),
        ("right right enter", Some("replace")),
    ] {
        let mut rig = library();
        let before = rig.app.shelf.items.len();
        rig.paste("/books/Walden.epub");
        assert!(rig.has("You already have this"));
        rig.press(keys);
        match how {
            None => assert!(
                matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.id == "walden")
            ),
            Some(how) => {
                assert_eq!(rig.asked("import.file")[1]["on_duplicate"], json!(how));
                rig.wait(500);
                assert_eq!(
                    rig.app.shelf.items.len(),
                    before + usize::from(how == "keep_both")
                );
            }
        }
    }
}

#[test]
fn deleting_can_be_taken_back() {
    let mut rig = library();
    rig.press("x");
    assert!(rig.luce.item("alice").is_none());
    assert!(!rig.has("Lewis Carroll"));
    rig.press("u");
    assert!(rig.luce.item("alice").is_some());
    rig.wait(500);
    assert!(rig.has("Lewis Carroll"));
    // Or later, from the trash.
    rig.press("x t");
    assert!(rig.has("Lewis Carroll"));
    rig.press("enter");
    assert!(rig.luce.item("alice").is_some() && rig.has("The trash is empty."));
}

#[test]
fn emptying_the_trash_asks_first() {
    let mut rig = library();
    rig.press("x t");
    rig.wait(9000);
    rig.click_on("Empty the trash");
    assert!(rig.has("Empty the trash?"));
    rig.press("enter");
    assert!(
        rig.asked("library.empty_trash").is_empty(),
        "the safe answer comes first"
    );
    rig.click_on("Empty the trash");
    rig.press("right enter");
    assert_eq!(rig.asked("library.empty_trash").len(), 1);
}

#[test]
fn folders_are_made_renamed_and_removed() {
    let mut rig = library();
    rig.press("m end enter");
    rig.write("Read again");
    rig.press("enter");
    assert_eq!(rig.luce.item("alice").unwrap().folder, "Read again");
    rig.wait(500);
    rig.press("f end enter");
    rig.press("ctrl-k");
    rig.write("Rename or move this folder");
    rig.press("enter");
    rig.write("Twice");
    rig.press("enter");
    assert_eq!(rig.luce.item("alice").unwrap().folder, "Twice");
    rig.wait(500);
    assert!(rig.has("Lewis Carroll"), "{}", rig.seen());
    // A folder with things in it isn't removed.
    rig.press("ctrl-k");
    rig.write("Delete this folder");
    rig.press("enter");
    assert!(rig.has("That folder isn’t empty."));
}

#[test]
fn details_are_changed() {
    let mut rig = library();
    rig.press("r");
    rig.write("Alice");
    rig.press("enter k");
    rig.write("wonder, tea");
    rig.press("enter w ctrl-a");
    rig.write("Dodgson");
    rig.press("enter c");
    let item = rig.luce.item("alice").unwrap();
    assert_eq!(
        (item.title.as_str(), item.author.as_deref(), item.finished),
        ("Alice", Some("Dodgson"), true)
    );
    assert_eq!(item.tags, ["wonder", "tea"]);
}

#[test]
fn searching_goes_to_the_words() {
    let mut rig = Rig::new(100, 32);
    rig.press("ctrl-k");
    rig.write("little crocodile");
    assert!(rig.has("In the text"));
    rig.press("enter");
    assert!(matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.id == "alice"));
    assert!(rig.has("crocodile"), "{}", rig.seen());
}

#[test]
fn every_action_in_the_bar_does_something_or_says_why() {
    use crate::keys::{On, TABLE};
    for on in [On::Library, On::Reader, On::Writer] {
        for entry in TABLE
            .iter()
            .filter(|entry| entry.bar && (entry.on == on || entry.on == On::Any))
        {
            let mut rig = Rig::new(100, 32);
            rig.press(match on {
                On::Library => "tab",
                On::Reader => "enter",
                _ => "down down enter ctrl-a",
            });
            rig.wait(9000);
            let (before, calls, dark) = (rig.picture(), rig.luce.calls().len(), rig.app.theme.dark);
            rig.press("ctrl-k");
            rig.write(entry.name);
            rig.press("enter");
            let did = rig.app.done
                || !rig.app.room.out.is_empty()
                || rig.picture() != before
                || rig.luce.calls().len() > calls + 1
                || rig.app.theme.dark != dark;
            // What is so already may stay so.
            let already = ["Show all", "Text"].contains(&entry.name);
            assert!(did || already, "“{}” does nothing on {on:?}", entry.name);
        }
    }
}

#[test]
fn an_export_is_saved_or_copied_and_never_overwrites() {
    let mut rig = library();
    let folder = std::env::temp_dir().join(format!("luce-tui-export-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let to = folder.join("a.md");
    rig.press("e");
    rig.click_on("~/Downloads");
    rig.press("ctrl-a");
    rig.write(to.to_str().unwrap());
    rig.press("enter");
    assert!(to.exists(), "{}", rig.seen());
    rig.press("e");
    rig.click_on("~/Downloads");
    rig.press("ctrl-a");
    rig.write(to.to_str().unwrap());
    rig.press("enter");
    assert!(rig.has("There already is a file by that name."));
    rig.click_on("Copy it instead");
    assert!(
        rig.app
            .room
            .out
            .iter()
            .any(|out| matches!(out, crate::room::Out::Copy(words) if words.contains("Rabbit")))
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn trouble_is_told_in_words() {
    let mut rig = library();
    rig.luce
        .break_next(Error::new(Code::Internal, "The disk is full."));
    rig.press("c");
    assert!(rig.has("The disk is full."));
}

#[test]
fn a_small_window_says_so_and_can_still_be_left() {
    let mut rig = Rig::new(40, 10);
    assert!(rig.has("Luce needs a little more room."));
    rig.resize(100, 32);
    assert!(rig.has("Continue"));
    rig.press("tab n");
    rig.write("Kept");
    rig.resize(3, 2);
    rig.press("ctrl-q");
    assert!(rig.app.done);
    assert!(
        rig.asked("item.set")
            .iter()
            .any(|args| args["title"] == json!("Kept")),
        "words typed are saved on the way out"
    );
}

#[test]
fn no_size_breaks_any_screen() {
    for keys in [
        "tab",
        "tab g",
        "tab i",
        "tab ?",
        "tab f",
        "enter",
        "enter 1",
        "enter 3",
        "enter v s",
        "down down enter ctrl-t",
        "ctrl-k",
        "tab e",
    ] {
        let mut rig = Rig::new(100, 32);
        rig.press(keys);
        for (width, height) in [
            (60, 16),
            (61, 40),
            (240, 17),
            (300, 90),
            (1, 1),
            (60, 15),
            (97, 23),
        ] {
            rig.resize(width, height);
        }
    }
}

#[test]
fn pages_and_books_are_told_apart() {
    let rig = library();
    assert_eq!(rig.luce.item("notes").unwrap().kind, ItemKind::Page);
    assert_eq!(
        rig.asked("library.list").len(),
        1,
        "coming to the library reads nothing again"
    );
}

#[test]
fn a_page_left_without_a_word_isnt_kept() {
    let mut rig = library();
    let before = rig.app.shelf.items.len();
    rig.press("n esc");
    rig.wait(3000);
    assert_eq!(rig.app.shelf.items.len(), before);
    // One with only a name, or one there was already, stays.
    rig.press("n");
    rig.write("A name");
    rig.press("esc");
    rig.wait(3000);
    assert_eq!(rig.app.shelf.items.len(), before + 1);
    rig.press("ctrl-n ctrl-q");
    rig.wait(500);
    assert_eq!(rig.asked("item.delete").len(), 2);
}

#[test]
fn a_free_book_is_found_added_and_opened() {
    let mut rig = Rig::new(120, 36);
    rig.press("ctrl-b");
    assert!(rig.has("Frankenstein") && rig.has("In your library"));
    rig.write("time");
    assert!(rig.has("The Time Machine") && !rig.has("Dracula"));
    rig.press("enter");
    rig.wait(200);
    assert_eq!(rig.asked("books.get")[0]["book"], "the-time-machine");
    assert!(
        matches!(&rig.app.screen, Screen::Reader(reader) if reader.item.title == "The Time Machine")
    );
    // Now it is one of yours, and Enter only opens it.
    rig.press("esc right right right right");
    assert!(matches!(rig.app.screen, Screen::Free));
    assert!(rig.has("In your library"), "what was typed is still there");
    rig.press("enter");
    assert_eq!(rig.asked("books.get").len(), 1);
}

#[test]
fn a_free_book_that_cant_come_says_so_and_can_be_asked_for_again() {
    let mut rig = Rig::new(100, 30);
    rig.press("ctrl-b");
    rig.write("lost world");
    rig.press("enter");
    rig.wait(200);
    assert!(rig.has("Is this computer online?"), "{}", rig.seen());
    assert!(!rig.has("Coming…"));
    rig.press("enter");
    rig.wait(200);
    assert_eq!(rig.asked("books.get").len(), 2);
    // Esc clears the words first, and then leaves.
    rig.press("esc");
    assert!(rig.has("Dracula"));
    rig.press("esc");
    assert!(matches!(rig.app.screen, Screen::Library));
}

#[test]
fn one_who_went_elsewhere_isnt_pulled_to_the_free_book() {
    let mut rig = Rig::new(100, 30);
    rig.press("ctrl-b");
    rig.write("time machine");
    rig.app.act(crate::keys::Act::Enter);
    rig.app.act(crate::keys::Act::Home);
    rig.wait(200);
    assert!(matches!(rig.app.screen, Screen::Home));
    assert!(rig.has("Added “The Time Machine”."));
}
