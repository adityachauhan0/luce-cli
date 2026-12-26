# Contributing

**Bugs and ideas are very welcome.** [Open an issue](https://github.com/adityachauhan0/luce-cli/issues). For a bug, say what you did, what happened, and which terminal you use. A book that won't open is a good bug: name it and its format, but please don't attach one that isn't yours to share.

**Code isn't being taken yet.** `luce` is young and moves quickly, and it's simpler for now if one person holds the rights to all of it. If you've fixed something, describe the fix in an issue. The licence lets you keep your own version, always.

## Building it

You need [Rust](https://rustup.rs), and on Linux Poppler for PDFs.

```sh
cargo run --release                      # luce itself. Add LUCE_HOME=/tmp/try for a library to play with
cargo test --workspace                   # about 15 seconds, once built
cargo test --workspace -- --ignored      # what needs the network
```

## How it fits together

| Crate | |
| --- | --- |
| `crates/api` | What everything speaks: the types, and one trait with two methods, `call` and `listen` |
| `crates/core` | The library: files, search, undo, the commands. The first `luce` opened holds it, and the others talk to that one |
| `crates/ingest` | Books and web pages into text: EPUB, PDF, Kindle, Markdown, articles |
| `crates/ocr` | Reading scanned pages |
| `crates/fetch` | Downloads |
| `crates/scripts` | Lua and JavaScript, in a process of their own |
| `crates/tui` | The terminal app. [Its own notes](crates/tui/README.md) |
| `crates/cli` | `luce` |

The free catalogue is made by `tools/books.py`, every Monday.
