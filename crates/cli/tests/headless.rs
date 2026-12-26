//! The headless command, run as an agent would.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

fn luce(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_luce"))
        .env("LUCE_HOME", home)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(home: &Path, args: &[&str]) -> Value {
    let out = luce(home, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn an_agent_can_do_its_work() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("lib");
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, "# Sea\n\nThe *white* whale.").unwrap();
    let from = format!("@{}", notes.display());
    let page = ok(&home, &["page.create", "--markdown", &from, "--json"]);
    let id = page["id"].as_str().unwrap();
    assert_eq!(page["title"], "Sea");
    assert_eq!(
        ok(&home, &["search", "white", "wha", "--json"])[0]["item"],
        id
    );
    let set = ok(
        &home,
        &[
            "item.set",
            "--id",
            id,
            "--tags",
            "[\"sea\"]",
            "--finished",
            "--json",
        ],
    );
    assert_eq!(
        (&set["tags"][0], &set["finished"]),
        (&Value::from("sea"), &Value::from(true))
    );

    let status = |args: &[&str]| luce(&home, args).status.code();
    ok(&home, &["import", notes.to_str().unwrap(), "--json"]);
    assert_eq!(status(&["import", notes.to_str().unwrap()]), Some(4));
    assert_eq!(status(&["import", "/nowhere.epub"]), Some(3));
    assert_eq!(status(&["item.get", "--id", "nothing"]), Some(3));
    assert_eq!(status(&["item.get"]), Some(2));
    assert_eq!(status(&["fly"]), Some(2));
    let error: Value = serde_json::from_slice(&luce(&home, &["fly", "--json"]).stderr).unwrap();
    assert_eq!(error["code"], "bad_request");
}

/// With nobody home, the one who listens has the library, and lets the others in.
#[test]
fn listening_doesnt_lock_everyone_else_out() {
    use std::io::{BufRead, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_luce"))
            .env("LUCE_HOME", dir.path())
            .arg("listen")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        (child, out)
    };
    let heard = |out: &mut BufReader<std::process::ChildStdout>| {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["what"].clone()
    };
    let (mut first, mut out) = start();
    let waited = std::time::Instant::now();
    while !dir.path().join(".index/door").exists() {
        if waited.elapsed() > Duration::from_secs(5) {
            first.kill().unwrap();
            panic!("the one who listens lets nobody in");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (mut second, mut also) = start();
    std::thread::sleep(Duration::from_millis(500));
    let started = std::time::Instant::now();
    ok(dir.path(), &["new", "Heard", "--json"]);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        (heard(&mut out), heard(&mut also)),
        ("item.added".into(), "item.added".into())
    );
    // The first one goes; the second goes on listening.
    first.kill().unwrap();
    first.wait().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    ok(dir.path(), &["new", "Heard too", "--json"]);
    assert_eq!(heard(&mut also), "item.added");
    second.kill().unwrap();
    second.wait().unwrap();
}

/// The plug pulled, over and over, at whatever moment it falls. Afterwards every file is whole.
#[test]
fn killed_while_saving_nothing_is_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("lib");
    let long = "Many words to write to the disk. ".repeat(20_000);
    let notes = dir.path().join("long.md");
    std::fs::write(&notes, &long).unwrap();
    let from = format!("@{}", notes.display());
    let id = ok(
        &home,
        &[
            "page.create",
            "--title",
            "Long",
            "--markdown",
            &from,
            "--json",
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut killed = 0;
    for n in 0..40u64 {
        let title = format!("Title {n}");
        let args: Vec<&str> = if n % 2 == 0 {
            vec!["item.set", "--id", &id, "--title", &title]
        } else {
            vec!["page.create", "--title", &title, "--markdown", &from]
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_luce"))
            .env("LUCE_HOME", &home)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(2 + n * 2));
        child.kill().ok();
        killed += usize::from(!child.wait().unwrap().success());
    }
    assert!(killed > 5, "only {killed} were stopped in time");
    let items = ok(&home, &["library.list", "--json"]);
    let items = items.as_array().unwrap();
    assert!(items.iter().any(|item| item["id"] == id.as_str()));
    for item in items {
        let text = ok(
            &home,
            &["text.read", "--id", item["id"].as_str().unwrap(), "--json"],
        );
        assert_eq!(text["blocks"][0]["text"], long.trim_end());
    }
    let left: Vec<String> = std::fs::read_dir(&home)
        .unwrap()
        .flatten()
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left.iter().filter(|name| name.ends_with(".luce")).count(),
        items.len(),
        "every file in the folder can be read"
    );
    assert!(
        !left.iter().any(|name| name.starts_with(".making")),
        "half-made files are cleared: {left:?}"
    );
    eprintln!("{killed} of 40 killed midway, {} items whole", items.len());
}
