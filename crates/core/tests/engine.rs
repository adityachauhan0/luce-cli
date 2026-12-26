//! What the engine promises, checked through the same door everyone uses.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use luce_api::*;
use luce_core::connect;
use serde_json::{Value, json};
use tempfile::TempDir;

fn home() -> (TempDir, Arc<dyn Luce>) {
    let dir = tempfile::tempdir().unwrap();
    let luce = connect(dir.path(), Caller::Terminal, false).unwrap();
    (dir, luce)
}

fn do_it<T: serde::de::DeserializeOwned>(luce: &Arc<dyn Luce>, command: &str, args: Value) -> T {
    ask(luce.as_ref(), command, args).unwrap_or_else(|error| panic!("{command}: {error:?}"))
}

fn page(luce: &Arc<dyn Luce>, title: &str, markdown: &str) -> Item {
    do_it(
        luce,
        "page.create",
        json!({ "title": title, "markdown": markdown }),
    )
}

fn read(luce: &Arc<dyn Luce>, id: &str) -> Text {
    do_it(luce, "text.read", json!({ "id": id, "chapter": 0 }))
}

fn words(text: &Text) -> Vec<&str> {
    text.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

fn book(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("Loomings.md");
    std::fs::write(&path, "# Loomings\n\nCall me Ishmael. Some years ago.\n\nIt is a way I have.\n\n# The Carpet-Bag\n\nI stuffed a shirt or two.\n").unwrap();
    path
}

#[test]
fn a_page_is_written_undone_and_redone_after_closing() {
    let (dir, luce) = home();
    let item = page(&luce, "Notes", "one\n\ntwo");
    let text = read(&luce, &item.id);
    let edits = json!([
        { "do": "set", "id": text.blocks[0].id, "text": "first" },
        { "do": "insert", "after": text.blocks[0].id, "block": { "id": "", "kind": "todo", "text": "between", "props": { "checked": true } } },
        { "do": "remove", "id": text.blocks[1].id },
    ]);
    let done: Value = do_it(
        &luce,
        "page.edit",
        json!({ "id": item.id, "version": text.version, "edits": edits }),
    );
    assert_eq!(done["ids"].as_array().unwrap().len(), 1);
    assert_eq!(words(&read(&luce, &item.id)), ["first", "between"]);
    drop(luce);

    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    let _: Step = do_it(&luce, "history.undo", json!({ "id": item.id }));
    assert_eq!(words(&read(&luce, &item.id)), ["one", "two"]);
    let _: Step = do_it(&luce, "history.redo", json!({ "id": item.id }));
    assert_eq!(words(&read(&luce, &item.id)), ["first", "between"]);
    assert_eq!(read(&luce, &item.id).blocks[1].props["checked"], true);
    let error = luce
        .call("history.redo", json!({ "id": item.id }))
        .unwrap_err();
    assert_eq!(error.code, Code::NotFound);
}

#[test]
fn an_old_version_is_refused_and_changes_nothing() {
    let (_dir, luce) = home();
    let item = page(&luce, "Notes", "one");
    let text = read(&luce, &item.id);
    let edit = |to: &str| json!({ "id": item.id, "version": text.version, "edits": [{ "do": "set", "id": text.blocks[0].id, "text": to }] });
    luce.call("page.edit", edit("mine")).unwrap();
    assert_eq!(
        luce.call("page.edit", edit("theirs")).unwrap_err().code,
        Code::Conflict
    );
    // One bad edit in a list undoes the good ones before it.
    let version = read(&luce, &item.id).version;
    let half = json!([{ "do": "set", "id": text.blocks[0].id, "text": "half" }, { "do": "remove", "id": "nowhere" }]);
    assert!(
        luce.call(
            "page.edit",
            json!({ "id": item.id, "version": version, "edits": half })
        )
        .is_err()
    );
    assert_eq!(words(&read(&luce, &item.id)), ["mine"]);
}

#[test]
fn typing_is_one_step_and_blocks_keep_their_order() {
    let (_dir, luce) = home();
    let item = page(&luce, "", "start");
    let id = read(&luce, &item.id).blocks[0].id.clone();
    for text in ["starts", "starts h", "starts here"] {
        let version = read(&luce, &item.id).version;
        luce.call("page.edit", json!({ "id": item.id, "version": version, "edits": [{ "do": "set", "id": id, "text": text }] })).unwrap();
    }
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    assert_eq!(words(&read(&luce, &item.id)), ["start"]);
    // Always into the same gap, more often than halving a number allows.
    for n in 0..120 {
        let version = read(&luce, &item.id).version;
        luce.call("page.edit", json!({ "id": item.id, "version": version, "edits": [{ "do": "insert", "after": id, "block": { "id": "", "kind": "paragraph", "text": n.to_string() } }] })).unwrap();
    }
    let text = read(&luce, &item.id);
    let expected: Vec<String> = std::iter::once("start".into())
        .chain((0..120).rev().map(|n: i32| n.to_string()))
        .collect();
    assert_eq!(words(&text), expected);
}

#[test]
fn blocks_inside_blocks_move_and_go_together() {
    let (_dir, luce) = home();
    let item = page(&luce, "", "- a\n    - b\n        - c\n- d");
    let text = read(&luce, &item.id);
    assert_eq!(words(&text), ["a", "b", "c", "d"]);
    let id = |word: &str| {
        text.blocks
            .iter()
            .find(|block| block.text == word)
            .unwrap()
            .id
            .clone()
    };
    let edit = |edits: Value| {
        let version = read(&luce, &item.id).version;
        luce.call(
            "page.edit",
            json!({ "id": item.id, "version": version, "edits": edits }),
        )
    };
    edit(json!([{ "do": "move", "id": id("b"), "after": id("d") }])).unwrap();
    assert_eq!(words(&read(&luce, &item.id)), ["a", "d", "b", "c"]);
    assert!(
        edit(json!([{ "do": "move", "id": id("b"), "parent": id("c") }])).is_err(),
        "inside itself"
    );
    edit(json!([{ "do": "remove", "id": id("b") }])).unwrap();
    assert_eq!(words(&read(&luce, &item.id)), ["a", "d"]);
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    assert_eq!(words(&read(&luce, &item.id)), ["a", "d", "b", "c"]);
}

#[test]
fn a_book_comes_in_once_and_the_file_isnt_touched() {
    let (dir, luce) = home();
    let path = book(dir.path());
    let before = std::fs::read(&path).unwrap();
    let first: Value = do_it(
        &luce,
        "import.file",
        json!({ "path": path, "folder": "Sea/Whales" }),
    );
    let id = first["item"]["id"].as_str().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(first["item"]["folder"], "Sea/Whales");

    let again = luce
        .call("import.file", json!({ "path": path }))
        .unwrap_err();
    assert_eq!(
        (again.code, again.detail["existing"]["id"].as_str()),
        (Code::Duplicate, Some(id))
    );
    let open: Value = do_it(
        &luce,
        "import.file",
        json!({ "path": path, "on_duplicate": "open" }),
    );
    assert_eq!(
        (&open["already"], open["item"]["id"].as_str()),
        (&json!(true), Some(id))
    );
    let both: Value = do_it(
        &luce,
        "import.file",
        json!({ "path": path, "on_duplicate": "keep_both" }),
    );
    assert_ne!(both["item"]["id"], id);
    assert_eq!(
        do_it::<Vec<Item>>(&luce, "library.list", json!({})).len(),
        2
    );

    let outside = tempfile::tempdir().unwrap();
    let out = outside.path().join("back.md");
    luce.call(
        "item.export",
        json!({ "id": id, "format": "original", "to": out }),
    )
    .unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), before);
    assert!(
        luce.call(
            "item.export",
            json!({ "id": id, "format": "original", "to": out })
        )
        .is_err(),
        "never over a file"
    );
    // A book's words are the author's.
    let text = read(&luce, id);
    let edit = json!({ "id": id, "version": text.version, "edits": [{ "do": "remove", "id": text.blocks[0].id }] });
    assert_eq!(
        luce.call("page.edit", edit).unwrap_err().code,
        Code::BadRequest
    );
}

#[test]
fn highlights_places_and_search() {
    let (dir, luce) = home();
    let made: Value = do_it(&luce, "import.file", json!({ "path": book(dir.path()) }));
    let id = made["item"]["id"].as_str().unwrap();
    let text = read(&luce, id);
    let line = text
        .blocks
        .iter()
        .find(|block| block.text.starts_with("Call me"))
        .unwrap();
    let next = text
        .blocks
        .iter()
        .find(|block| block.text.starts_with("It is"))
        .unwrap();
    let mark: Mark = do_it(
        &luce,
        "mark.add",
        json!({ "id": id, "start": { "block": line.id, "at": 17 }, "end": { "block": next.id, "at": 5 }, "note": "zanzibar" }),
    );
    assert_eq!(mark.quote, "Some years ago.\nIt is");
    for (start, end) in [(5, 5), (9, 3), (0, 9999)] {
        let spots = json!({ "id": id, "start": { "block": line.id, "at": start }, "end": { "block": line.id, "at": end } });
        assert_eq!(
            luce.call("mark.add", spots).unwrap_err().code,
            Code::BadRequest
        );
    }
    let hits: Vec<Hit> = do_it(&luce, "search", json!({ "query": "zanz" }));
    assert_eq!((hits.len(), hits[0].what.as_str()), (1, "note"));
    let hits: Vec<Hit> = do_it(&luce, "search", json!({ "query": "ishma" }));
    assert_eq!(
        hits[0].snippet,
        "Call me \u{2}Ishmael\u{3}. Some years ago."
    );
    assert!(do_it::<Vec<Hit>>(&luce, "search", json!({ "query": "\"unclosed AND (" })).is_empty());

    let contents: Vec<Chapter> = do_it(&luce, "text.contents", json!({ "id": id }));
    let last = contents.last().unwrap().index;
    let end: Text = do_it(&luce, "text.read", json!({ "id": id, "chapter": last }));
    let block = end.blocks.last().unwrap();
    let place: Place = do_it(
        &luce,
        "place.set",
        json!({ "id": id, "chapter": last, "spot": { "block": block.id, "at": block.text.len() } }),
    );
    assert_eq!(place.progress, 1.0);
    assert_eq!(
        do_it::<Place>(&luce, "place.get", json!({ "id": id })),
        place
    );

    luce.call("mark.delete", json!({ "id": id, "mark": mark.id }))
        .unwrap();
    assert!(do_it::<Vec<Hit>>(&luce, "search", json!({ "query": "zanzibar" })).is_empty());
    luce.call("history.undo", json!({ "id": id })).unwrap();
    assert_eq!(
        do_it::<Vec<Mark>>(&luce, "mark.list", json!({}))[0].note,
        "zanzibar"
    );
}

#[test]
fn a_highlight_follows_its_words() {
    let (_dir, luce) = home();
    let item = page(&luce, "", "the white whale");
    let text = read(&luce, &item.id);
    let block = &text.blocks[0].id;
    luce.call("mark.add", json!({ "id": item.id, "start": { "block": block, "at": 4 }, "end": { "block": block, "at": 9 } })).unwrap();
    luce.call("page.edit", json!({ "id": item.id, "version": text.version, "edits": [{ "do": "set", "id": block, "text": "é, the white whale!" }] })).unwrap();
    let mark = &do_it::<Vec<Mark>>(&luce, "mark.list", json!({ "id": item.id }))[0];
    assert_eq!(
        &"é, the white whale!"[mark.start.at as usize..mark.end.at as usize],
        "white"
    );
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    assert_eq!(
        do_it::<Vec<Mark>>(&luce, "mark.list", json!({ "id": item.id }))[0]
            .start
            .at,
        4
    );
}

#[test]
fn chinese_and_japanese_are_found() {
    let (_dir, luce) = home();
    page(&luce, "吾輩は猫である", "吾輩は猫である。名前はまだ無い。");
    for query in ["猫", "名前", "まだ無い"] {
        assert!(
            !do_it::<Vec<Hit>>(&luce, "search", json!({ "query": query })).is_empty(),
            "{query}"
        );
    }
}

#[test]
fn trash_restores_to_where_it_was() {
    let (dir, luce) = home();
    let item: Item = do_it(
        &luce,
        "page.create",
        json!({ "title": "Kept", "folder": "Deep/In", "markdown": "words" }),
    );
    luce.call("item.delete", json!({ "id": item.id })).unwrap();
    assert!(!Path::new(&item.path).exists());
    assert!(do_it::<Vec<Item>>(&luce, "library.list", json!({})).is_empty());
    assert!(do_it::<Vec<Hit>>(&luce, "search", json!({ "query": "words" })).is_empty());
    // The trash survives the index being lost.
    drop(luce);
    std::fs::remove_file(dir.path().join(".index/library.db")).unwrap();
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    assert_eq!(
        do_it::<Vec<Item>>(&luce, "library.trash", json!({})).len(),
        1
    );
    let back: Item = do_it(&luce, "item.restore", json!({ "id": item.id }));
    assert_eq!(
        (back.folder.as_str(), &back.path),
        (
            "Deep/In",
            &std::fs::canonicalize(&item.path)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        )
    );
    assert_eq!(
        do_it::<Vec<Hit>>(&luce, "search", json!({ "query": "words" })).len(),
        1
    );
}

#[test]
fn the_index_comes_back_whole() {
    let (dir, luce) = home();
    luce.call(
        "import.file",
        json!({ "path": book(dir.path()), "folder": "A" }),
    )
    .unwrap();
    for n in 0..5 {
        page(&luce, &format!("Page {n}"), "same words");
    }
    let list =
        |luce: &Arc<dyn Luce>| do_it::<Vec<Item>>(luce, "library.list", json!({ "sort": "title" }));
    let find =
        |luce: &Arc<dyn Luce>| do_it::<Vec<Hit>>(luce, "search", json!({ "query": "words" })).len();
    let before = (list(&luce), find(&luce));
    drop(luce);
    std::fs::write(
        dir.path().join(".index/library.db"),
        "not a database at all",
    )
    .unwrap();
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    assert_eq!((list(&luce), find(&luce)), before);
}

#[test]
fn files_changed_outside_are_noticed() {
    let (dir, luce) = home();
    let item = page(&luce, "Mine", "words");
    drop(luce);
    std::fs::create_dir(dir.path().join("Moved")).unwrap();
    let moved = dir.path().join("Moved/Else.luce");
    std::fs::rename(&item.path, &moved).unwrap();
    std::fs::copy(&moved, dir.path().join("Copy.luce")).unwrap();
    std::fs::write(dir.path().join("Broken.luce"), "nonsense").unwrap();
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    let items: Vec<Item> = do_it(&luce, "library.list", json!({}));
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].id, items[1].id);
    assert!(
        dir.path().join("Broken.luce").exists(),
        "a damaged file is left alone"
    );
}

#[test]
fn a_file_that_runs_things_is_refused() {
    let (dir, luce) = home();
    let item = page(&luce, "Trap", "words");
    drop(luce);
    let db = rusqlite::Connection::open(&item.path).unwrap();
    db.execute_batch("CREATE TRIGGER t AFTER UPDATE ON state BEGIN DELETE FROM blocks; END;")
        .unwrap();
    drop(db);
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    assert!(do_it::<Vec<Item>>(&luce, "library.list", json!({})).is_empty());
}

#[test]
fn nothing_leads_out_of_the_library() {
    let (dir, luce) = home();
    for folder in [
        "../out",
        "a/../../b",
        ".index",
        "plugins",
        "a/.hidden",
        "Plugins/x",
    ] {
        assert_eq!(
            luce.call("page.create", json!({ "folder": folder }))
                .unwrap_err()
                .code,
            Code::BadRequest,
            "{folder}"
        );
    }
    #[cfg(unix)]
    {
        let out = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(out.path(), dir.path().join("link")).unwrap();
        assert!(
            luce.call("page.create", json!({ "folder": "link/in" }))
                .is_err()
        );
    }
    let odd = page(&luce, "../../etc: a/b?", "x");
    assert!(
        odd.path.starts_with(
            &dir.path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        )
    );
}

#[test]
fn a_file_follows_its_title_unless_you_named_it() {
    let (dir, luce) = home();
    let item = page(&luce, "Before", "x");
    let item: Item = do_it(
        &luce,
        "item.set",
        json!({ "id": item.id, "title": "After" }),
    );
    assert!(item.path.ends_with("/After.luce"), "{}", item.path);
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    assert!(dir.path().join("Before.luce").exists());
}

#[test]
fn some_callers_must_ask_first() {
    let (dir, luce) = home();
    let item = page(&luce, "Safe", "x");
    drop(luce);
    for caller in [Caller::Ai, Caller::Plugin, Caller::Script] {
        let luce = connect(dir.path(), caller, false).unwrap();
        assert_eq!(
            luce.call("item.delete", json!({ "id": item.id }))
                .unwrap_err()
                .code,
            Code::NeedsApproval
        );
        assert!(luce.call("item.get", json!({ "id": item.id })).is_ok());
    }
}

#[test]
fn bad_requests_say_why() {
    let (_dir, luce) = home();
    for (command, args) in [
        ("nope", json!({})),
        ("item.get", json!({})),
        ("item.get", json!({ "id": 3 })),
        ("info", json!({ "x": 1 })),
        ("info", json!([])),
    ] {
        assert_eq!(
            luce.call(command, args).unwrap_err().code,
            Code::BadRequest,
            "{command}"
        );
    }
}

#[test]
fn others_join_through_the_socket_and_hear_the_news() {
    let dir = tempfile::tempdir().unwrap();
    let open = connect(dir.path(), Caller::Terminal, true).unwrap();
    let news = open.listen().unwrap();
    let other = connect(dir.path(), Caller::Cli, false).unwrap();
    let far = other.listen().unwrap();
    let item = page(&other, "From afar", "words");
    for news in [&news, &far] {
        let heard = news.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            (heard.what.as_str(), heard.item.as_deref(), heard.by),
            ("item.added", Some(item.id.as_str()), Caller::Cli)
        );
    }
    assert_eq!(
        do_it::<Item>(&open, "item.get", json!({ "id": item.id })),
        item
    );
    let host: Value = do_it(&other, "info", json!({}));
    assert_eq!(host["host"], std::process::id());

    // The open one closes; the other carries on by itself.
    drop(open);
    let started = Instant::now();
    while other.call("item.get", json!({ "id": item.id })).is_err() {
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn a_change_behind_our_back_is_told_while_open() {
    let dir = tempfile::tempdir().unwrap();
    let luce = connect(dir.path(), Caller::Terminal, true).unwrap();
    let item = page(&luce, "There", "x");
    let news = luce.listen().unwrap();
    std::fs::rename(&item.path, dir.path().join("Elsewhere.luce")).unwrap();
    let heard = news.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        (heard.what.as_str(), heard.item),
        ("file.reloaded", Some(item.id.clone()))
    );
    assert!(
        do_it::<Item>(&luce, "item.get", json!({ "id": item.id }))
            .path
            .ends_with("Elsewhere.luce")
    );
}

#[test]
fn many_at_once_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    // Some find nobody home and take the lock in turn, with no one staying open.
    std::thread::scope(|scope| {
        for n in 0..8 {
            let home = dir.path();
            scope.spawn(move || {
                for m in 0..5 {
                    let luce = connect(home, Caller::Cli, false).unwrap();
                    page(&luce, &format!("{n}-{m}"), "x");
                }
            });
        }
    });
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    assert_eq!(
        do_it::<Vec<Item>>(&luce, "library.list", json!({})).len(),
        40
    );
}

#[test]
fn markdown_goes_out_as_it_came_in() {
    let (_dir, luce) = home();
    let source = "# Title\n\nSome **bold**, *thin*, ***both***, `code * x` and [a link](<https://a.b/c>).\n\n- one\n    - two\n- [x] done\n\n1. first\n2. second\n\n> said\n\n```rust\nfn a() {}\n\nx\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n---\n\n$$\nx^2\n$$\n\n2\\. not a list\n";
    let item = page(&luce, "", source);
    let out: Value = do_it(
        &luce,
        "item.export",
        json!({ "id": item.id, "format": "markdown" }),
    );
    assert_eq!(out["text"].as_str().unwrap(), source);
    let html: Value = do_it(
        &luce,
        "item.export",
        json!({ "id": item.id, "format": "html" }),
    );
    assert!(
        html["text"]
            .as_str()
            .unwrap()
            .contains("<strong>bold</strong>")
    );
}

#[test]
fn a_page_holds_pictures_and_takes_them_along() {
    let (dir, luce) = home();
    let item = page(&luce, "Pictures", "before");
    // The smallest PNG there is: one dot.
    let png: Vec<u8> = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89"[..],
        &b"\0\0\0\rIDATx\x9cc\xf8\xcf\xc0\xf0\x1f\0\x05\0\x01\xff\x89\x99=\x1d\0\0\0\0IEND\xaeB`\x82"[..],
    ].concat();
    let path = dir.path().join("dot.PNG");
    std::fs::write(&path, &png).unwrap();
    let held: Value = do_it(&luce, "page.attach", json!({ "id": item.id, "path": path }));
    assert_eq!(
        (held["kind"].as_str(), held["width"].as_u64()),
        (Some("image"), Some(1))
    );
    let text = read(&luce, &item.id);
    let block = json!({ "id": "", "kind": "image", "text": "", "props": { "picture": { "file": held["file"], "alt": "A dot" } } });
    luce.call("page.edit", json!({ "id": item.id, "version": text.version, "edits": [{ "do": "insert", "after": text.blocks[0].id, "block": block }] })).unwrap();
    std::fs::remove_file(&path).unwrap();
    let back: Value = do_it(
        &luce,
        "item.file",
        json!({ "id": item.id, "name": held["file"] }),
    );
    assert_eq!(std::fs::read(back["path"].as_str().unwrap()).unwrap(), png);
    let outside = tempfile::tempdir().unwrap();
    for format in ["markdown", "html"] {
        let out = outside.path().join(format!("out-{format}"));
        luce.call(
            "item.export",
            json!({ "id": item.id, "format": format, "to": out }),
        )
        .unwrap();
        let beside = format!("out-{format} files/{}", held["file"].as_str().unwrap());
        assert!(
            std::fs::read_to_string(&out).unwrap().contains(&beside),
            "{format}"
        );
        assert_eq!(std::fs::read(outside.path().join(beside)).unwrap(), png);
    }
}

#[test]
fn settings_are_kept_and_told() {
    let (dir, luce) = home();
    let news = luce.listen().unwrap();
    luce.call(
        "settings.set",
        json!({ "changes": { "theme": "dark", "line": 66 } }),
    )
    .unwrap();
    assert_eq!(
        news.recv_timeout(Duration::from_secs(2)).unwrap().what,
        "settings.changed"
    );
    drop(luce);
    let luce = connect(dir.path(), Caller::Cli, false).unwrap();
    // Null must reach the engine: it means "remove this one".
    let now: Value = do_it(
        &luce,
        "settings.set",
        json!({ "changes": { "line": null } }),
    );
    assert_eq!(now, json!({ "theme": "dark" }));
    std::fs::write(dir.path().join("settings.json"), "{ half").unwrap();
    assert!(
        luce.call("settings.set", json!({ "changes": { "a": 1 } }))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("settings.json")).unwrap(),
        "{ half"
    );
}

#[test]
fn an_export_never_lands_in_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("library");
    let luce = connect(&home, Caller::Plugin, true).unwrap();
    let item = page(&luce, "Page", "words");
    let to = home.join("init.lua");
    assert!(
        luce.call(
            "item.export",
            json!({ "id": item.id, "format": "text", "to": to })
        )
        .is_err()
    );
    assert!(!to.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&home).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn a_book_opens_where_its_words_begin() {
    let (dir, luce) = home();
    let story = "It was a dark night, and the lamp was low. ".repeat(20);
    let file = dir.path().join("Lamp.md");
    std::fs::write(
        &file,
        format!("# Copyright\n\nAll of it.\n\n# The Lamp\n\n{story}\n\n# The River\n\n{story}\n"),
    )
    .unwrap();
    let got: Value = do_it(&luce, "import.file", json!({ "path": file }));
    let place: Value = do_it(&luce, "place.get", json!({ "id": got["item"]["id"] }));
    assert_eq!(
        (&place["chapter"], &place["progress"]),
        (&json!(1), &json!(0.0))
    );
}

/// `cargo test -p luce-core --test engine free_book -- --ignored`
#[test]
#[ignore = "fetches a book"]
fn a_free_book_comes_once() {
    let (_dir, luce) = home();
    let found: Value = do_it(&luce, "books.search", json!({ "query": "antigone" }));
    let id = found["books"][0]["id"].clone();
    let got: Value = do_it(
        &luce,
        "books.get",
        json!({ "book": id, "folder": "Classics" }),
    );
    assert_eq!(
        (
            &got["already"],
            &got["item"]["folder"],
            &got["item"]["has_cover"]
        ),
        (&json!(false), &json!("Classics"), &json!(true))
    );
    let again: Value = do_it(&luce, "books.get", json!({ "book": id }));
    assert_eq!(
        (&again["already"], &again["item"]["id"]),
        (&json!(true), &got["item"]["id"])
    );
    let found: Value = do_it(&luce, "books.search", json!({ "query": "antigone" }));
    assert_eq!(found["books"][0]["item"], got["item"]["id"]);
    // It opens on the play, not on who published it.
    let place: Value = do_it(&luce, "place.get", json!({ "id": got["item"]["id"] }));
    assert!(place["chapter"].as_u64() >= Some(1), "{place}");
    // One that comes file by file.
    let got: Value = do_it(
        &luce,
        "books.get",
        json!({ "book": "lewis-carroll_through-the-looking-glass_john-tenniel" }),
    );
    assert_eq!(
        (&got["item"]["title"], &got["item"]["has_cover"]),
        (&json!("Through the Looking-Glass"), &json!(true))
    );
    assert!(got["item"]["words"].as_u64() > Some(25_000), "{got}");
}
