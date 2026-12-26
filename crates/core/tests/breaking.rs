//! Ways Luce was broken on purpose, each once a real fault. Kept so they stay mended.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use luce_api::*;
use luce_core::{connect, connect_within};
use serde_json::{Value, json};
use tempfile::TempDir;

fn home() -> (TempDir, Arc<dyn Luce>) {
    let dir = tempfile::tempdir().unwrap();
    let luce = open(dir.path());
    (dir, luce)
}

fn open(home: &Path) -> Arc<dyn Luce> {
    connect(home, Caller::Terminal, false).unwrap()
}

fn get<T: serde::de::DeserializeOwned>(luce: &Arc<dyn Luce>, command: &str, args: Value) -> T {
    ask(luce.as_ref(), command, args).unwrap_or_else(|error| panic!("{command}: {error:?}"))
}

fn page(luce: &Arc<dyn Luce>, title: &str, markdown: &str) -> Item {
    get(
        luce,
        "page.create",
        json!({ "title": title, "markdown": markdown }),
    )
}

fn read(luce: &Arc<dyn Luce>, id: &str) -> Text {
    get(luce, "text.read", json!({ "id": id, "chapter": 0 }))
}

fn words(text: &Text) -> Vec<&str> {
    text.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

fn edit(luce: &Arc<dyn Luce>, id: &str, edits: Value) -> Result<Value> {
    let version = read(luce, id).version;
    luce.call(
        "page.edit",
        json!({ "id": id, "version": version, "edits": edits }),
    )
}

fn items(luce: &Arc<dyn Luce>) -> Vec<Item> {
    get(luce, "library.list", json!({ "sort": "title" }))
}

/// Something that must end, and soon: a hang fails instead of holding every test up.
fn soon<T: Send + 'static>(what: &str, within: u64, run: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || send.send(run()).ok());
    done.recv_timeout(Duration::from_secs(within))
        .unwrap_or_else(|_| panic!("{what} never ended"))
}

fn sql(path: impl AsRef<Path>, run: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(run)
        .unwrap();
}

fn mark(luce: &Arc<dyn Luce>, id: &str, block: &str, start: usize, end: usize) -> Mark {
    get(
        luce,
        "mark.add",
        json!({ "id": id, "start": { "block": block, "at": start }, "end": { "block": block, "at": end } }),
    )
}

fn marked(luce: &Arc<dyn Luce>, id: &str) -> String {
    let mark = get::<Vec<Mark>>(luce, "mark.list", json!({ "id": id })).remove(0);
    let text = read(luce, id);
    let block = text
        .blocks
        .iter()
        .find(|block| block.id == mark.start.block)
        .unwrap();
    block.text[mark.start.at as usize..mark.end.at as usize].to_string()
}

// Files

#[test]
fn an_id_from_a_strangers_file_never_becomes_a_path() {
    let (dir, luce) = home();
    let item = page(&luce, "Trap", "words");
    drop(luce);
    sql(
        &item.path,
        r#"UPDATE state SET value=json_set(value,'$.id','../../plugins/evil') WHERE id='birth'"#,
    );
    let luce = open(dir.path());
    for item in items(&luce) {
        luce.call("item.delete", json!({ "id": item.id })).ok();
    }
    assert!(
        !dir.path().join("plugins").exists()
            && !dir.path().parent().unwrap().join("plugins").exists()
    );
    assert!(items(&luce).is_empty(), "refused as damaged");
    assert!(Path::new(&item.path).exists(), "and left where it is");
}

#[test]
fn blocks_that_hold_each_other_dont_hang_luce() {
    let (dir, luce) = home();
    let item = page(&luce, "Knot", "a\n\nb\n\nc");
    let ids: Vec<String> = read(&luce, &item.id)
        .blocks
        .into_iter()
        .map(|block| block.id)
        .collect();
    drop(luce);
    sql(
        &item.path,
        &format!(
            "UPDATE blocks SET parent='{1}' WHERE id='{0}'; UPDATE blocks SET parent='{0}' WHERE id='{1}';",
            ids[0], ids[1]
        ),
    );
    let luce = open(dir.path());
    assert_eq!(read(&luce, &item.id).blocks.len(), 3);
    let (door, id) = (luce.clone(), item.id.clone());
    soon("moving into a knot", 5, move || {
        edit(
            &door,
            &id,
            json!([{ "do": "move", "id": ids[2], "parent": ids[0] }]),
        )
    })
    .ok();
    assert_eq!(read(&luce, &item.id).blocks.len(), 3);
}

#[test]
fn numbers_in_a_strangers_file_cant_stop_luce_from_opening() {
    let (dir, luce) = home();
    let path = dir.path().join("Book.md");
    std::fs::write(&path, "# One\n\nwords\n\n# Two\n\nwords\n").unwrap();
    let made: Value = get(&luce, "import.file", json!({ "path": path }));
    page(&luce, "Fine", "words");
    drop(luce);
    sql(
        made["item"]["path"].as_str().unwrap(),
        "UPDATE chapters SET words=9223372036854775807; INSERT INTO chapters VALUES(90,'x',0,NULL,9223372036854775807)",
    );
    let luce = open(dir.path());
    assert!(items(&luce).iter().any(|item| item.title == "Fine"));
}

#[test]
fn the_trash_never_writes_one_item_over_another() {
    let (dir, luce) = home();
    let item = page(&luce, "Twice", "the first");
    luce.call("item.delete", json!({ "id": item.id })).unwrap();
    drop(luce);
    // Brought back by hand from a backup, with the index lost: two files, one id.
    let home = dir.path();
    std::fs::copy(
        home.join(format!(".trash/{}.luce", item.id)),
        home.join("Back.luce"),
    )
    .unwrap();
    std::fs::remove_file(home.join(".index/library.db")).unwrap();
    let luce = open(home);
    for item in items(&luce) {
        luce.call("item.delete", json!({ "id": item.id })).unwrap();
    }
    assert_eq!(get::<Vec<Item>>(&luce, "library.trash", json!({})).len(), 2);
    assert_eq!(std::fs::read_dir(home.join(".trash")).unwrap().count(), 2);
}

#[test]
fn a_dead_files_journal_doesnt_damage_a_new_one() {
    let (dir, luce) = home();
    let long: String = (0..400)
        .map(|n| format!("{n} {}\n\n", "words ".repeat(100)))
        .collect();
    let item = page(&luce, "Same", &long);
    drop(luce);
    // Luce is killed halfway through a save, and the half-saved file then thrown away in Finder.
    let journal = PathBuf::from(format!("{}-journal", item.path));
    {
        let db = rusqlite::Connection::open(&item.path).unwrap();
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA cache_size=2; BEGIN; PRAGMA user_version=1; UPDATE state SET value=value||' '; UPDATE meta SET value=value||' '; UPDATE blocks SET text=text||'more', pos=pos+0.5;").unwrap();
        let mut kept = std::fs::read(&journal).unwrap();
        // What SQLite writes last, just before it touches the file itself: the mark that this
        // journal counts, and how many pages it holds.
        let pages = (kept.len() - 512) / (4096 + 8);
        assert!(pages > 2);
        kept[..8].copy_from_slice(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
        kept[8..12].copy_from_slice(&(pages as u32).to_be_bytes());
        std::fs::write(dir.path().join("kept"), kept).unwrap();
    }
    std::fs::remove_file(&item.path).unwrap();
    std::fs::rename(dir.path().join("kept"), &journal).unwrap();
    let luce = open(dir.path());
    let new = page(&luce, "Same", "only this");
    assert_eq!(words(&read(&luce, &new.id)), ["only this"]);
    assert!(
        luce_core::file::LuceFile::open(Path::new(&new.path))
            .unwrap()
            .check()
            .unwrap(),
        "the old file's pages got in"
    );
}

#[test]
fn two_files_that_swap_names_stay_themselves() {
    let (dir, luce) = home();
    let (a, b) = (page(&luce, "A", "in a"), page(&luce, "B", "in b"));
    drop(luce);
    let aside = dir.path().join("aside");
    std::fs::rename(&a.path, &aside).unwrap();
    std::fs::rename(&b.path, &a.path).unwrap();
    std::fs::rename(&aside, &b.path).unwrap();
    let luce = open(dir.path());
    assert_eq!(words(&read(&luce, &a.id)), ["in a"]);
    assert_eq!(words(&read(&luce, &b.id)), ["in b"]);
}

#[test]
fn a_file_swapped_or_moved_while_open_is_never_mistaken() {
    let (dir, luce) = home();
    let (a, b) = (page(&luce, "A", "in a"), page(&luce, "B", "in b"));
    // Before Luce has had time to notice.
    let aside = dir.path().join("aside");
    std::fs::rename(&a.path, &aside).unwrap();
    std::fs::rename(&b.path, &a.path).unwrap();
    std::fs::rename(&aside, &b.path).unwrap();
    assert_eq!(words(&read(&luce, &a.id)), ["in a"]);
    luce.call("item.set", json!({ "id": b.id, "finished": true }))
        .unwrap();
    assert!(!get::<Item>(&luce, "item.get", json!({ "id": a.id })).finished);
    std::fs::create_dir(dir.path().join("In")).unwrap();
    std::fs::rename(&b.path, dir.path().join("In/Else.luce")).unwrap();
    assert_eq!(words(&read(&luce, &a.id)), ["in a"]);
}

#[test]
fn another_copys_version_isnt_taken_for_ours() {
    let (dir, luce) = home();
    let item = page(&luce, "Synced", "one");
    drop(luce);
    // The same page on two computers, each changed once.
    let copy = dir.path().join("theirs");
    std::fs::copy(&item.path, &copy).unwrap();
    let luce = open(dir.path());
    let id = read(&luce, &item.id).blocks[0].id.clone();
    edit(
        &luce,
        &item.id,
        json!([{ "do": "set", "id": id, "text": "mine" }]),
    )
    .unwrap();
    let mine = read(&luce, &item.id).version;
    std::fs::rename(&item.path, dir.path().join("mine")).unwrap();
    std::fs::rename(&copy, &item.path).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    edit(
        &luce,
        &item.id,
        json!([{ "do": "set", "id": id, "text": "theirs" }]),
    )
    .unwrap();
    let late = json!({ "id": item.id, "version": mine, "edits": [{ "do": "set", "id": id, "text": "mine again" }] });
    assert_eq!(
        luce.call("page.edit", late).unwrap_err().code,
        Code::Conflict
    );
    assert_eq!(words(&read(&luce, &item.id)), ["theirs"]);
}

#[test]
fn changing_only_the_case_of_a_title_keeps_the_name() {
    let (_dir, luce) = home();
    let item = page(&luce, "notes", "x");
    let item: Item = get(
        &luce,
        "item.set",
        json!({ "id": item.id, "title": "Notes" }),
    );
    assert!(item.path.ends_with("/Notes.luce"), "{}", item.path);
}

// Writing

#[test]
fn a_highlight_doesnt_jump_to_the_same_word_elsewhere() {
    let (_dir, luce) = home();
    for (text, new, expected) in [
        ("the cat and the cat", "the caat and the cat", "caat"),
        ("the cat and the cat", "the big cat and the cat", "cat"),
        ("a cat sat", "XX cat YY", "cat"),
        ("cat", "a cat", "cat"),
        ("cat", "cats", "cat"),
        ("été cat é", "été  cat é", "cat"),
    ] {
        let item = page(&luce, "", text);
        let block = read(&luce, &item.id).blocks[0].id.clone();
        let at = text.find("cat").unwrap();
        mark(&luce, &item.id, &block, at, at + 3);
        edit(
            &luce,
            &item.id,
            json!([{ "do": "set", "id": block, "text": new }]),
        )
        .unwrap();
        let mark = get::<Vec<Mark>>(&luce, "mark.list", json!({ "id": item.id })).remove(0);
        assert_eq!(marked(&luce, &item.id), expected, "{text} -> {new}");
        assert!(
            mark.start.at as usize <= new.find("cat").unwrap_or(4),
            "{text} -> {new}: {mark:?}"
        );
    }
}

#[test]
fn typing_after_an_undo_is_a_step_of_its_own() {
    let (_dir, luce) = home();
    let item = page(&luce, "Old", "a");
    let id = read(&luce, &item.id).blocks[0].id.clone();
    let typed = |text: &str| {
        edit(
            &luce,
            &item.id,
            json!([{ "do": "set", "id": id, "text": text }]),
        )
        .unwrap()
    };
    typed("ab");
    luce.call("item.set", json!({ "id": item.id, "title": "New" }))
        .unwrap();
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    typed("abc");
    luce.call("history.undo", json!({ "id": item.id })).unwrap();
    assert_eq!(words(&read(&luce, &item.id)), ["ab"]);
}

#[test]
fn writing_in_a_huge_page_is_quick() {
    let (_dir, luce) = home();
    let long: String = (0..10_000)
        .map(|n| format!("Paragraph {n} says something short.\n\n"))
        .collect();
    let item = page(&luce, "Huge", &long);
    let text = read(&luce, &item.id);
    let mut version = text.version;
    let id = &text.blocks[5000].id;
    let mut call = |edits: Value| {
        let done: Value = get(
            &luce,
            "page.edit",
            json!({ "id": item.id, "version": version, "edits": edits }),
        );
        version = done["version"].as_i64().unwrap();
        done["ids"].clone()
    };
    let started = Instant::now();
    for n in 0..20 {
        call(json!([{ "do": "set", "id": id, "text": format!("typing {n}") }]));
    }
    let typing = started.elapsed() / 20;
    // Return, again and again, in the middle.
    let started = Instant::now();
    let mut after = json!(id);
    for n in 0..60 {
        after = call(json!([{ "do": "insert", "after": after, "block": { "id": "", "kind": "paragraph", "text": format!("line {n}") } }]))[0].clone();
    }
    let lines = started.elapsed() / 60;
    // And a book pasted in.
    let started = Instant::now();
    let pasted: Vec<Value> = (0..3000).map(|n| json!({ "do": "insert", "after": if n == 0 { after.clone() } else { json!(format!("p{}", n - 1)) }, "block": { "id": format!("p{n}"), "kind": "paragraph", "text": "pasted" } })).collect();
    call(json!(pasted));
    let paste = started.elapsed();
    eprintln!("a letter {typing:?}, a line {lines:?}, 3000 blocks pasted {paste:?}");
    let all = read(&luce, &item.id);
    assert_eq!(all.blocks.len(), 13_060);
    let at = all
        .blocks
        .iter()
        .position(|block| block.text == "line 0")
        .unwrap();
    assert_eq!(
        (
            at,
            all.blocks[at + 59].text.as_str(),
            all.blocks[at + 60].id.as_str()
        ),
        (5001, "line 59", "p0")
    );
    assert_eq!(
        all.blocks[at + 3060].text,
        "Paragraph 5001 says something short."
    );
    assert_eq!(
        get::<Vec<Hit>>(&luce, "search", json!({ "query": "typing 19" })).len(),
        1
    );
    assert!(get::<Vec<Hit>>(&luce, "search", json!({ "query": "typing 18" })).is_empty());
    // Generous: this is a test build on a busy machine.
    assert!(
        typing < Duration::from_millis(100)
            && lines < Duration::from_millis(100)
            && paste < Duration::from_secs(10)
    );
}

#[test]
fn odd_searches_answer() {
    let (_dir, luce) = home();
    page(&luce, "", "the sea - and the land, 名前はまだ無い");
    for (query, found) in [
        ("sea\0land", None),
        ("\0", None),
        ("-", None),
        ("sea - land", Some(1)),
        ("\"", None),
        ("sea*", Some(1)),
        ("名前 はま", Some(1)),
        ("NEAR(sea", None),
        ("text:sea", None),
    ] {
        let hits = luce
            .call("search", json!({ "query": query }))
            .unwrap_or_else(|error| panic!("{query:?}: {error:?}"));
        if let Some(found) = found {
            assert_eq!(hits.as_array().unwrap().len(), found, "{query:?}");
        }
    }
}

// The door

#[cfg(unix)]
#[test]
fn a_luce_that_is_frozen_is_said_to_be_busy() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().canonicalize().unwrap().join(".index");
    std::fs::create_dir(&inside).unwrap();
    let lock = std::fs::File::create(inside.join("lock")).unwrap();
    lock.lock().unwrap();
    let _frozen = std::os::unix::net::UnixListener::bind(inside.join("luce.sock")).unwrap();
    std::fs::write(
        inside.join("door"),
        inside.join("luce.sock").to_str().unwrap(),
    )
    .unwrap();
    let home = dir.path().to_path_buf();
    let error = soon("asking a frozen Luce", 8, move || {
        connect_within(&home, Caller::Cli, false, Duration::from_secs(1)).err()
    });
    assert_eq!(error.unwrap().code, Code::Busy);
}

#[test]
fn listening_goes_on_when_the_open_luce_closes() {
    let dir = tempfile::tempdir().unwrap();
    let first = connect(dir.path(), Caller::Terminal, true).unwrap();
    let second = connect(dir.path(), Caller::App, true).unwrap();
    let news = second.listen().unwrap();
    drop(first);
    assert!(news.recv_timeout(Duration::from_secs(5)).is_err());
    // As the terminal app does it: ask again, without calling anything in between.
    let news = second.listen().unwrap();
    page(&second, "Mine now", "x");
    assert_eq!(
        news.recv_timeout(Duration::from_secs(5)).unwrap().what,
        "item.added"
    );
}

#[test]
fn a_long_command_doesnt_hold_up_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let _open = connect(dir.path(), Caller::Terminal, true).unwrap();
    let far = connect(dir.path(), Caller::Cli, false).unwrap();
    let path = dir.path().join("Long.txt");
    std::fs::write(
        &path,
        "It was a long book, and nobody had read it.\n\n".repeat(60_000),
    )
    .unwrap();
    let news = far.listen().unwrap();
    std::thread::scope(|scope| {
        let long = scope.spawn(|| far.call("import.file", json!({ "path": path })));
        assert_eq!(
            news.recv_timeout(Duration::from_secs(5)).unwrap().what,
            "import.progress"
        );
        far.call("commands", Value::Null).unwrap();
        assert!(!long.is_finished(), "asked while the book was being read");
        long.join().unwrap().unwrap();
    });
}

#[test]
fn a_listener_who_never_listens_is_let_go() {
    let (_dir, luce) = home();
    let deaf = luce.listen().unwrap();
    for _ in 0..3000 {
        luce.call("folder.create", json!({ "path": "same" }))
            .unwrap();
    }
    assert!(
        deaf.try_iter().count() < 3000,
        "news for the deaf is kept for ever"
    );
}

#[cfg(unix)]
#[test]
fn a_crowd_with_rude_visitors_is_served() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    let dir = tempfile::tempdir().unwrap();
    let host = connect(dir.path(), Caller::Terminal, true).unwrap();
    let long = page(&host, "Long", &"many words in a row\n\n".repeat(3000));
    let door = std::fs::read_to_string(dir.path().join(".index/door")).unwrap();
    // Some ask for a lot and never read it, some talk nonsense, some leave halfway through a word.
    let rude: Vec<UnixStream> = (0..30)
        .map(|n| {
            let mut line = UnixStream::connect(&door).unwrap();
            line.write_all(b"{\"hello\":1,\"caller\":\"cli\"}\n")
                .unwrap();
            match n % 4 {
                0 => (0..20).for_each(|_| {
                    line.write_all(
                        format!(
                            "{{\"id\":1,\"command\":\"text.read\",\"args\":{{\"id\":\"{}\"}}}}\n",
                            long.id
                        )
                        .as_bytes(),
                    )
                    .unwrap()
                }),
                1 => line.write_all(b"{\"listen\":true}\n").unwrap(),
                2 => line.write_all(b"nonsense\n\xff\xfe\n{}\n[[[[").unwrap(),
                _ => line.write_all(b"{\"id\":1,\"comm").unwrap(),
            }
            line
        })
        .collect();
    let started = Instant::now();
    std::thread::scope(|scope| {
        for n in 0..50 {
            let home = dir.path();
            scope.spawn(move || {
                let luce = connect(home, Caller::Cli, false).unwrap();
                for m in 0..4 {
                    let item = page(&luce, &format!("{n} {m}"), "x");
                    assert_eq!(words(&read(&luce, &item.id)), ["x"]);
                }
            });
        }
    });
    eprintln!("50 visitors, 200 pages, {:?}", started.elapsed());
    assert_eq!(items(&host).len(), 201);
    let mut polite = UnixStream::connect(&door).unwrap();
    polite
        .write_all(b"{\"hello\":1}\n{\"id\":7,\"command\":\"fly\"}\n")
        .unwrap();
    let answer = BufReader::new(polite).lines().nth(1).unwrap().unwrap();
    assert!(
        answer.contains("\"id\":7") && answer.contains("bad_request"),
        "{answer}"
    );
    // With all of them still there, Luce closes at once and the next one opens.
    drop(host);
    let next = connect_within(dir.path(), Caller::Cli, true, Duration::from_secs(3)).unwrap();
    assert_eq!(items(&next).len(), 201);
    drop(rude);
}

#[test]
fn the_library_isnt_handed_on_while_something_is_still_being_saved() {
    let dir = tempfile::tempdir().unwrap();
    let host = connect(dir.path(), Caller::Terminal, true).unwrap();
    let far = connect(dir.path(), Caller::Cli, false).unwrap();
    let path = dir.path().join("Long.txt");
    std::fs::write(
        &path,
        "It was a long book, and nobody had read it.\n\n".repeat(20_000),
    )
    .unwrap();
    let news = host.listen().unwrap();
    std::thread::scope(|scope| {
        let bringing = scope.spawn(|| far.call("import.file", json!({ "path": path })));
        news.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(host);
        let next = connect(dir.path(), Caller::App, true).unwrap();
        bringing.join().unwrap().unwrap();
        assert_eq!(
            items(&next).len(),
            1,
            "it was in before the next one opened"
        );
    });
}

#[test]
fn replacing_from_many_sides_leaves_one() {
    let (dir, luce) = home();
    let path = dir.path().join("Book.md");
    std::fs::write(&path, "# One\n\nwords\n").unwrap();
    luce.call("import.file", json!({ "path": path })).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                luce.call(
                    "import.file",
                    json!({ "path": path, "on_duplicate": "replace" }),
                )
                .unwrap()
            });
        }
    });
    assert_eq!(items(&luce).len(), 1);
    assert_eq!(get::<Vec<Item>>(&luce, "library.trash", json!({})).len(), 8);
}

/// Room for the file and none for the index, as on a disk that is nearly full.
#[test]
fn what_is_saved_is_never_said_not_to_be() {
    let (dir, luce) = home();
    let old = page(&luce, "Old", "x");
    let index = dir.path().join(".index/library.db");
    sql(
        &index,
        "CREATE TRIGGER full BEFORE INSERT ON items BEGIN SELECT RAISE(ABORT,'database or disk is full'); END;",
    );
    let new = page(&luce, "New", "whale");
    luce.call("item.set", json!({ "id": old.id, "title": "Older" }))
        .unwrap();
    // It opens all the same, with what the index knew.
    drop(luce);
    let luce = open(dir.path());
    assert_eq!(items(&luce).len(), 1);
    sql(&index, "DROP TRIGGER full");
    assert_eq!(words(&read(&luce, &new.id)), ["whale"]);
    assert_eq!(
        items(&luce)
            .into_iter()
            .map(|item| item.title)
            .collect::<Vec<_>>(),
        ["New", "Older"]
    );
    assert_eq!(
        get::<Vec<Hit>>(&luce, "search", json!({ "query": "whale" })).len(),
        1
    );
}

#[test]
fn a_change_from_outside_is_noticed_while_someone_types() {
    let dir = tempfile::tempdir().unwrap();
    let luce = connect(dir.path(), Caller::Terminal, true).unwrap();
    let (typed, moved) = (page(&luce, "Typed", "x"), page(&luce, "Moved", "x"));
    let id = read(&luce, &typed.id).blocks[0].id.clone();
    let news = luce.listen().unwrap();
    std::fs::rename(&moved.path, dir.path().join("Elsewhere.luce")).unwrap();
    let started = Instant::now();
    let mut n = 0;
    while !news.try_iter().any(|news| news.what == "file.reloaded") {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "not while typing"
        );
        n += 1;
        edit(
            &luce,
            &typed.id,
            json!([{ "do": "set", "id": id, "text": n.to_string() }]),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(80));
    }
}

/// Bytes flipped, cut and mixed up anywhere in a file. Luce may refuse it, and never falls over,
/// hangs or takes another page with it.
#[test]
fn damaged_files_hurt_nobody_else() {
    let (dir, luce) = home();
    let good = page(&luce, "Good", "whole");
    let hurt = page(
        &luce,
        "Hurt",
        &"some words to break\n\n- in a list\n\n".repeat(60),
    );
    let block = read(&luce, &hurt.id).blocks[3].id.clone();
    mark(&luce, &hurt.id, &block, 0, 2);
    drop(luce);
    let whole = std::fs::read(&hurt.path).unwrap();
    let mut state = 3u64;
    let mut roll = move |sides: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % sides
    };
    let (home, id) = (dir.path().to_path_buf(), hurt.id.clone());
    soon("reading damaged files", 60, move || {
        for turn in 0..120 {
            let mut bytes = whole.clone();
            for _ in 0..=roll(12) {
                let at = roll(bytes.len());
                match roll(4) {
                    0 => bytes[at] = roll(256) as u8,
                    1 => bytes[roll(4096)] = roll(256) as u8,
                    2 => bytes[at..].iter_mut().take(200).for_each(|byte| *byte = 0),
                    _ => bytes.truncate(at.max(5000)),
                }
            }
            std::fs::write(&hurt.path, &bytes).unwrap();
            let luce = open(&home);
            for (command, args) in [
                ("text.read", json!({ "id": id, "chapter": 0 })),
                ("mark.list", json!({})),
                ("item.set", json!({ "id": id, "tags": [turn.to_string()] })),
                ("history.undo", json!({ "id": id })),
                ("item.export", json!({ "id": id, "format": "markdown" })),
                (
                    "page.edit",
                    json!({ "id": id, "version": 0, "edits": [{ "do": "remove", "id": block }] }),
                ),
                ("search", json!({ "query": "words" })),
                ("library.rebuild", json!({})),
            ] {
                luce.call(command, args).ok();
            }
            assert_eq!(words(&read(&luce, &good.id)), ["whole"], "turn {turn}");
        }
    });
}
