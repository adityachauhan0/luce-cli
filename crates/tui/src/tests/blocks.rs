//! Every other kind of block: made, written in, taken apart again.

use serde_json::json;

use super::writing::{page, texts};
use crate::app::Screen;
use crate::writer::KINDS;

#[test]
fn every_block_can_be_made_from_the_menu() {
    for (name, kind, ..) in KINDS {
        let (mut rig, id) = page();
        rig.write("T\nwords\n");
        rig.write(&format!("/{}", name.to_lowercase()));
        assert!(rig.has(name), "{name} isn’t in the list:\n{}", rig.seen());
        rig.press("enter");
        match kind {
            "image" | "video" | "audio" | "pdf" | "file" => {
                let file = match kind {
                    "image" => "lamp 2",
                    "video" => "walk",
                    "audio" => "rain",
                    "pdf" => "letter",
                    _ => "data",
                };
                rig.write(file);
                rig.press("enter");
            }
            "bookmark" | "embed" => rig.write("example.org/a\n"),
            "subpage" | "highlight" => rig.press("down enter"),
            _ => {}
        }
        rig.wait(3000);
        let all = texts(&rig, &id);
        assert!(
            all.iter().any(|one| one.starts_with(&format!("{kind}:"))),
            "{name}: {all:?}"
        );
        assert_eq!(all[0], "paragraph:words", "{name}");
        // And undone, back to the line it was made on.
        rig.press("ctrl-z");
        rig.wait(3000);
        let back = texts(&rig, &id);
        assert!(
            kind == "paragraph" || !back.iter().any(|one| one.starts_with(&format!("{kind}:"))),
            "{name}: {back:?}"
        );
    }
}

#[test]
fn columns_are_written_in_and_taken_apart() {
    let (mut rig, id) = page();
    rig.write("T\n/two col\nleft");
    rig.press("ctrl-down");
    rig.write("right");
    let (left, right) = (rig.find("left"), rig.find("right"));
    assert_eq!(left.1, right.1, "beside each other");
    assert!(left.0 < right.0);
    // Clicked into, and one more beside.
    rig.click(left);
    rig.press("end");
    rig.write("er");
    rig.press("ctrl-t +");
    rig.write("middle");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id)
            .iter()
            .filter(|one| one.starts_with("paragraph") && one.len() > 10)
            .cloned()
            .collect::<Vec<_>>(),
        ["paragraph:lefter", "paragraph:middle", "paragraph:right"]
    );
    rig.press("ctrl-t _");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id)[..3],
        ["paragraph:lefter", "paragraph:middle", "paragraph:right"]
    );
}

#[test]
fn tabs_show_one_at_a_time() {
    let (mut rig, _) = page();
    rig.write("T\n/tabs\ninside one");
    assert!(rig.has("Tab 1") && rig.has("Tab 2"));
    rig.click_on("Tab 2");
    assert!(!rig.has("inside one"));
    rig.press("enter");
    rig.write("inside two");
    assert!(rig.has("inside two"));
    rig.click_on("Tab 1");
    assert!(rig.has("inside one") && !rig.has("inside two"));
}

#[test]
fn a_synced_block_is_the_same_everywhere() {
    let (mut rig, id) = page();
    rig.write("T\n/synced\nsame");
    rig.wait(3000);
    // The whole of it, copied below.
    rig.app.act(crate::keys::Act::Duplicate);
    rig.settle();
    rig.wait(3000);
    let Screen::Writer(writer) = &rig.app.screen else {
        panic!()
    };
    let _ = writer;
    let all = texts(&rig, &id);
    assert!(
        all.iter().filter(|one| *one == "paragraph:same").count() >= 2,
        "{all:?}"
    );
}

#[test]
fn footnotes_number_themselves_and_lead_both_ways() {
    let (mut rig, id) = page();
    rig.write("T\nfirst words\nlast");
    rig.press("ctrl-k");
    rig.write("footnote");
    rig.press("enter");
    rig.write("about last");
    rig.press("enter");
    // Back at the number, then up to the line before for another.
    rig.write("!");
    rig.press("up end ctrl-k");
    rig.write("footnote");
    rig.press("enter");
    rig.write("about first");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        [
            "paragraph:first words1",
            "paragraph:last2!",
            "footnote:about first",
            "footnote:about last"
        ]
    );
    let blocks = rig.luce.blocks(&id);
    assert_eq!(blocks[1].props["links"][0]["block"], json!(blocks[3].id));
    assert_eq!(blocks[3].props["label"], "2");
    // Backspace takes the number whole, and the other counts again.
    rig.press("ctrl-o backspace");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id)[..2],
        ["paragraph:first words", "paragraph:last1!"]
    );
}

#[test]
fn pages_are_linked_in_a_line() {
    let (mut rig, id) = page();
    rig.write("T\nas in [[");
    assert!(rig.has("Link to"));
    rig.write("alice");
    rig.press("enter");
    rig.write(" I think");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(0);
    assert_eq!(block.text, "as in Alice’s Adventures in Wonderland I think");
    let url = block.props["links"][0]["url"].as_str().unwrap();
    assert!(url.starts_with("luce:"));
    // And followed.
    rig.click_on("Adventures");
    rig.press("ctrl-o");
    assert!(matches!(&rig.app.screen, Screen::Reader(_)));
}

#[test]
fn a_new_page_goes_inside_this_one() {
    let (mut rig, id) = page();
    rig.write("T\n/page\n");
    rig.press("enter");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[0], "subpage:Untitled");
    let inside = rig.luce.blocks(&id)[0].props["item"]
        .as_str()
        .unwrap()
        .to_string();
    rig.press("ctrl-o");
    let Screen::Writer(writer) = &rig.app.screen else {
        panic!("no page opened")
    };
    assert_eq!(writer.item.id, inside);
}

#[test]
fn a_passage_leads_back_to_its_book() {
    let (mut rig, id) = page();
    rig.write("T\n/passage\n");
    rig.press("enter");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(0);
    assert_eq!(block.kind, "highlight");
    assert!(!block.text.is_empty() && block.props.contains_key("mark"));
    rig.press("ctrl-o");
    let Screen::Reader(reader) = &rig.app.screen else {
        panic!("the book didn’t open")
    };
    assert_eq!(json!(reader.item.id), block.props["item"]);
}

#[test]
fn own_words_are_highlighted_and_noted() {
    let (mut rig, id) = page();
    rig.write("T\nsome fine words");
    rig.press("ctrl-shift-left ctrl-t 1");
    rig.wait(3000);
    let marks = rig.asked("mark.add");
    assert_eq!(
        (&marks[0]["start"]["at"], &marks[0]["end"]["at"]),
        (&json!(10), &json!(15))
    );
    let lamp = rig.app.theme.mark("lamp");
    let at = rig.find("words");
    assert_eq!(rig.bg(at), lamp);
    // Words typed before it push it along.
    rig.press("home");
    rig.write("Oh, ");
    let at = rig.find("words");
    assert_eq!(rig.bg(at), lamp);
    rig.wait(3000);
    rig.click_on("words");
    rig.press("ctrl-t o");
    rig.write("why");
    rig.press("enter");
    assert_eq!(rig.asked("mark.set")[0]["note"], "why");
    rig.press("ctrl-t 0");
    rig.wait(100);
    let at = rig.find("words");
    assert_ne!(rig.bg(at), lamp);
    let _ = id;
}

#[test]
fn mathematics_shows_as_it_is_read() {
    let (mut rig, id) = page();
    rig.write("T\nso $x^2$ and\n/equation\n\\frac{a}{b}");
    assert!(rig.has("so x² and"));
    assert!(rig.has("\\frac{a}{b}"), "written as LaTeX");
    rig.press("enter");
    rig.write("on");
    assert!(!rig.has("\\frac"), "read as a fraction");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[1], "equation:\\frac{a}{b}");
}

#[test]
fn chosen_blocks_go_together() {
    let (mut rig, id) = page();
    rig.write("T\none\ntwo\nthree\nfour");
    rig.press("up shift-up alt-up");
    rig.wait(3000);
    let words = |rig: &crate::tests::rig::Rig| texts(rig, &id).join(" ").replace("paragraph:", "");
    assert_eq!(words(&rig), "two three one four");
    rig.press("alt-down");
    rig.wait(3000);
    rig.press("alt-down");
    rig.wait(3000);
    assert_eq!(words(&rig), "one four two three");
    rig.press("ctrl-z");
    assert_eq!(words(&rig), "one two three four");

    rig.click_on("two");
    rig.press("shift-down tab");
    rig.wait(3000);
    let under = |rig: &crate::tests::rig::Rig| -> Vec<bool> {
        let blocks = rig.luce.blocks(&id);
        blocks.iter().map(|block| block.parent.is_some()).collect()
    };
    assert_eq!(under(&rig), [false, true, true, false]);
    rig.press("shift-tab");
    rig.wait(3000);
    assert_eq!(under(&rig), [false; 4]);
    assert_eq!(words(&rig), "one two three four");
    rig.press("ctrl-d");
    rig.wait(3000);
    assert_eq!(words(&rig), "one two three two three four");
}

#[test]
fn a_page_is_made_by_the_name_typed_for_it() {
    let (mut rig, id) = page();
    rig.write("T\n/page\n");
    rig.write("Frogs of spring");
    assert!(rig.has("New page “Frogs of spring”"));
    rig.press("enter");
    rig.wait(3000);
    let block = rig.luce.blocks(&id).remove(0);
    assert_eq!(
        (block.kind.as_str(), block.text.as_str()),
        ("subpage", "Frogs of spring")
    );
    let made = block.props["item"].as_str().unwrap();
    assert_eq!(rig.luce.item(made).unwrap().title, "Frogs of spring");
}

#[test]
fn a_page_made_in_a_line_is_linked_in_it_and_known_at_once() {
    let (mut rig, id) = page();
    rig.write("T\nsee [[");
    rig.write("Frogs");
    rig.press("enter");
    rig.write(" and [[");
    rig.write("frog");
    rig.press("enter");
    rig.write(" again");
    rig.wait(3000);
    let blocks = rig.luce.blocks(&id);
    assert_eq!(blocks[0].text, "see Frogs and Frogs again");
    let links = blocks[0].props["links"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0]["url"], links[1]["url"]);
}

#[test]
fn the_end_of_a_page_is_before_its_notes() {
    let (mut rig, id) = page();
    rig.write("T\nwords");
    rig.app.act(crate::keys::Act::Footnote);
    rig.write("said");
    rig.press("ctrl-home ctrl-end enter");
    rig.write("more");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["paragraph:words1", "paragraph:more", "footnote:said"]
    );
    rig.press("ctrl-end");
    rig.write("!");
    rig.wait(3000);
    assert_eq!(texts(&rig, &id)[2], "footnote:said!");
}

#[test]
fn a_link_to_a_page_takes_the_place_of_what_is_chosen() {
    let (mut rig, id) = page();
    rig.write("T\none\ntwo\nthree");
    rig.press("ctrl-a ctrl-a");
    rig.app.act(crate::keys::Act::PickPage);
    rig.write("alice\n");
    rig.wait(3000);
    assert_eq!(
        texts(&rig, &id),
        ["paragraph:Alice’s Adventures in Wonderland"]
    );
}
