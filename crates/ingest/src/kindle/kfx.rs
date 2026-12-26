//! KFX: Amazon's Ion books. One or more `CONT` containers (a `.kfx`, or a KFX-ZIP holding the
//! book and its resources), each an index of entities (`ENTY`) that are Ion fragments: sections
//! in a reading order, each a storyline of content (text, containers, pictures, lists, tables)
//! whose words sit in content fragments, styles, anchors, navigation, resources and raw media.
//!
//! Laid out as XHTML, a document a section, then read like any EPUB. Written from the formats as
//! publicly described: Amazon's Ion 1.0 binary encoding, and the KFX container and symbol
//! numbers as the MIT-licensed kfx_converter documents them (`docs/FORMAT_SPEC.md`,
//! `src/symbols.rs`, github.com/hwanjongyu/kfx_converter). No GPL code (KFX Input, Calibre) is used.
//!
//! Not verified on a real Amazon KFX file: none DRM-free was at hand. Tested on
//! made containers (`tests`).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use super::corrupt;
use super::ion::{self, Value};
use super::pack::{self, Book, Point};
use crate::Error;

// Ion's own symbols.
const NAME: u32 = 4;
const IMPORTS: u32 = 6;
const SYMBOLS: u32 = 7;
const MAX_ID: u32 = 8;
const SYMBOL_TABLE: u32 = 3;
/// The first symbol after Ion's own nine.
const FIRST_SHARED: u32 = 10;

// KFX ("YJ") symbols.
const LANGUAGE: u32 = 10;
const FONT_FAMILY: u32 = 11;
const FONT_STYLE: u32 = 12;
const FONT_WEIGHT: u32 = 13;
const FONT_SIZE: u32 = 16;
const PAGE_TEMPLATES: u32 = 141;
const STYLE_EVENTS: u32 = 142;
const OFFSET: u32 = 143;
const LENGTH: u32 = 144;
const CONTENT: u32 = 145;
const CONTENT_LIST: u32 = 146;
const TITLE: u32 = 153;
const ID: u32 = 155;
const STYLE: u32 = 157;
const TYPE: u32 = 159;
const EXTERNAL_RESOURCE: u32 = 164;
const LOCATION: u32 = 165;
const READING_ORDERS: u32 = 169;
const SECTIONS: u32 = 170;
const STYLE_NAME: u32 = 173;
const SECTION_NAME: u32 = 174;
const RESOURCE_NAME: u32 = 175;
const STORY_NAME: u32 = 176;
const LINK_TO: u32 = 179;
const ANCHOR_NAME: u32 = 180;
const POSITION: u32 = 183;
const URI: u32 = 186;
const DIRECTION: u32 = 192;
const TOC: u32 = 212;
const AUTHOR: u32 = 222;
const NAV_TYPE: u32 = 235;
const NAV_CONTAINER_NAME: u32 = 239;
const REPRESENTATION: u32 = 241;
const LABEL: u32 = 244;
const TARGET_POSITION: u32 = 246;
const ENTRIES: u32 = 247;
const METADATA: u32 = 258;
const STORYLINE: u32 = 259;
const SECTION: u32 = 260;
const FONT: u32 = 262;
const ANCHOR: u32 = 266;
/// Text and containers are read by what they hold, not their type; made books name text.
#[cfg(test)]
const TEXT: u32 = 269;
const IMAGE: u32 = 271;
const LIST: u32 = 276;
const LIST_ITEM: u32 = 277;
const TABLE: u32 = 278;
const TABLE_ROW: u32 = 279;
const VALUE: u32 = 307;
const BOLD: u32 = 361;
const RTL: u32 = 375;
const ITALIC: u32 = 382;
const BOOK_NAVIGATION: u32 = 389;
const NAV_CONTAINER: u32 = 391;
const NAV_CONTAINERS: u32 = 392;
const INDEX: u32 = 403;
const DRM_SCHEME: u32 = 411;
const INDEX_OFFSET: u32 = 413;
const INDEX_LENGTH: u32 = 414;
const SYMBOLS_OFFSET: u32 = 415;
const SYMBOLS_LENGTH: u32 = 416;
const RAW_MEDIA: u32 = 417;
const RAW_FONT: u32 = 418;
const COVER_IMAGE: u32 = 424;
const BOOK_METADATA: u32 = 490;
const CATEGORISED_METADATA: u32 = 491;
const KEY: u32 = 492;
const DOCUMENT_DATA: u32 = 538;
const ALT_TEXT: u32 = 584;
const TREAT_AS_TITLE: u32 = 760;
const LAYOUT_HINTS: u32 = 761;
const HEADING_LEVEL: u32 = 790;

/// The most fragments read from one book.
const MAX_FRAGMENTS: usize = 2_000_000;

/// The book's symbols: shared ones by number, its own by name.
#[derive(Default, Clone)]
struct Symbols {
    /// The first id of the book's own symbols.
    local_from: u32,
    local: Vec<String>,
}

impl Symbols {
    fn read(bytes: &[u8]) -> Symbols {
        let mut symbols = Symbols {
            local_from: FIRST_SHARED,
            local: Vec::new(),
        };
        for value in ion::read_all(bytes) {
            let Value::Annotated(annotations, table) = &value else {
                continue;
            };
            if !annotations.contains(&SYMBOL_TABLE) {
                continue;
            }
            let shared: i64 = table
                .get(IMPORTS)
                .map(|imports| {
                    imports
                        .list()
                        .iter()
                        .filter_map(|i| i.get(MAX_ID).and_then(Value::int))
                        .sum()
                })
                .unwrap_or(0);
            symbols.local_from = FIRST_SHARED + shared.clamp(0, 1 << 20) as u32;
            symbols.local = table
                .get(SYMBOLS)
                .map(|list| {
                    list.list()
                        .iter()
                        .map(|s| s.text().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default();
        }
        symbols
    }

    /// A symbol's name: the book's own, else `$<id>`.
    fn name(&self, id: u32) -> String {
        id.checked_sub(self.local_from)
            .and_then(|n| self.local.get(n as usize))
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("${id}"))
    }
}

/// Every fragment of a book, by type and name.
#[derive(Default)]
struct Fragments {
    by_kind: HashMap<u32, Vec<(String, Value)>>,
    raw: HashMap<String, Vec<u8>>,
    symbols: Symbols,
    count: usize,
}

impl Fragments {
    fn all(&self, kind: u32) -> &[(String, Value)] {
        self.by_kind.get(&kind).map_or(&[], Vec::as_slice)
    }

    fn one(&self, kind: u32) -> Option<&Value> {
        self.all(kind).first().map(|(_, v)| v)
    }

    fn named(&self, kind: u32, name: &str) -> Option<&Value> {
        self.all(kind)
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }

    /// A field that names something (a symbol or a string), as text.
    fn name_of(&self, value: Option<&Value>) -> Option<String> {
        match value?.bare() {
            Value::Symbol(id) => Some(self.symbols.name(*id)),
            Value::String(text) => Some(text.clone()),
            _ => None,
        }
    }
}

pub(crate) fn book(bytes: &[u8]) -> Result<Book, Error> {
    let mut fragments = Fragments::default();
    if bytes.starts_with(b"PK\x03\x04") {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|_| corrupt("it is not a valid KFX-ZIP"))?;
        let mut found = false;
        for n in 0..zip.len() {
            let mut entry = zip
                .by_index(n)
                .map_err(|_| corrupt("a file inside the KFX-ZIP cannot be opened"))?;
            if entry
                .name()
                .is_ok_and(|name| name.to_ascii_lowercase().ends_with(".voucher"))
            {
                return Err(Error::Locked);
            }
            let mut data = Vec::new();
            (&mut entry)
                .take(1 << 30)
                .read_to_end(&mut data)
                .map_err(|_| corrupt("a file inside the KFX-ZIP cannot be read"))?;
            if locked(&data) {
                return Err(Error::Locked);
            }
            if data.starts_with(b"CONT") {
                container(&data, &mut fragments)?;
                found = true;
            }
        }
        if !found {
            return Err(Error::Unsupported(
                "this zip holds no Kindle book".to_string(),
            ));
        }
    } else {
        container(bytes, &mut fragments)?;
    }
    layout(&fragments)
}

fn locked(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xEADRMION\xEE") || bytes.starts_with(b"DRMION")
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..at + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
}

/// Reads one `CONT` container's fragments.
fn container(bytes: &[u8], fragments: &mut Fragments) -> Result<(), Error> {
    if bytes.len() < 18 || !bytes.starts_with(b"CONT") {
        return Err(corrupt("its container is cut short"));
    }
    let header_length = le32(bytes, 6) as usize;
    let info_at = le32(bytes, 10) as usize;
    let info_length = le32(bytes, 14) as usize;
    let info = bytes
        .get(info_at..info_at.saturating_add(info_length))
        .map(ion::read_all)
        .and_then(|values| values.into_iter().next())
        .unwrap_or(Value::Null);
    if info
        .get(DRM_SCHEME)
        .and_then(Value::int)
        .is_some_and(|scheme| scheme != 0)
    {
        return Err(Error::Locked);
    }
    let field = |id: u32| info.get(id).and_then(Value::int).map(|n| n.max(0) as usize);
    // The book's own symbols, where the container says; a container of only resources may
    // have none of its own and uses the book's.
    if let (Some(at), Some(length)) = (field(SYMBOLS_OFFSET), field(SYMBOLS_LENGTH))
        && let Some(table) = bytes.get(at..at.saturating_add(length))
    {
        let symbols = Symbols::read(table);
        if !symbols.local.is_empty() || fragments.symbols.local.is_empty() {
            fragments.symbols = symbols;
        }
    }
    let index_at = field(INDEX_OFFSET).unwrap_or(18);
    let index_length = field(INDEX_LENGTH).unwrap_or_else(|| info_at.saturating_sub(18));
    let Some(index) = bytes.get(index_at..index_at.saturating_add(index_length)) else {
        return Err(corrupt("its index is cut short"));
    };
    for entry in index.as_chunks::<24>().0 {
        let id = le32(entry, 0);
        let kind = le32(entry, 4);
        let offset = le64(entry, 8) as usize;
        let length = le64(entry, 16) as usize;
        let start = header_length.saturating_add(offset);
        let Some(mut payload) = bytes.get(start..start.saturating_add(length)) else {
            continue;
        };
        if payload.starts_with(b"ENTY") {
            let inner = le32(payload, 6) as usize;
            let header = payload
                .get(10..inner.max(10))
                .map(ion::read_all)
                .unwrap_or_default();
            if header
                .first()
                .and_then(|h| h.get(DRM_SCHEME))
                .and_then(Value::int)
                .is_some_and(|s| s != 0)
            {
                return Err(Error::Locked);
            }
            payload = payload.get(inner..).unwrap_or(&[]);
        }
        if locked(payload) {
            return Err(Error::Locked);
        }
        fragments.count += 1;
        if fragments.count > MAX_FRAGMENTS {
            return Err(corrupt("it has far too many parts"));
        }
        let name = fragments.symbols.name(id);
        if kind == RAW_MEDIA || kind == RAW_FONT {
            fragments.raw.insert(name, payload.to_vec());
            continue;
        }
        let Some(value) = ion::read_all(payload)
            .into_iter()
            .find(|v| !matches!(v, Value::Annotated(a, _) if a.contains(&SYMBOL_TABLE)))
        else {
            continue;
        };
        // A fragment names itself (`$4`, or the type's own name field) when its index entry
        // doesn't.
        let own = [
            NAME,
            SECTION_NAME,
            STORY_NAME,
            RESOURCE_NAME,
            ANCHOR_NAME,
            STYLE_NAME,
            NAV_CONTAINER_NAME,
        ]
        .iter()
        .find_map(|&f| fragments.name_of(value.get(f)));
        let name = if name.starts_with('$') {
            own.unwrap_or(name)
        } else {
            name
        };
        fragments
            .by_kind
            .entry(kind)
            .or_default()
            .push((name, value));
    }
    Ok(())
}

/// Text of the book's metadata: `$490`'s categorised key and value pairs, else the older `$258`.
fn metadata(fragments: &Fragments) -> HashMap<String, Vec<String>> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for (_, value) in fragments.all(BOOK_METADATA) {
        for category in value
            .get(CATEGORISED_METADATA)
            .map(Value::list)
            .unwrap_or_default()
        {
            for pair in category.get(METADATA).map(Value::list).unwrap_or_default() {
                let (Some(key), Some(value)) =
                    (pair.get(KEY).and_then(Value::text), pair.get(VALUE))
                else {
                    continue;
                };
                if let Some(text) = fragments.name_of(Some(value)) {
                    found.entry(key.to_string()).or_default().push(text);
                }
            }
        }
    }
    for (_, value) in fragments.all(METADATA) {
        for (field, key) in [
            (TITLE, "title"),
            (AUTHOR, "author"),
            (LANGUAGE, "language"),
            (COVER_IMAGE, "cover_image"),
        ] {
            if !found.contains_key(key)
                && let Some(text) = fragments.name_of(value.get(field))
            {
                found.entry(key.to_string()).or_default().push(text);
            }
        }
    }
    found
}

struct Writer<'a> {
    fragments: &'a Fragments,
    /// Where each content id (`$155`) is: its document.
    places: HashMap<i64, usize>,
    /// Resource name to its file name, once written.
    files: HashMap<String, Option<String>>,
    out_files: Vec<(String, Vec<u8>)>,
    styles: HashMap<String, &'a Value>,
    /// Documents already written into, for `places`.
    document: usize,
}

fn document_name(n: usize) -> String {
    format!("section{n:04}.xhtml")
}

fn layout(fragments: &Fragments) -> Result<Book, Error> {
    let meta = metadata(fragments);
    let first = |key: &str| meta.get(key).and_then(|v| v.first()).cloned();
    let mut book = Book {
        title: first("title"),
        authors: meta.get("author").cloned().unwrap_or_default(),
        language: first("language"),
        identifier: first("ASIN").or_else(|| first("book_id")),
        ..Book::default()
    };

    // Sections in reading order.
    let orders = fragments
        .one(DOCUMENT_DATA)
        .and_then(|d| d.get(READING_ORDERS))
        .or_else(|| fragments.one(METADATA).and_then(|m| m.get(READING_ORDERS)));
    let mut order: Vec<String> = orders
        .and_then(|orders| orders.list().first())
        .and_then(|first| first.get(SECTIONS))
        .map(|sections| {
            sections
                .list()
                .iter()
                .filter_map(|s| fragments.name_of(Some(s)))
                .collect()
        })
        .unwrap_or_default();
    if order.is_empty() {
        order = fragments
            .all(SECTION)
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
    }
    if order.is_empty() {
        return Err(Error::Unsupported(
            "this KFX book has no sections luce can read".to_string(),
        ));
    }
    book.rtl = fragments
        .one(DOCUMENT_DATA)
        .and_then(|d| d.get(DIRECTION))
        .and_then(Value::symbol)
        == Some(RTL);

    let mut writer = Writer {
        fragments,
        places: HashMap::new(),
        files: HashMap::new(),
        out_files: Vec::new(),
        styles: fragments
            .all(STYLE)
            .iter()
            .map(|(n, v)| (n.clone(), v))
            .collect(),
        document: 0,
    };
    // Each section's content, found once, then where every id is.
    let sections: Vec<Vec<&Value>> = order
        .iter()
        .map(|name| section_content(fragments, name))
        .collect();
    for (n, content) in sections.iter().enumerate() {
        for item in content {
            note_places(item, n, &mut writer.places, 0);
        }
    }
    let anchors: HashMap<String, String> = fragments
        .all(ANCHOR)
        .iter()
        .filter_map(|(name, value)| {
            let target = if let Some(uri) = value.get(URI).and_then(Value::text) {
                uri.to_string()
            } else {
                let id = value.get(POSITION)?.get(ID)?.int()?;
                format!("{}#eid-{id}", document_name(*writer.places.get(&id)?))
            };
            Some((name.clone(), target))
        })
        .collect();
    let font_css = fonts(fragments, &mut writer.out_files);
    let styles: Vec<String> = font_css.iter().map(|_| "fonts.css".to_string()).collect();
    for (n, content) in sections.iter().enumerate() {
        writer.document = n;
        let mut body = String::new();
        for item in content {
            writer.item(item, &anchors, &mut body, 0, Parent::Body);
        }
        let title = book.title.clone().unwrap_or_default();
        book.documents
            .push((document_name(n), pack::page(&title, &styles, &body)));
    }
    if let Some(css) = font_css {
        book.files.push(("fonts.css".to_string(), css.into_bytes()));
    }

    // Contents: the navigation's table of contents.
    for (_, navigation) in fragments.all(BOOK_NAVIGATION) {
        for reading in navigation.list().iter().chain(std::iter::once(navigation)) {
            for container in reading
                .get(NAV_CONTAINERS)
                .map(Value::list)
                .unwrap_or_default()
            {
                let container = match fragments.name_of(Some(container)) {
                    Some(name) if container.symbol().is_some() || container.text().is_some() => {
                        fragments.named(NAV_CONTAINER, &name).unwrap_or(container)
                    }
                    _ => container,
                };
                if container.get(NAV_TYPE).and_then(Value::symbol) != Some(TOC) {
                    continue;
                }
                for entry in container.get(ENTRIES).map(Value::list).unwrap_or_default() {
                    nav_points(fragments, &writer.places, entry, 0, &mut book.toc);
                }
            }
        }
        if !book.toc.is_empty() {
            break;
        }
    }

    // The cover.
    if let Some(name) = first("cover_image")
        && let Some(file) = writer.resource(&name)
    {
        book.cover = Some(file);
    }
    book.files.extend(writer.out_files);
    book.merge_unlisted();
    Ok(book)
}

/// The content a section shows: its page template's storyline, or the template itself.
fn section_content<'a>(fragments: &'a Fragments, name: &str) -> Vec<&'a Value> {
    let Some(section) = fragments.named(SECTION, name) else {
        return Vec::new();
    };
    let templates = section
        .get(PAGE_TEMPLATES)
        .map(Value::list)
        .unwrap_or_default();
    for template in templates {
        if let Some(story) = fragments.name_of(template.get(STORY_NAME))
            && let Some(storyline) = fragments.named(STORYLINE, &story)
        {
            return storyline
                .get(CONTENT_LIST)
                .map(Value::list)
                .unwrap_or_default()
                .iter()
                .collect();
        }
    }
    templates.iter().take(1).collect()
}

fn note_places(item: &Value, document: usize, places: &mut HashMap<i64, usize>, depth: u32) {
    if depth > 64 {
        return;
    }
    if let Some(id) = item.get(ID).and_then(Value::int) {
        places.entry(id).or_insert(document);
    }
    for child in item.get(CONTENT_LIST).map(Value::list).unwrap_or_default() {
        note_places(child, document, places, depth + 1);
    }
}

fn nav_points(
    fragments: &Fragments,
    places: &HashMap<i64, usize>,
    entry: &Value,
    depth: u8,
    out: &mut Vec<Point>,
) {
    if depth > 8 {
        return;
    }
    let title = entry
        .get(REPRESENTATION)
        .and_then(|r| r.get(LABEL))
        .and_then(|l| fragments.name_of(Some(l)))
        .unwrap_or_default();
    let target = entry
        .get(TARGET_POSITION)
        .and_then(|t| t.get(ID))
        .and_then(Value::int);
    if let Some(id) = target
        && let Some(document) = places.get(&id)
        && !title.trim().is_empty()
    {
        out.push(Point {
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
            href: format!("{}#eid-{id}", document_name(*document)),
            depth,
        });
    }
    for child in entry.get(ENTRIES).map(Value::list).unwrap_or_default() {
        nav_points(fragments, places, child, depth + 1, out);
    }
}

/// The book's fonts (`$262` with their `$418` bytes) as `@font-face` rules, and the book's own
/// face for its text when `document_data` names one it carries.
fn fonts(fragments: &Fragments, files: &mut Vec<(String, Vec<u8>)>) -> Option<String> {
    let family = fragments
        .one(DOCUMENT_DATA)
        .and_then(|d| d.get(FONT_FAMILY))
        .and_then(|f| fragments.name_of(Some(f)))?;
    let mut css = String::new();
    for (n, (_, font)) in fragments.all(FONT).iter().enumerate() {
        let Some(name) = fragments.name_of(font.get(FONT_FAMILY)) else {
            continue;
        };
        let Some(bytes) = fragments
            .name_of(font.get(LOCATION))
            .and_then(|l| fragments.raw.get(&l))
        else {
            continue;
        };
        let extension = if bytes.starts_with(b"OTTO") {
            "otf"
        } else {
            "ttf"
        };
        let file = format!("font{n:04}.{extension}");
        files.push((file.clone(), bytes.clone()));
        css.push_str(&format!(
            "@font-face {{ font-family: \"{}\"; src: url({file}); }}\n",
            name.replace('"', "")
        ));
    }
    if css.is_empty() {
        return None;
    }
    css.push_str(&format!(
        "body {{ font-family: \"{}\"; }}\n",
        family.replace('"', "")
    ));
    Some(css)
}

#[derive(Clone, Copy, PartialEq)]
enum Parent {
    Body,
    List,
    Table,
    Row,
}

impl Writer<'_> {
    /// A resource's file, written once: a picture by its bytes.
    fn resource(&mut self, name: &str) -> Option<String> {
        if let Some(found) = self.files.get(name) {
            return found.clone();
        }
        let resource = self.fragments.named(EXTERNAL_RESOURCE, name);
        let location = resource
            .and_then(|r| self.fragments.name_of(r.get(LOCATION)))
            .unwrap_or_else(|| name.to_string());
        let found = self.fragments.raw.get(&location).and_then(|bytes| {
            let (_, extension) = pack::image_type(bytes)?;
            let file = format!("image{:04}.{extension}", self.out_files.len());
            self.out_files.push((file.clone(), bytes.clone()));
            Some(file)
        });
        self.files.insert(name.to_string(), found.clone());
        found
    }

    /// The text a content item holds: `$145` names a content fragment and an index in its list.
    fn text_of(&self, item: &Value) -> Option<String> {
        let content = item.get(CONTENT)?;
        if let Some(text) = content.text() {
            return Some(text.to_string());
        }
        let name = self.fragments.name_of(content.get(NAME))?;
        let index = content.get(INDEX).and_then(Value::int).unwrap_or(0).max(0) as usize;
        let fragment = self.fragments.named(CONTENT, &name)?;
        fragment
            .get(CONTENT_LIST)?
            .list()
            .get(index)?
            .text()
            .map(str::to_string)
    }

    fn style(&self, item: &Value) -> Option<&Value> {
        let name = self.fragments.name_of(item.get(STYLE))?;
        self.styles.get(&name).copied()
    }

    fn heading_level(&self, item: &Value, words: usize) -> Option<u8> {
        let style = self.style(item);
        let said = item
            .get(HEADING_LEVEL)
            .or_else(|| style.and_then(|s| s.get(HEADING_LEVEL)))
            .and_then(Value::int);
        if let Some(level) = said {
            return Some(level.clamp(1, 6) as u8);
        }
        let hints = item
            .get(LAYOUT_HINTS)
            .or_else(|| style.and_then(|s| s.get(LAYOUT_HINTS)))
            .map(Value::list)
            .unwrap_or_default();
        if hints.iter().any(|h| h.symbol() == Some(TREAT_AS_TITLE)) {
            return Some(2);
        }
        // A short line set large and bold reads as a heading.
        let size = style
            .and_then(|s| s.get(FONT_SIZE))
            .and_then(|s| s.get(VALUE).or(Some(s)))
            .and_then(Value::number)
            .unwrap_or(1.);
        let bold = style
            .and_then(|s| s.get(FONT_WEIGHT))
            .and_then(Value::symbol)
            == Some(BOLD);
        (size >= 1.3 && bold && words <= 20).then_some(3)
    }

    fn item(
        &mut self,
        item: &Value,
        anchors: &HashMap<String, String>,
        out: &mut String,
        depth: u32,
        parent: Parent,
    ) {
        if depth > 64 {
            return;
        }
        let kind = item.get(TYPE).and_then(Value::symbol).unwrap_or(0);
        let id = item
            .get(ID)
            .and_then(Value::int)
            .map(|id| format!(" id=\"eid-{id}\""))
            .unwrap_or_default();
        let children = item.get(CONTENT_LIST).map(Value::list).unwrap_or_default();
        match kind {
            IMAGE => {
                let name = self.fragments.name_of(item.get(RESOURCE_NAME));
                if let Some(file) = name.and_then(|n| self.resource(&n)) {
                    let alt = item.get(ALT_TEXT).and_then(Value::text).unwrap_or("");
                    out.push_str(&format!(
                        "<div{id}><img src=\"{file}\" alt=\"{}\"/></div>",
                        pack::escape(alt)
                    ));
                } else if !id.is_empty() {
                    out.push_str(&format!("<div{id}></div>"));
                }
            }
            LIST => {
                out.push_str(&format!("<ul{id}>"));
                for child in children {
                    self.item(child, anchors, out, depth + 1, Parent::List);
                }
                out.push_str("</ul>");
            }
            TABLE => {
                out.push_str(&format!("<table{id}>"));
                for child in children {
                    self.item(child, anchors, out, depth + 1, Parent::Table);
                }
                out.push_str("</table>");
            }
            TABLE_ROW => {
                out.push_str(&format!("<tr{id}>"));
                for child in children {
                    self.item(child, anchors, out, depth + 1, Parent::Row);
                }
                out.push_str("</tr>");
            }
            _ => {
                let text = self.text_of(item);
                let (open, close) = match (kind, parent) {
                    (LIST_ITEM, _) | (_, Parent::List) => ("li".to_string(), "li".to_string()),
                    (_, Parent::Row) => ("td".to_string(), "td".to_string()),
                    // A container in a table's body holds rows.
                    (_, Parent::Table) if text.is_none() => {
                        for child in children {
                            self.item(child, anchors, out, depth + 1, Parent::Table);
                        }
                        return;
                    }
                    _ => match &text {
                        Some(text) => {
                            match self.heading_level(item, text.split_whitespace().count()) {
                                Some(level) => (format!("h{level}"), format!("h{level}")),
                                None => ("p".to_string(), "p".to_string()),
                            }
                        }
                        None => ("div".to_string(), "div".to_string()),
                    },
                };
                out.push_str(&format!("<{open}{id}>"));
                if let Some(text) = &text {
                    out.push_str(&self.styled(text, item, anchors));
                }
                for child in children {
                    let inner = if close == "li" || close == "td" {
                        Parent::Body
                    } else {
                        parent
                    };
                    self.item(child, anchors, out, depth + 1, inner);
                }
                out.push_str(&format!("</{close}>"));
            }
        }
    }

    /// Text with its style events as markup: links, bold and italic, nested as they nest.
    fn styled(&self, text: &str, item: &Value, anchors: &HashMap<String, String>) -> String {
        let chars: Vec<char> = text.chars().collect();
        struct Span {
            start: usize,
            end: usize,
            open: String,
            close: &'static str,
        }
        let mut spans: Vec<Span> = Vec::new();
        for event in item.get(STYLE_EVENTS).map(Value::list).unwrap_or_default() {
            let start = event.get(OFFSET).and_then(Value::int).unwrap_or(0).max(0) as usize;
            let length = event.get(LENGTH).and_then(Value::int).unwrap_or(0).max(0) as usize;
            let end = (start + length).min(chars.len());
            if start >= end {
                continue;
            }
            if let Some(target) = self
                .fragments
                .name_of(event.get(LINK_TO))
                .and_then(|a| anchors.get(&a))
            {
                spans.push(Span {
                    start,
                    end,
                    open: format!("<a href=\"{}\">", pack::escape(target)),
                    close: "</a>",
                });
            }
            if let Some(style) = self.style(event) {
                if style.get(FONT_WEIGHT).and_then(Value::symbol) == Some(BOLD) {
                    spans.push(Span {
                        start,
                        end,
                        open: "<b>".into(),
                        close: "</b>",
                    });
                }
                if style.get(FONT_STYLE).and_then(Value::symbol) == Some(ITALIC) {
                    spans.push(Span {
                        start,
                        end,
                        open: "<i>".into(),
                        close: "</i>",
                    });
                }
            }
        }
        // Outer first; a span crossing one already open is left out.
        spans.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        let mut kept: Vec<Span> = Vec::new();
        for span in spans {
            let crosses = kept
                .iter()
                .any(|k| span.start < k.end && span.end > k.end && span.start > k.start);
            if !crosses {
                kept.push(span);
            }
        }
        let mut opens: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut closes: HashMap<usize, Vec<usize>> = HashMap::new();
        for (n, span) in kept.iter().enumerate() {
            opens.entry(span.start).or_default().push(n);
            closes.entry(span.end).or_default().push(n);
        }
        let mut out = String::new();
        let mut stack: Vec<usize> = Vec::new();
        for at in 0..=chars.len() {
            if let Some(ending) = closes.get(&at) {
                let ending: HashSet<usize> = ending.iter().copied().collect();
                while stack.last().is_some_and(|top| ending.contains(top)) {
                    let top = stack.pop().unwrap_or(0);
                    out.push_str(kept[top].close);
                }
            }
            if let Some(starting) = opens.get(&at) {
                for &n in starting {
                    out.push_str(&kept[n].open);
                    stack.push(n);
                }
            }
            if let Some(&c) = chars.get(at) {
                out.push_str(&pack::escape(&c.to_string()));
            }
        }
        while let Some(top) = stack.pop() {
            out.push_str(kept[top].close);
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kindle::ion::write::encode;
    use crate::{BlockKind, Kind};

    fn s(text: &str) -> Value {
        Value::String(text.to_string())
    }

    fn st(fields: Vec<(u32, Value)>) -> Value {
        Value::Struct(fields)
    }

    /// A made KFX book: its own symbols, one container. `drm` sets the container's scheme.
    pub(crate) fn made_kfx(drm: i64) -> Vec<u8> {
        let local = [
            "sec-1",
            "sec-2",
            "story-1",
            "story-2",
            "words-1",
            "words-2",
            "pic",
            "resource/pic",
            "note-anchor",
            "toc-nav",
            "bold-style",
            "head-style",
        ];
        let base = FIRST_SHARED + 851;
        let sym = |name: &str| {
            Value::Symbol(base + local.iter().position(|l| *l == name).unwrap() as u32)
        };
        let id_of = |name: &str| base + local.iter().position(|l| *l == name).unwrap() as u32;
        let symbols = Value::Annotated(
            vec![SYMBOL_TABLE],
            Box::new(st(vec![
                (
                    IMPORTS,
                    Value::List(vec![st(vec![
                        (NAME, s("YJ_symbols")),
                        (MAX_ID, Value::Int(851)),
                    ])]),
                ),
                (SYMBOLS, Value::List(local.iter().map(|l| s(l)).collect())),
            ])),
        );
        let png = {
            let mut out = Cursor::new(Vec::new());
            image::RgbImage::new(40, 30)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let text = |name: &str, n: i64| st(vec![(NAME, sym(name)), (INDEX, Value::Int(n))]);
        let fragments: Vec<(u32, u32, Vec<u8>)> = vec![
            (
                348,
                BOOK_METADATA,
                encode(&st(vec![(
                    CATEGORISED_METADATA,
                    Value::List(vec![st(vec![
                        (495, s("kindle_title_metadata")),
                        (
                            METADATA,
                            Value::List(vec![
                                st(vec![(KEY, s("title")), (VALUE, s("A Made KFX"))]),
                                st(vec![(KEY, s("author")), (VALUE, s("Ion Writer"))]),
                                st(vec![(KEY, s("language")), (VALUE, s("en"))]),
                                st(vec![(KEY, s("cover_image")), (VALUE, sym("pic"))]),
                            ]),
                        ),
                    ])]),
                )])),
            ),
            (
                348,
                DOCUMENT_DATA,
                encode(&st(vec![(
                    READING_ORDERS,
                    Value::List(vec![st(vec![
                        (178, Value::Symbol(351)),
                        (SECTIONS, Value::List(vec![sym("sec-1"), sym("sec-2")])),
                    ])]),
                )])),
            ),
            (
                id_of("sec-1"),
                SECTION,
                encode(&st(vec![
                    (SECTION_NAME, sym("sec-1")),
                    (
                        PAGE_TEMPLATES,
                        Value::List(vec![st(vec![(STORY_NAME, sym("story-1"))])]),
                    ),
                ])),
            ),
            (
                id_of("sec-2"),
                SECTION,
                encode(&st(vec![
                    (SECTION_NAME, sym("sec-2")),
                    (
                        PAGE_TEMPLATES,
                        Value::List(vec![st(vec![(STORY_NAME, sym("story-2"))])]),
                    ),
                ])),
            ),
            (
                id_of("story-1"),
                STORYLINE,
                encode(&st(vec![
                    (STORY_NAME, sym("story-1")),
                    (
                        CONTENT_LIST,
                        Value::List(vec![
                            st(vec![
                                (ID, Value::Int(1)),
                                (TYPE, Value::Symbol(TEXT)),
                                (HEADING_LEVEL, Value::Int(1)),
                                (CONTENT, text("words-1", 0)),
                            ]),
                            st(vec![
                                (ID, Value::Int(2)),
                                (TYPE, Value::Symbol(TEXT)),
                                (CONTENT, text("words-1", 1)),
                                (
                                    STYLE_EVENTS,
                                    Value::List(vec![
                                        st(vec![
                                            (OFFSET, Value::Int(4)),
                                            (LENGTH, Value::Int(5)),
                                            (STYLE, sym("bold-style")),
                                        ]),
                                        st(vec![
                                            (OFFSET, Value::Int(25)),
                                            (LENGTH, Value::Int(4)),
                                            (LINK_TO, sym("note-anchor")),
                                        ]),
                                    ]),
                                ),
                            ]),
                            st(vec![
                                (ID, Value::Int(3)),
                                (TYPE, Value::Symbol(IMAGE)),
                                (RESOURCE_NAME, sym("pic")),
                                (ALT_TEXT, s("a picture")),
                            ]),
                            st(vec![
                                (ID, Value::Int(4)),
                                (TYPE, Value::Symbol(LIST)),
                                (
                                    CONTENT_LIST,
                                    Value::List(vec![st(vec![
                                        (ID, Value::Int(5)),
                                        (TYPE, Value::Symbol(LIST_ITEM)),
                                        (CONTENT, text("words-1", 2)),
                                    ])]),
                                ),
                            ]),
                        ]),
                    ),
                ])),
            ),
            (
                id_of("story-2"),
                STORYLINE,
                encode(&st(vec![
                    (STORY_NAME, sym("story-2")),
                    (
                        CONTENT_LIST,
                        Value::List(vec![
                            st(vec![
                                (ID, Value::Int(10)),
                                (TYPE, Value::Symbol(TEXT)),
                                (STYLE, sym("head-style")),
                                (CONTENT, text("words-2", 0)),
                            ]),
                            st(vec![
                                (ID, Value::Int(11)),
                                (TYPE, Value::Symbol(TEXT)),
                                (CONTENT, text("words-2", 1)),
                            ]),
                        ]),
                    ),
                ])),
            ),
            (
                id_of("words-1"),
                CONTENT,
                encode(&st(vec![
                    (NAME, sym("words-1")),
                    (
                        CONTENT_LIST,
                        Value::List(vec![
                            s("Chapter One"),
                            s("The quick brown fox, see note, jumps over the lazy dog."),
                            s("A listed thing"),
                        ]),
                    ),
                ])),
            ),
            (
                id_of("words-2"),
                CONTENT,
                encode(&st(vec![
                    (NAME, sym("words-2")),
                    (
                        CONTENT_LIST,
                        Value::List(vec![
                            s("Chapter Two"),
                            s("The second chapter's words, and more of them."),
                        ]),
                    ),
                ])),
            ),
            (
                id_of("bold-style"),
                STYLE,
                encode(&st(vec![
                    (STYLE_NAME, sym("bold-style")),
                    (FONT_WEIGHT, Value::Symbol(BOLD)),
                ])),
            ),
            (
                id_of("head-style"),
                STYLE,
                encode(&st(vec![
                    (STYLE_NAME, sym("head-style")),
                    (
                        LAYOUT_HINTS,
                        Value::List(vec![Value::Symbol(TREAT_AS_TITLE)]),
                    ),
                ])),
            ),
            (
                id_of("note-anchor"),
                ANCHOR,
                encode(&st(vec![
                    (ANCHOR_NAME, sym("note-anchor")),
                    (
                        POSITION,
                        st(vec![(ID, Value::Int(11)), (OFFSET, Value::Int(0))]),
                    ),
                ])),
            ),
            (
                id_of("pic"),
                EXTERNAL_RESOURCE,
                encode(&st(vec![
                    (RESOURCE_NAME, sym("pic")),
                    (LOCATION, s("resource/pic")),
                    (161, Value::Symbol(284)),
                ])),
            ),
            (id_of("resource/pic"), RAW_MEDIA, png),
            (
                id_of("toc-nav"),
                BOOK_NAVIGATION,
                encode(&Value::List(vec![st(vec![
                    (178, Value::Symbol(351)),
                    (
                        NAV_CONTAINERS,
                        Value::List(vec![st(vec![
                            (NAV_TYPE, Value::Symbol(TOC)),
                            (
                                ENTRIES,
                                Value::List(vec![
                                    st(vec![
                                        (REPRESENTATION, st(vec![(LABEL, s("Chapter One"))])),
                                        (TARGET_POSITION, st(vec![(ID, Value::Int(1))])),
                                        (
                                            ENTRIES,
                                            Value::List(vec![st(vec![
                                                (REPRESENTATION, st(vec![(LABEL, s("The list"))])),
                                                (TARGET_POSITION, st(vec![(ID, Value::Int(4))])),
                                            ])]),
                                        ),
                                    ]),
                                    st(vec![
                                        (REPRESENTATION, st(vec![(LABEL, s("Chapter Two"))])),
                                        (TARGET_POSITION, st(vec![(ID, Value::Int(10))])),
                                    ]),
                                ]),
                            ),
                        ])]),
                    ),
                ])])),
            ),
        ];
        // Payloads: an ENTY envelope over the Ion (or the raw bytes).
        let mut payloads = Vec::new();
        let mut index = Vec::new();
        for (id, kind, body) in &fragments {
            let mut entity = b"ENTY".to_vec();
            entity.extend_from_slice(&1u16.to_le_bytes());
            let mut header = ion::BVM.to_vec();
            header.extend(encode(&st(vec![
                (410, Value::Int(0)),
                (DRM_SCHEME, Value::Int(0)),
            ])));
            entity.extend_from_slice(&((10 + header.len()) as u32).to_le_bytes());
            entity.extend(header);
            if *kind != RAW_MEDIA {
                entity.extend_from_slice(&ion::BVM);
            }
            entity.extend(body);
            index.extend_from_slice(&id.to_le_bytes());
            index.extend_from_slice(&kind.to_le_bytes());
            index.extend_from_slice(&(payloads.len() as u64).to_le_bytes());
            index.extend_from_slice(&(entity.len() as u64).to_le_bytes());
            payloads.extend(entity);
        }
        let mut doc_symbols = ion::BVM.to_vec();
        doc_symbols.extend(encode(&symbols));
        let index_at = 18;
        let symbols_at = index_at + index.len();
        let info_at = symbols_at + doc_symbols.len();
        let info = {
            let mut info = ion::BVM.to_vec();
            info.extend(encode(&st(vec![
                (409, s("CR!MADE")),
                (410, Value::Int(0)),
                (DRM_SCHEME, Value::Int(drm)),
                (INDEX_OFFSET, Value::Int(index_at as i64)),
                (INDEX_LENGTH, Value::Int(index.len() as i64)),
                (SYMBOLS_OFFSET, Value::Int(symbols_at as i64)),
                (SYMBOLS_LENGTH, Value::Int(doc_symbols.len() as i64)),
            ])));
            info
        };
        let header_length = info_at + info.len();
        let mut out = b"CONT".to_vec();
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(header_length as u32).to_le_bytes());
        out.extend_from_slice(&(info_at as u32).to_le_bytes());
        out.extend_from_slice(&(info.len() as u32).to_le_bytes());
        out.extend(index);
        out.extend(doc_symbols);
        out.extend(info);
        out.extend(payloads);
        out
    }

    fn parse(bytes: &[u8]) -> Result<(Kind, crate::Parsed), Error> {
        let (kind, book) = crate::kindle::read(bytes)?;
        let parsed = crate::epub::parse_reader(Cursor::new(book.to_epub()), "stem".into())?;
        Ok((kind, parsed))
    }

    #[test]
    fn a_made_kfx_book_reads_with_contents_pictures_links_and_headings() {
        let (kind, book) = parse(&made_kfx(0)).unwrap();
        assert_eq!(kind, Kind::Kfx);
        assert_eq!(book.title, "A Made KFX");
        assert_eq!(book.author.as_deref(), Some("Ion Writer"));
        assert_eq!(book.language.as_deref(), Some("en"));
        assert!(book.cover.is_some());
        let titles: Vec<_> = book
            .chapters
            .iter()
            .map(|c| (c.title.as_str(), c.depth))
            .collect();
        assert_eq!(
            titles,
            [("Chapter One", 0), ("The list", 1), ("Chapter Two", 0)]
        );
        let one: Vec<_> = book.chapters[0]
            .blocks
            .iter()
            .map(|b| (b.kind, b.text.as_str()))
            .collect();
        assert_eq!(one[0], (BlockKind::Heading, "Chapter One"));
        assert_eq!(
            one[1].1,
            "The quick brown fox, see note, jumps over the lazy dog."
        );
        assert_eq!(one[2].0, BlockKind::Figure);
        let link = &book.chapters[0].blocks[1].links[0];
        assert_eq!(
            &book.chapters[0].blocks[1].text[link.start as usize..link.end as usize],
            "note"
        );
        assert_eq!(link.chapter, 2, "the anchor is in chapter two");
        assert_eq!(
            book.chapters[2].blocks[0].kind,
            BlockKind::Heading,
            "treat_as_title is a heading"
        );
        assert_eq!(book.pictures.len(), 1);
    }

    #[test]
    fn kfx_locked_or_in_a_zip() {
        assert!(matches!(parse(&made_kfx(1)), Err(Error::Locked)));
        // KFX-ZIP: the container inside a zip, and one with a voucher is locked.
        let zipped = |with_voucher: bool| {
            use std::io::Write;
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("book.kfx", options).unwrap();
            zip.write_all(&made_kfx(0)).unwrap();
            if with_voucher {
                zip.start_file("book.voucher", options).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let (kind, book) = parse(&zipped(false)).unwrap();
        assert_eq!(kind, Kind::Kfx);
        assert_eq!(book.chapters.len(), 3);
        assert!(matches!(parse(&zipped(true)), Err(Error::Locked)));
    }

    /// `tests/fixtures/kindle/made.kfx` is `made_kfx(0)`, for drives and by-hand checks:
    /// `KINDLE_WRITE_FIXTURE=1 cargo test -p luce-ingest made_kfx_fixture` writes it again.
    #[test]
    fn the_made_kfx_fixture_is_current() {
        let path = crate::kindle::tests::fixture("made.kfx");
        if std::env::var_os("KINDLE_WRITE_FIXTURE").is_some() {
            std::fs::write(&path, made_kfx(0)).unwrap();
        }
        assert_eq!(std::fs::read(&path).unwrap(), made_kfx(0));
        let book = crate::parse(&path).unwrap();
        assert_eq!(book.kind, Kind::Kfx);
    }

    #[test]
    fn damaged_kfx_is_an_error_not_a_panic() {
        let whole = made_kfx(0);
        let mut seed = 0x9E3779B9u32;
        for n in 0..400 {
            let mut bytes = whole.clone();
            for _ in 0..6 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let at = 4 + seed as usize % (bytes.len() - 4);
                bytes[at] = (seed >> 8) as u8;
            }
            if n % 7 == 0 {
                bytes.truncate(4 + seed as usize % (bytes.len() - 4));
            }
            let _ = parse(&bytes);
        }
    }
}
