//! Everything a person can do, once: its name, its keys and where it counts. The key handling,
//! the command bar and the list of keys all read this one table, so none can fall behind.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::flow::face;

/// Something asked of the app: by a key, a click or the command bar.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    // Anywhere
    Home,
    Library,
    Commands,
    Search,
    Keys,
    Theme,
    Quit,
    Close,
    Undo,
    Redo,
    Open(String),
    /// The nth row of whatever list is in front.
    Row(usize),
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    First,
    Last,
    Enter,
    // Library
    Filter(usize),
    /// All, books, articles, writing: the next, or the one before.
    NextKind(bool),
    /// The classics anyone may have.
    FreeBooks,
    FreeAt(usize),
    FreeKind(&'static str),
    Folders,
    Folder(Option<String>),
    Sort,
    SortBy(usize),
    Grid,
    Trash,
    EmptyTrash,
    EmptyTrashNow,
    Add,
    Import {
        source: String,
        duplicate: &'static str,
    },
    NewPage,
    Rename,
    Author,
    Tags,
    Move,
    MoveTo(String),
    Delete,
    Restore,
    RestoreId(String),
    Finished,
    Details,
    Export,
    NewFolder,
    /// A new folder, and this item into it.
    NewFolderFor(String),
    RenameFolder,
    DeleteFolder,
    // Reader
    Next,
    Prev,
    NextChapter,
    PrevChapter,
    ChapterStart,
    ChapterEnd,
    Chapter(u32),
    Contents,
    Notes,
    MarkAt(usize),
    Find,
    Hit(usize),
    NextHit,
    PrevHit,
    Links,
    GoBack,
    Bars,
    Wider,
    Narrower,
    Air,
    Select,
    // A selection in the reader
    ByLetter,
    ByWord,
    BySentence,
    ByParagraph,
    Grow,
    GrowLeft,
    GrowRight,
    GrowUp,
    GrowDown,
    Mark(usize),
    Note,
    Copy,
    Unmark,
    // Writer
    Style(u16),
    Link,
    /// All that can be done to what the caret is on.
    Turn,
    TurnBlock,
    TurnTo(&'static str, u8),
    MoveUp,
    MoveDown,
    Tick,
    Duplicate,
    Cut,
    SelectAll,
    Save,
    Menu(usize),
    Table(crate::writer::Table),
    /// Another column or tab beside this one.
    Beside,
    PartGone,
    Unhold,
    /// As if this key were pressed: what a click on a hint does.
    Press(&'static str),
    /// Opens the list of blocks, as typing / does.
    Blocks,
    /// Goes on under what the caret is in.
    Below,
    DropBlock,
    /// Opens what is under the caret: a link, a page, a file.
    Follow,
    Replace,
    SaveFile,
    /// Find in the page, and put something else there.
    Swap,
    FindField(bool),
    ReplaceOne,
    ReplaceAll,
    Hints,
    Paste,
    Footnote,
    /// Chooses a page or a book to link to.
    PickPage,
    PutPage(String, String),
    /// A new page of this name, linked to from this one.
    NewSub(String),
    /// Chooses a passage highlighted in a book.
    Quotes,
    PutQuote(Box<luce_api::Mark>, String),
    /// Opens an item at a chapter and a block.
    OpenAt(String, u32, Option<String>),
    /// Hands a file on this computer to the program that opens such files.
    Show(std::path::PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum On {
    Any,
    Home,
    Library,
    Trash,
    Free,
    Reader,
    Select,
    Writer,
    /// Words chosen in a page.
    Words,
    Table,
    /// Finding in a page.
    Finding,
}

pub struct Entry {
    pub on: On,
    pub keys: &'static str,
    pub name: &'static str,
    pub act: Act,
    /// Worth finding in the command bar. Moving about isn't.
    pub bar: bool,
}

const fn do_(on: On, keys: &'static str, name: &'static str, act: Act) -> Entry {
    Entry {
        on,
        keys,
        name,
        act,
        bar: true,
    }
}

const fn go(on: On, keys: &'static str, name: &'static str, act: Act) -> Entry {
    Entry {
        on,
        keys,
        name,
        act,
        bar: false,
    }
}

pub const TABLE: &[Entry] = &[
    go(
        On::Any,
        "ctrl-k ctrl-p",
        "Commands: go, find, do",
        Act::Commands,
    ),
    do_(On::Any, "ctrl-f", "Search everything", Act::Search),
    do_(On::Any, "f9 f2", "Day or night", Act::Theme),
    do_(On::Any, "f1", "Keys", Act::Keys),
    do_(On::Any, "", "Go to Home", Act::Home),
    do_(On::Any, "", "Go to the library", Act::Library),
    do_(On::Any, "", "Add a book or an article", Act::Add),
    do_(On::Any, "", "Find a free book", Act::FreeBooks),
    do_(On::Any, "ctrl-n", "Start a new page", Act::NewPage),
    do_(On::Any, "ctrl-q ctrl-c", "Quit", Act::Quit),
    // Home
    go(On::Home, "up", "Up", Act::Up),
    go(On::Home, "down", "Down", Act::Down),
    go(On::Home, "enter", "Open", Act::Enter),
    go(On::Home, "tab", "Library", Act::Library),
    go(On::Home, "ctrl-b", "Free books", Act::FreeBooks),
    // Library
    go(On::Library, "up", "Up", Act::Up),
    go(On::Library, "down", "Down", Act::Down),
    go(
        On::Library,
        "left",
        "All, books, articles, writing: the one before. Then the folders",
        Act::Left,
    ),
    go(
        On::Library,
        "right",
        "All, books, articles, writing, free books: the next",
        Act::Right,
    ),
    go(
        On::Library,
        "tab",
        "The next of them, among covers too",
        Act::NextKind(true),
    ),
    go(
        On::Library,
        "shift-tab",
        "The one before",
        Act::NextKind(false),
    ),
    go(On::Library, "pgup", "A screen up", Act::PageUp),
    go(On::Library, "pgdn", "A screen down", Act::PageDown),
    go(On::Library, "home", "The first", Act::First),
    go(On::Library, "end", "The last", Act::Last),
    go(On::Library, "enter", "Open", Act::Enter),
    go(On::Library, "/", "Search everything", Act::Search),
    do_(On::Library, "1", "Show all", Act::Filter(0)),
    do_(On::Library, "2", "Show books", Act::Filter(1)),
    do_(On::Library, "3", "Show articles", Act::Filter(2)),
    do_(On::Library, "4", "Show writing", Act::Filter(3)),
    go(On::Library, "5 ctrl-b", "Free books to add", Act::FreeBooks),
    do_(On::Library, "g", "List or covers", Act::Grid),
    do_(On::Library, "s", "Sort", Act::Sort),
    do_(On::Library, "f", "Folders", Act::Folders),
    go(On::Library, "a", "Add a book or an article", Act::Add),
    go(On::Library, "n", "New page", Act::NewPage),
    do_(On::Library, "i", "Details", Act::Details),
    do_(On::Library, "r", "Rename", Act::Rename),
    do_(On::Library, "w", "Change the writer’s name", Act::Author),
    do_(On::Library, "k", "Tags", Act::Tags),
    do_(On::Library, "m", "Move to a folder", Act::Move),
    do_(On::Library, "e", "Export", Act::Export),
    do_(On::Library, "c", "Finished, or not", Act::Finished),
    do_(On::Library, "x delete", "Delete", Act::Delete),
    go(
        On::Library,
        "u",
        "Bring back what you just deleted",
        Act::Undo,
    ),
    do_(On::Library, "t", "Trash", Act::Trash),
    do_(On::Library, "", "New folder", Act::NewFolder),
    do_(
        On::Library,
        "",
        "Rename or move this folder",
        Act::RenameFolder,
    ),
    do_(On::Library, "", "Delete this folder", Act::DeleteFolder),
    go(On::Library, "d", "Day or night", Act::Theme),
    go(On::Library, "?", "Keys", Act::Keys),
    go(On::Library, "esc", "Home", Act::Home),
    // Free books
    go(On::Free, "enter", "Add it and open it", Act::Enter),
    go(On::Free, "up", "Up", Act::Up),
    go(On::Free, "down", "Down", Act::Down),
    go(On::Free, "pgup", "A screen up", Act::PageUp),
    go(On::Free, "pgdn", "A screen down", Act::PageDown),
    go(On::Free, "tab", "Your library", Act::NextKind(true)),
    go(On::Free, "shift-tab", "Your writing", Act::NextKind(false)),
    go(
        On::Free,
        "esc",
        "Clear the words, then the library",
        Act::Library,
    ),
    // Trash
    go(On::Trash, "up", "Up", Act::Up),
    go(On::Trash, "down", "Down", Act::Down),
    go(On::Trash, "pgup", "A screen up", Act::PageUp),
    go(On::Trash, "pgdn", "A screen down", Act::PageDown),
    do_(On::Trash, "enter r", "Put back", Act::Restore),
    do_(On::Trash, "", "Empty the trash", Act::EmptyTrash),
    go(On::Trash, "?", "Keys", Act::Keys),
    go(On::Trash, "esc t", "Back to the library", Act::Library),
    // Reader
    go(On::Reader, "right space pgdn", "Next page", Act::Next),
    go(
        On::Reader,
        "left pgup shift-space backspace",
        "Page before",
        Act::Prev,
    ),
    go(
        On::Reader,
        "down",
        "Down a line, or the next page",
        Act::Down,
    ),
    go(On::Reader, "up", "Up a line, or the page before", Act::Up),
    do_(On::Reader, "]", "Next chapter", Act::NextChapter),
    do_(On::Reader, "[", "Chapter before", Act::PrevChapter),
    go(
        On::Reader,
        "home",
        "Start of the chapter",
        Act::ChapterStart,
    ),
    go(On::Reader, "end", "End of the chapter", Act::ChapterEnd),
    do_(On::Reader, "1 c", "Contents", Act::Contents),
    do_(On::Reader, "3 m", "Highlights and notes", Act::Notes),
    do_(On::Reader, "/", "Find in this", Act::Find),
    go(On::Reader, "n", "Next found", Act::NextHit),
    go(On::Reader, "shift-n", "Found before", Act::PrevHit),
    do_(On::Reader, "v", "Select, to highlight or copy", Act::Select),
    go(On::Reader, "tab", "Next link on the page", Act::Links),
    go(On::Reader, "enter", "Follow the link", Act::Enter),
    do_(On::Reader, "b", "Back to before the link", Act::GoBack),
    do_(On::Reader, ".", "Show or hide the bars", Act::Bars),
    do_(On::Reader, "= +", "Longer lines", Act::Wider),
    do_(On::Reader, "-", "Shorter lines", Act::Narrower),
    do_(On::Reader, "p", "Room between paragraphs", Act::Air),
    go(
        On::Reader,
        "x delete",
        "Remove the one chosen in the list",
        Act::Unmark,
    ),
    go(
        On::Reader,
        "w",
        "Note on the one chosen in the list",
        Act::Note,
    ),
    do_(On::Reader, "u", "Undo", Act::Undo),
    do_(On::Reader, "shift-u ctrl-r", "Redo", Act::Redo),
    do_(On::Reader, "i", "Details", Act::Details),
    do_(On::Reader, "e", "Export", Act::Export),
    do_(On::Reader, "", "Finished, or not", Act::Finished),
    go(On::Reader, "d", "Day or night", Act::Theme),
    go(On::Reader, "?", "Keys", Act::Keys),
    go(On::Reader, "esc 2 q", "Library", Act::Close),
    // Selecting
    go(On::Select, "right", "The next word", Act::Right),
    go(On::Select, "left", "The word before", Act::Left),
    go(On::Select, "down", "A line down", Act::Down),
    go(On::Select, "up", "A line up", Act::Up),
    go(
        On::Select,
        "shift-right",
        "Take in the next",
        Act::GrowRight,
    ),
    go(On::Select, "shift-left", "Let the last go", Act::GrowLeft),
    go(On::Select, "shift-down", "Take in a line", Act::GrowDown),
    go(On::Select, "shift-up", "Let a line go", Act::GrowUp),
    go(
        On::Select,
        "v",
        "Make the plain arrows take in more",
        Act::Grow,
    ),
    go(On::Select, "c", "By letter", Act::ByLetter),
    go(On::Select, "w", "By word", Act::ByWord),
    go(On::Select, "s", "By sentence", Act::BySentence),
    go(On::Select, "p", "By paragraph", Act::ByParagraph),
    do_(On::Select, "1 enter", "Highlight in lamp", Act::Mark(0)),
    do_(On::Select, "2", "Highlight in moss", Act::Mark(1)),
    do_(On::Select, "3", "Highlight in rain", Act::Mark(2)),
    do_(On::Select, "4", "Highlight in petal", Act::Mark(3)),
    do_(On::Select, "n", "Write a note", Act::Note),
    do_(On::Select, "y ctrl-c", "Copy", Act::Copy),
    do_(
        On::Select,
        "x delete backspace",
        "Remove the highlight",
        Act::Unmark,
    ),
    go(On::Select, "?", "Keys", Act::Keys),
    go(On::Select, "esc q", "Stop selecting", Act::Close),
    // Writer
    do_(
        On::Writer,
        "ctrl-t",
        "Change this: turn into, move, copy, delete",
        Act::Turn,
    ),
    do_(On::Writer, "ctrl-b", "Bold", Act::Style(face::BOLD)),
    do_(
        On::Writer,
        "ctrl-i alt-i",
        "Italic",
        Act::Style(face::ITALIC),
    ),
    do_(
        On::Writer,
        "ctrl-shift-x alt-s",
        "Strike",
        Act::Style(face::STRUCK),
    ),
    do_(On::Writer, "alt-c", "Code", Act::Style(face::CODE)),
    do_(On::Writer, "alt-m", "Maths", Act::Style(face::MATH)),
    do_(On::Writer, "ctrl-l", "Link", Act::Link),
    do_(
        On::Writer,
        "ctrl-o",
        "Open the link, page or file here",
        Act::Follow,
    ),
    do_(On::Writer, "ctrl-f", "Find in this page", Act::Find),
    do_(On::Writer, "ctrl-r", "Find and replace", Act::Swap),
    go(On::Writer, "f3", "Next found", Act::NextHit),
    go(On::Writer, "shift-f3", "Found before", Act::PrevHit),
    go(
        On::Writer,
        "alt-0 ctrl-alt-0",
        "Text",
        Act::TurnTo("paragraph", 0),
    ),
    go(
        On::Writer,
        "alt-1 ctrl-alt-1",
        "Heading 1",
        Act::TurnTo("heading", 1),
    ),
    go(
        On::Writer,
        "alt-2 ctrl-alt-2",
        "Heading 2",
        Act::TurnTo("heading", 2),
    ),
    go(
        On::Writer,
        "alt-3 ctrl-alt-3",
        "Heading 3",
        Act::TurnTo("heading", 3),
    ),
    do_(On::Writer, "alt-up ctrl-shift-up", "Move up", Act::MoveUp),
    do_(
        On::Writer,
        "alt-down ctrl-shift-down",
        "Move down",
        Act::MoveDown,
    ),
    do_(
        On::Writer,
        "ctrl-enter alt-enter",
        "Tick a to-do, fold a toggle",
        Act::Tick,
    ),
    do_(On::Writer, "ctrl-d", "Make a copy below", Act::Duplicate),
    do_(On::Writer, "", "Delete this block", Act::DropBlock),
    do_(On::Writer, "ctrl-z", "Undo", Act::Undo),
    do_(On::Writer, "ctrl-y ctrl-shift-z", "Redo", Act::Redo),
    go(
        On::Writer,
        "ctrl-c",
        "Copy, or quit when nothing is selected",
        Act::Copy,
    ),
    go(On::Writer, "ctrl-x", "Cut", Act::Cut),
    go(
        On::Writer,
        "ctrl-v",
        "Paste: words, a picture, files",
        Act::Paste,
    ),
    go(
        On::Writer,
        "ctrl-a",
        "Select the block, then the page",
        Act::SelectAll,
    ),
    go(
        On::Writer,
        "ctrl-s",
        "Save now. It saves by itself too",
        Act::Save,
    ),
    do_(On::Writer, "", "Link to a page or a book", Act::PickPage),
    do_(On::Writer, "", "Add a footnote", Act::Footnote),
    do_(
        On::Writer,
        "",
        "Add a passage highlighted in a book",
        Act::Quotes,
    ),
    do_(On::Any, "", "Show or hide the hints", Act::Hints),
    do_(On::Writer, "", "Export", Act::Export),
    do_(On::Writer, "", "Details", Act::Details),
    go(On::Writer, "ctrl-g", "Keys", Act::Keys),
    go(On::Writer, "esc", "Library", Act::Close),
    // Words chosen in a page
    go(On::Words, "ctrl-k", "Link", Act::Link),
    go(On::Words, "ctrl-e", "Code", Act::Style(face::CODE)),
    do_(On::Words, "alt-h", "Highlight", Act::Mark(0)),
    // Finding in a page
    go(On::Finding, "enter down", "Next", Act::NextHit),
    go(On::Finding, "shift-enter up", "Before", Act::PrevHit),
    go(
        On::Finding,
        "tab",
        "From one box to the other",
        Act::Press("tab"),
    ),
    go(
        On::Finding,
        "ctrl-r",
        "Replace all, when replacing",
        Act::ReplaceAll,
    ),
    go(On::Finding, "esc", "Done", Act::Press("esc")),
];

/// Keys that are the editor's own, for the list of keys.
pub const WRITING: &[(&str, &str)] = &[
    ("/", "Add a block"),
    ("# ## ###", "Headings"),
    ("- 1. []", "Bullet, number, to-do"),
    (">", "Quote"),
    ("```", "Code"),
    ("| a | b |", "Table"),
    ("---", "Divider"),
    ("**b** *i* `c` ~~s~~", "Bold, italic, code, strike"),
    ("$x^2$", "Maths"),
    ("[words](address)", "Link"),
    ("[[", "Link to a page or a book"),
    ("tab shift-tab", "Go in, come out"),
    ("shift-arrows", "Select"),
    ("shift-enter ctrl-j", "New line in the same block"),
    ("ctrl-left ctrl-right", "A word back, a word on"),
    ("ctrl-up ctrl-down", "The block before, the next"),
    ("ctrl-e", "End of the line"),
    ("ctrl-home ctrl-end", "Start and end of the page"),
    ("ctrl-w ctrl-backspace", "Delete the word before"),
    ("ctrl-u", "Delete to the start of the line"),
];

/// A key press as the table writes it.
pub fn name(key: KeyEvent) -> String {
    let mut shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let base = match key.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) => {
            if c.is_uppercase() {
                shift = true;
            } else if !c.is_alphabetic() {
                shift = false;
            }
            c.to_lowercase().to_string()
        }
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::PageUp => "pgup".into(),
        KeyCode::PageDown => "pgdn".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => {
            shift = true;
            "tab".into()
        }
        KeyCode::Esc => "esc".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::F(n) => format!("f{n}"),
        _ => return String::new(),
    };
    let mut out = String::new();
    for (on, word) in [
        (key.modifiers.contains(KeyModifiers::SUPER), "super-"),
        (key.modifiers.contains(KeyModifiers::CONTROL), "ctrl-"),
        (key.modifiers.contains(KeyModifiers::ALT), "alt-"),
        (shift, "shift-"),
    ] {
        if on {
            out.push_str(word);
        }
    }
    out + &base
}

/// What a key does in a place, or anywhere.
pub fn find(on: On, key: KeyEvent) -> Option<Act> {
    find_in(&[on], key)
}

/// What a key does where several places count, the nearest first. The Mac's Cmd is Ctrl, in the
/// terminals that pass it on.
pub fn find_in(places: &[On], key: KeyEvent) -> Option<Act> {
    let name = name(key).replace("super-", "ctrl-");
    places.iter().chain(&[On::Any]).find_map(|on| {
        TABLE
            .iter()
            .find(|entry| {
                entry.on == *on
                    && entry
                        .keys
                        .split(' ')
                        .any(|key| !key.is_empty() && key == name)
            })
            .map(|entry| entry.act.clone())
    })
}

/// What reaches Luce through this terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Can {
    /// It speaks the Kitty keyboard protocol: Ctrl-I isn't Tab, Ctrl-Enter isn't Enter.
    pub kitty: bool,
    /// Inside tmux, which keeps Ctrl-B for itself.
    pub tmux: bool,
}

/// Whether a key can be counted on.
fn arrives(key: &str, can: &Can) -> bool {
    match key {
        // Rex and others keep these; Alt types letters on a Mac.
        "f2" => false,
        "ctrl-b" => !can.tmux,
        "alt-up" | "alt-down" | "alt-enter" => true,
        "ctrl-i" | "ctrl-m" | "ctrl-h" | "ctrl-enter" => can.kitty,
        key if key.starts_with("alt-") || key.contains("alt-") => false,
        key if key.starts_with("ctrl-shift-") => can.kitty,
        _ => !key.is_empty(),
    }
}

/// The key to tell people of for something: the first that surely works here. What has none is in
/// the list Ctrl-T opens, under a letter.
pub fn shown(places: &[On], act: &Act, can: &Can) -> String {
    let own = places
        .iter()
        .chain(&[On::Any])
        .flat_map(|on| TABLE.iter().filter(move |entry| entry.on == *on))
        .filter(|entry| entry.act == *act)
        .flat_map(|entry| entry.keys.split(' '))
        .find(|key| arrives(key, can));
    if let Some(key) = own {
        return pretty(key);
    }
    let letter = match act {
        Act::Style(face::BOLD) => "B",
        Act::Style(face::ITALIC) => "I",
        Act::Style(face::CODE) => "E",
        Act::Style(face::STRUCK) => "S",
        _ => return String::new(),
    };
    format!("{} {letter}", pretty("ctrl-t"))
}

/// The press a name in the table stands for.
pub fn press(name: &str) -> KeyEvent {
    let mut modifiers = KeyModifiers::NONE;
    let mut rest = name;
    while let Some((word, tail)) = rest.split_once('-').filter(|(_, tail)| !tail.is_empty()) {
        modifiers |= match word {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "super" => KeyModifiers::SUPER,
            "shift" => KeyModifiers::SHIFT,
            _ => break,
        };
        rest = tail;
    }
    let code = match rest {
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "pgup" => KeyCode::PageUp,
        "pgdn" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" if modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        rest => match rest.strip_prefix('f').and_then(|n| n.parse().ok()) {
            Some(n) => KeyCode::F(n),
            None => KeyCode::Char(rest.chars().next().unwrap_or(' ')),
        },
    };
    KeyEvent::new(code, modifiers)
}

/// A key as people know it: `Ctrl-K`, `→`.
pub fn pretty(key: &str) -> String {
    if key.len() < 2 {
        return key.into();
    }
    key.split('-')
        .map(|part| match part {
            "left" => "←".into(),
            "right" => "→".into(),
            "up" => "↑".into(),
            "down" => "↓".into(),
            "pgup" => "PgUp".into(),
            "pgdn" => "PgDn".into(),
            "" => "-".into(),
            part => {
                let mut letters = part.chars();
                letters
                    .next()
                    .map(|first| first.to_uppercase().chain(letters).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<String>>()
        .join("-")
        .replace("---", "-")
}

/// The first key an entry has, prettily.
pub fn first(entry: &Entry) -> String {
    entry.keys.split(' ').next().map(pretty).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn readme_lists_every_key() {
        use std::fmt::Write;
        let mut list = String::new();
        for (on, title) in [
            (On::Any, "Anywhere"),
            (On::Home, "Home"),
            (On::Library, "Library"),
            (On::Free, "Free books"),
            (On::Trash, "Trash"),
            (On::Reader, "Reading"),
            (On::Select, "Selecting words"),
            (On::Writer, "Writing"),
            (On::Words, "Writing, with words chosen"),
            (On::Finding, "Finding in a page"),
        ] {
            let _ = write!(list, "\n**{title}**\n\n| Key | |\n| --- | --- |\n");
            for entry in TABLE.iter().filter(|entry| entry.on == on) {
                let keys: Vec<_> = entry
                    .keys
                    .split(' ')
                    .filter(|key| !key.is_empty())
                    .map(|key| format!("`{}`", pretty(key)))
                    .collect();
                let keys = if keys.is_empty() {
                    "in the command bar".into()
                } else {
                    keys.join(" ")
                };
                let _ = writeln!(list, "| {keys} | {} |", entry.name);
            }
        }
        let _ = write!(
            list,
            "\n**As you type, at the start of a line or around words**\n\n| Type | |\n| --- | --- |\n"
        );
        for (keys, name) in WRITING {
            let _ = writeln!(list, "| `` {} `` | {name} |", keys.replace('|', "\\|"));
        }
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");
        let readme = std::fs::read_to_string(path).unwrap();
        let (head, rest) = readme.split_once("readme_lists_every_key` -->\n").unwrap();
        let (old, tail) = rest.split_once("<!-- /keys -->").unwrap();
        if std::env::var_os("UPDATE_README").is_some() {
            let new = format!("{head}readme_lists_every_key` -->\n{list}\n<!-- /keys -->{tail}");
            std::fs::write(path, new).unwrap();
        } else {
            assert_eq!(old.trim(), list.trim(), "run it again with UPDATE_README=1");
        }
    }

    #[test]
    fn no_key_means_two_things() {
        let mut seen = HashSet::new();
        for entry in TABLE {
            for key in entry.keys.split(' ').filter(|key| !key.is_empty()) {
                assert!(
                    seen.insert((entry.on, key)),
                    "{key} is taken twice in {:?}",
                    entry.on
                );
            }
        }
    }

    #[test]
    fn letters_are_free_where_people_type() {
        for entry in TABLE.iter().filter(|entry| {
            matches!(
                entry.on,
                On::Home | On::Free | On::Writer | On::Words | On::Table | On::Finding | On::Any
            )
        }) {
            for key in entry.keys.split(' ').filter(|key| !key.is_empty()) {
                assert!(
                    key.chars().count() > 1,
                    "{key} types a letter in {:?}",
                    entry.on
                );
            }
        }
    }

    #[test]
    fn presses_have_names() {
        let press = |code, modifiers| name(KeyEvent::new(code, modifiers));
        assert_eq!(press(KeyCode::Char('k'), KeyModifiers::CONTROL), "ctrl-k");
        assert_eq!(press(KeyCode::Char('N'), KeyModifiers::SHIFT), "shift-n");
        assert_eq!(press(KeyCode::Char('?'), KeyModifiers::SHIFT), "?");
        assert_eq!(press(KeyCode::Up, KeyModifiers::ALT), "alt-up");
        for name in [
            "ctrl-k",
            "shift-tab",
            "super-b",
            "alt-up",
            "f3",
            "pgdn",
            "a",
        ] {
            assert_eq!(super::name(super::press(name)), name);
        }
        assert_eq!(
            (pretty("ctrl-k"), pretty("shift-left"), pretty("a")),
            ("Ctrl-K".into(), "Shift-←".into(), "a".into())
        );
    }

    /// What is hinted works: in an old terminal, over ssh, in tmux and in Rex.
    #[test]
    fn hinted_keys_arrive_everywhere() {
        let old = Can::default();
        let tmux = Can { tmux: true, ..old };
        let kitty = Can { kitty: true, ..old };
        let at = |act, can| shown(&[On::Writer], &act, can);
        assert_eq!(at(Act::Style(face::BOLD), &old), "Ctrl-B");
        assert_eq!(at(Act::Style(face::BOLD), &tmux), "Ctrl-T B");
        assert_eq!(at(Act::Style(face::ITALIC), &old), "Ctrl-T I");
        assert_eq!(at(Act::Style(face::ITALIC), &kitty), "Ctrl-I");
        assert_eq!(at(Act::Tick, &old), "Alt-Enter");
        assert_eq!(at(Act::Theme, &old), "F9");
        assert_eq!(at(Act::NewPage, &old), "Ctrl-N");
        // These are other keys, to a terminal of the old kind.
        for entry in TABLE.iter().filter(|entry| entry.on == On::Writer) {
            let key = shown(&[On::Writer], &entry.act, &old);
            assert!(
                !["Ctrl-I", "Ctrl-M", "Ctrl-H", "Ctrl-J"].contains(&key.as_str()),
                "{}",
                entry.name
            );
        }
    }

    #[test]
    fn cmd_is_ctrl_where_it_comes_through() {
        let press = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::SUPER);
        assert_eq!(find(On::Writer, press('b')), Some(Act::Style(face::BOLD)));
        assert_eq!(find(On::Writer, press('z')), Some(Act::Undo));
    }
}
