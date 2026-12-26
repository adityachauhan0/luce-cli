# The command list, version 0

Everything Luce can do. The terminal app, the `luce` command, plugins and scripts all use exactly these.
Types are in `crates/api/src/types.rs`. `luce commands` prints the live list; if this file and that list differ, the list is right.
Expect it to change.

Arguments are a JSON object. `?` means optional. Positions in text are UTF-8 bytes.

| Command | Arguments | Answer | Effect |
|---|---|---|---|
| `commands` | | `[CommandInfo]` | reads |
| `info` | | `{version, home, items, host}` | reads |
| `library.list` | `kind? folder? tag? sort? (opened, added, title, author) limit? finished?` | `[Item]` | reads |
| `library.folders` | | `[text]` | reads |
| `library.trash` | | `[Item]` | reads |
| `library.rebuild` | | `{items}` | changes |
| `library.empty_trash` | | `{moved}` to the computer's own Trash | deletes |
| `folder.create` | `path` | `{path}` | changes |
| `folder.move` | `path to` | `{path}` | changes |
| `folder.delete` | `path` (only an empty one) | `{}` | deletes |
| `item.get` | `id` | `Item` | reads |
| `item.set` | `id title? author? tags? finished?` | `Item` | changes |
| `item.move` | `id folder` | `Item` | changes |
| `item.delete` | `id` goes to Luce's trash | `{}` | deletes |
| `item.restore` | `id` | `Item` | changes |
| `item.file` | `id name` (a picture's `file`, or `cover`) | `{path}` a copy on disk, to be read only | reads |
| `item.export` | `id format (markdown, html, text, original) to? marks?` | `{text}`, or `{path}` with `to`, which is outside the library. Pictures go in a folder beside it | changes |
| `import.file` | `path folder? on_duplicate? (ask, open, keep_both, replace)` | `{item: Item, already: bool}`; `ask` fails with `duplicate` | changes |
| `import.url` | `url folder? on_duplicate?` | as above | changes |
| `books.search` | `query? kind? limit?` (50) | `{books: [FreeBook], of}`, the likeliest first. `item` is set on those you have. From the catalogue that comes with Luce: no network | reads |
| `books.get` | `book folder?` | `{item: Item, already: bool}`. Fetched from Standard Ebooks | changes |
| `books.refresh` | | `{new}`: how many books the latest catalogue adds. Done by itself once a week, when a book is fetched | changes |
| `text.contents` | `id` | `[Chapter]` | reads |
| `text.read` | `id chapter?` | `Text` | reads |
| `place.get` | `id` | `Place` | reads |
| `place.set` | `id chapter spot` | `Place` | changes |
| `mark.list` | `id? limit?` | `[Mark]` | reads |
| `mark.add` | `id start end color? note?` | `Mark` | changes |
| `mark.set` | `id mark color? note?` | `Mark` | changes |
| `mark.delete` | `id mark` | `{}` | deletes |
| `page.create` | `title? folder? markdown?` | `Item` | changes |
| `page.edit` | `id version edits: [Edit]` | `{version, ids}`; `conflict` when `version` is old | changes |
| `page.attach` | `id path` | `{file, kind (image, video, audio, pdf, file), name, size, width?, height?}`; then `page.edit` a block that shows `file`, and `item.file` gives it back | changes |
| `settings.get` | | an object, shared by every Luce on this library (`settings.json`) | reads |
| `settings.set` | `changes: object`, null removes one | the object after | changes |
| `search` | `query item? limit?` | `[Hit]` | reads |
| `history.list` | `id limit?` | `[Step]` | reads |
| `history.undo` | `id` | `Step` | changes |
| `history.redo` | `id` | `Step` | changes |

Undo covers everything inside one file: text, highlights, notes, title, tags. It survives closing Luce. Your place in a book isn't
undone.
