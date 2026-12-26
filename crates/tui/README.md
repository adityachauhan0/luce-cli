# luce-tui

Luce in a terminal: the library, reading, highlighting and writing, by keyboard and by mouse.
`pub fn run(luce: Arc<dyn Luce>)` is the whole of it from outside. It holds no data and opens no
file: everything shown comes from the commands in `docs/COMMANDS.md`.

Try it on an invented library that lives in memory:

    cargo run -p luce-tui --features fake --example demo

## How it fits together

| File | What it does |
| --- | --- |
| `term.rs` | The terminal: what it can do, setting it up, putting it back, the main loop |
| `app.rs` | What is on screen, and where every key, click, answer and piece of news goes |
| `keys.rs` | Every key and every action. The key help, command bar and the list below all come from here |
| `worker.rs` | Commands run on four other threads, so drawing never waits |
| `shelf.rs`, `free.rs`, `reader.rs`, `writer.rs` | Home and the library, free books, reading, the page editor |
| `bar.rs`, `sheet.rs` | The command bar and search; questions, lists and forms |
| `flow.rs`, `maths.rs`, `text.rs` | Blocks set as lines: headings, lists, tables, verse, pictures; breaking and measuring |
| `writer/` | The parts of the editor: the row of hints, cells, blocks inside blocks, find and replace, pictures and files, footnotes and highlights |
| `grid.rs`, `rich.rs`, `sync.rs` | Changing tables and styled text; turning what was typed into edits, and joining two people's |
| `files.rs`, `clip.rs` | Picking a file; what was copied, asked of the computer itself |
| `markdown.rs`, `html.rs` | What is pasted, as blocks |
| `kept.rs` | How you like it, kept in Luce's settings under `terminal` |
| `pictures.rs`, `moon.rs` | Pictures, and the moon |
| `stage.rs`, `page.rs`, `theme.rs` | Drawing, with what a click there does; Moonlight's colours |
| `fake/` | The invented library, for tests and the demo |

A key or a click becomes an `Act`. A sheet, the bar or the screen does it, or hands it on to `App`.
A command goes to a worker with a `Tag` that says what its answer is for.

**A page is never lost.** The editor keeps the page as it last knew it saved, and sends the
difference a moment after you stop typing. When the page changed elsewhere meanwhile, it reads that
version, puts your changes into it, and saves again.

## What it stands on

- **ratatui, crossterm**: they cover every terminal, and Windows.
- **ratatui-image**: real pictures by Kitty's, iTerm's or the Sixel way, coloured half blocks where
  there is none. Seen working in Ghostty, and in tmux inside Ghostty. It also asks
  the terminal its background, which is how day or night is chosen.
- **unicode-segmentation, -width, -linebreak, -bidi**: letters of many parts, wide letters, where
  lines may break in any script, and right-to-left order.
- **insta** (tests): the screens, kept as text.

Left out: `tui-textarea` and `ratatui-textarea` edit plain lines and know no blocks or styles;
`termimad` and `tui-markdown` would set Markdown, and books aren't.

## Tests

    cargo test -p luce-tui                                    about 15 seconds, most of it the random keys
    INSTA_UPDATE=always cargo test -p luce-tui                after changing a screen on purpose
    UPDATE_README=1 cargo test -p luce-tui readme             after changing a key
    LUCE_SEED=7 cargo test -p luce-tui fuzz                   one run of random keys, step by step
    LUCE_FROM=1000 LUCE_SEEDS=200 cargo test -p luce-tui fuzz   others, about a minute
    LUCE_ALBUM=/tmp/album.html cargo test -p luce-tui album -- --ignored

The last one draws every screen by day and by night on one web page. Look at it after changing
how anything looks: the tests can't tell ugly from pretty.

## Good to know

- 60 by 16 at least. Smaller says so. Two pages from 118 wide.
- Colours are Moonlight's, in full where the terminal has them and nearest of 256 where not.
- Kitty and Terminal.app put right-to-left words in order themselves; for the rest Luce does.
- Copying uses the terminal's own way (OSC 52), so it works over ssh. Some terminals ask first or
  have it turned off. In tmux it needs `set -g set-clipboard on`.
- Pasting words comes from the terminal. For pictures, files and the shape of a text, Luce asks the
  clipboard of the computer it runs on: nothing extra on macOS and Windows, `wl-paste` or `xclip` on
  Linux. Over ssh that is the wrong computer, so there only words are pasted; pick files by `/file`.
- Every action has a key that works in any terminal, and the bottom row shows that one. Cmd and other
  forms work as well where the terminal passes them on, as Ghostty and Kitty do.
- What is typed while Luce starts or a page opens waits for it.
- To select text the terminal's way, hold Shift (Option in iTerm and Terminal.app).

## Keys

<!-- keys: written by the test `readme_lists_every_key` -->

**Anywhere**

| Key | |
| --- | --- |
| `Ctrl-K` `Ctrl-P` | Commands: go, find, do |
| `Ctrl-F` | Search everything |
| `F9` `F2` | Day or night |
| `F1` | Keys |
| in the command bar | Go to Home |
| in the command bar | Go to the library |
| in the command bar | Add a book or an article |
| in the command bar | Find a free book |
| `Ctrl-N` | Start a new page |
| `Ctrl-Q` `Ctrl-C` | Quit |
| in the command bar | Show or hide the hints |

**Home**

| Key | |
| --- | --- |
| `↑` | Up |
| `↓` | Down |
| `Enter` | Open |
| `Tab` | Library |
| `Ctrl-B` | Free books |

**Library**

| Key | |
| --- | --- |
| `↑` | Up |
| `↓` | Down |
| `←` | All, books, articles, writing: the one before. Then the folders |
| `→` | All, books, articles, writing, free books: the next |
| `Tab` | The next of them, among covers too |
| `Shift-Tab` | The one before |
| `PgUp` | A screen up |
| `PgDn` | A screen down |
| `Home` | The first |
| `End` | The last |
| `Enter` | Open |
| `/` | Search everything |
| `1` | Show all |
| `2` | Show books |
| `3` | Show articles |
| `4` | Show writing |
| `5` `Ctrl-B` | Free books to add |
| `g` | List or covers |
| `s` | Sort |
| `f` | Folders |
| `a` | Add a book or an article |
| `n` | New page |
| `i` | Details |
| `r` | Rename |
| `w` | Change the writer’s name |
| `k` | Tags |
| `m` | Move to a folder |
| `e` | Export |
| `c` | Finished, or not |
| `x` `Delete` | Delete |
| `u` | Bring back what you just deleted |
| `t` | Trash |
| in the command bar | New folder |
| in the command bar | Rename or move this folder |
| in the command bar | Delete this folder |
| `d` | Day or night |
| `?` | Keys |
| `Esc` | Home |

**Free books**

| Key | |
| --- | --- |
| `Enter` | Add it and open it |
| `↑` | Up |
| `↓` | Down |
| `PgUp` | A screen up |
| `PgDn` | A screen down |
| `Tab` | Your library |
| `Shift-Tab` | Your writing |
| `Esc` | Clear the words, then the library |

**Trash**

| Key | |
| --- | --- |
| `↑` | Up |
| `↓` | Down |
| `PgUp` | A screen up |
| `PgDn` | A screen down |
| `Enter` `r` | Put back |
| in the command bar | Empty the trash |
| `?` | Keys |
| `Esc` `t` | Back to the library |

**Reading**

| Key | |
| --- | --- |
| `→` `Space` `PgDn` | Next page |
| `←` `PgUp` `Shift-Space` `Backspace` | Page before |
| `↓` | Down a line, or the next page |
| `↑` | Up a line, or the page before |
| `]` | Next chapter |
| `[` | Chapter before |
| `Home` | Start of the chapter |
| `End` | End of the chapter |
| `1` `c` | Contents |
| `3` `m` | Highlights and notes |
| `/` | Find in this |
| `n` | Next found |
| `Shift-N` | Found before |
| `v` | Select, to highlight or copy |
| `Tab` | Next link on the page |
| `Enter` | Follow the link |
| `b` | Back to before the link |
| `.` | Show or hide the bars |
| `=` `+` | Longer lines |
| `-` | Shorter lines |
| `p` | Room between paragraphs |
| `x` `Delete` | Remove the one chosen in the list |
| `w` | Note on the one chosen in the list |
| `u` | Undo |
| `Shift-U` `Ctrl-R` | Redo |
| `i` | Details |
| `e` | Export |
| in the command bar | Finished, or not |
| `d` | Day or night |
| `?` | Keys |
| `Esc` `2` `q` | Library |

**Selecting words**

| Key | |
| --- | --- |
| `→` | The next word |
| `←` | The word before |
| `↓` | A line down |
| `↑` | A line up |
| `Shift-→` | Take in the next |
| `Shift-←` | Let the last go |
| `Shift-↓` | Take in a line |
| `Shift-↑` | Let a line go |
| `v` | Make the plain arrows take in more |
| `c` | By letter |
| `w` | By word |
| `s` | By sentence |
| `p` | By paragraph |
| `1` `Enter` | Highlight in lamp |
| `2` | Highlight in moss |
| `3` | Highlight in rain |
| `4` | Highlight in petal |
| `n` | Write a note |
| `y` `Ctrl-C` | Copy |
| `x` `Delete` `Backspace` | Remove the highlight |
| `?` | Keys |
| `Esc` `q` | Stop selecting |

**Writing**

| Key | |
| --- | --- |
| `Ctrl-T` | Change this: turn into, move, copy, delete |
| `Ctrl-B` | Bold |
| `Ctrl-I` `Alt-I` | Italic |
| `Ctrl-Shift-X` `Alt-S` | Strike |
| `Alt-C` | Code |
| `Alt-M` | Maths |
| `Ctrl-L` | Link |
| `Ctrl-O` | Open the link, page or file here |
| `Ctrl-F` | Find in this page |
| `Ctrl-R` | Find and replace |
| `F3` | Next found |
| `Shift-F3` | Found before |
| `Alt-0` `Ctrl-Alt-0` | Text |
| `Alt-1` `Ctrl-Alt-1` | Heading 1 |
| `Alt-2` `Ctrl-Alt-2` | Heading 2 |
| `Alt-3` `Ctrl-Alt-3` | Heading 3 |
| `Alt-↑` `Ctrl-Shift-↑` | Move up |
| `Alt-↓` `Ctrl-Shift-↓` | Move down |
| `Ctrl-Enter` `Alt-Enter` | Tick a to-do, fold a toggle |
| `Ctrl-D` | Make a copy below |
| in the command bar | Delete this block |
| `Ctrl-Z` | Undo |
| `Ctrl-Y` `Ctrl-Shift-Z` | Redo |
| `Ctrl-C` | Copy, or quit when nothing is selected |
| `Ctrl-X` | Cut |
| `Ctrl-V` | Paste: words, a picture, files |
| `Ctrl-A` | Select the block, then the page |
| `Ctrl-S` | Save now. It saves by itself too |
| in the command bar | Link to a page or a book |
| in the command bar | Add a footnote |
| in the command bar | Add a passage highlighted in a book |
| in the command bar | Export |
| in the command bar | Details |
| `Ctrl-G` | Keys |
| `Esc` | Library |

**Writing, with words chosen**

| Key | |
| --- | --- |
| `Ctrl-K` | Link |
| `Ctrl-E` | Code |
| `Alt-H` | Highlight |

**Finding in a page**

| Key | |
| --- | --- |
| `Enter` `↓` | Next |
| `Shift-Enter` `↑` | Before |
| `Tab` | From one box to the other |
| `Ctrl-R` | Replace all, when replacing |
| `Esc` | Done |

**As you type, at the start of a line or around words**

| Type | |
| --- | --- |
| `` / `` | Add a block |
| `` # ## ### `` | Headings |
| `` - 1. [] `` | Bullet, number, to-do |
| `` > `` | Quote |
| `` ``` `` | Code |
| `` \| a \| b \| `` | Table |
| `` --- `` | Divider |
| `` **b** *i* `c` ~~s~~ `` | Bold, italic, code, strike |
| `` $x^2$ `` | Maths |
| `` [words](address) `` | Link |
| `` [[ `` | Link to a page or a book |
| `` tab shift-tab `` | Go in, come out |
| `` shift-arrows `` | Select |
| `` shift-enter ctrl-j `` | New line in the same block |
| `` ctrl-left ctrl-right `` | A word back, a word on |
| `` ctrl-up ctrl-down `` | The block before, the next |
| `` ctrl-e `` | End of the line |
| `` ctrl-home ctrl-end `` | Start and end of the page |
| `` ctrl-w ctrl-backspace `` | Delete the word before |
| `` ctrl-u `` | Delete to the start of the line |

<!-- /keys -->
