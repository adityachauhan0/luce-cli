//! Pictures and files in a page: brought in, seen, changed, taken out; and what is pasted.

use serde_json::{Value, json};

use super::home;
use super::rig::Rig;
use super::writing::{page, texts};
use crate::app::Screen;
use crate::clip::Copied;
use crate::room::Out;

fn png() -> Vec<u8> {
    std::fs::read(home().join("Downloads/Lamp 2.png")).unwrap()
}

fn copied(rig: &Rig, copied: Copied) {
    *rig.clip.lock().unwrap() = copied;
}

#[test]
fn a_picture_is_picked_said_and_seen() {
    let (mut rig, id) = page();
    rig.write("T\n/pic\n");
    assert!(rig.has("Put a picture in"));
    // Downloads is where it opens, and 2 comes before 10.
    let (first, second) = (rig.find("Lamp 2.png"), rig.find("Lamp 10.png"));
    assert!(first.1 < second.1);
    assert!(!rig.has(".hidden") && !rig.has("letter.pdf"));
    rig.press("ctrl-t");
    assert!(rig.has(".hidden") && rig.has("letter.pdf"));
    rig.press("ctrl-t");
    rig.write("lamp 10");
    assert!(!rig.has("Lamp 2.png") && !rig.has("letter.pdf"));
    rig.press("enter");
    rig.write("A tall lamp");
    rig.press("enter");
    rig.write("after");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["image:A tall lamp", "paragraph:after"]);
    let picture = &rig.luce.blocks(&id)[0].props["picture"];
    assert_eq!(picture["alt"], "A tall lamp");
    assert_eq!(
        (&picture["width"], &picture["height"]),
        (&json!(32), &json!(48))
    );
    // Drawn, not only named.
    let y = rig.find("A tall lamp").1;
    let night = rig.app.theme.paper;
    assert!((0..100).any(|x| rig.bg((x, y - 2)) != night));
}

#[test]
fn the_picker_goes_about_by_mouse_and_by_path() {
    let (mut rig, id) = page();
    rig.write("T\n/file\n");
    rig.click_on("Documents");
    rig.click_on("Drafts");
    assert!(rig.has("Nothing in here."));
    rig.press("left");
    // Back up, standing on the folder just left.
    assert!(rig.has("~/Documents") && rig.has("notes.md"));
    rig.press("ctrl-t tab");
    rig.click_on("Downloads");
    assert!(rig.has(".hidden"));
    rig.click_on("letter.pdf");
    rig.click_on("Take it");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(0);
    assert_eq!(
        (block.kind.as_str(), block.text.as_str()),
        ("pdf", "letter.pdf")
    );
    assert_eq!(block.props["size"], 8);
    // A path typed goes along folder by folder.
    rig.press("ctrl-end ctrl-t");
    rig.press("esc");
    rig.write("/sound\n");
    rig.write("~/Downloads/ra");
    assert!(rig.has("rain.mp3") && !rig.has("walk.mp4"));
    rig.press("enter");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[1], "audio:rain.mp3");
}

#[test]
fn a_picture_is_replaced_moved_deleted_and_brought_back() {
    let (mut rig, id) = page();
    rig.write("T\none\n/pic\n");
    rig.press("enter");
    rig.write("Mine");
    rig.wait(3000);
    let old = rig.luce.blocks(&id)[1].props["picture"]["file"].clone();
    rig.press("ctrl-t r");
    rig.write("10");
    rig.press("enter");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(1);
    assert_ne!(block.props["picture"]["file"], old);
    assert_eq!(block.text, "Mine", "its words stay");
    rig.press("alt-up");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[..2], ["image:Mine", "paragraph:one"]);
    rig.press("ctrl-t x");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[0], "paragraph:one");
    rig.press("ctrl-z");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[0], "image:Mine");
    // By the handle beside it, too.
    let at = rig.find("Mine");
    rig.click(at);
    rig.click_on("Replace, save, move");
    rig.click_on("Delete");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[0], "paragraph:one");
}

#[test]
fn files_open_outside_and_are_saved_out() {
    let (mut rig, _) = page();
    rig.write("T\n/file\n");
    rig.write("letter");
    rig.press("enter ctrl-o");
    let Some(Out::Show(path)) = rig.app.room.out.pop() else {
        panic!("nothing was opened")
    };
    assert!(path.ends_with("letter.pdf"));
    assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.4");
    // One that might run asks first.
    rig.press("ctrl-end");
    rig.write("/file\n");
    rig.write("data");
    rig.press("enter ctrl-o");
    assert!(rig.app.room.out.is_empty());
    assert!(rig.has("Open data.bin?"));
    rig.click_on("Save a copy");
    assert!(rig.has("~/Downloads/data.bin"));
    rig.press("enter");
    assert!(
        rig.has("There already is a file by that name"),
        "{}",
        rig.seen()
    );
    let to = home().join("Documents/saved.bin");
    let _ = std::fs::remove_file(&to);
    rig.press("ctrl-t s ctrl-u");
    rig.write("~/Documents/saved.bin");
    rig.press("enter");
    assert_eq!(std::fs::read(&to).unwrap(), vec![1; 900]);
    std::fs::remove_file(&to).unwrap();
}

#[test]
fn a_dropped_file_goes_where_the_caret_is() {
    let (mut rig, id) = page();
    rig.write("T\none\ntwo");
    rig.press("up");
    let path = home().join("Downloads/Lamp 2.png");
    let other = home().join("Downloads/rain.mp3");
    rig.paste(&format!(
        "{} '{}'",
        path.display().to_string().replace(' ', "\\ "),
        other.display()
    ));
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["paragraph:one", "image:", "audio:rain.mp3", "paragraph:two"]
    );
    // A path to nothing is only words.
    rig.press("ctrl-end");
    rig.paste("/no/such/thing.png");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[3], "paragraph:two/no/such/thing.png");
}

#[test]
fn a_picture_is_pasted_from_the_clipboard() {
    let (mut rig, id) = page();
    rig.write("T\n");
    copied(
        &rig,
        Copied {
            picture: Some((png(), "png")),
            ..Default::default()
        },
    );
    rig.press("ctrl-v");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[0], "image:");
    // Some terminals paste nothing at all when a picture is copied.
    rig.press("ctrl-end");
    rig.paste("");
    rig.wait(3000);
    let blocks = rig.luce.blocks(&id);
    assert_eq!(blocks.iter().filter(|one| one.kind == "image").count(), 2);
    // Nothing stays in the temporary folder.
    let left = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .flatten()
        .filter(|one| one.path().join("Picture.png").exists())
        .count();
    assert_eq!(left, 0);
}

#[test]
fn what_is_typed_after_a_paste_comes_after_it() {
    use crate::worker::Msg;
    use crossterm::event::{Event, KeyCode, KeyEvent};
    let (mut rig, id) = page();
    rig.write("T\n");
    copied(
        &rig,
        Copied {
            text: "pasted".into(),
            ..Default::default()
        },
    );
    rig.app.handle(Msg::Input(Event::Paste("pasted".into())));
    for c in [" on", "ward"].concat().chars() {
        let key = KeyEvent::from(KeyCode::Char(c));
        rig.app.handle(Msg::Input(Event::Key(key)));
    }
    rig.settle();
    rig.wait(3000);
    assert_eq!(texts(&rig, &id), ["paragraph:pasted onward"]);
}

#[test]
fn shape_is_kept_from_the_web_from_a_sheet_and_from_luce() {
    let (mut rig, id) = page();
    rig.write("T\n");
    copied(
        &rig,
        Copied {
            html: Some("<h2>Rain</h2><p>It <b>fell</b>.</p><ul><li>one</li></ul>".into()),
            text: "Rain\nIt fell.\none".into(),
            ..Default::default()
        },
    );
    rig.paste("Rain\nIt fell.\none");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["heading:Rain", "paragraph:It fell.", "bullet:one"]
    );
    assert_eq!(rig.luce.blocks(&id)[1].props["styles"][0]["style"], "bold");
    // An older clipboard than the words says nothing about them.
    rig.press("enter enter");
    rig.paste("a\tb\n1\t2");
    rig.wait(3000);
    let table = rig.luce.blocks(&id).remove(3);
    assert_eq!(table.props["rows"], json!([["a", "b"], ["1", "2"]]));

    // Copied here, pasted here.
    rig.press("ctrl-home down home shift-down shift-end ctrl-c");
    let words = match rig.app.room.out.pop() {
        Some(Out::Copy(words)) => words,
        other => panic!("nothing was copied: {other:?}"),
    };
    copied(
        &rig,
        Copied {
            text: words.clone(),
            ..Default::default()
        },
    );
    rig.press("ctrl-end");
    rig.paste(&words);
    rig.wait(3000);
    let all = texts(&rig, &id);
    assert_eq!(
        all.iter().filter(|one| *one == "heading:Rain").count(),
        2,
        "{all:?}"
    );
}

#[test]
fn cells_pasted_into_a_table_fill_it() {
    let (mut rig, id) = page();
    rig.write("T\n| a | b |\n");
    rig.press("tab");
    rig.paste("1\t2\n3\t4");
    rig.wait(3000);
    let rows = &rig.luce.blocks(&id)[0].props["rows"];
    assert_eq!(
        *rows,
        json!([["a", "b", ""], ["", "1", "2"], ["", "3", "4"]])
    );
}

#[test]
fn an_address_pasted_is_a_link() {
    let (mut rig, id) = page();
    rig.write("T\nsee ");
    rig.paste("https://luce.app/x");
    rig.write(" now");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(0);
    assert_eq!(block.text, "see https://luce.app/x now");
    assert_eq!(
        block.props["links"],
        json!([{"start": 4, "end": 22, "url": "https://luce.app/x"}])
    );
    rig.press("ctrl-left ctrl-left ctrl-o");
    assert_eq!(
        rig.app.room.out.pop(),
        Some(Out::Browse("https://luce.app/x".into()))
    );
}

#[test]
fn books_are_added_through_the_same_picker() {
    let mut rig = Rig::new(100, 32);
    rig.press("tab a");
    assert!(rig.has("Add a book or an article"));
    rig.write("tale");
    rig.press("enter");
    let asked = rig.asked("import.file");
    assert!(asked[0]["path"].as_str().unwrap().ends_with("a tale.epub"));
    rig.press("a");
    rig.write("https://example.org/essay");
    rig.press("enter");
    assert_eq!(
        rig.asked("import.url")[0]["url"],
        "https://example.org/essay"
    );
}

#[test]
fn what_a_person_likes_is_kept() {
    let mut rig = Rig::new(100, 32);
    rig.press("tab g d");
    let (mut rig, day) = {
        let day = rig.app.theme.dark;
        rig.press("s 3");
        (rig, day)
    };
    let kept = rig.asked("settings.set").pop().unwrap();
    let terminal = &kept["changes"]["terminal"];
    assert_eq!(terminal["covers"], true);
    assert_eq!(terminal["theme"], if day { "night" } else { "day" });
    // Another Luce on the same library begins so, whatever its terminal's colours.
    let again = Rig::again(&rig, 100, 32, !day);
    assert_eq!(again.app.theme.dark, day);
    assert!(again.app.shelf.grid);
    // Nothing is written when nothing changed.
    let before = rig.asked("settings.set").len();
    rig.press("down up");
    assert_eq!(rig.asked("settings.set").len(), before);
}

#[test]
fn hints_can_be_hidden() {
    let (mut rig, _) = page();
    rig.write("T\n");
    assert!(rig.has("All keys"));
    rig.press("ctrl-k");
    rig.write("hints");
    rig.press("enter");
    rig.wait(9000);
    assert!(!rig.has("All keys"));
    let kept: Value = rig.asked("settings.set").pop().unwrap();
    assert_eq!(kept["changes"]["terminal"]["hints"], false);
    let Screen::Writer(_) = &rig.app.screen else {
        panic!("left the page")
    };
}
