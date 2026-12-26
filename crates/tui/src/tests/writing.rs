//! The page editor: nothing typed is ever lost.

use luce_api::{Code, Edit, Error};
use serde_json::json;

use super::rig::Rig;
use crate::app::Screen;

pub fn page() -> (Rig, String) {
    let mut rig = Rig::new(100, 36);
    rig.press("tab n");
    let Screen::Writer(writer) = &rig.app.screen else {
        panic!("no page opened")
    };
    let id = writer.item.id.clone();
    (rig, id)
}

pub fn texts(rig: &Rig, id: &str) -> Vec<String> {
    rig.luce
        .blocks(id)
        .iter()
        .map(|block| format!("{}:{}", block.kind, block.text))
        .collect()
}

#[test]
fn a_page_is_written_and_saves_itself() {
    let (mut rig, id) = page();
    rig.write("Rain\nIt rained.\n# Later\n- one\ntwo\n\n[] call\n\n> said\nafter");
    rig.wait(3000);
    assert_eq!(rig.luce.item(&id).unwrap().title, "Rain");
    assert_eq!(
        texts(&rig, &id),
        [
            "paragraph:It rained.",
            "heading:Later",
            "bullet:one",
            "bullet:two",
            "todo:call",
            "quote:said",
            "paragraph:after"
        ]
    );
}

#[test]
fn enter_splits_and_backspace_joins() {
    let (mut rig, id) = page();
    rig.write("T\nonetwo");
    rig.press("left left left enter");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:one", "paragraph:two"]);
    rig.press("backspace");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:onetwo"]);
    rig.write("X");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:oneXtwo"]);
}

#[test]
fn styles_by_key_and_as_typed() {
    let (mut rig, id) = page();
    rig.write("T\nso *it* is, **truly** and `x`");
    rig.wait(3000);
    let block = &rig.luce.blocks(&id)[0];
    assert_eq!(block.text, "so it is, truly and x");
    let mut names: Vec<_> = block.props["styles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["style"].as_str().unwrap().to_lowercase())
        .collect();
    names.sort();
    assert_eq!(names, ["bold", "code", "italic"]);
    rig.press("home shift-right shift-right ctrl-b");
    rig.wait(3000);
    let block = &rig.luce.blocks(&id)[0];
    assert!(
        block.props["styles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|one| one["start"] == json!(0) && one["end"] == json!(2)),
        "{:?}",
        block.props
    );
}

#[test]
fn the_menu_makes_a_block_by_key_and_by_click() {
    let (mut rig, id) = page();
    rig.write("T\n/head");
    rig.press("enter");
    rig.write("Big\n/");
    rig.click_on("Quote");
    rig.write("said");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["heading:Big", "quote:said"],
        "{}",
        rig.seen()
    );
}

#[test]
fn a_todo_is_ticked_by_click() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter");
    let at = rig.find("Write back to Mira");
    rig.click((at.0 - 2, at.1));
    rig.wait(3000);
    assert_eq!(
        rig.luce.blocks("notes")[3].props.get("checked"),
        Some(&json!(true))
    );
}

#[test]
fn a_block_moves_with_what_is_inside_it() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter");
    rig.click_on("Notebooks");
    rig.press("alt-up alt-up");
    rig.wait(3000);
    let blocks = rig.luce.blocks("notes");
    let at = blocks.iter().position(|block| block.id == "n4").unwrap();
    assert_eq!(
        (
            at,
            blocks[at + 1].id.as_str(),
            blocks[at + 1].parent.as_deref()
        ),
        (2, "n5", Some("n4")),
        "{:?}",
        texts(&rig, "notes")
    );
}

#[test]
fn undo_and_redo() {
    let (mut rig, id) = page();
    rig.write("T\nfirst");
    rig.wait(3000);
    rig.write(" second");
    rig.press("ctrl-z");
    assert_eq!(texts(&rig, &id), ["paragraph:first"]);
    assert!(rig.has("first") && !rig.has("second"));
    rig.press("ctrl-y");
    assert_eq!(texts(&rig, &id), ["paragraph:first second"]);
    assert!(rig.has("first second"));
}

#[test]
fn a_page_changed_elsewhere_keeps_both() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter end");
    rig.write(" Mine.");
    let edit: Edit = serde_json::from_value(
        json!({"do": "set", "id": "n3", "text": "Write back to Mira, at length"}),
    )
    .unwrap();
    rig.luce.write_elsewhere("notes", vec![edit]);
    rig.wait(3000);
    rig.wait(3000);
    let blocks = rig.luce.blocks("notes");
    assert_eq!(
        blocks[0].text,
        "Things to look at again when it is quiet. Mine."
    );
    assert_eq!(blocks[3].text, "Write back to Mira, at length");
    assert!(rig.has("at length") && rig.has("Mine."));
}

#[test]
fn two_terminals_write_on_one_page() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter");
    let edit: Edit =
        serde_json::from_value(json!({"do": "set", "id": "n3", "text": "Written there"})).unwrap();
    rig.luce
        .write_as(luce_api::Caller::Terminal, "notes", vec![edit]);
    rig.settle();
    assert!(rig.has("Written there"));
    // What I save myself isn't read again.
    let reads = rig.asked("text.read").len();
    rig.write("Mine. ");
    rig.wait(3000);
    assert_eq!(rig.asked("text.read").len(), reads);
}

#[test]
fn a_page_needs_no_title() {
    let (mut rig, id) = page();
    rig.press("enter");
    rig.write("only words");
    rig.press("esc");
    rig.wait(3000);
    assert_eq!(rig.luce.item(&id).unwrap().title, "");
    assert!(rig.has("Untitled"));
}

#[test]
fn a_failed_save_is_told_and_tried_again() {
    let (mut rig, id) = page();
    rig.write("T\nkept");
    rig.luce
        .break_next(Error::new(Code::Internal, "The disk is full."));
    rig.wait(1500);
    rig.wait(60_000);
    rig.wait(60_000);
    assert_eq!(texts(&rig, &id), ["paragraph:kept"]);
}

#[test]
fn leaving_saves_at_once() {
    let (mut rig, id) = page();
    rig.write("T\nquick");
    rig.press("esc");
    if !matches!(rig.app.screen, Screen::Library) {
        rig.press("esc");
    }
    assert!(matches!(rig.app.screen, Screen::Library));
    assert_eq!(texts(&rig, &id), ["paragraph:quick"]);
}

#[test]
fn pasting_keeps_paragraphs_and_marks() {
    let (mut rig, id) = page();
    rig.write("T\n");
    rig.paste("# Plan\r\n\r\nGo *slow*.\r\n- one\r\n- two");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        [
            "heading:Plan",
            "paragraph:Go slow.",
            "bullet:one",
            "bullet:two"
        ]
    );
}

#[test]
fn letters_of_many_parts_are_one_letter() {
    let (mut rig, id) = page();
    rig.write("T\n");
    // As an input method sends it: all at once, or in pieces.
    rig.paste("e\u{301}👩‍👩‍👧日本");
    let end = rig.caret().unwrap();
    rig.press("left left left left");
    let start = rig.caret().unwrap();
    assert_eq!(end.0 - start.0, 1 + 2 + 2 + 2);
    rig.press("delete delete end backspace");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:日"]);
}

#[test]
fn words_are_chosen_with_the_mouse_and_replaced() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter");
    let at = rig.find("look at again");
    rig.drag(at, (at.0 + 6, at.1));
    rig.write("see");
    rig.wait(3000);
    assert_eq!(
        rig.luce.blocks("notes")[0].text,
        "Things to see again when it is quiet."
    );
}

#[test]
fn a_table_is_written_cell_by_cell() {
    let (mut rig, id) = page();
    rig.write("T\n| Name | Age |\n");
    rig.write("Ada");
    rig.press("tab");
    rig.write("36");
    // Tab in the last cell makes a row; Shift-Tab goes back.
    rig.press("tab");
    rig.write("Bob");
    rig.press("shift-tab");
    rig.write("!");
    rig.wait(3000);
    let table = &rig.luce.blocks(&id)[0];
    assert_eq!(table.kind, "table");
    assert_eq!(
        table.props["rows"],
        serde_json::json!([["Name", "Age"], ["Ada", "36!"], ["Bob", ""]])
    );
    // Enter goes down, and out after the last row.
    rig.press("enter");
    rig.write("7");
    rig.press("enter");
    rig.write("After");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["table:Name Age\nAda 36!\nBob 7", "paragraph:After"]
    );
}

#[test]
fn styles_and_cutting_stay_in_their_cells() {
    let (mut rig, id) = page();
    rig.write("T\n| one | two |\nthree");
    rig.press("tab");
    rig.write("four");
    rig.press("ctrl-a ctrl-a ctrl-b");
    rig.wait(3000);
    let table = &rig.luce.blocks(&id)[0];
    crate::grid::check(table);
    assert_eq!(table.props["styles"].as_array().unwrap().len(), 4);
    // Everything chosen and typed over: the cells empty, the table stays.
    rig.write("x");
    rig.wait(3000);
    let table = &rig.luce.blocks(&id)[0];
    assert_eq!(
        table.props["rows"],
        serde_json::json!([["x", ""], ["", ""]])
    );
}

#[test]
fn a_cell_is_chosen_by_click() {
    let (mut rig, id) = page();
    rig.write("T\n| one | two |\n");
    rig.click_on("two");
    rig.press("end");
    rig.write("!");
    let at = rig.find("two!");
    // An empty cell, under it.
    rig.click((at.0, at.1 + 2));
    rig.write("low");
    rig.wait(3000);
    assert_eq!(
        rig.luce.blocks(&id)[0].props["rows"],
        serde_json::json!([["one", "two!"], ["", "low"]])
    );
}

#[test]
fn hints_follow_what_is_done_and_answer_clicks() {
    let (mut rig, id) = page();
    rig.write("T\nSome words");
    assert!(rig.has("Ctrl-T Change") && rig.has("Ctrl-G All keys"));
    rig.press("ctrl-a");
    assert!(rig.has("Ctrl-B Bold") && !rig.has("/ Add"));
    rig.click_on("Ctrl-B Bold");
    rig.press("right enter");
    rig.write("- one\ntwo");
    rig.click_on("Tab Go in");
    rig.wait(3000);
    let blocks = rig.luce.blocks(&id);
    assert_eq!(blocks[0].props["styles"][0]["style"], "bold");
    assert_eq!(blocks[2].parent.as_ref(), Some(&blocks[1].id));
    rig.click_on("Ctrl-G All keys");
    assert!(rig.has("Change this: turn into"));
}

#[test]
fn hints_never_wrap_nor_lose_the_last() {
    for width in 60..130 {
        let mut rig = Rig::new(width, 20);
        rig.press("tab n");
        rig.write("T\nwords");
        for keys in ["ctrl-g esc", "ctrl-a"] {
            rig.press(keys);
            let seen = rig.seen();
            let last = seen.lines().last().unwrap();
            assert!(last.trim_end().ends_with("All keys"), "{width}: {last}");
        }
    }
}

#[test]
fn one_key_and_a_letter_do_everything() {
    let (mut rig, id) = page();
    rig.write("T\nSome words");
    rig.press("ctrl-a ctrl-t i ctrl-a ctrl-t s right ctrl-t 2");
    rig.wait(3000);
    let block = &rig.luce.blocks(&id)[0];
    assert_eq!(
        (block.kind.as_str(), &block.props["level"]),
        ("heading", &json!(2))
    );
    assert_eq!(block.props["styles"].as_array().unwrap().len(), 2);
    rig.press("ctrl-t y ctrl-t x");
    rig.wait(3000);
    assert_eq!(rig.luce.blocks(&id).len(), 1);
}

#[test]
fn words_are_found_and_replaced() {
    let (mut rig, id) = page();
    rig.write("T\nRain and rain\nmore rain");
    rig.press("ctrl-f");
    rig.write("rain");
    assert!(rig.has("of 3"));
    rig.press("enter enter");
    // By click, from finding to replacing.
    rig.click_on("Replace…");
    // Ctrl-A is only the words in the box, as in any other.
    rig.press("ctrl-a");
    rig.write("sun");
    rig.press("ctrl-r esc");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["paragraph:sun and sun", "paragraph:more sun"]
    );
    rig.press("ctrl-z");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["paragraph:Rain and rain", "paragraph:more rain"]
    );
}

#[test]
fn undo_asked_for_during_a_save_takes_back_the_last_words() {
    let (mut rig, id) = page();
    rig.write("T\none");
    rig.wait(3000);
    // No settling in between: the save is on its way when more is typed and undone.
    use crossterm::event::{KeyCode, KeyModifiers};
    rig.key(KeyCode::Char('!'), KeyModifiers::NONE);
    rig.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    rig.key(KeyCode::Char('?'), KeyModifiers::NONE);
    rig.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    rig.settle();
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:one!"]);
    assert!(rig.has("one!") && !rig.has("one!?"));
}

#[test]
fn right_to_left_the_arrows_go_where_they_point() {
    let (mut rig, _) = page();
    rig.write("T\nשלום");
    let end = rig.caret().unwrap();
    rig.press("right");
    let next = rig.caret().unwrap();
    assert!(next.0 > end.0, "{end:?} {next:?}");
    rig.press("left");
    assert_eq!(rig.caret().unwrap(), end);
}

#[test]
fn words_typed_before_the_page_is_open_are_in_it() {
    let mut rig = Rig::new(100, 36);
    rig.press("tab");
    rig.write("nDid it rain\ndaily, quite so");
    let Screen::Writer(writer) = &rig.app.screen else {
        panic!("no page opened")
    };
    let id = writer.item.id.clone();
    rig.wait(3000);
    assert_eq!(rig.luce.item(&id).unwrap().title, "Did it rain");
    assert_eq!(texts(&rig, &id), ["paragraph:daily, quite so"]);
}

#[test]
fn a_page_is_read_again_when_news_was_lost() {
    let mut rig = Rig::new(100, 36);
    rig.press("down down enter end");
    let edit: Edit =
        serde_json::from_value(json!({"do": "set", "id": "n3", "text": "Written there"})).unwrap();
    rig.luce.write_elsewhere("notes", vec![edit]);
    while rig.news.try_recv().is_ok() {}
    rig.settle();
    assert!(!rig.has("Written there"));
    rig.app.handle(crate::worker::Msg::News(luce_api::News {
        what: "missed".into(),
        item: None,
        detail: serde_json::Value::Null,
        by: luce_api::Caller::Terminal,
    }));
    rig.settle();
    assert!(rig.has("Written there"));
}
