//! The command list. Everything Luce can do is a row in [`LIST`]; to add something, add a row.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use luce_api::{
    ArgInfo, Block, Caller, Code, CommandInfo, Edit, Effect, Error, Item, ItemKind, Mark, Place,
    Result, Spot, Text,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::engine::Engine;
use crate::file::{self, Birth, Facts, LuceFile};
use crate::index::{Again, Index};
use crate::{books, convert, import, now, oops};

type Run = fn(&Ask) -> Result<Value>;

/// Name, what it does, its effect, its arguments (`name:kind`, `!` when needed), and the code.
struct Command(&'static str, &'static str, Effect, &'static str, Run);

use Effect::{Changes, Deletes, Reads};

const LIST: &[Command] = &[
    Command("commands", "Everything Luce can do", Reads, "", |_| {
        Ok(json!(infos()))
    }),
    Command("info", "This Luce and its library", Reads, "", info),
    Command(
        "library.list",
        "What is in the library",
        Reads,
        "kind:text folder:text tag:text sort:text limit:number finished:yes_no",
        library_list,
    ),
    Command(
        "library.folders",
        "Every folder",
        Reads,
        "",
        library_folders,
    ),
    Command("library.trash", "What is in the trash", Reads, "", |ask| {
        Ok(json!(sorted(ask.engine.index().items(true)?, "added")))
    }),
    Command(
        "library.rebuild",
        "Read every file again and remake the search index",
        Changes,
        "",
        |ask| Ok(json!({ "items": ask.engine.look_again(true)? })),
    ),
    Command(
        "library.empty_trash",
        "Move everything in Luce's trash to the computer's Trash",
        Deletes,
        "",
        empty_trash,
    ),
    Command(
        "folder.create",
        "Make a folder",
        Changes,
        "path:text!",
        folder_create,
    ),
    Command(
        "folder.move",
        "Move or rename a folder",
        Changes,
        "path:text! to:text!",
        folder_move,
    ),
    Command(
        "folder.delete",
        "Remove an empty folder",
        Deletes,
        "path:text!",
        folder_delete,
    ),
    Command("item.get", "One item's facts", Reads, "id:text!", item_get),
    Command(
        "item.set",
        "Change an item's title, author, tags, or whether it's finished",
        Changes,
        "id:text! title:text author:text tags:list finished:yes_no",
        item_set,
    ),
    Command(
        "item.move",
        "Put an item in another folder",
        Changes,
        "id:text! folder:text!",
        item_move,
    ),
    Command(
        "item.delete",
        "Move an item to the trash",
        Deletes,
        "id:text!",
        item_delete,
    ),
    Command(
        "item.restore",
        "Bring an item back from the trash",
        Changes,
        "id:text!",
        item_restore,
    ),
    Command(
        "item.file",
        "A picture or the cover, as a file to look at",
        Reads,
        "id:text! name:text!",
        item_file,
    ),
    Command(
        "item.export",
        "An item as markdown, html, text or its original file",
        Changes,
        "id:text! format:text! to:text marks:yes_no",
        item_export,
    ),
    Command(
        "import.file",
        "Bring a book in. The file itself is copied, never touched",
        Changes,
        "path:text! folder:text on_duplicate:text",
        import_file,
    ),
    Command(
        "import.url",
        "Bring a web page in",
        Changes,
        "url:text! folder:text on_duplicate:text",
        import_url,
    ),
    Command(
        "books.search",
        "Free classics to add, by title, writer or subject",
        Reads,
        "query:text kind:text limit:number",
        books_search,
    ),
    Command(
        "books.get",
        "Fetch a free classic and put it in the library",
        Changes,
        "book:text! folder:text",
        books_get,
    ),
    Command(
        "books.refresh",
        "Ask for the latest catalogue of free classics",
        Changes,
        "",
        |ask| Ok(json!({ "new": books::refresh(ask.engine)? })),
    ),
    Command(
        "text.contents",
        "An item's chapters",
        Reads,
        "id:text!",
        |ask| Ok(json!(ask.file()?.chapters()?)),
    ),
    Command(
        "text.read",
        "A chapter's text",
        Reads,
        "id:text! chapter:number",
        text_read,
    ),
    Command(
        "place.get",
        "Your place in an item",
        Reads,
        "id:text!",
        |ask| Ok(json!(ask.file()?.place()?)),
    ),
    Command(
        "place.set",
        "Keep your place in an item",
        Changes,
        "id:text! chapter:number! spot:object!",
        place_set,
    ),
    Command(
        "mark.list",
        "Highlights and notes, newest first",
        Reads,
        "id:text limit:number",
        mark_list,
    ),
    Command(
        "mark.add",
        "Highlight words",
        Changes,
        "id:text! start:object! end:object! color:text note:text",
        mark_add,
    ),
    Command(
        "mark.set",
        "Change a highlight's colour or note",
        Changes,
        "id:text! mark:text! color:text note:text",
        mark_set,
    ),
    Command(
        "mark.delete",
        "Remove a highlight",
        Deletes,
        "id:text! mark:text!",
        mark_delete,
    ),
    Command(
        "page.create",
        "Start a page",
        Changes,
        "title:text folder:text markdown:text",
        page_create,
    ),
    Command(
        "page.edit",
        "Change a page's blocks",
        Changes,
        "id:text! version:number! edits:list!",
        page_edit,
    ),
    Command(
        "page.attach",
        "Copy a picture or any file into a page, to be shown by a block",
        Changes,
        "id:text! path:text!",
        page_attach,
    ),
    Command(
        "settings.get",
        "Settings that every Luce on this library shares",
        Reads,
        "",
        |ask| settings(ask.engine),
    ),
    Command(
        "settings.set",
        "Change settings. What is null goes back to how it was",
        Changes,
        "changes:object!",
        settings_set,
    ),
    Command(
        "search",
        "Find words anywhere",
        Reads,
        "query:text! item:text limit:number",
        search,
    ),
    Command(
        "history.list",
        "What was changed in an item, newest first",
        Reads,
        "id:text! limit:number",
        |ask| Ok(json!(ask.file()?.steps(ask.or("limit", 50)?)?)),
    ),
    Command(
        "history.undo",
        "Take back the last change in an item",
        Changes,
        "id:text!",
        |ask| step(ask, false),
    ),
    Command(
        "history.redo",
        "Put back what undo took",
        Changes,
        "id:text!",
        |ask| step(ask, true),
    ),
];

fn args_of(spec: &str) -> Vec<ArgInfo> {
    spec.split_whitespace()
        .map(|arg| {
            let (name, kind) = arg.split_once(':').expect("written as name:kind");
            ArgInfo {
                name: name.into(),
                kind: kind.trim_end_matches('!').into(),
                required: kind.ends_with('!'),
                about: about(name).into(),
            }
        })
        .collect()
}

fn about(name: &str) -> &'static str {
    match name {
        "id" => "The item's id",
        "item" => "Only in this item",
        "folder" | "path" => "A folder, or for an import the file, with / between parts",
        "book" => "A free book's id, from books.search, or its title",
        "sort" => "opened, added, title or author",
        "kind" => "book, article or page. For free books: Fiction, Horror, Poetry and so on",
        "on_duplicate" => {
            "When it's already in the library: ask (fail and say so), open, keep_both or replace"
        }
        "format" => "markdown, html, text or original",
        "to" => "Where to put it",
        "marks" => "With highlights and notes",
        "color" => "lamp, moss, rain or petal",
        "start" | "end" | "spot" => "{block, at}: a block's id, and UTF-8 bytes into its text",
        "version" => "The version you read. An older one is refused, so nobody's words are lost",
        "edits" => "A list of insert, set, move and remove. See docs/COMMANDS.md",
        "name" => "A picture's file name, or cover",
        _ => "",
    }
}

pub fn infos() -> Vec<CommandInfo> {
    LIST.iter()
        .map(|command| CommandInfo {
            name: command.0.into(),
            about: command.1.into(),
            effect: command.2,
            args: args_of(command.3),
        })
        .collect()
}

/// Whether this needs a person's yes first. Spending always does, whoever asks and whatever any
/// setting says; there is no way through here for it.
fn needs_yes(caller: Caller, effect: Effect) -> bool {
    match effect {
        Effect::Spends => true,
        Effect::Deletes | Effect::Publishes => {
            matches!(caller, Caller::Plugin | Caller::Script | Caller::Ai)
        }
        Effect::Reads | Effect::Changes => false,
    }
}

pub(crate) fn run(engine: &Arc<Engine>, caller: Caller, name: &str, args: Value) -> Result<Value> {
    let Some(command) = LIST.iter().find(|command| command.0 == name) else {
        return Err(Error::new(
            Code::BadRequest,
            format!("Luce has no command “{name}”. `commands` lists them all."),
        ));
    };
    let args = match args {
        Value::Null => Map::new(),
        Value::Object(args) => args
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .collect(),
        _ => return Err(Error::new(Code::BadRequest, "Arguments must be an object.")),
    };
    let known = args_of(command.3);
    if let Some(odd) = args
        .keys()
        .find(|name| !known.iter().any(|arg| arg.name == **name))
    {
        return Err(Error::new(
            Code::BadRequest,
            format!("{name} doesn't take “{odd}”."),
        ));
    }
    for arg in &known {
        let Some(value) = args.get(&arg.name) else {
            if arg.required {
                return Err(Error::new(
                    Code::BadRequest,
                    format!("{name} needs “{}”.", arg.name),
                ));
            }
            continue;
        };
        let fits = match arg.kind.as_str() {
            "text" => value.is_string(),
            "number" => value.is_i64() || value.is_u64(),
            "yes_no" => value.is_boolean(),
            "list" => value.is_array(),
            _ => value.is_object(),
        };
        if !fits {
            return Err(Error::new(
                Code::BadRequest,
                format!("“{}” should be a {}.", arg.name, arg.kind),
            ));
        }
    }
    if needs_yes(caller, command.2) {
        let error = Error::new(
            Code::NeedsApproval,
            format!("This needs your yes first: {}.", command.1),
        );
        return Err(error.with(json!({ "effect": command.2, "command": name })));
    }
    let ask = Ask {
        engine,
        caller,
        args,
    };
    engine.catch_up();
    match (command.4)(&ask) {
        // Moved or swapped outside Luce a moment ago. Nothing was done yet: look, and do it now.
        Err(error) if error.detail == *crate::engine::STALE => {
            engine.look_again(false)?;
            (command.4)(&ask)
        }
        done => done,
    }
}

struct Ask<'a> {
    engine: &'a Arc<Engine>,
    caller: Caller,
    args: Map<String, Value>,
}

impl Ask<'_> {
    fn maybe<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let Some(value) = self.args.get(name) else {
            return Ok(None);
        };
        serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| {
                Error::new(Code::BadRequest, format!("“{name}” isn't right: {error}."))
            })
    }

    fn get<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        self.maybe(name)?
            .ok_or_else(|| Error::new(Code::BadRequest, format!("“{name}” is missing.")))
    }

    fn or<T: DeserializeOwned>(&self, name: &str, other: T) -> Result<T> {
        Ok(self.maybe(name)?.unwrap_or(other))
    }

    fn text(&self, name: &str) -> &str {
        self.args.get(name).and_then(Value::as_str).unwrap_or("")
    }

    fn file(&self) -> Result<LuceFile> {
        self.engine.open_item(&self.engine.index(), self.text("id"))
    }

    fn tell(&self, what: &str, item: &str, detail: Value) {
        self.engine.tell(self.caller, what, Some(item), detail);
    }

    /// Changes an item's file and then tells the index and everyone listening. One at a time.
    fn change<T>(
        &self,
        again: Again,
        make: impl FnOnce(&mut LuceFile) -> Result<T>,
    ) -> Result<(T, Item)> {
        let mut index = self.engine.index();
        let mut file = self.engine.open_item(&index, self.text("id"))?;
        let title = file.facts()?.title;
        let made = make(&mut file)?;
        let new = file.facts()?.title;
        if new != title {
            // The title is saved by now, and the file's name is only for show.
            rename(self.engine, &mut file, &title, &new).ok();
        }
        let item = self.engine.keep(&mut index, &file, again)?;
        Ok((made, item))
    }
}

/// A file named after its title follows the title. One you named yourself stays.
fn rename(engine: &Engine, file: &mut LuceFile, old: &str, new: &str) -> Result<()> {
    let stem = file
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let named = crate::engine::file_name(old);
    let ours = stem
        .strip_prefix(&named)
        .is_some_and(|rest| rest.is_empty() || rest.trim().chars().all(|c| c.is_ascii_digit()));
    if let (true, Some(folder)) = (ours, file.path.parent().map(PathBuf::from)) {
        let to = engine.free_path(&folder, new, Some(&file.path));
        move_file(file, &to)?;
    }
    Ok(())
}

fn move_file(file: &mut LuceFile, to: &Path) -> Result<()> {
    if file.path != to {
        // Closed first: Windows won't move an open file.
        let from = file.path.clone();
        std::fs::rename(&from, to).map_err(oops)?;
        *file = LuceFile::open(to)?;
    }
    Ok(())
}

fn info(ask: &Ask) -> Result<Value> {
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "home": ask.engine.home,
        "items": ask.engine.index().count()?,
        "host": std::process::id(),
    }))
}

fn sorted(mut items: Vec<Item>, by: &str) -> Vec<Item> {
    match by {
        "title" => items.sort_by_cached_key(|item| item.title.to_lowercase()),
        "author" => items.sort_by_cached_key(|item| {
            (
                item.author.is_none(),
                item.author.clone().unwrap_or_default().to_lowercase(),
                item.title.to_lowercase(),
            )
        }),
        "opened" => items.sort_by_key(|item| std::cmp::Reverse(item.opened.unwrap_or(item.added))),
        _ => items.sort_by_key(|item| std::cmp::Reverse(item.added)),
    }
    items
}

fn library_list(ask: &Ask) -> Result<Value> {
    let kind: Option<ItemKind> = ask.maybe("kind")?;
    let folder: Option<String> = ask.maybe("folder")?;
    let tag: Option<String> = ask.maybe("tag")?;
    let finished: Option<bool> = ask.maybe("finished")?;
    let sort: String = ask.or("sort", "opened".into())?;
    if !matches!(sort.as_str(), "opened" | "added" | "title" | "author") {
        return Err(Error::new(
            Code::BadRequest,
            "Sort by opened, added, title or author.",
        ));
    }
    let mut items = ask.engine.index().items(false)?;
    items.retain(|item| {
        kind.is_none_or(|kind| item.kind == kind)
            && folder
                .as_ref()
                .is_none_or(|folder| item.folder == folder.trim_matches('/'))
            && tag.as_ref().is_none_or(|tag| item.tags.contains(tag))
            && finished.is_none_or(|finished| item.finished == finished)
    });
    let mut items = sorted(items, &sort);
    items.truncate(ask.or("limit", usize::MAX)?);
    Ok(json!(items))
}

fn library_folders(ask: &Ask) -> Result<Value> {
    fn into(engine: &Engine, folder: &str, out: &mut Vec<String>) {
        let Ok(path) = engine.folder(folder) else {
            return;
        };
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let inner = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) && engine.folder(&inner).is_ok() {
                out.push(inner.clone());
                into(engine, &inner, out);
            }
        }
    }
    let mut out = Vec::new();
    into(ask.engine, "", &mut out);
    out.sort_by_key(|folder| folder.to_lowercase());
    Ok(json!(out))
}

fn empty_trash(ask: &Ask) -> Result<Value> {
    let mut index = ask.engine.index();
    let mut moved = 0;
    for item in index.items(true)? {
        // Named as you know it, so it can be found in the computer's Trash.
        let path = PathBuf::from(&item.path);
        let named = ask
            .engine
            .free_path(&ask.engine.home.join(".trash"), &item.title, Some(&path));
        std::fs::rename(&path, &named).map_err(oops)?;
        if let Err(error) = throw_away(&named) {
            std::fs::rename(&named, &path).ok();
            return Err(error);
        }
        index.forget(&item.id)?;
        moved += 1;
        ask.tell("item.gone", &item.id, Value::Null);
    }
    Ok(json!({ "moved": moved }))
}

fn throw_away(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut trash = trash::TrashContext::default();
        // Asking Finder instead would make macOS ask you whether Luce may control it.
        trash.set_delete_method(DeleteMethod::NsFileManager);
        trash.delete(path).map_err(oops)
    }
    #[cfg(not(target_os = "macos"))]
    trash::delete(path).map_err(oops)
}

fn folder_create(ask: &Ask) -> Result<Value> {
    let path = named(ask.text("path"))?;
    std::fs::create_dir_all(ask.engine.folder(path)?).map_err(oops)?;
    ask.engine
        .tell(ask.caller, "folder.changed", None, json!({ "path": path }));
    Ok(json!({ "path": path }))
}

fn named(path: &str) -> Result<&str> {
    let path = path.trim_matches('/');
    if path.is_empty() {
        Err(Error::new(Code::BadRequest, "The folder needs a name."))
    } else {
        Ok(path)
    }
}

fn folder_move(ask: &Ask) -> Result<Value> {
    let (path, to) = (named(ask.text("path"))?, named(ask.text("to"))?);
    let (from, into) = (ask.engine.folder(path)?, ask.engine.folder(to)?);
    if !from.is_dir() {
        return Err(Error::new(
            Code::NotFound,
            format!("There is no folder “{path}”."),
        ));
    }
    if into.starts_with(&from) && into != from {
        return Err(Error::new(
            Code::BadRequest,
            "A folder can't go inside itself.",
        ));
    }
    // On a Mac, “Books” and “books” are one folder, and changing the case is still a rename.
    let same = into
        .canonicalize()
        .ok()
        .is_some_and(|into| from.canonicalize().ok() == Some(into));
    if into.exists() && !same {
        return Err(Error::new(
            Code::BadRequest,
            format!("There already is a folder “{to}”."),
        ));
    }
    {
        let _still = ask.engine.index();
        if let Some(above) = into.parent() {
            std::fs::create_dir_all(above).map_err(oops)?;
        }
        std::fs::rename(&from, &into).map_err(oops)?;
    }
    ask.engine.look_again(false)?;
    ask.engine.tell(
        ask.caller,
        "folder.changed",
        None,
        json!({ "path": to, "from": path }),
    );
    Ok(json!({ "path": to }))
}

fn folder_delete(ask: &Ask) -> Result<Value> {
    let path = named(ask.text("path"))?;
    let full = ask.engine.folder(path)?;
    if !full.is_dir() {
        return Err(Error::new(
            Code::NotFound,
            format!("There is no folder “{path}”."),
        ));
    }
    // Finder leaves this in folders it has shown.
    let empty = std::fs::read_dir(&full)
        .map_err(oops)?
        .flatten()
        .all(|entry| entry.file_name() == ".DS_Store");
    if !empty {
        return Err(Error::new(
            Code::BadRequest,
            format!("“{path}” isn't empty. Move or delete what is in it first."),
        ));
    }
    std::fs::remove_file(full.join(".DS_Store")).ok();
    std::fs::remove_dir(&full).map_err(oops)?;
    ask.engine.tell(
        ask.caller,
        "folder.changed",
        None,
        json!({ "path": path, "gone": true }),
    );
    Ok(json!({}))
}

fn item_get(ask: &Ask) -> Result<Value> {
    Ok(json!(
        ask.engine.find(&ask.engine.index(), ask.text("id"))?.0
    ))
}

fn item_set(ask: &Ask) -> Result<Value> {
    let title: Option<String> = ask.maybe("title")?;
    let author: Option<String> = ask.maybe("author")?;
    let tags: Option<Vec<String>> = ask.maybe("tags")?;
    let finished: Option<bool> = ask.maybe("finished")?;
    let label = match (&title, &author, &tags, finished) {
        (Some(_), ..) => "Renamed",
        (_, Some(_), ..) => "Changed the author",
        (_, _, Some(_), _) => "Changed tags",
        (.., Some(true)) => "Finished",
        (.., Some(false)) => "Marked as not finished",
        _ => {
            return Err(Error::new(
                Code::BadRequest,
                "Say what to change: title, author, tags or finished.",
            ));
        }
    };
    let ((), item) = ask.change(Again::Changed, |file| {
        file.change(label, None, |change| {
            let mut facts = change.facts()?;
            if let Some(title) = title {
                facts.title = title.trim().to_string();
            }
            if let Some(author) = author {
                facts.author = Some(author.trim().to_string()).filter(|author| !author.is_empty());
            }
            if let Some(tags) = tags {
                facts.tags = Vec::new();
                for tag in tags
                    .iter()
                    .map(|tag| tag.trim().trim_start_matches('#'))
                    .filter(|tag| !tag.is_empty())
                {
                    if !facts.tags.iter().any(|have| have == tag) {
                        facts.tags.push(tag.into());
                    }
                }
            }
            facts.finished = finished.unwrap_or(facts.finished);
            change.set_facts(&facts)
        })
    })?;
    ask.tell("item.changed", &item.id, Value::Null);
    Ok(json!(item))
}

fn item_move(ask: &Ask) -> Result<Value> {
    let folder = ask.engine.folder(ask.text("folder"))?;
    std::fs::create_dir_all(&folder).map_err(oops)?;
    let ((), item) = ask.change(Again::Nothing, |file| {
        if file.path.parent() == Some(&folder) {
            return Ok(());
        }
        let title = file
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let to = ask.engine.free_path(&folder, &title, None);
        move_file(file, &to)
    })?;
    ask.tell("item.changed", &item.id, Value::Null);
    Ok(json!(item))
}

fn item_delete(ask: &Ask) -> Result<Value> {
    let id = ask.text("id");
    put_in_trash(ask.engine, &mut ask.engine.index(), id)?;
    ask.tell("item.trashed", id, Value::Null);
    Ok(json!({}))
}

fn put_in_trash(engine: &Engine, index: &mut Index, id: &str) -> Result<()> {
    let mut file = engine.open_item(index, id)?;
    file.set_state("trashed_from", &engine.item(&file, false)?.folder)?;
    let to = engine.free_path(&engine.home.join(".trash"), id, None);
    move_file(&mut file, &to)?;
    engine.keep_as(index, &file, true, Again::Nothing).map(drop)
}

fn item_restore(ask: &Ask) -> Result<Value> {
    let mut index = ask.engine.index();
    let (item, trashed) = ask.engine.find(&index, ask.text("id"))?;
    if !trashed {
        return Ok(json!(item));
    }
    let mut file = LuceFile::open(Path::new(&item.path))?;
    let folder = ask
        .engine
        .folder(&item.folder)
        .unwrap_or_else(|_| ask.engine.home.clone());
    std::fs::create_dir_all(&folder).map_err(oops)?;
    let to = ask.engine.free_path(&folder, &item.title, None);
    move_file(&mut file, &to)?;
    file.clear_state("trashed_from")?;
    let item = ask.engine.keep(&mut index, &file, Again::Nothing)?;
    drop(index);
    ask.tell("item.restored", &item.id, Value::Null);
    Ok(json!(item))
}

fn item_file(ask: &Ask) -> Result<Value> {
    let name = ask.text("name");
    let file = ask.file()?;
    let key = if name == "cover" {
        "cover".to_string()
    } else {
        format!("picture/{name}")
    };
    // The name comes from the book, so it never becomes a path.
    let end: String = Path::new(name)
        .extension()
        .and_then(|end| end.to_str())
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(5)
        .collect();
    let folder = ask.engine.home.join(".index/cache").join(&file.birth.id);
    // A cover has no name to end with, so what it is says it.
    let cover = if name == "cover" {
        file.data(&key)?
    } else {
        None
    };
    let end = cover
        .as_deref()
        .map_or(end, |cover| picture_kind(cover).into());
    let path = folder.join(format!("{}.{end}", short_hash(&key)));
    if !path.exists() {
        let data = file.data(&key)?.ok_or_else(|| {
            Error::new(
                Code::NotFound,
                format!("There is no picture “{name}” here."),
            )
        })?;
        std::fs::create_dir_all(&folder).map_err(oops)?;
        let part = folder.join(format!(".{}", crate::new_id()));
        std::fs::write(&part, data)
            .and_then(|()| std::fs::rename(&part, &path))
            .map_err(oops)?;
    }
    Ok(json!({ "path": path }))
}

fn picture_kind(data: &[u8]) -> &'static str {
    let head = &data[..data.len().min(512)];
    match head {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, ..] => "jpg",
        [b'G', b'I', b'F', ..] => "gif",
        [b'R', b'I', b'F', b'F', ..] => "webp",
        [b'B', b'M', ..] => "bmp",
        _ if String::from_utf8_lossy(head).contains("<svg") => "svg",
        _ => "",
    }
}

fn short_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn item_export(ask: &Ask) -> Result<Value> {
    let file = ask.file()?;
    let to = ask
        .args
        .get("to")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    // A file put in the library could be one Luce runs, such as init.lua.
    if let Some(folder) = to
        .as_ref()
        .and_then(|to| to.parent())
        .and_then(|folder| folder.canonicalize().ok())
        && ask
            .engine
            .home
            .canonicalize()
            .is_ok_and(|home| folder.starts_with(home))
    {
        return Err(Error::new(
            Code::BadRequest,
            "Export to a folder outside the library.",
        ));
    }
    let marks = if ask.or("marks", false)? {
        file.marks()?
    } else {
        Vec::new()
    };
    let mut blocks = Vec::new();
    let read = |blocks: &mut Vec<Block>| -> Result<()> {
        for chapter in file.chapters()? {
            blocks.extend(file.blocks(chapter.index)?);
        }
        Ok(())
    };
    let facts = file.facts()?;
    let data = match ask.text("format") {
        "markdown" => {
            read(&mut blocks)?;
            let head = if facts.title.is_empty() {
                String::new()
            } else {
                convert::markdown_title(&facts.title) + "\n\n"
            };
            (head + &convert::to_markdown(&blocks, &marks)).into_bytes()
        }
        "html" => {
            read(&mut blocks)?;
            convert::to_html(&facts.title, &blocks).into_bytes()
        }
        "text" => {
            read(&mut blocks)?;
            convert::to_text(&blocks).into_bytes()
        }
        "original" => {
            let none = || {
                Error::new(
                    Code::NotFound,
                    "This wasn't made from a file, so there is no original.",
                )
            };
            let name = file
                .data_names()?
                .into_iter()
                .find(|name| name.starts_with("original."))
                .ok_or_else(none)?;
            if to.is_none() {
                return Err(Error::new(
                    Code::BadRequest,
                    "Say where to put the original, with “to”.",
                ));
            }
            file.data(&name)?.ok_or_else(none)?
        }
        _ => {
            return Err(Error::new(
                Code::BadRequest,
                "Export as markdown, html, text or original.",
            ));
        }
    };
    let Some(to) = to else {
        return Ok(json!({ "text": String::from_utf8_lossy(&data) }));
    };
    if !to.is_absolute() {
        return Err(Error::new(Code::BadRequest, "“to” must be a full path."));
    }
    // Never over something that is there.
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&to)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => Error::new(
                Code::BadRequest,
                format!("There already is a file at {}.", to.display()),
            ),
            _ => Error::new(
                Code::BadRequest,
                format!("Luce can't write to {}: {error}.", to.display()),
            ),
        })?;
    // Pictures go along, in a folder beside it, and the text points to them there.
    let mut data = data;
    if matches!(ask.text("format"), "markdown" | "html") {
        let folder = to.with_file_name(format!(
            "{} files",
            to.file_stem().unwrap_or_default().to_string_lossy()
        ));
        let mut text = String::from_utf8(data).map_err(oops)?;
        for name in file.data_names()? {
            let Some(name) = name.strip_prefix("picture/") else {
                continue;
            };
            let safe = crate::engine::file_name(name);
            let pointed = match ask.text("format") {
                "html" if text.contains(&format!("src=\"{name}\"")) => format!("src=\"{name}\""),
                "html" => format!("href=\"{name}\""),
                _ => format!("](<{name}>)"),
            };
            if !text.contains(&pointed) || safe != name {
                continue;
            }
            std::fs::create_dir_all(&folder).map_err(oops)?;
            std::fs::write(
                folder.join(&safe),
                file.data(&format!("picture/{name}"))?.unwrap_or_default(),
            )
            .map_err(oops)?;
            let beside = format!(
                "{}/{name}",
                folder.file_name().unwrap_or_default().to_string_lossy()
            );
            text = text.replace(&pointed, &pointed.replace(name, &beside));
        }
        data = text.into_bytes();
    }
    std::io::Write::write_all(&mut out, &data).map_err(|error| {
        // Half a file would look like a whole one, and be in the way of the next try.
        std::fs::remove_file(&to).ok();
        oops(error)
    })?;
    Ok(json!({ "path": to }))
}

/// What to do about an import whose source is already here. `None` goes on importing.
fn duplicate(ask: &Ask, source: &str) -> Result<Option<Item>> {
    let choice = ask.or("on_duplicate", "ask".to_string())?;
    if !matches!(choice.as_str(), "ask" | "open" | "keep_both" | "replace") {
        return Err(Error::new(
            Code::BadRequest,
            "“on_duplicate” is ask, open, keep_both or replace.",
        ));
    }
    let index = ask.engine.index();
    let Some(id) = index.by_source(source)? else {
        return Ok(None);
    };
    let (item, _) = ask.engine.find(&index, &id)?;
    match choice.as_str() {
        "ask" => Err(Error::new(
            Code::Duplicate,
            format!("“{}” is already in your library.", item.title),
        )
        .with(json!({ "existing": item }))),
        "open" => Ok(Some(item)),
        _ => Ok(None),
    }
}

fn add(
    ask: &Ask,
    source: String,
    parsed: &luce_ingest::Parsed,
    original: Option<(&str, &[u8])>,
) -> Result<Value> {
    let folder = ask.engine.folder(ask.text("folder"))?;
    std::fs::create_dir_all(&folder).map_err(oops)?;
    let (birth, facts) = import::birth(parsed, source);
    let (item, replaced) = {
        let mut index = ask.engine.index();
        let replaced = if ask.text("on_duplicate") == "replace" {
            index.by_source(birth.source.as_deref().unwrap_or_default())?
        } else {
            None
        };
        // Someone else may have brought the same book in while this one was being read.
        if ask.or("on_duplicate", "ask".to_string())? == "ask"
            && let Some(id) = index.by_source(birth.source.as_deref().unwrap_or_default())?
        {
            let item = ask.engine.find(&index, &id)?.0;
            return Err(Error::new(
                Code::Duplicate,
                format!("“{}” is already in your library.", item.title),
            )
            .with(json!({ "existing": item })));
        }
        let path = ask.engine.free_path(&folder, &facts.title, None);
        let file = LuceFile::create(&path, birth, &facts, |tx| {
            import::fill(tx, parsed, original)
        })?;
        let item = ask.engine.keep(&mut index, &file, Again::Everything)?;
        // The old one goes to the trash, with its highlights, only once the new one is safe.
        if let Some(old) = &replaced {
            put_in_trash(ask.engine, &mut index, old)?;
        }
        (item, replaced)
    };
    ask.tell("item.added", &item.id, Value::Null);
    if let Some(old) = replaced {
        ask.tell("item.trashed", &old, Value::Null);
    }
    Ok(json!({ "item": item, "already": false }))
}

fn import_file(ask: &Ask) -> Result<Value> {
    let path = PathBuf::from(ask.text("path"));
    if !path.is_absolute() {
        return Err(Error::new(Code::BadRequest, "Give the file's full path."));
    }
    ask.engine.folder(ask.text("folder"))?;
    let before = crate::index::stamp(&path);
    let source = import::hash_file(&path)?;
    if let Some(item) = duplicate(ask, &source)? {
        return Ok(json!({ "item": item, "already": true }));
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let parsed = read_book(ask, &path, &name)?;
    let data = std::fs::read(&path).map_err(oops)?;
    if crate::index::stamp(&path) != before {
        return Err(Error::new(
            Code::Unreadable,
            format!("{name} was changed while Luce was reading it. Try again."),
        ));
    }
    let end = path
        .extension()
        .and_then(|end| end.to_str())
        .unwrap_or("bin")
        .to_ascii_lowercase();
    add(ask, source, &parsed, Some((&end, &data)))
}

/// Reads a book file, telling how far it is. `doing`: `reading`, `model` (fetching the page
/// reader, in bytes) or `pages` (reading pictures of pages).
fn read_book(ask: &Ask, path: &Path, name: &str) -> Result<luce_ingest::Parsed> {
    let tell = |doing: &str, done: usize, of: usize| {
        ask.engine.tell(
            ask.caller,
            "import.progress",
            None,
            json!({ "name": name, "doing": doing, "done": done, "of": of }),
        );
    };
    tell("reading", 0, 1);
    import::read(path, &ask.engine.home.join(".index/models"), &tell)
}

fn import_url(ask: &Ask) -> Result<Value> {
    let url = ask.text("url").trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(Error::new(
            Code::BadRequest,
            "Give a web address that starts with https://.",
        ));
    }
    ask.engine.folder(ask.text("folder"))?;
    let source = url
        .split('#')
        .next()
        .unwrap_or(url)
        .trim_end_matches('/')
        .to_string();
    if let Some(item) = duplicate(ask, &source)? {
        return Ok(json!({ "item": item, "already": true }));
    }
    ask.engine.tell(
        ask.caller,
        "import.progress",
        None,
        json!({ "name": url, "doing": "reading", "done": 0, "of": 1 }),
    );
    let mut parsed = luce_ingest::fetch_article(url).map_err(import::unreadable)?;
    luce_ingest::fetch_pictures(&mut parsed);
    // The address was a book file and not a page: it is read as a file is, scans too.
    if let Some((end, data)) = parsed.original_file.take() {
        let end: String = end.chars().filter(char::is_ascii_alphanumeric).collect();
        let path = ask
            .engine
            .home
            .join(".index/cache")
            .join(format!("{}.{end}", crate::new_id()));
        std::fs::write(&path, &data).map_err(oops)?;
        let read = read_book(ask, &path, url);
        std::fs::remove_file(&path).ok();
        return add(ask, source, &read?, Some((&end, &data)));
    }
    add(ask, source, &parsed, None)
}

fn books_search(ask: &Ask) -> Result<Value> {
    let shelf = books::catalogue(ask.engine);
    let found = shelf.search(ask.text("query"), ask.text("kind"))?;
    let of = found.len();
    let index = ask.engine.index();
    let shown = found.into_iter().take(ask.or("limit", 50)?).map(|book| {
        let item = index.by_source(&book.source())?;
        Ok(book.told(item))
    });
    Ok(json!({ "books": shown.collect::<Result<Vec<_>>>()?, "of": of }))
}

fn books_get(ask: &Ask) -> Result<Value> {
    ask.engine.folder(ask.text("folder"))?;
    let shelf = books::catalogue(ask.engine);
    let book = shelf.get(ask.text("book"))?;
    let here = |existing: Item| Ok(json!({ "item": existing, "already": true }));
    let source = book.source();
    let had = {
        let index = ask.engine.index();
        index
            .by_source(&source)?
            .map(|id| ask.engine.find(&index, &id))
            .transpose()?
    };
    if let Some((item, _)) = had {
        return here(item);
    }
    let tell = |done: u64| {
        ask.engine.tell(
            ask.caller,
            "import.progress",
            None,
            json!({ "name": book.title, "doing": "fetching", "done": done, "of": 0 }),
        );
    };
    let data = std::thread::scope(|both| {
        // Someone who fetches a book is online and doesn't mind: the time to look for new ones.
        both.spawn(|| books::refresh_when_old(ask.engine));
        book.fetch(&tell)
    })?;
    let path = ask
        .engine
        .home
        .join(".index/cache")
        .join(format!("{}.epub", crate::new_id()));
    std::fs::write(&path, &data).map_err(oops)?;
    let read = read_book(ask, &path, &book.title);
    std::fs::remove_file(&path).ok();
    match add(ask, source, &read?, Some(("epub", &data))) {
        // Asked for twice at once.
        Err(error) if error.code == Code::Duplicate => {
            here(serde_json::from_value(error.detail["existing"].clone()).map_err(oops)?)
        }
        done => done,
    }
}

fn text_read(ask: &Ask) -> Result<Value> {
    let mut index = ask.engine.index();
    let file = ask.engine.open_item(&index, ask.text("id"))?;
    let mut chapters = file.chapters()?;
    let at: usize = match ask.maybe("chapter")? {
        Some(at) => at,
        None => file.place()?.chapter as usize,
    };
    let of = chapters.len() as u32;
    if at >= chapters.len() {
        return Err(Error::new(
            Code::NotFound,
            format!("There is no chapter {at}. This has {of}, counted from 0."),
        ));
    }
    // Opened today is enough; reading on shouldn't write to the disk at every chapter.
    if matches!(ask.caller, Caller::App | Caller::Terminal)
        && file
            .state::<i64>("opened")?
            .is_none_or(|opened| now() - opened > 60_000)
    {
        file.set_state("opened", &now())?;
        ask.engine.keep(&mut index, &file, Again::Nothing)?;
    }
    let text = Text {
        item: file.birth.id.clone(),
        chapter: chapters.swap_remove(at),
        of,
        blocks: file.blocks(at as u32)?,
        version: file.version()?,
    };
    Ok(json!(text))
}

fn place_set(ask: &Ask) -> Result<Value> {
    let chapter: u32 = ask.get("chapter")?;
    let spot: Spot = ask.get("spot")?;
    let (place, item) = ask.change(Again::Nothing, |file| {
        let chapters = file.chapters()?;
        let here = chapters
            .get(chapter as usize)
            .ok_or_else(|| Error::new(Code::NotFound, format!("There is no chapter {chapter}.")))?;
        let mut read = 0;
        let mut found = false;
        for block in file.blocks(chapter)? {
            if block.id == spot.block {
                let at = block.text.floor_char_boundary(spot.at as usize);
                read += file::words(&block.text[..at]);
                found = true;
                break;
            }
            read += file::words(&block.text);
        }
        if !found {
            return Err(Error::new(
                Code::NotFound,
                format!("There is no block {} in that chapter.", spot.block),
            ));
        }
        let before = file::all_words(&chapters[..chapter as usize]);
        let all = file::all_words(&chapters);
        let progress = before.saturating_add(read.min(here.words)) as f64 / all.max(1) as f64;
        let place = Place {
            chapter,
            spot,
            progress: progress.min(1.0),
        };
        file.set_state("place", &place)?;
        file.set_state("opened", &now())?;
        Ok(place)
    })?;
    ask.tell("place.moved", &item.id, json!(place));
    Ok(json!(place))
}

fn mark_list(ask: &Ask) -> Result<Value> {
    let index = ask.engine.index();
    let mut marks = match ask.maybe::<String>("id")? {
        Some(id) => ask.engine.open_item(&index, &id)?.marks()?,
        None => {
            let mut all = Vec::new();
            for item in index
                .items(false)?
                .into_iter()
                .filter(|item| item.marks > 0)
            {
                // One damaged file doesn't hide the rest.
                all.extend(
                    LuceFile::open(Path::new(&item.path))
                        .and_then(|file| file.marks())
                        .unwrap_or_default(),
                );
            }
            all
        }
    };
    marks.sort_by_key(|mark| std::cmp::Reverse(mark.created));
    marks.truncate(ask.or("limit", usize::MAX)?);
    Ok(json!(marks))
}

fn color(color: &str) -> Result<String> {
    if matches!(color, "lamp" | "moss" | "rain" | "petal") {
        return Ok(color.into());
    }
    Err(Error::new(
        Code::BadRequest,
        "A highlight is lamp, moss, rain or petal.",
    ))
}

fn mark_add(ask: &Ask) -> Result<Value> {
    let start: Spot = ask.get("start")?;
    let end: Spot = ask.get("end")?;
    let color = color(&ask.or("color", "lamp".to_string())?)?;
    let note: String = ask.or("note", String::new())?;
    let (mark, item) = ask.change(Again::Changed, |file| {
        let missing =
            |id: &str| Error::new(Code::NotFound, format!("There is no block {id} here."));
        let (chapter, first) = file
            .block(&start.block)?
            .ok_or_else(|| missing(&start.block))?;
        let (last_chapter, last) = file.block(&end.block)?.ok_or_else(|| missing(&end.block))?;
        if chapter != last_chapter {
            return Err(Error::new(
                Code::BadRequest,
                "A highlight stays inside one chapter.",
            ));
        }
        if !file::fits(&first, &start) || !file::fits(&last, &end) {
            return Err(Error::new(
                Code::BadRequest,
                "A highlight must start and end between letters.",
            ));
        }
        let blocks = file.blocks(chapter)?;
        let at = |id: &str| {
            blocks
                .iter()
                .position(|block| block.id == id)
                .expect("found just now")
        };
        let (from, to) = (at(&start.block), at(&end.block));
        if (from, start.at) >= (to, end.at) {
            return Err(Error::new(
                Code::BadRequest,
                "A highlight must end after it starts.",
            ));
        }
        let mut quote = Vec::new();
        for (n, block) in blocks[from..=to].iter().enumerate() {
            let low = if n == 0 { start.at as usize } else { 0 };
            let high = if from + n == to {
                end.at as usize
            } else {
                block.text.len()
            };
            quote.push(&block.text[low..high]);
        }
        let mark = Mark {
            id: crate::new_id(),
            item: file.birth.id.clone(),
            chapter,
            quote: quote.join("\n"),
            start,
            end,
            color,
            note,
            created: now(),
            changed: now(),
        };
        file.change("Highlighted", None, |change| change.set_mark(&mark))?;
        Ok(mark)
    })?;
    ask.tell("mark.added", &item.id, json!({ "mark": mark.id }));
    Ok(json!(mark))
}

fn a_mark(file: &LuceFile, id: &str) -> Result<Mark> {
    file.marks()?
        .into_iter()
        .find(|mark| mark.id == id)
        .ok_or_else(|| Error::new(Code::NotFound, "That highlight isn't there any more."))
}

fn mark_set(ask: &Ask) -> Result<Value> {
    let new_color = ask
        .maybe::<String>("color")?
        .map(|name| color(&name))
        .transpose()?;
    let note: Option<String> = ask.maybe("note")?;
    let (mark, item) = ask.change(Again::Changed, |file| {
        let mut mark = a_mark(file, ask.text("mark"))?;
        let label = if note.is_some() {
            "Wrote a note"
        } else {
            "Changed a highlight"
        };
        mark.color = new_color.unwrap_or(mark.color);
        mark.note = note.unwrap_or(mark.note);
        mark.changed = now();
        let joins = format!("note {}", mark.id);
        file.change(label, Some(&joins), |change| change.set_mark(&mark))?;
        Ok(mark)
    })?;
    ask.tell("mark.changed", &item.id, json!({ "mark": mark.id }));
    Ok(json!(mark))
}

fn mark_delete(ask: &Ask) -> Result<Value> {
    let id = ask.text("mark");
    let ((), item) = ask.change(Again::Changed, |file| {
        a_mark(file, id)?;
        file.change("Removed a highlight", None, |change| change.remove_mark(id))
    })?;
    ask.tell("mark.deleted", &item.id, json!({ "mark": id }));
    Ok(json!({}))
}

fn page_create(ask: &Ask) -> Result<Value> {
    let folder = ask.engine.folder(ask.text("folder"))?;
    std::fs::create_dir_all(&folder).map_err(oops)?;
    let mut blocks = convert::from_markdown(ask.text("markdown"));
    let mut title = ask.text("title").trim().to_string();
    // A page whose text opens with its title has it once, not twice.
    if let Some(first) = blocks.first()
        && first.kind == "heading"
        && first.props.get("level") == Some(&json!(1))
        && (title.is_empty() || title == first.text)
    {
        title = blocks.remove(0).text;
    }
    if blocks.is_empty() {
        blocks.push(Block {
            id: crate::new_id(),
            kind: "paragraph".into(),
            ..Block::default()
        });
    }
    let birth = Birth {
        id: crate::new_id(),
        kind: ItemKind::Page,
        format: None,
        source: None,
        added: now(),
    };
    let item = {
        let mut index = ask.engine.index();
        let path = ask.engine.free_path(&folder, &title, None);
        let file = LuceFile::create(
            &path,
            birth,
            &Facts {
                title,
                ..Facts::default()
            },
            |tx| {
                blocks
                    .iter()
                    .enumerate()
                    .try_for_each(|(at, block)| file::put_block(tx, 0, at, block))
            },
        )?;
        ask.engine.keep(&mut index, &file, Again::Everything)?
    };
    ask.tell("item.added", &item.id, Value::Null);
    Ok(json!(item))
}

fn page_edit(ask: &Ask) -> Result<Value> {
    let edits: Vec<Edit> = ask.get("edits")?;
    let version: i64 = ask.get("version")?;
    // A run of typing in one block is one step.
    let (label, joins) = match edits.as_slice() {
        [
            Edit::Set {
                id,
                kind: None,
                text: Some(_),
                ..
            },
        ] => ("Typed", Some(format!("type {id}"))),
        [Edit::Set { .. }] => ("Changed a block", None),
        [Edit::Insert { .. }] => ("Added a block", None),
        [Edit::Move { .. }] => ("Moved a block", None),
        [Edit::Remove { .. }] => ("Removed a block", None),
        _ => ("Edited", None),
    };
    let ((version, ids), item) = ask.change(Again::Changed, |file| {
        if file.birth.kind != ItemKind::Page {
            return Err(Error::new(
                Code::BadRequest,
                "A book's own text is never changed. Write a note or a page instead.",
            ));
        }
        let ids = file.change(label, joins.as_deref(), |change| {
            if change.version()? != version {
                return Err(Error::new(
                    Code::Conflict,
                    "This page changed since you read it. Read it again.",
                )
                .with(json!({ "version": change.version()? })));
            }
            let mut ids = Vec::new();
            for edit in &edits {
                match edit {
                    Edit::Insert { block, after } => {
                        ids.push(change.insert(block, after.as_deref())?)
                    }
                    Edit::Set {
                        id,
                        kind,
                        text,
                        props,
                    } => change.set(id, kind.as_deref(), text.as_deref(), props)?,
                    Edit::Move { id, parent, after } => {
                        change.move_block(id, parent.as_deref(), after.as_deref())?
                    }
                    Edit::Remove { id } => change.remove(id)?,
                }
            }
            Ok(ids)
        })?;
        Ok((file.version()?, ids))
    })?;
    ask.tell("text.changed", &item.id, json!({ "version": version }));
    Ok(json!({ "version": version, "ids": ids }))
}

/// Answers `{file, kind, name, size, width?, height?}`. Put `file` in a block's
/// `picture: {file, alt, width, height}`, or as `file` of a video, audio or file block.
fn page_attach(ask: &Ask) -> Result<Value> {
    const LARGEST: u64 = 500 << 20;
    let path = PathBuf::from(ask.text("path"));
    if !path.is_absolute() {
        return Err(Error::new(Code::BadRequest, "Give the file's full path."));
    }
    let hash = import::hash_file(&path)?;
    let size = std::fs::metadata(&path).map_err(oops)?.len();
    if size > LARGEST {
        return Err(Error::new(
            Code::BadRequest,
            "That file is over 500 MB. Link to it instead.",
        ));
    }
    let data = std::fs::read(&path).map_err(oops)?;
    let end = path
        .extension()
        .and_then(|end| end.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let end: String = end
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(5)
        .collect();
    let picture = imagesize::blob_size(&data).ok();
    let kind = match end.as_str() {
        _ if picture.is_some() => "image",
        "mp4" | "mov" | "webm" | "m4v" | "mkv" => "video",
        "mp3" | "m4a" | "wav" | "flac" | "ogg" | "aac" | "opus" => "audio",
        "pdf" => "pdf",
        _ => "file",
    };
    let file = if end.is_empty() {
        hash[..24].to_string()
    } else {
        format!("{}.{end}", &hash[..24])
    };
    let ((), _) = ask.change(Again::Nothing, |page| {
        if page.birth.kind != ItemKind::Page {
            return Err(Error::new(
                Code::BadRequest,
                "Only your own pages take pictures and files.",
            ));
        }
        let key = format!("picture/{file}");
        if page.has_data(&key)? {
            Ok(())
        } else {
            page.add_data(&key, &data)
        }
    })?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut out = json!({ "file": file, "kind": kind, "name": name, "size": size });
    if let Some(picture) = picture {
        out["width"] = json!(picture.width);
        out["height"] = json!(picture.height);
    }
    Ok(out)
}

fn settings(engine: &Engine) -> Result<Value> {
    match std::fs::read(engine.home.join("settings.json")) {
        Ok(text) => match serde_json::from_slice::<Value>(&text) {
            Ok(value) if value.is_object() => Ok(value),
            // Never written over while a person may be mending it.
            _ => Err(Error::new(
                Code::Unreadable,
                "settings.json has a mistake in it. Mend it or delete it.",
            )),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(oops(error)),
    }
}

fn settings_set(ask: &Ask) -> Result<Value> {
    let changes: Map<String, Value> = ask.get("changes")?;
    let now = {
        let _one_at_a_time = ask.engine.index();
        let mut all = settings(ask.engine)?;
        let held = all.as_object_mut().expect("checked when read");
        for (name, value) in &changes {
            if value.is_null() {
                held.remove(name);
            } else {
                held.insert(name.clone(), value.clone());
            }
        }
        let part = ask.engine.home.join(".index/settings.new");
        let text = serde_json::to_string_pretty(&all).map_err(oops)? + "\n";
        std::fs::write(&part, text)
            .and_then(|()| std::fs::rename(&part, ask.engine.home.join("settings.json")))
            .map_err(oops)?;
        all
    };
    ask.engine
        .tell(ask.caller, "settings.changed", None, json!(changes));
    Ok(now)
}

fn search(ask: &Ask) -> Result<Value> {
    let index = ask.engine.index();
    let mut hits = index.search(
        ask.text("query"),
        ask.maybe::<String>("item")?.as_deref(),
        ask.or("limit", 50usize)?.min(1000),
    )?;
    let mut chapters: std::collections::HashMap<String, Vec<luce_api::Chapter>> =
        Default::default();
    for hit in &mut hits {
        if !chapters.contains_key(&hit.item) {
            let found = ask
                .engine
                .open_item(&index, &hit.item)
                .and_then(|file| file.chapters())
                .unwrap_or_default();
            chapters.insert(hit.item.clone(), found);
        }
        if let Some(chapter) = chapters[&hit.item].get(hit.chapter as usize) {
            hit.chapter_title = chapter.title.clone();
        }
    }
    Ok(json!(hits))
}

fn step(ask: &Ask, redo: bool) -> Result<Value> {
    let (step, item) = ask.change(Again::Changed, |file| file.step(redo))?;
    // Whatever it was, everyone showing this item reads it again.
    ask.tell(
        "text.changed",
        &item.id,
        json!({ "step": step.label, "redo": redo }),
    );
    ask.tell("item.changed", &item.id, Value::Null);
    Ok(json!(step))
}
