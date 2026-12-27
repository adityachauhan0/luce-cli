<div align="center">

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/luce-night.svg">
  <img src=".github/media/luce-day.svg" width="236" alt="luce">
</picture>

<br>

### A library, a reading room and a writing desk, in your terminal.

With 1,557 free classics in the catalogue. Pick one, press Enter, and you're reading.

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/tour-night.gif">
  <img src=".github/media/tour-day.gif" width="920" alt="Searching the free books for The Invisible Man, pressing Enter, reading it a few seconds later, highlighting a sentence, and finding it on the shelf with its cover.">
</picture>

<br>

<sub>One take, real time. The book is fetched while you watch.</sub>

</div>

<br>

```sh
curl -fsSL https://raw.githubusercontent.com/adityachauhan0/luce-cli/main/install.sh | sh
```

Then type `luce`. There's no account and nothing to set up.

<sub>For Macs with Apple silicon, and Linux on x86-64 or ARM. [Other ways to install](#installing).</sub>

<br>

## Every classic, one key away

Press `Ctrl-B` and look through the whole [Standard Ebooks](https://standardebooks.org) collection: Austen, Dostoevsky, Wells, Woolf, Marcus Aurelius. Each is carefully typeset, with real cover art. Searching works offline, because the catalogue is inside `luce`. Only the book you open is downloaded, and then it's yours to keep.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/shelf-night.webp">
  <img src=".github/media/shelf-day.webp" width="920" alt="A shelf of twelve books with their painted covers, drawn in a terminal.">
</picture>

```console
$ luce books horror --limit 3
$ luce books get frankenstein
```

## It reads what you already own

| You have | `luce` opens it |
| --- | --- |
| **Books** | EPUB, PDF, Kindle (`mobi` `azw` `azw3` `kfx`), Markdown, plain text |
| **Scans** | A PDF that is only pictures of pages is read with a small model, on your own computer |
| **The web** | Paste a link. The article stays, the rest of the page goes |

Pictures are pictures. Tables, footnotes, verse, formulas, right-to-left scripts and Japanese are set as they should be. Books locked with DRM won't open.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/figures-night.webp">
  <img src=".github/media/figures-day.webp" width="920" alt="Alice's Adventures in Wonderland open at The Pool of Tears, with Tenniel's engraving of a very tall Alice on the left and “Curiouser and curiouser!” highlighted on the right.">
</picture>

## Keep the good sentences

`v` to choose words, `s` for the whole sentence, then `1` to `4` for a colour, or `n` to say why. Your place, highlights and notes stay with the book, and all of it can be undone.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/reading-night.webp">
  <img src=".github/media/reading-day.webp" width="920" alt="Frankenstein, chapter five, with its first sentence chosen and four highlight colours offered above it.">
</picture>

## Then write about them

Start typing on the Home screen and it's a new page. Markdown turns into the real thing as you type. `/` adds a table, a to-do, a picture, a formula, or a passage you highlighted in a book.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/media/write-night.gif">
  <img src=".github/media/write-day.gif" width="920" alt="Writing a page: a title, bold and italic words, a heading, three to-dos, and a quote chosen from the menu.">
</picture>

## You already know the keys

What you can press is always written along the bottom, and everything also works with the mouse. These get you most of the way:

| Press | To |
| --- | --- |
| `Enter` `Esc` | Open, go back |
| `←` `→` | Turn the page |
| `Ctrl-B` | Free books |
| `Ctrl-N` | New page |
| `Ctrl-F` | Search every book and page at once |
| `Ctrl-K` | Do anything, by name |
| `F9` | Day or night |
| `F1` | [Every key](docs/KEYS.md) |

## It's a command line, too

Everything the app does is a command, and the answers pipe.

```sh
luce import ~/Downloads/*.epub            # bring books in
luce import https://paulgraham.com/greatwork.html
luce search "memento mori"                # every book, article and page
pbpaste | luce new "Meeting notes" --markdown @-
luce mark.list --json | jq -r '.[].quote' # everything you ever highlighted
luce listen                               # changes as they happen, one JSON line each
```

`luce commands` lists them all, and [docs/COMMANDS.md](docs/COMMANDS.md) explains them.

**Using an AI agent?** Tell it to run `luce agents`. That's a page written for it: how to call things, what can be undone, and what needs your yes.

## Bend it

Put Lua in `~/.luce/init.lua`, or a JavaScript plugin in `~/.luce/plugins`. Both run while `luce` is open, get every command and hear every change.

```lua
-- Finish a book, and a page to write about it appears.
luce.on("item.changed", function(news)
  local item = luce.call("item.get", { id = news.item })
  if item.kind == "book" and item.finished then
    luce.call("page.create", { title = "After " .. item.title })
  end
end)
```

There's a fuller version, and a plugin, in [examples](examples).

## Your books are files

Your library is a folder, `~/.luce`. Each book or page in it is one `.luce` file: an SQLite database with the text, your highlights, your notes and the original inside. Copy it, back it up, or send it to someone.

`luce` has no account, no telemetry and no ads. It goes online for exactly these things:

- a free book, when you ask for one, from Standard Ebooks' GitHub. At most once a week, the newest catalogue comes along with it, from this repository
- a link you paste
- the model that reads scans, once (21 MB, from Hugging Face), the first time you open one

## Installing

**Ready-made.** The line at the top puts one file in `~/.local/bin`. Run it again to update. You can [read it first](install.sh).

**From source**, with [Rust](https://rustup.rs):

```sh
cargo install --locked --git https://github.com/adityachauhan0/luce-cli luce-cli
```

**On Linux**, PDFs need Poppler: `poppler-utils`, or `poppler` on Arch. The ready-made file needs glibc 2.39 or later, as in Ubuntu 24.04, Debian 13 and Fedora 40.

**Which terminal?** Any. For real pictures and covers use Ghostty, Kitty, WezTerm or iTerm2; elsewhere they're drawn in coloured blocks. Day or night follows your terminal's background.

**To remove it**, delete `~/.local/bin/luce`. Your library stays in `~/.luce` until you delete that too.

## Thanks

To [Standard Ebooks](https://standardebooks.org) and its volunteers, who turn public domain books into beautiful ones and then give the work away. `luce` isn't connected with them. If you enjoy the books, [support them](https://standardebooks.org/donate). Their books are out of copyright in the United States; if you live elsewhere, check that your country agrees.

To [Ratatui](https://ratatui.rs), [SQLite](https://sqlite.org), [resvg](https://github.com/linebender/resvg) and [ONNX Runtime](https://onnxruntime.ai), and everyone else in `THIRD-PARTY.txt`, which comes with each release.

## Licence

[GPL-3.0-or-later](LICENSE). Use it, study it, change it, share it, and pass those rights on.

Found something broken? [Open an issue](https://github.com/adityachauhan0/luce-cli/issues). See [CONTRIBUTING](CONTRIBUTING.md) before sending code.

---

<sub>Built by [Aditya Chauhan](https://github.com/adityachauhan0) · [@dragonofllms](https://x.com/dragonofllms) · [research.adityac.tech](https://research.adityac.tech)</sub>
