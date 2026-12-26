//! Free classics. The catalogue comes with Luce, so looking through it needs no network. A book is
//! fetched when someone asks for it, from where its makers keep it: Standard Ebooks
//! (standardebooks.org), who publish each as source on GitHub. Luce hosts none of them.
//!
//! `tools/books.py` makes the catalogue.

use std::borrow::Cow;
use std::io::{Cursor, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

use flate2::read::ZlibDecoder;
use luce_api::{Code, Error, FreeBook, Result};
use luce_fetch::FetchError;
use serde::Deserialize;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::engine::Engine;
use crate::oops;

static CAME_WITH: &[u8] = include_bytes!("../data/books.json.z");
const LATEST: &str =
    "https://raw.githubusercontent.com/adityachauhan0/luce-cli/main/crates/core/data/books.json.z";
const OLD: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The largest download, and the largest book it may unfold to.
const MOST: u64 = 100 << 20;
const MOST_OPEN: u64 = 400 << 20;

/// Shown first to someone who hasn't typed anything. A little of everything, none too long to begin.
const FIRST: [&str; 16] = [
    "arthur-conan-doyle_the-adventures-of-sherlock-holmes",
    "marcus-aurelius_meditations_george-long",
    "mary-shelley_frankenstein",
    "l-frank-baum_the-wonderful-wizard-of-oz",
    "f-scott-fitzgerald_the-great-gatsby",
    "jane-austen_pride-and-prejudice",
    "laozi_tao-te-ching_james-legge",
    "oscar-wilde_the-picture-of-dorian-gray",
    "h-g-wells_the-time-machine",
    "bram-stoker_dracula",
    "fyodor-dostoevsky_crime-and-punishment_constance-garnett",
    "kahlil-gibran_the-prophet",
    "herman-melville_moby-dick",
    "henry-david-thoreau_walden",
    "hermann-hesse_siddhartha_various-translators",
    "sun-tzu_the-art-of-war_lionel-giles",
];

#[derive(Deserialize)]
pub struct Catalogue {
    #[serde(default)]
    made: String,
    books: Vec<Book>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Book {
    id: String,
    /// The commit the catalogue tells of, so what you get is what it says.
    at: String,
    pub title: String,
    by: Vec<String>,
    #[serde(default)]
    with: Vec<String>,
    #[serde(default)]
    short: String,
    #[serde(default)]
    about: String,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    words: u64,
    #[serde(default)]
    ease: f64,
    /// Its repository holds far more than the book.
    #[serde(default)]
    big: bool,
}

/// The catalogue: the one that came with Luce, or a later one fetched since.
pub fn catalogue(engine: &Engine) -> Arc<Catalogue> {
    let mut held = engine
        .books
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    held.get_or_insert_with(|| {
        let ours =
            Catalogue::read(CAME_WITH).expect("the catalogue that comes with Luce can be read");
        let later = std::fs::read(kept(engine))
            .ok()
            .and_then(|data| Catalogue::read(&data))
            .filter(|later| later.made > ours.made);
        Arc::new(later.unwrap_or(ours))
    })
    .clone()
}

fn kept(engine: &Engine) -> std::path::PathBuf {
    engine.home.join(".index/books.json.z")
}

/// Fetches the latest catalogue. How many books are new in it.
pub fn refresh(engine: &Engine) -> Result<usize> {
    let data = luce_fetch::get(LATEST, 20 << 20, &mut |_| ())
        .map_err(|error| no_network("The catalogue", &error))?;
    let later = Catalogue::read(&data).ok_or_else(|| {
        Error::new(
            Code::Unreadable,
            "The catalogue that came isn't one Luce understands. The one here stays.",
        )
    })?;
    let now = catalogue(engine);
    std::fs::write(kept(engine), &data).map_err(oops)?;
    if later.made <= now.made {
        return Ok(0);
    }
    let known: std::collections::HashSet<&str> =
        now.books.iter().map(|book| book.id.as_str()).collect();
    let new = later
        .books
        .iter()
        .filter(|book| !known.contains(book.id.as_str()))
        .count();
    *engine
        .books
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(later));
    Ok(new)
}

/// The same once a week, and nobody hears if it can't.
pub fn refresh_when_old(engine: &Engine) {
    let asked = engine.home.join(".index/books.asked");
    let lately = std::fs::metadata(&asked)
        .and_then(|facts| facts.modified())
        .ok();
    if lately.is_some_and(|asked| {
        SystemTime::now()
            .duration_since(asked)
            .is_ok_and(|since| since < OLD)
    }) {
        return;
    }
    // Before asking: one that never answers isn't asked at every book.
    std::fs::write(asked, "").ok();
    refresh(engine).ok();
}

fn no_network(what: &str, error: &FetchError) -> Error {
    let message = match error {
        FetchError::NoNetwork(_) => format!("{what} couldn't be fetched. Is this computer online?"),
        error => format!("{what} couldn't be fetched: {error}."),
    };
    Error::new(Code::Unreadable, message)
}

impl Catalogue {
    /// `None` when it isn't one, or holds an address that isn't what it should be.
    fn read(data: &[u8]) -> Option<Self> {
        let mut text = String::new();
        ZlibDecoder::new(data)
            .take(100 << 20)
            .read_to_string(&mut text)
            .ok()?;
        let all: Self = serde_json::from_str(&text).ok()?;
        let plain = |book: &Book| {
            book.id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
                && book.at.len() == 40
                && book.at.bytes().all(|c| c.is_ascii_hexdigit())
        };
        (!all.books.is_empty() && all.books.iter().all(plain)).then_some(all)
    }

    pub fn get(&self, id: &str) -> Result<&Book> {
        let named = || {
            // People know titles, not ids. Only when there is no doubt which is meant.
            let title = plain(id);
            let mut same = self.books.iter().filter(|book| plain(&book.title) == title);
            same.next().filter(|_| same.next().is_none())
        };
        let found = self.books.iter().find(|book| book.id == id).or_else(named);
        found.ok_or_else(|| {
            Error::new(
                Code::NotFound,
                format!("There is no free book “{id}”. books.search gives their ids."),
            )
        })
    }

    /// The books with all these words in what is known of them, the likeliest first.
    pub fn search(&self, query: &str, kind: &str) -> Result<Vec<&Book>> {
        let kind = plain(kind);
        if !kind.is_empty()
            && !self
                .books
                .iter()
                .any(|book| book.kinds.iter().any(|one| plain(one) == kind))
        {
            let mut kinds: Vec<&str> = self
                .books
                .iter()
                .flat_map(|book| &book.kinds)
                .map(String::as_str)
                .collect();
            kinds.sort_unstable();
            kinds.dedup();
            return Err(Error::new(
                Code::BadRequest,
                format!(
                    "There are no free books of that kind. The kinds are: {}.",
                    kinds.join(", ")
                ),
            ));
        }
        let query = plain(query);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<(u32, usize, String, &Book)> = self
            .books
            .iter()
            .filter(|book| kind.is_empty() || book.kinds.iter().any(|one| plain(one) == kind))
            .filter_map(|book| {
                let first = FIRST
                    .iter()
                    .position(|id| *id == book.id)
                    .unwrap_or(FIRST.len());
                let title = plain(&book.title);
                Some((book.far(&title, &query, &words)?, first, title, book))
            })
            .collect();
        found.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
        Ok(found.into_iter().map(|(.., book)| book).collect())
    }
}

impl Book {
    /// How far it is from what was asked: 0 is the very title. `None` isn't it at all.
    fn far(&self, title: &str, query: &str, words: &[&str]) -> Option<u32> {
        if words.is_empty() {
            return Some(0);
        }
        let bare = |title: &str| {
            ["the ", "a ", "an "]
                .iter()
                .find_map(|word| title.strip_prefix(word))
                .unwrap_or(title)
                .to_string()
        };
        if title == query || bare(title) == bare(query) {
            return Some(0);
        }
        let by = plain(&self.by.join(" "));
        let (kinds, with, said) = (
            plain(&self.kinds.join(" ")),
            plain(&self.with.join(" ")),
            plain(&format!("{} {}", self.short, self.about)),
        );
        let begins = |text: &str, word: &str| {
            text.split(|c: char| !c.is_alphanumeric())
                .any(|one| one.starts_with(word))
        };
        let whole = |text: &str, word: &str| {
            text.split(|c: char| !c.is_alphanumeric())
                .any(|one| one == word)
        };
        let mut far = if bare(title).starts_with(query) { 1 } else { 2 };
        for word in words {
            far += match () {
                () if begins(title, word) || begins(&by, word) => 0,
                () if begins(&kinds, word) => 10,
                () if begins(&with, word) => 20,
                // Half a word in a description is chance.
                () if whole(&said, word) => 40,
                () => return None,
            };
        }
        Some(far)
    }

    /// Where it comes from, which is also how one already in the library is known.
    pub fn source(&self) -> String {
        format!("https://github.com/standardebooks/{}", self.id)
    }

    pub fn told(&self, item: Option<String>) -> FreeBook {
        let list = |names: &[String]| match names {
            [rest @ .., one, last] => {
                rest.iter()
                    .map(|name| format!("{name}, "))
                    .collect::<String>()
                    + one
                    + " and "
                    + last
            }
            [one] => one.clone(),
            [] => String::new(),
        };
        FreeBook {
            id: self.id.clone(),
            title: self.title.clone(),
            author: list(&self.by),
            translator: Some(list(&self.with)).filter(|names| !names.is_empty()),
            short: self.short.clone(),
            about: self.about.clone(),
            kinds: self.kinds.clone(),
            words: self.words,
            ease: self.ease,
            page: self.source(),
            item,
        }
    }

    /// Fetches it, and makes the EPUB of it.
    pub fn fetch(&self, told: &dyn Fn(u64)) -> Result<Vec<u8>> {
        let lost = |error: FetchError| no_network(&format!("“{}”", self.title), &error);
        let epub = if self.big {
            put_together(self.files(told).map_err(lost)?)
        } else {
            let address = format!(
                "https://codeload.github.com/standardebooks/{}/zip/{}",
                self.id, self.at
            );
            pack(&luce_fetch::get(&address, MOST, &mut |have| told(have)).map_err(lost)?)
        };
        epub.ok_or_else(|| {
            Error::new(
                Code::Unreadable,
                format!("“{}” came damaged. Try again.", self.title),
            )
        })
    }

    /// Only the files the book is made of, some at a time.
    fn files(&self, told: &dyn Fn(u64)) -> std::result::Result<Vec<(String, Vec<u8>)>, FetchError> {
        let from = format!(
            "https://raw.githubusercontent.com/standardebooks/{}/{}/src/",
            self.id, self.at
        );
        let get = |name: &str| {
            luce_fetch::get(&format!("{from}{name}"), MOST, &mut |_| ())
                .map(|data| (name.to_string(), data))
        };
        let mut out = vec![get("META-INF/container.xml")?, get("epub/content.opf")?];
        let names = parts(&String::from_utf8_lossy(&out[1].1));
        let next = AtomicUsize::new(0);
        let (send, come) = std::sync::mpsc::channel();
        std::thread::scope(|all| {
            for _ in 0..6 {
                let (send, next, names, get) = (send.clone(), &next, &names, &get);
                all.spawn(move || {
                    while let Some(name) = names.get(next.fetch_add(1, Relaxed)) {
                        let got = get(name);
                        let lost = got.is_err();
                        if send.send(got).is_err() || lost {
                            break;
                        }
                    }
                });
            }
            drop(send);
            let mut held = 0;
            // When one can't come the rest needn't either: leaving drops `come`, which stops them.
            for got in come {
                let got = got?;
                held += got.1.len() as u64;
                if held > MOST_OPEN {
                    let detail = "it is larger than it should be".into();
                    return Err(FetchError::BadDownload {
                        file: got.0,
                        detail,
                    });
                }
                told(held);
                out.push(got);
            }
            Ok(())
        })?;
        out[2..].sort();
        Ok(out)
    }
}

/// The files a book's own list names.
fn parts(opf: &str) -> Vec<String> {
    let items = opf.split("<item ").skip(1).filter_map(|item| {
        item.split('>')
            .next()?
            .split("href=\"")
            .nth(1)?
            .split('"')
            .next()
    });
    let fine = |name: &&str| {
        !name.is_empty()
            && !name.contains("..")
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'/'))
    };
    items
        .filter(fine)
        .map(|name| format!("epub/{name}"))
        .collect()
}

/// An EPUB is a zip with its kind written first, and that is all there is between it and the source.
fn pack(source: &[u8]) -> Option<Vec<u8>> {
    let mut from = ZipArchive::new(Cursor::new(source)).ok()?;
    let (mut held, mut files) = (0, Vec::new());
    for at in 0..from.len() {
        let file = from.by_index(at).ok()?;
        let name = file.name().ok()?.to_string();
        // Everything is in one folder, named after the commit.
        let Some(inner) = name
            .split_once('/')
            .and_then(|(_, rest)| rest.strip_prefix("src/"))
        else {
            continue;
        };
        let ours = inner.starts_with("META-INF/") || inner.starts_with("epub/");
        if !ours || file.is_dir() || inner.split('/').any(|part| part == "..") {
            continue;
        }
        let mut data = Vec::new();
        file.take(MOST_OPEN - held + 1)
            .read_to_end(&mut data)
            .ok()?;
        held += data.len() as u64;
        if held > MOST_OPEN {
            return None;
        }
        files.push((inner.to_string(), data));
    }
    put_together(files)
}

fn put_together(files: Vec<(String, Vec<u8>)>) -> Option<Vec<u8>> {
    if !files
        .iter()
        .any(|(name, _)| name == "META-INF/container.xml")
    {
        return None;
    }
    let mut epub = ZipWriter::new(Cursor::new(Vec::new()));
    epub.start_file(
        "mimetype",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .ok()?;
    epub.write_all(b"application/epub+zip").ok()?;
    for (name, data) in files {
        epub.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .ok()?;
        epub.write_all(&data).ok()?;
    }
    Some(epub.finish().ok()?.into_inner())
}

/// Small letters, no accents and straight quotes: how people type.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        let fold: Cow<str> = match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' => "a".into(),
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e".into(),
            'ì'..='ï' | 'ī' | 'ĭ' | 'į' | 'ı' => "i".into(),
            'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o".into(),
            'ù'..='ü' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u".into(),
            'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c".into(),
            'ñ' | 'ń' | 'ň' | 'ņ' => "n".into(),
            'ś' | 'š' | 'ş' | 'ș' | 'ŝ' => "s".into(),
            'ź' | 'ż' | 'ž' => "z".into(),
            'ý' | 'ÿ' => "y".into(),
            'ł' | 'ľ' | 'ļ' => "l".into(),
            'ř' | 'ŕ' => "r".into(),
            'ť' | 'ţ' | 'ț' => "t".into(),
            'ď' | 'đ' => "d".into(),
            'ğ' | 'ģ' => "g".into(),
            'æ' => "ae".into(),
            'œ' => "oe".into(),
            'ß' => "ss".into(),
            // “Alices” and “Alice's” are one.
            '’' | '‘' | '\'' | '\u{300}'..='\u{36f}' => continue,
            c => String::from(c).into(),
        };
        out.push_str(&fold);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Catalogue {
        Catalogue::read(CAME_WITH).unwrap()
    }

    fn found(query: &str, kind: &str) -> Vec<String> {
        all()
            .search(query, kind)
            .unwrap()
            .iter()
            .map(|book| book.id.clone())
            .collect()
    }

    #[test]
    fn the_catalogue_is_whole() {
        let all = all();
        assert!(all.books.len() > 1000 && !all.made.is_empty());
        for id in FIRST {
            assert!(all.get(id).is_ok(), "{id} is shown first and isn't there");
        }
        assert_eq!(
            found("", "")[..3],
            FIRST[..3],
            "someone who typed nothing sees good ones to begin with"
        );
        assert!(
            all.books
                .iter()
                .all(|book| !book.by.is_empty() && !book.short.is_empty() && book.words > 0)
        );
    }

    #[test]
    fn books_are_found_as_people_type() {
        assert_eq!(found("dracula", "")[0], "bram-stoker_dracula");
        assert_eq!(
            found("great gatsby", "")[0],
            "f-scott-fitzgerald_the-great-gatsby"
        );
        assert_eq!(
            found("alices adventures", "")[0],
            "lewis-carroll_alices-adventures-in-wonderland_john-tenniel"
        );
        assert_eq!(found("melville moby", "")[0], "herman-melville_moby-dick");
        assert!(
            found("bronte", "")
                .iter()
                .any(|id| id.contains("wuthering-heights")),
            "accents needn't be typed"
        );
        assert_eq!(
            all().get("Moby Dick").unwrap().id,
            "herman-melville_moby-dick"
        );
        assert!(
            found("frankenst", "")[0].contains("frankenstein"),
            "half a word is enough"
        );
        assert!(found("zzzzz", "").is_empty());
        assert!(found("", "horror").contains(&"bram-stoker_dracula".to_string()));
        assert!(
            all()
                .search("", "cookery")
                .unwrap_err()
                .message
                .contains("Horror"),
            "says which kinds there are"
        );
    }

    fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_source_becomes_an_epub_and_nothing_else_of_it_comes() {
        let source = zipped(&[
            ("book-abc/LICENSE.md", "…"),
            ("book-abc/images/cover.jpg", "large"),
            ("book-abc/src/META-INF/container.xml", "<container/>"),
            ("book-abc/src/epub/text/one.xhtml", "<p>One</p>"),
            ("book-abc/src/epub/../../../out.txt", "no"),
        ]);
        let mut epub = ZipArchive::new(Cursor::new(pack(&source).unwrap())).unwrap();
        let names: Vec<String> = (0..epub.len())
            .map(|at| epub.by_index(at).unwrap().name().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            ["mimetype", "META-INF/container.xml", "epub/text/one.xhtml"]
        );
        assert_eq!(
            epub.by_index(0).unwrap().compression(),
            CompressionMethod::Stored
        );
        assert!(pack(b"not a zip").is_none());
        assert!(
            pack(&zipped(&[("book-abc/README.md", "moved")])).is_none(),
            "a repository that isn't a book"
        );
    }

    #[test]
    fn a_books_own_list_names_its_files_and_no_others() {
        let opf = r#"<manifest><item href="text/one.xhtml" id="a"/> <item id="b" href="images/cover.svg" media-type="x"/><item href="../../x"/><itemref idref="a"/></manifest>"#;
        assert_eq!(parts(opf), ["epub/text/one.xhtml", "epub/images/cover.svg"]);
    }

    #[test]
    fn a_catalogue_can_only_lead_to_books() {
        let made = |id: &str, at: &str| {
            let text = format!(
                r#"{{"made":"2030-01-01","books":[{{"id":"{id}","at":"{at}","title":"T","by":["B"]}}]}}"#
            );
            let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            out.write_all(text.as_bytes()).unwrap();
            Catalogue::read(&out.finish().unwrap()).is_some()
        };
        let at = "0123456789012345678901234567890123456789";
        assert!(made("jane-austen_emma", at));
        assert!(!made("../someone/else", at) && !made("jane-austen_emma", "main"));
    }
}
