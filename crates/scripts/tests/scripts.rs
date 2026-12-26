//! Real scripts, in real processes. This test is its own program, so it can also be the host.

use std::path::Path;
use std::time::{Duration, Instant};

use luce_api::{Caller, Item, ask};
use serde_json::json;

fn wait(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never happened: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn plugin(home: &Path, name: &str, code: &str) {
    let folder = home.join("plugins").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("plugin.json"),
        format!("{{\"name\":\"{name}\"}}"),
    )
    .unwrap();
    std::fs::write(folder.join("main.js"), code).unwrap();
}

fn main() {
    luce_scripts::host_if_asked();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    std::fs::copy(examples.join("init.lua"), home.join("init.lua")).unwrap();
    plugin(
        home,
        "good",
        &std::fs::read_to_string(examples.join("plugins/tag-new/main.js")).unwrap(),
    );
    plugin(home, "throws", "throw new Error('broken on purpose')");
    plugin(home, "hangs", "while (true) {}");
    plugin(home, "eats", "let a = 'x'; while (true) a += a;");
    plugin(
        home,
        "deletes",
        "luce.on('item.added', ({item}) => { try { luce.call('item.delete', {id: item}) } catch (e) { luce.log('refused', e.code) } })",
    );

    let luce = luce_core::connect(home, Caller::Terminal, true).unwrap();
    let scripts = luce_scripts::start(luce.as_ref()).unwrap();
    let log = || std::fs::read_to_string(home.join(".index/scripts.log")).unwrap();
    wait("the broken one says why", || {
        log().contains("broken on purpose")
    });
    std::thread::sleep(Duration::from_millis(500));

    let book = home.join("Book.md");
    std::fs::write(&book, "Some words in a book.").unwrap();
    let made = luce.call("import.file", json!({ "path": book })).unwrap();
    let id = made["item"]["id"].as_str().unwrap();
    wait("the plugin tags it", || {
        ask::<Item>(luce.as_ref(), "item.get", json!({ "id": id }))
            .unwrap()
            .tags
            == ["unread"]
    });
    wait("a plugin can't delete without a yes", || {
        log().contains("refused needs_approval")
    });

    luce.call("item.set", json!({ "id": id, "finished": true }))
        .unwrap();
    wait("init.lua starts a page", || {
        let pages: Vec<Item> = ask(
            luce.as_ref(),
            "library.list",
            json!({ "kind": "page", "folder": "Finished" }),
        )
        .unwrap();
        pages.len() == 1 && pages[0].title == "After Book"
    });
    let started = Instant::now();
    drop(scripts);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "even the one that hangs is stopped"
    );
    println!("test scripts ... ok");
}
