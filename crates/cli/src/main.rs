//! The `luce` command. With nothing after it, in a terminal, it opens the terminal app. Otherwise it
//! runs one command from the list and prints the answer. It has no abilities of its own: every word
//! here ends in `luce.call`.

use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use luce_api::{Caller, Code, CommandInfo, Effect, Error, Luce, Result};
use luce_core::{connect, default_home};
use serde_json::{Map, Value, json};

const HELP: &str = "\
luce                              the whole of Luce, in this terminal
luce <command> [--name value]…    one command, and its answer

Short ways
  luce import <file or address>…  bring books and web pages in
  luce list                       what is in the library
  luce search <words>             find words anywhere
  luce read <id> [chapter]        a chapter's text
  luce books [words]              1,500 free classics to look through: by title, writer or subject
  luce books get <book>           fetch one, and it is in your library
  luce new <title>                start a page; its text comes from a pipe, in Markdown
  luce undo <id>, luce redo <id>
  luce listen                     every change as it happens, one JSON line each

Everything else
  luce commands                   every command
  luce help <command>             what one takes
  luce agents                     how an AI agent should use this

Options
  --json                          the answer as JSON
  --home <folder>                 another library ($LUCE_HOME does the same; else ~/.luce)
  A value of @file is read from that file, and @- from a pipe.
";

const AGENTS: &str = "\
# Using Luce from an agent

- `luce commands --json` lists every command with its arguments and effect. That list is complete.
- Call one as `luce <command> --name value --json`. Lists and objects are JSON: `--tags '[\"sea\"]'`.
- Long text: `--markdown @notes.md`, or `--markdown @-` from a pipe.
- Add `--json` always. The answer goes to stdout. An error goes to stderr as
  `{\"code\",\"message\",\"detail\"}`, and the exit status is not 0:
  2 bad request, 3 not found, 4 duplicate, 5 conflict, 6 needs a person's yes, 7 busy, 8 unreadable file, 1 anything else.
- It works whether or not Luce is open. If it is open, your change appears there at once.
- Positions (`at`, `start`, `end`) are UTF-8 bytes into a block's text.
- To edit a page: `text.read`, then `page.edit` with that `version`. On exit 5 read it again; someone else wrote.
- Everything in one item can be undone: `luce history.undo --id <id>`. Deleting moves to a trash: `item.restore`.
- Free classics: `luce books.search --query dracula --json` answers `{books, of}`, then `luce books.get --book <id> --json`. Only `books.get` uses the network.
- An import that is already there exits 4 with `detail.existing`. Choose with `--on_duplicate open|keep_both|replace`.
- Exit 6 means a person must approve it in Luce. Don't look for a way round; tell them.
- To try things out safely, use another library: `LUCE_HOME=/tmp/luce-try luce …`
";

fn main() -> ExitCode {
    luce_scripts::host_if_asked();
    let mut words: Vec<String> = Vec::new();
    let mut as_json = false;
    let mut home = default_home();
    let mut args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--home" => match args.next() {
                Some(folder) => {
                    home = std::path::absolute(&folder).unwrap_or_else(|_| PathBuf::from(folder))
                }
                None => return fail(&bad("--home needs a folder."), as_json),
            },
            _ => words.push(arg),
        }
    }
    match run(&words, &home, as_json) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(&error, as_json),
    }
}

fn bad(message: impl Into<String>) -> Error {
    Error::new(Code::BadRequest, message)
}

fn fail(error: &Error, as_json: bool) -> ExitCode {
    if as_json {
        eprintln!("{}", json!(error));
    } else {
        eprintln!("{}", clean(&error.message));
    }
    ExitCode::from(status(error))
}

fn status(error: &Error) -> u8 {
    match error.code {
        Code::BadRequest => 2,
        Code::NotFound => 3,
        Code::Duplicate => 4,
        Code::Conflict => 5,
        Code::NeedsApproval => 6,
        Code::Busy => 7,
        Code::Unreadable => 8,
        Code::Internal => 1,
    }
}

/// Prints, and stops quietly when whoever was reading has gone (`luce list | head`).
fn say(text: &str) {
    let mut out = io::stdout().lock();
    let done = out.write_all(text.as_bytes()).and_then(|()| {
        if text.ends_with('\n') {
            Ok(())
        } else {
            out.write_all(b"\n")
        }
    });
    if done.and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

/// A book's words can't move the cursor or change the terminal's title.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn run(words: &[String], home: &Path, as_json: bool) -> Result<()> {
    let open = |stay| connect(home, Caller::Cli, stay);
    let Some(first) = words.first().map(String::as_str) else {
        if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
            say(HELP);
            return Ok(());
        }
        // A big library takes some seconds when it has to be read afresh. Say so, but only then.
        let (opened, waiting) = std::sync::mpsc::channel::<()>();
        let notice = std::thread::spawn(move || {
            let slow = waiting.recv_timeout(std::time::Duration::from_millis(400))
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
            if slow {
                eprintln!("Opening your library…");
            }
        });
        let luce = connect(home, Caller::Terminal, true);
        drop(opened);
        notice.join().ok();
        let luce = luce?;
        // Without its scripts Luce is still Luce.
        let _scripts = luce_scripts::start(luce.as_ref()).ok();
        return luce_tui::run(luce).map_err(|error| {
            Error::new(Code::Internal, format!("The terminal app stopped: {error}"))
        });
    };
    let rest = &words[1..];
    match first {
        "help" | "--help" | "-h" => match rest.first() {
            Some(name) => {
                let luce = open(false)?;
                let command = commands(&luce)?
                    .into_iter()
                    .find(|command| command.name == *name);
                say(&command
                    .map(|command| describe(&command))
                    .ok_or_else(|| bad(format!("There is no command {name}.")))?);
            }
            None => say(HELP),
        },
        "--version" | "-V" => say(concat!("luce ", env!("CARGO_PKG_VERSION"))),
        "agents" => say(AGENTS),
        "listen" => {
            // It stays, so with nobody home it lets the others in. When the open Luce closes it
            // finds the next one, or takes its place.
            let luce = open(true)?;
            loop {
                for news in luce.listen()? {
                    say(&json!(news).to_string());
                }
            }
        }
        "import" => return bring_in(&open(false)?, rest, as_json),
        "list" => answer(&open(false)?, "library.list", options(rest, &[])?, as_json)?,
        "search" => {
            let at = rest
                .iter()
                .position(|word| word.starts_with("--"))
                .unwrap_or(rest.len());
            let mut args = options(&rest[at..], &[])?;
            args.insert("query".into(), json!(rest[..at].join(" ")));
            answer(&open(false)?, "search", args, as_json)?;
        }
        "books" => match rest.first().map(String::as_str) {
            Some("get") => {
                let at = rest
                    .iter()
                    .position(|word| word.starts_with("--"))
                    .unwrap_or(rest.len());
                let mut args = options(&rest[at..], &[])?;
                if at > 1 {
                    args.insert("book".into(), json!(rest[1..at].join(" ")));
                }
                answer(&open(false)?, "books.get", args, as_json)?;
            }
            Some("refresh") => answer(
                &open(false)?,
                "books.refresh",
                options(&rest[1..], &[])?,
                as_json,
            )?,
            first => {
                let rest = if first == Some("search") {
                    &rest[1..]
                } else {
                    rest
                };
                let at = rest
                    .iter()
                    .position(|word| word.starts_with("--"))
                    .unwrap_or(rest.len());
                let mut args = options(&rest[at..], &[])?;
                args.entry("query")
                    .or_insert_with(|| json!(rest[..at].join(" ")));
                args.entry("limit").or_insert_with(|| json!("20"));
                answer(&open(false)?, "books.search", args, as_json)?;
            }
        },
        "read" => answer(
            &open(false)?,
            "text.read",
            options(rest, &["id", "chapter"])?,
            as_json,
        )?,
        "undo" | "redo" => answer(
            &open(false)?,
            &format!("history.{first}"),
            options(rest, &["id"])?,
            as_json,
        )?,
        "new" => {
            let mut args = options(rest, &["title"])?;
            if !io::stdin().is_terminal() && !args.contains_key("markdown") {
                args.insert("markdown".into(), json!(piped()?));
            }
            answer(&open(false)?, "page.create", args, as_json)?;
        }
        name => answer(&open(false)?, name, options(rest, &[])?, as_json)?,
    }
    Ok(())
}

fn commands(luce: &Arc<dyn Luce>) -> Result<Vec<CommandInfo>> {
    luce_api::ask(luce.as_ref(), "commands", Value::Null)
}

fn piped() -> Result<String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| bad(format!("The pipe can't be read: {error}.")))?;
    Ok(text)
}

/// `--name value`, `--name=value`, a lone `--name` for yes, and plain words for `order`'s names.
/// Values stay text here; `answer` gives each the kind its command asks for.
fn options(words: &[String], order: &[&str]) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    let mut order = order.iter();
    let mut words = words.iter().peekable();
    while let Some(word) = words.next() {
        let (name, value) = match word.strip_prefix("--") {
            Some(option) => match option.split_once('=') {
                Some((name, value)) => (name, value.to_string()),
                None => {
                    let next = words.next_if(|next| !next.starts_with("--"));
                    (option, next.cloned().unwrap_or_else(|| "true".into()))
                }
            },
            None => (
                *order.next().ok_or_else(|| {
                    bad(format!(
                        "“{}” doesn't belong there. Write --name value.",
                        clean(word)
                    ))
                })?,
                word.clone(),
            ),
        };
        let value = match value.strip_prefix('@') {
            Some("-") => piped()?,
            Some(file) => std::fs::read_to_string(file)
                .map_err(|error| bad(format!("{file} can't be read: {error}.")))?,
            None => value,
        };
        out.insert(name.replace('-', "_"), json!(value));
    }
    Ok(out)
}

fn answer(
    luce: &Arc<dyn Luce>,
    name: &str,
    mut args: Map<String, Value>,
    as_json: bool,
) -> Result<()> {
    // The engine takes real numbers and lists; a command line only has words.
    if let Some(command) = commands(luce)?
        .into_iter()
        .find(|command| command.name == name)
    {
        for arg in command.args {
            let Some(text) = args
                .get(&arg.name)
                .and_then(Value::as_str)
                .map(String::from)
            else {
                continue;
            };
            let value = match arg.kind.as_str() {
                "text" => match arg.name.as_str() {
                    // The engine may be in another process, standing in another folder.
                    "path" if name == "import.file" => json!(full(&text)),
                    "to" if name == "item.export" => json!(full(&text)),
                    _ => json!(text),
                },
                kind => serde_json::from_str(&text).map_err(|_| {
                    bad(format!(
                        "--{} should be a {kind}, not “{}”.",
                        arg.name,
                        clean(&text)
                    ))
                })?,
            };
            args.insert(arg.name, value);
        }
    }
    let value = luce.call(name, Value::Object(args))?;
    say(&if as_json {
        value.to_string()
    } else {
        plain(name, &value)
    });
    Ok(())
}

fn full(path: &str) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path))
}

fn bring_in(luce: &Arc<dyn Luce>, words: &[String], as_json: bool) -> Result<()> {
    let at = words
        .iter()
        .position(|word| word.starts_with("--"))
        .unwrap_or(words.len());
    let given = options(&words[at..], &[])?;
    if at == 0 {
        return Err(bad("Say what to import: luce import <file or address>…"));
    }
    let person = !as_json && io::stdin().is_terminal() && io::stderr().is_terminal();
    let mut failed = None;
    for what in &words[..at] {
        let web = what.starts_with("https://") || what.starts_with("http://");
        let (command, key, value) = if web {
            ("import.url", "url", json!(what))
        } else {
            ("import.file", "path", json!(full(what)))
        };
        let mut args = given.clone();
        args.insert(key.into(), value);
        let mut done = luce.call(command, Value::Object(args.clone()));
        if let Err(error) = &done
            && error.code == Code::Duplicate
            && person
        {
            eprint!(
                "{} [o]pen that one, [k]eep both, [r]eplace it, or skip? ",
                clean(&error.message)
            );
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line).ok();
            let choice = match line.trim().to_ascii_lowercase().as_str() {
                "o" | "open" => "open",
                "k" | "keep" => "keep_both",
                "r" | "replace" => "replace",
                _ => continue,
            };
            args.insert("on_duplicate".into(), json!(choice));
            done = luce.call(command, Value::Object(args));
        }
        match done {
            Ok(value) if as_json => say(&value.to_string()),
            Ok(value) => say(&line(&value["item"])),
            // The rest still come in.
            Err(error) => {
                // Its exit status waits until the end.
                let _ = fail(
                    &Error {
                        message: format!("{what}: {}", error.message),
                        ..error.clone()
                    },
                    as_json,
                );
                failed = Some(error);
            }
        }
    }
    match failed {
        // Already told; only the exit status is left.
        Some(error) => std::process::exit(status(&error).into()),
        None => Ok(()),
    }
}

fn describe(command: &CommandInfo) -> String {
    let effect = match command.effect {
        Effect::Reads => "reads",
        Effect::Changes => "changes",
        Effect::Deletes => "deletes",
        Effect::Publishes => "publishes",
        Effect::Spends => "spends",
    };
    let mut out = format!("{} ({effect})\n{}.\n", command.name, command.about);
    for arg in &command.args {
        let need = if arg.required { "needed" } else { "optional" };
        out.push_str(&format!(
            "  --{:<13} {:<7} {need:<9} {}\n",
            arg.name, arg.kind, arg.about
        ));
    }
    out
}

/// One item on one line.
fn line(item: &Value) -> String {
    let text = |name: &str| clean(item[name].as_str().unwrap_or(""));
    let title = Some(text("title"))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Untitled".into());
    let mut out = format!("{}  {title}", text("id"));
    if !text("author").is_empty() {
        out.push_str(&format!(", {}", text("author")));
    }
    let read = item["progress"].as_f64().unwrap_or(0.0);
    if read > 0.0 {
        out.push_str(&format!("  {:.0}%", read * 100.0));
    }
    out
}

/// An answer for a person's eyes.
fn plain(command: &str, value: &Value) -> String {
    let lines = |make: &dyn Fn(&Value) -> String| {
        let all: Vec<String> = value.as_array().into_iter().flatten().map(make).collect();
        if all.is_empty() {
            "Nothing here.".into()
        } else {
            all.join("\n")
        }
    };
    let text = |value: &Value, name: &str| clean(value[name].as_str().unwrap_or(""));
    match command {
        "commands" => {
            lines(&|command| format!("{:<20} {}", text(command, "name"), text(command, "about")))
        }
        "library.list" | "library.trash" => lines(&line),
        "library.folders" => lines(&|folder| clean(folder.as_str().unwrap_or(""))),
        "text.contents" => lines(&|chapter| {
            let deep = "  ".repeat(chapter["depth"].as_u64().unwrap_or(0) as usize);
            format!("{:>4}  {deep}{}", chapter["index"], text(chapter, "title"))
        }),
        "search" => lines(&|hit| {
            let bold = io::stdout().is_terminal();
            let marks = if bold {
                ["\x1b[1m", "\x1b[0m"]
            } else {
                ["", ""]
            };
            let raw = hit["snippet"].as_str().unwrap_or("");
            let snippet: String = raw
                .split_inclusive(['\u{2}', '\u{3}'])
                .map(|part| {
                    let end = if part.ends_with('\u{2}') {
                        marks[0]
                    } else if part.ends_with('\u{3}') {
                        marks[1]
                    } else {
                        ""
                    };
                    clean(part) + end
                })
                .collect();
            format!(
                "{}  {} · {}\n    {}",
                text(hit, "item"),
                text(hit, "title"),
                text(hit, "chapter_title"),
                snippet.replace('\n', " ")
            )
        }),
        "books.search" => {
            let all: Vec<String> = value["books"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|book| {
                    let here = if book["item"].is_string() {
                        "  (in your library)"
                    } else {
                        ""
                    };
                    format!(
                        "{}, {}{here}\n    {}\n    luce books get {}",
                        text(book, "title"),
                        text(book, "author"),
                        text(book, "short"),
                        text(book, "id")
                    )
                })
                .collect();
            let (shown, of) = (all.len() as u64, value["of"].as_u64().unwrap_or(0));
            match shown {
                0 => "No free book like that. Fewer words may find more.".into(),
                _ if shown < of => format!(
                    "{}\n\n{shown} of {of}. Say more to narrow it, or --limit to see more.",
                    all.join("\n")
                ),
                _ => all.join("\n"),
            }
        }
        "books.get" => format!(
            "{}{}",
            line(&value["item"]),
            if value["already"] == true {
                "  (you had it)"
            } else {
                ""
            }
        ),
        "books.refresh" => match value["new"].as_u64() {
            Some(0) => "Nothing new.".into(),
            new => format!("{} new books.", new.unwrap_or(0)),
        },
        "mark.list" => lines(&|mark| {
            let note = text(mark, "note");
            let note = if note.is_empty() {
                note
            } else {
                format!("\n    {}", note.replace('\n', "\n    "))
            };
            format!(
                "{}  {}{note}",
                text(mark, "id"),
                text(mark, "quote").replace('\n', " ")
            )
        }),
        "history.list" => lines(&|step| {
            format!(
                "{}{}",
                text(step, "label"),
                if step["undone"] == true {
                    "  (undone)"
                } else {
                    ""
                }
            )
        }),
        "text.read" => {
            let blocks = value["blocks"].as_array().into_iter().flatten();
            let all: Vec<String> = blocks
                .map(|block| text(block, "text"))
                .filter(|text| text != "\u{FFFC}")
                .collect();
            let title = text(&value["chapter"], "title");
            // Most books say a chapter's name themselves, often on two lines: “II”, “The Pool of Tears”.
            let bare = |words: &str| {
                words
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect::<String>()
            };
            let said = (1..=all.len().min(3)).any(|n| {
                let first = bare(&all[..n].concat());
                !first.is_empty()
                    && bare(&title).ends_with(&first)
                    && first.len() * 2 >= bare(&title).len()
            });
            let words = all.join("\n\n");
            if said || title.is_empty() {
                words
            } else {
                format!("{title}\n\n{words}")
            }
        }
        "item.export" if value["text"].is_string() => text(value, "text"),
        "item.set" | "item.move" | "item.restore" | "page.create" => line(value),
        "history.undo" => format!("Took back: {}", text(value, "label")),
        "history.redo" => format!("Put back: {}", text(value, "label")),
        _ if value.as_object().is_some_and(Map::is_empty) => "Done.".into(),
        _ => clean(&serde_json::to_string_pretty(value).unwrap_or_default()),
    }
}
