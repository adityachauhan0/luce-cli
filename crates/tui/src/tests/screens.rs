//! Every screen, by day and by night, kept as pictures in `snapshots/`.

use std::fmt::Write;

use crate::fake::Fake;

use super::rig::{Rig, both};

type Steps = fn(&mut Rig);

fn first_day(rig: &mut Rig) {
    *rig = Rig::on(Fake::empty(), 100, 32, rig.app.theme.dark);
}

/// Name, size, and how to get there.
const SCREENS: &[(&str, u16, u16, Steps)] = &[
    ("home", 100, 32, |_| {}),
    ("home_small", 60, 16, |_| {}),
    ("home_writing", 100, 32, |rig| {
        rig.write("The rain came early")
    }),
    ("library", 110, 36, |rig| rig.press("tab")),
    ("library_small", 60, 16, |rig| rig.press("tab")),
    ("library_covers", 110, 40, |rig| rig.press("tab g right")),
    ("library_folders", 80, 24, |rig| rig.press("tab f down")),
    ("library_empty", 80, 24, |rig| {
        rig.press("tab f down enter 4")
    }),
    ("free_books", 120, 40, |rig| rig.press("ctrl-b down")),
    ("free_books_small", 80, 24, |rig| {
        rig.press("ctrl-b");
        rig.write("horror")
    }),
    ("trash", 80, 24, |rig| rig.press("tab x t")),
    ("details", 100, 32, |rig| rig.press("tab i")),
    ("duplicate", 100, 32, |rig| {
        rig.press("tab");
        rig.paste("/books/Walden.epub");
    }),
    ("export", 100, 32, |rig| rig.press("tab e")),
    ("move", 100, 32, |rig| rig.press("tab m")),
    ("reader", 100, 36, |rig| {
        rig.press("enter home");
        rig.wait(9000);
    }),
    ("reader_two_pages", 150, 40, |rig| {
        rig.press("enter home right");
        rig.wait(9000);
    }),
    ("reader_small", 60, 16, |rig| {
        rig.press("enter");
        rig.wait(9000);
    }),
    ("reader_bars", 120, 36, |rig| rig.press("enter")),
    ("reader_contents", 120, 36, |rig| {
        rig.press("enter 1");
        rig.wait(9000);
    }),
    ("reader_notes", 120, 36, |rig| {
        rig.press("enter 3");
        rig.wait(9000);
    }),
    ("reader_select", 100, 36, |rig| {
        rig.press("enter v s");
        rig.wait(9000);
    }),
    ("reader_find", 100, 36, |rig| {
        rig.press("enter /");
        rig.write("rabbit");
    }),
    ("reader_found", 100, 36, |rig| {
        rig.press("enter /");
        rig.write("rabbit");
        rig.press("down enter");
    }),
    ("reader_verse", 100, 36, |rig| {
        rig.press("enter /");
        rig.write("little crocodile");
        rig.press("enter esc");
        rig.wait(9000);
    }),
    ("reader_end", 100, 36, |rig| {
        rig.press("enter ] ] ] end right")
    }),
    ("article", 100, 40, |rig| {
        rig.press("down enter");
        rig.wait(9000);
    }),
    ("article_table", 100, 40, |rig| {
        rig.press("down enter end");
        rig.wait(9000);
    }),
    ("writer", 100, 36, |rig| rig.press("down down enter")),
    ("writer_new", 80, 24, |rig| rig.press("tab n")),
    ("writer_menu", 100, 36, |rig| {
        rig.press("down down enter end enter");
        rig.write("/");
    }),
    ("writer_selected", 100, 36, |rig| {
        rig.press("down down enter ctrl-end ctrl-a")
    }),
    ("writer_turn", 100, 36, |rig| {
        rig.press("down down enter ctrl-t")
    }),
    ("writer_table", 100, 36, |rig| {
        rig.press("down down enter ctrl-end enter");
        rig.write("| What | When | How much |\nRain");
        rig.press("tab");
        rig.write("before the **morning** came");
        rig.press("tab");
        rig.write("$x^2$ ");
        rig.press("ctrl-t 3");
    }),
    ("writer_table_menu", 100, 36, |rig| {
        rig.press("down down enter ctrl-end enter");
        rig.write("| What | When |\nRain");
        rig.press("ctrl-t");
    }),
    ("writer_find", 100, 36, |rig| {
        rig.press("down down enter ctrl-f");
        rig.write("the");
    }),
    ("writer_replace", 80, 24, |rig| {
        rig.press("down down enter ctrl-r");
        rig.write("the");
        rig.press("tab");
        rig.write("some");
    }),
    ("writer_blocks", 100, 48, |rig| {
        rig.press("tab n");
        rig.write("Everything\n/contents\n");
        rig.write("# One\nWords with a note");
        rig.app.act(crate::keys::Act::Footnote);
        rig.settle();
        rig.write("The note itself.\n\n");
        rig.write("/two col\nOn the left");
        rig.press("ctrl-down");
        rig.write("On the right");
        rig.press("ctrl-t _ enter");
        rig.write("/two col\nOn the left");
        rig.press("ctrl-down");
        rig.write("On the right");
        rig.click_on("Words with");
        rig.press("end enter");
        rig.write("/tabs\nBehind the first");
        rig.click_on("Words with");
        rig.press("end enter");
        rig.write("/callout\nLook out.\n");
        rig.write("/equation\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n");
        rig.write("/bookmark\n");
        rig.write("example.org/essay\n\n");
        rig.write("/passage\n");
        rig.press("enter");
    }),
    ("writer_media", 100, 44, |rig| {
        rig.press("tab n");
        rig.write("Seen\n/picture\n");
        rig.write("lamp 2\n");
        rig.write("A lamp, lit\n");
        for one in ["walk\n", "rain\n", "letter\n", "data\n"] {
            rig.write("/file\n");
            rig.write(one);
            rig.press("enter");
        }
        rig.press("up up");
    }),
    ("picker", 110, 34, |rig| {
        rig.press("tab n enter");
        rig.write("/picture\n");
        rig.press("down down");
        rig.wait(500);
    }),
    ("picker_small", 60, 16, |rig| rig.press("tab a")),
    ("writer_marks", 100, 30, |rig| {
        rig.press("down down enter end ctrl-shift-left ctrl-t 1 ctrl-t");
    }),
    ("writer_small", 60, 16, |rig| rig.press("down down enter")),
    ("commands", 100, 32, |rig| rig.press("ctrl-k")),
    ("commands_search", 100, 32, |rig| {
        rig.press("ctrl-k");
        rig.write("note");
    }),
    ("keys", 130, 44, |rig| rig.press("enter ?")),
    ("keys_small", 60, 16, |rig| rig.press("tab ?")),
    ("too_small", 48, 12, |_| {}),
    ("first_day", 100, 32, first_day),
    ("first_day_library", 100, 32, |rig| {
        first_day(rig);
        rig.press("tab");
    }),
];

#[test]
fn every_screen_by_day_and_night() {
    let threads: Vec<_> = SCREENS
        .iter()
        .map(|(name, width, height, steps)| {
            (
                *name,
                std::thread::spawn(move || both(*width, *height, steps)),
            )
        })
        .collect();
    let mut wrong = Vec::new();
    for (name, thread) in threads {
        match thread.join() {
            Ok(picture) => {
                let same = std::panic::catch_unwind(
                    || insta::with_settings!({prepend_module_to_snapshot => false, omit_expression => true}, { insta::assert_snapshot!(name, picture) }),
                );
                if same.is_err() {
                    wrong.push(name);
                }
            }
            Err(_) => wrong.push(name),
        }
    }
    assert!(wrong.is_empty(), "changed or broken: {wrong:?}");
}

/// Writes every screen to one web page, to look at with your own eyes:
/// `LUCE_ALBUM=/tmp/album.html cargo test -p luce-tui album -- --ignored`
#[test]
#[ignore = "makes a page to look at"]
fn album() {
    let path = std::env::var("LUCE_ALBUM").expect("set LUCE_ALBUM to where the page goes");
    let only = std::env::var("LUCE_SCREENS").unwrap_or_default();
    let mut out = String::from(
        "<meta charset=utf-8><style>body{background:#777;margin:16px;font:14px sans-serif}figure{margin:0 16px 24px 0;display:inline-block}.s{position:relative;overflow:hidden}.s i{position:absolute;height:20px;font:15px/20px Menlo,monospace;font-style:normal;white-space:pre}.s b{position:absolute;width:2px;height:20px}</style>",
    );
    for (name, width, height, steps) in SCREENS
        .iter()
        .filter(|screen| only.is_empty() || only.split(',').any(|one| one == screen.0))
    {
        for dark in [false, true] {
            let mut rig = Rig::with(*width, *height, dark);
            steps(&mut rig);
            let _ = write!(out, "{}", rig.html(name));
        }
        out.push_str("<br>");
    }
    std::fs::write(path, out).unwrap();
}
