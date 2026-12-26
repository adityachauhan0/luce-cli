//! EPUB 2 and 3.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node, ParsingOptions};
use scraper::{ElementRef, Selector};
use zip::ZipArchive;

#[cfg(test)]
use crate::TextLink;
use crate::overlay::{self, RawClip};
use crate::pagelist::{self, RawPage, RawTarget};
use crate::renditions::{ExtraRendition, RenditionMeta, Renditions};
use crate::{
    Block, BlockKind, Chapter, Error, Kind, Parsed, Picture, clean_stem, collapse, count_words,
};
use crate::{decode_markup, fonts, html};

/// Largest single file read from inside a book. Guards against zip bombs.
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// Unlisted documents before the first listed chapter with fewer words than this
/// are title pages, copyright pages and the like.
const FRONT_MATTER_WORDS: usize = 500;
/// With no table of contents, shorter documents do not get their own chapter.
const MIN_CHAPTER_WORDS: usize = 30;
/// When the table of contents covers fewer than one in this many documents, it
/// is not a full list and an unlisted document with a heading is a chapter of
/// its own. Otherwise unlisted documents continue the chapter before them.
const SPARSE_TOC_RATIO: usize = 4;
/// An unlisted document this long counts as a chapter when the list is sparse.
const UNLISTED_CHAPTER_WORDS: usize = 200;
/// Pages named in the table of contents that are not reading text.
const NON_CHAPTERS: &[&str] = &[
    "contents",
    "cover",
    "cover page",
    "front cover",
    "half title",
    "half title page",
    "half-title",
    "table of contents",
    "title",
    "title page",
    "titlepage",
    "toc",
];
/// Listed pages with those names are only dropped below this size, in case an
/// entry like "Cover" points at the top of a file holding the whole book.
const MAX_NON_CHAPTER_WORDS: usize = 1500;
/// A listed page repeating the book's title is a title page below this size.
const MAX_TITLE_PAGE_WORDS: usize = 50;
/// How many levels of the table of contents are followed.
const MAX_TOC_DEPTH: usize = 5;

/// Encryption methods that only obfuscate fonts.
const FONT_OBFUSCATION: &[&str] = &[
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

pub(crate) fn parse(path: &Path) -> Result<Parsed, Error> {
    let file = File::open(path)?;
    parse_reader(BufReader::new(file), clean_stem(path))
}

/// Reads only `<dc:language>` from an EPUB's package file, without reading any chapter.
/// Used to fill in `lang.txt` for books imported before language metadata was persisted.
pub fn epub_language(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut book = Archive::open(BufReader::new(file)).ok()?;
    let opf_path = book.find_rootfiles().ok()?.into_iter().next()?.full_path;
    let opf_text = book.read_text(&opf_path).ok()??;
    let document = parse_xml(&opf_text).ok()?;
    document
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "language")
        .map(node_text)
        .find(|lang| !lang.is_empty() && !lang.eq_ignore_ascii_case("und"))
}

/// Reads an EPUB from anything that reads and seeks: a file, or a Kindle book laid out as an
/// EPUB in memory (`kindle::pack`). `stem` is the title when the book gives none.
pub(crate) fn parse_reader<R: Read + Seek>(reader: R, stem: String) -> Result<Parsed, Error> {
    let mut book = Archive::open(reader)?;
    book.check_drm()?;

    let rootfiles = book.find_rootfiles()?;
    let primary = &rootfiles[0];
    let mut parsed = parse_package(&mut book, &primary.full_path, stem.clone())?;

    if rootfiles.len() > 1 {
        let mut primary_meta = primary.clone();
        primary_meta.index = 0;
        primary_meta.rtl = parsed.rtl;
        if parsed.writing.is_vertical() {
            primary_meta.writing = Some(parsed.writing.css().to_string());
        }
        let mut entries = vec![primary_meta];
        let mut extras = Vec::new();
        for root in &rootfiles[1..] {
            let Ok(extra) = parse_package(&mut book, &root.full_path, stem.clone()) else {
                continue;
            };
            let index = entries.len();
            let mut meta = root.clone();
            meta.index = index;
            meta.rtl = extra.rtl;
            if extra.writing.is_vertical() {
                meta.writing = Some(extra.writing.css().to_string());
            }
            entries.push(meta);
            extras.push(ExtraRendition {
                index,
                chapters: extra.chapters,
                pictures: extra.pictures,
                face: extra.face,
                fonts: extra.fonts,
                rtl: extra.rtl,
                writing: extra.writing,
                pagelist: extra.pagelist,
            });
        }
        if !extras.is_empty() {
            parsed.renditions = Some(Renditions { entries, extras });
        }
    }

    Ok(parsed)
}

/// Parses one OPF package (`opf_path`) inside `book`.
fn parse_package<R: Read + Seek>(
    book: &mut Archive<R>,
    opf_path: &str,
    stem: String,
) -> Result<Parsed, Error> {
    let opf_text = book
        .read_text(opf_path)?
        .ok_or_else(|| corrupt("its package file is missing"))?;
    let opf = Opf::parse(&opf_text, opf_path, book)?;

    let toc = load_toc(book, &opf)?;
    let mut pictures = Pictures::default();
    let mut chapters = build_chapters(book, &opf, &toc, &mut pictures)?;
    let overlay = read_overlays(book, &opf)
        .and_then(|raw| overlay::place(&chapters, &raw, opf.narrator.clone()));
    let regions = read_regions(book, &opf, &chapters);
    let pagelist = load_pagelist(book, &opf)?.and_then(|raw| pagelist::place(&chapters, &raw));
    resolve_links(&mut chapters);
    // Pictures of pages left out (a cover page, a title page) aren't kept.
    let shown: HashSet<&str> = chapters
        .iter()
        .flat_map(|chapter| &chapter.blocks)
        .flat_map(|block| {
            let picture = block
                .picture
                .as_deref()
                .map(|picture| picture.file.as_str());
            let media = block.media.as_deref().map(|media| media.file.as_str());
            picture.into_iter().chain(media)
        })
        .collect();
    pictures
        .files
        .retain(|(name, _)| shown.contains(name.as_str()));
    if chapters.is_empty() {
        return Err(Error::Unsupported(
            "this EPUB has no text, only images".to_string(),
        ));
    }
    let cover = find_cover(book, &opf)?;
    let (face, fonts) = find_face(book, &opf)?;
    let writing = find_writing(book, &opf)?;
    let pls = read_pls(book, &opf, &chapters);
    // A book set down the page keeps the way its spine turns (vertical-rl turns right to left
    // unless the spine says otherwise); one Luce sets across turns as its lines run.
    let rtl = match writing {
        crate::Writing::DownRtl => !opf.ltr,
        crate::Writing::DownLtr => opf.rtl,
        crate::Writing::Across => opf.rtl && !set_across(&opf, &chapters),
    } || opf.language.as_deref().is_some_and(crate::rtl_language);

    Ok(Parsed {
        kind: Kind::Epub,
        title: opf.title.clone().unwrap_or(stem),
        author: opf.author.clone(),
        language: opf.language.clone(),
        chapters,
        cover,
        sheets: Vec::new(),
        pictures: pictures.files,
        face,
        fonts,
        rtl,
        writing,
        overlay,
        article: None,
        pls,
        regions,
        pagelist,
        renditions: None,
        original_html: None,
        original_file: None,
    })
}

/// Reads EPUB 3 PLS lexicons (`application/pls+xml`) and inline SSML hints (`ssml:ph`,
/// `<sub alias>`) without touching chapter text or tokens.
fn read_pls<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
    chapters: &[Chapter],
) -> Option<crate::Pronunciation> {
    let mut pls_paths: Vec<String> = opf
        .items
        .iter()
        .filter(|item| item.media_type == "application/pls+xml")
        .map(|item| item.path.clone())
        .collect();
    let mut seen_pls: HashSet<String> = pls_paths.iter().cloned().collect();
    let mut raw_inline = Vec::new();
    for item in &opf.spine {
        let Ok(Some(source)) = book.read_text(&item.path) else {
            continue;
        };
        for href in crate::pls::linked_pls_hrefs(&source) {
            let resolved = book.resolve(&item.path, &href).path;
            if seen_pls.insert(resolved.clone()) {
                pls_paths.push(resolved);
            }
        }
        raw_inline.extend(crate::pls::extract_inline(&source));
    }
    let mut lexemes = Vec::new();
    for path in pls_paths {
        if let Ok(Some(xml)) = book.read_text(&path) {
            lexemes.extend(crate::pls::parse_pls(&xml));
        }
    }
    crate::pls::assemble(chapters, lexemes, &raw_inline)
}

/// How many of the spine's documents are looked at for the book's writing mode: enough to
/// outweigh a cover and a contents page set across.
const WRITING_SAMPLE: usize = 24;

/// The book's writing mode (`writing.rs`): each document's own, from the stylesheets it links
/// and its own styles, weighed by its size. Stylesheets are read once each.
fn find_writing<R: Read + Seek>(book: &mut Archive<R>, opf: &Opf) -> Result<crate::Writing, Error> {
    let mut sheets: HashMap<String, String> = HashMap::new();
    let mut documents = Vec::new();
    for item in opf
        .spine
        .iter()
        .filter(|item| item.linear)
        .take(WRITING_SAMPLE)
    {
        let Some(source) = book.read_text(&item.path)? else {
            continue;
        };
        let page = crate::writing::page_style(&source);
        let mut linked = Vec::new();
        for href in &page.linked {
            let path = book.resolve(&item.path, href).path;
            if !sheets.contains_key(&path) {
                let text = book.read_text(&path)?.unwrap_or_default();
                sheets.insert(path.clone(), text);
            }
            linked.push(path);
        }
        let texts: Vec<&str> = linked.iter().map(|path| sheets[path].as_str()).collect();
        documents.push((source.len(), crate::writing::page_mode(&texts, &page)));
    }
    Ok(crate::writing::book_mode(&documents))
}

/// Every media overlay the spine's documents name, in reading order: their `par`s with paths
/// made book-wide. `None` when the book has none.
fn read_overlays<R: Read + Seek>(book: &mut Archive<R>, opf: &Opf) -> Option<Vec<RawClip>> {
    let mut seen = HashSet::new();
    let mut clips = Vec::new();
    for item in &opf.spine {
        let Some(overlay) = opf
            .items
            .iter()
            .find(|i| i.path == item.path)
            .and_then(|i| i.media_overlay.as_deref())
            .and_then(|id| opf.item(id))
        else {
            continue;
        };
        if !seen.insert(overlay.path.clone()) {
            continue;
        }
        let Ok(Some(text)) = book.read_text(&overlay.path) else {
            continue;
        };
        let from = overlay.path.clone();
        let resolve = |src: &str| {
            let link = book.resolve(&from, src);
            match link.fragment.filter(|f| !f.is_empty()) {
                Some(fragment) => format!("{}#{fragment}", link.path),
                None => link.path,
            }
        };
        clips.extend(overlay::parse_smil(&text, &resolve));
    }
    (!clips.is_empty()).then_some(clips)
}

/// The face the book's stylesheets set its text in, when the book carries it: its name as the
/// font gives it, and its files (each weight and style) as plain OpenType.
fn find_face<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
) -> Result<(Option<String>, Vec<(String, Vec<u8>)>), Error> {
    let mut sheets = Vec::new();
    let css: Vec<String> = opf
        .items
        .iter()
        .filter(|item| item.media_type == "text/css" || item.path.to_lowercase().ends_with(".css"))
        .map(|item| item.path.clone())
        .collect();
    for path in css {
        if let Some(text) = book.read_text(&path)? {
            sheets.push((path, fonts::parse_css(&text)));
        }
    }
    let only: Vec<&fonts::Sheet> = sheets.iter().map(|(_, sheet)| sheet).collect();
    let Some(family) = fonts::text_family_of(&only) else {
        return Ok((None, Vec::new()));
    };
    let masks = encryption(book)?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut name = None;
    for (path, sheet) in &sheets {
        for face in sheet
            .faces
            .iter()
            .filter(|f| f.family.eq_ignore_ascii_case(&family))
        {
            let target = book.resolve(path, &face.src).path;
            if !seen.insert(target.clone()) {
                continue;
            }
            let Some(mut bytes) = book.read(&target)? else {
                continue;
            };
            match masks.get(&target).map(String::as_str) {
                Some(fonts::IDPF) => match &opf.unique_id {
                    Some(id) => fonts::unmask_idpf(&mut bytes, id),
                    None => continue,
                },
                Some(fonts::ADOBE) => {
                    if !fonts::unmask_adobe(&mut bytes, &opf.identifiers) {
                        continue;
                    }
                }
                Some(_) => continue,
                None => {}
            }
            let Some(font) = fonts::sfnt(bytes) else {
                continue;
            };
            let Some(own) = fonts::family_name(&font) else {
                continue;
            };
            name.get_or_insert(own);
            let extension = if font.starts_with(b"OTTO") {
                "otf"
            } else {
                "ttf"
            };
            files.push((format!("f{}.{extension}", files.len() + 1), font));
        }
    }
    Ok((name, files))
}

/// Each obfuscated entry's algorithm, from `META-INF/encryption.xml`.
fn encryption<R: Read + Seek>(book: &mut Archive<R>) -> Result<HashMap<String, String>, Error> {
    let mut masks = HashMap::new();
    let Some(text) = book.read_text("META-INF/encryption.xml")? else {
        return Ok(masks);
    };
    let Ok(document) = parse_xml(&text) else {
        return Ok(masks);
    };
    for data in document
        .descendants()
        .filter(|n| n.tag_name().name() == "EncryptedData")
    {
        let algorithm = data
            .descendants()
            .find(|n| n.tag_name().name() == "EncryptionMethod")
            .and_then(|n| n.attribute("Algorithm"));
        let uri = data
            .descendants()
            .find(|n| n.tag_name().name() == "CipherReference")
            .and_then(|n| n.attribute("URI"));
        if let (Some(algorithm), Some(uri)) = (algorithm, uri) {
            let path = book.resolve("", uri).path;
            masks.insert(path, algorithm.trim().to_string());
        }
    }
    Ok(masks)
}

/// Points each link at the chapter and block its target landed in, and drops what lands
/// nowhere (a page that was left out, a file the book lacks). Clears the parse-time ids and
/// hrefs (and the ids' spans). A link into a footnote is a note, whatever its own type said.
fn resolve_links(chapters: &mut [Chapter]) {
    let mut at: HashMap<String, (u32, u32, bool)> = HashMap::new();
    for (chapter, found) in chapters.iter().enumerate() {
        for (block, found) in found.blocks.iter().enumerate() {
            let note = found.ids.iter().any(|id| id == html::NOTE_ID);
            for id in &found.ids {
                at.entry(id.clone())
                    .or_insert((chapter as u32, block as u32, note));
            }
        }
    }
    for found in chapters.iter_mut() {
        for block in &mut found.blocks {
            block.ids = Vec::new();
            block.spans = Vec::new();
            block.links.retain_mut(|link| {
                let whole = link
                    .href
                    .split_once('#')
                    .map_or(link.href.as_str(), |(path, _)| path);
                let Some(&(chapter, target, note)) = at.get(&link.href).or_else(|| at.get(whole))
                else {
                    return false;
                };
                link.chapter = chapter;
                link.block = target;
                link.note |= note;
                link.href = String::new();
                true
            });
        }
    }
}

/// Gives a document's blocks their anchors and links in book-wide terms: `path#id`, the first
/// block also `path`; links resolved against the document, and links out of the book dropped.
fn qualify<R: Read + Seek>(book: &Archive<R>, path: &str, blocks: &mut [Block]) {
    for (index, block) in blocks.iter_mut().enumerate() {
        let mut ids: Vec<String> = block
            .ids
            .drain(..)
            .map(|id| {
                if id == html::NOTE_ID {
                    id
                } else {
                    format!("{path}#{id}")
                }
            })
            .collect();
        if index == 0 {
            ids.push(path.to_string());
        }
        block.ids = ids;
        for span in &mut block.spans {
            span.id = format!("{path}#{}", span.id);
        }
        block.links.retain_mut(|link| {
            if is_external(&link.href) {
                return false;
            }
            // "#n1" is this document.
            if let Some(fragment) = link.href.strip_prefix('#') {
                link.href = format!("{path}#{}", decode_href(fragment));
                return true;
            }
            let target = book.resolve(path, &link.href);
            link.href = match target.fragment.filter(|f| !f.is_empty()) {
                Some(fragment) => format!("{}#{fragment}", target.path),
                None => target.path,
            };
            true
        });
    }
}

/// Pictures smaller than this either way are spacers and rules, not figures.
pub(crate) const MIN_PICTURE: u32 = 8;

/// The pictures a book's text shows, each read once however often it's shown.
#[derive(Default)]
struct Pictures {
    /// Entry in the archive to the name given it, or None for one that can't be shown.
    named: HashMap<String, Option<(String, u32, u32)>>,
    files: Vec<(String, Vec<u8>)>,
}

impl Pictures {
    /// Gives each figure in `blocks` from the document at `from` its picture's name and size,
    /// reading the picture from the book; drops a figure whose picture is missing, isn't a
    /// picture, or is too small to be one.
    fn take<R: Read + Seek>(
        &mut self,
        book: &mut Archive<R>,
        opf: &Opf,
        from: &str,
        blocks: Vec<Block>,
    ) -> Result<Vec<Block>, Error> {
        self.take_marked(book, opf, from, blocks, &mut HashMap::new())
    }

    /// `take`, keeping anchors that point at blocks after a dropped figure on their block.
    fn take_marked<R: Read + Seek>(
        &mut self,
        book: &mut Archive<R>,
        opf: &Opf,
        from: &str,
        blocks: Vec<Block>,
        marks: &mut HashMap<String, usize>,
    ) -> Result<Vec<Block>, Error> {
        let mut kept = Vec::with_capacity(blocks.len());
        let mut dropped = Vec::new();
        // Anchors on a figure that goes land on the block after it.
        let mut carried: Vec<String> = Vec::new();
        for (index, mut block) in blocks.into_iter().enumerate() {
            if !carried.is_empty() {
                let mut ids = std::mem::take(&mut carried);
                ids.append(&mut block.ids);
                block.ids = ids;
            }
            if let Some(media) = block.media.as_mut() {
                // A film or recording missing from the book is only named.
                let path = book.resolve(from, &media.file).path;
                match self.read_media(book, &path)? {
                    Some(name) => {
                        media.file = name;
                        // Its captions, read into cues; a track missing or unreadable goes.
                        for track in &mut media.tracks {
                            let path = book.resolve(from, &track.src).path;
                            track.src.clear();
                            if let Some(bytes) = book.read(&path).ok().flatten() {
                                track.cues = crate::captions::read(&bytes);
                            }
                        }
                        media.tracks.retain(|track| !track.cues.is_empty());
                    }
                    None => block.media = None,
                }
            }
            let Some(picture) = block.picture.as_mut() else {
                kept.push(block);
                continue;
            };
            let inline = picture
                .file
                .strip_prefix(html::INLINE_SVG)
                .map(str::to_owned);
            let path = if let Some(markup) = &inline {
                // Each drawing is its own: keyed by where it stood, never shared.
                let key = format!("{from}#svg{}", self.files.len());
                let markup = inline_images(book, from, markup)?;
                let found = self.keep_svg(markup.into_bytes());
                self.named.insert(key.clone(), found);
                key
            } else if picture.file == from {
                from.to_string()
            } else {
                book.resolve(from, &picture.file).path
            };
            if !self.named.contains_key(&path) {
                let found = self.read(book, opf, &path)?;
                self.named.insert(path.clone(), found);
            }
            let Some(Some((name, width, height))) = self.named.get(&path).cloned() else {
                dropped.push(index);
                carried.append(&mut block.ids);
                continue;
            };
            picture.file = name;
            // The markup's size wins; a side it leaves out keeps the picture's shape.
            match (picture.width, picture.height) {
                (0, 0) => (picture.width, picture.height) = (width, height),
                (w, 0) if width > 0 => {
                    picture.height = (w as u64 * height as u64 / width as u64) as u32
                }
                (0, h) if height > 0 => {
                    picture.width = (h as u64 * width as u64 / height as u64) as u32
                }
                _ => {}
            }
            kept.push(block);
        }
        if !dropped.is_empty() {
            for at in marks.values_mut() {
                *at -= dropped.iter().filter(|gone| **gone < *at).count();
            }
        }
        Ok(kept)
    }

    /// After a fixed layout's drawn page (an SVG `as_page` made a page), the words it draws, as
    /// paragraphs marked `page_words`; anchors after it move along. Nothing for a picture page,
    /// a page with no words, or a drawing that isn't a page (a figure's labels stay out: its
    /// book's tokens don't change).
    fn with_page_words(&self, blocks: &mut Vec<Block>, marks: Option<&mut HashMap<String, usize>>) {
        let Some(at) = blocks.iter().position(|block| {
            block.picture.as_ref().is_some_and(|picture| {
                picture.page.is_some() && picture.file.to_ascii_lowercase().ends_with(".svg")
            })
        }) else {
            return;
        };
        let name = &blocks[at].picture.as_ref().unwrap().file;
        let Some((_, bytes)) = self.files.iter().find(|(file, _)| file == name) else {
            return;
        };
        let words: Vec<Block> = crate::page_words::read(bytes)
            .into_iter()
            .map(|text| Block {
                kind: BlockKind::Paragraph,
                text,
                page_words: true,
                ..Default::default()
            })
            .collect();
        if words.is_empty() {
            return;
        }
        let count = words.len();
        if let Some(marks) = marks {
            for index in marks.values_mut() {
                if *index > at {
                    *index += count;
                }
            }
        }
        blocks.splice(at + 1..at + 1, words);
    }

    /// A film or recording's file, read once however many places show it, named `m<n>.<ext>`.
    fn read_media<R: Read + Seek>(
        &mut self,
        book: &mut Archive<R>,
        path: &str,
    ) -> Result<Option<String>, Error> {
        let key = format!("media:{path}");
        if let Some(found) = self.named.get(&key) {
            return Ok(found.as_ref().map(|(name, _, _)| name.clone()));
        }
        let found = book
            .read(path)?
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| {
                let extension = path
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .filter(|ext| ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
                    .unwrap_or_else(|| "mp4".into());
                let name = format!("m{}.{extension}", self.files.len() + 1);
                self.files.push((name.clone(), bytes));
                name
            });
        self.named
            .insert(key, found.as_ref().map(|name| (name.clone(), 0, 0)));
        Ok(found)
    }

    /// An SVG drawing from the text itself, kept as a picture of its own.
    fn keep_svg(&mut self, bytes: Vec<u8>) -> Option<(String, u32, u32)> {
        let (width, height) = svg_size(&bytes);
        if (width > 0 && width < MIN_PICTURE) || (height > 0 && height < MIN_PICTURE) {
            return None;
        }
        let name = format!("p{}.svg", self.files.len() + 1);
        self.files.push((name.clone(), bytes));
        Some((name, width, height))
    }

    fn read<R: Read + Seek>(
        &mut self,
        book: &mut Archive<R>,
        opf: &Opf,
        path: &str,
    ) -> Result<Option<(String, u32, u32)>, Error> {
        let declared = opf.items.iter().find(|item| item.path == path);
        let svg = declared.is_some_and(|item| item.media_type.contains("svg"))
            || path.to_ascii_lowercase().ends_with(".svg");
        let Some(bytes) = book.read(path)?.filter(|bytes| !bytes.is_empty()) else {
            return Ok(None);
        };
        // An SVG page linking its pictures keeps them inside, as it's kept apart from them.
        let bytes = if svg {
            match String::from_utf8(bytes) {
                Ok(text) => inline_images(book, path, &text)?.into_bytes(),
                Err(error) => error.into_bytes(),
            }
        } else {
            bytes
        };
        let (width, height) = if svg {
            svg_size(&bytes)
        } else {
            match image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok())
            {
                Some(size) => size,
                None => return Ok(None),
            }
        };
        if (width > 0 && width < MIN_PICTURE) || (height > 0 && height < MIN_PICTURE) {
            return Ok(None);
        }
        let extension = path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .filter(|ext| ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "img".into());
        let name = format!("p{}.{extension}", self.files.len() + 1);
        self.files.push((name.clone(), bytes));
        Ok(Some((name, width, height)))
    }
}

/// An SVG with the pictures it links (`<image href="../Image/p.jpg">`, as an SVG page in the
/// spine draws its picture) put inside it as data, relative to `from`, since the drawing is kept
/// as a file of its own, away from them (sous-le-vent_svg-in-spine drew blank pages). A link
/// out of the book, already data, or to a file missing stays as it was.
fn inline_images<R: Read + Seek>(
    book: &mut Archive<R>,
    from: &str,
    svg: &str,
) -> Result<String, Error> {
    if !svg.contains("<image") {
        return Ok(svg.to_owned());
    }
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(at) = rest.find("<image") {
        let end = rest[at..].find('>').map_or(rest.len(), |end| at + end + 1);
        let tag = &rest[at..end];
        out.push_str(&rest[..at]);
        out.push_str(&inline_tag(book, from, tag)?);
        rest = &rest[end..];
    }
    out.push_str(rest);
    Ok(out)
}

fn inline_tag<R: Read + Seek>(
    book: &mut Archive<R>,
    from: &str,
    tag: &str,
) -> Result<String, Error> {
    for attr in ["xlink:href=", "href="] {
        let Some(at) = tag.find(attr) else {
            continue;
        };
        let value_at = at + attr.len();
        let Some(quote) = tag[value_at..]
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
        else {
            continue;
        };
        let Some(close) = tag[value_at + 1..].find(quote) else {
            continue;
        };
        let href = &tag[value_at + 1..value_at + 1 + close];
        if href.starts_with("data:") || is_external(href) {
            return Ok(tag.to_owned());
        }
        let path = book.resolve(from, href).path;
        let Some(bytes) = book.read(&path)?.filter(|bytes| !bytes.is_empty()) else {
            return Ok(tag.to_owned());
        };
        let kind = match path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            Some("gif") => "image/gif",
            Some("svg") => "image/svg+xml",
            Some("webp") => "image/webp",
            _ => "image/jpeg",
        };
        let data = format!("data:{kind};base64,{}", base64(&bytes));
        return Ok(format!(
            "{}{quote}{data}{quote}{}",
            &tag[..value_at],
            &tag[value_at + 2 + close..]
        ));
    }
    Ok(tag.to_owned())
}

/// Standard base64, padded.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                out.push(ALPHABET[(n >> shift & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// An SVG's size from its root's width and height, else its viewBox; 0 by 0 unknown.
pub(crate) fn svg_size(bytes: &[u8]) -> (u32, u32) {
    let text = String::from_utf8_lossy(bytes);
    let Ok(document) = parse_xml(&text) else {
        return (0, 0);
    };
    let root = document.root_element();
    let number = |value: Option<&str>| {
        value
            .map(|v| v.trim().trim_end_matches("px"))
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| *v > 0.)
            .map_or(0, |v| v.round() as u32)
    };
    let (width, height) = (
        number(root.attribute("width")),
        number(root.attribute("height")),
    );
    if width > 0 && height > 0 {
        return (width, height);
    }
    let view: Vec<f32> = root
        .attribute("viewBox")
        .unwrap_or("")
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|n| n.parse().ok())
        .collect();
    match view.as_slice() {
        [_, _, w, h] if *w > 0. && *h > 0. => (w.round() as u32, h.round() as u32),
        _ => (0, 0),
    }
}

fn corrupt(reason: &str) -> Error {
    Error::Corrupt(reason.to_string())
}

fn parse_xml(text: &str) -> Result<Document<'_>, roxmltree::Error> {
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text.trim_start_matches('\u{feff}'), options)
}

/// The zip file, with names looked up the forgiving way.
struct Archive<R> {
    zip: ZipArchive<R>,
    exact: HashSet<String>,
    lowered: HashMap<String, String>,
}

impl<R: Read + Seek> Archive<R> {
    fn open(reader: R) -> Result<Self, Error> {
        let zip = ZipArchive::new(reader).map_err(|_| corrupt("it is not a valid EPUB"))?;
        let exact: HashSet<String> = zip
            .file_names()
            .flatten()
            .map(|name| name.into_owned())
            .collect();
        let lowered = exact
            .iter()
            .map(|name| (name.to_lowercase(), name.clone()))
            .collect();
        Ok(Archive {
            zip,
            exact,
            lowered,
        })
    }

    /// The real name of an entry, allowing for a difference in case.
    fn entry_name(&self, name: &str) -> Option<&str> {
        match self.exact.get(name) {
            Some(found) => Some(found),
            None => self.lowered.get(&name.to_lowercase()).map(String::as_str),
        }
    }

    /// Reads an entry, or `None` when the book does not contain it.
    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, Error> {
        let Some(name) = self.entry_name(name).map(str::to_string) else {
            return Ok(None);
        };
        let entry = self
            .zip
            .by_name(&name)
            .map_err(|_| corrupt("a file inside the EPUB cannot be opened"))?;
        let mut bytes = Vec::new();
        entry
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| corrupt("a file inside the EPUB cannot be read"))?;
        if bytes.len() as u64 > MAX_ENTRY_BYTES {
            return Err(corrupt("a file inside the EPUB is far too large"));
        }
        Ok(Some(bytes))
    }

    fn read_text(&mut self, name: &str) -> Result<Option<String>, Error> {
        Ok(self.read(name)?.map(|bytes| decode_markup(&bytes)))
    }

    fn check_drm(&mut self) -> Result<(), Error> {
        if self.entry_name("META-INF/rights.xml").is_some() {
            return Err(Error::Locked);
        }
        let Some(text) = self.read_text("META-INF/encryption.xml")? else {
            return Ok(());
        };
        if text.trim().is_empty() {
            return Ok(());
        }
        let document = parse_xml(&text).map_err(|_| Error::Locked)?;
        let locked = document
            .descendants()
            .filter(|n| n.tag_name().name() == "EncryptionMethod")
            .filter_map(|n| n.attribute("Algorithm"))
            .any(|algorithm| !FONT_OBFUSCATION.contains(&algorithm.trim()));
        if locked { Err(Error::Locked) } else { Ok(()) }
    }

    /// All `<rootfile>` entries in `META-INF/container.xml`, preserving order and `rendition:*`
    /// attributes; falls back to the first `.opf` file if the container is missing or empty.
    fn find_rootfiles(&mut self) -> Result<Vec<RenditionMeta>, Error> {
        let mut found: Vec<RenditionMeta> = Vec::new();
        if let Some(text) = self.read_text("META-INF/container.xml")?
            && let Ok(document) = parse_xml(&text)
        {
            let roots: Vec<_> = document
                .descendants()
                .filter(|n| n.tag_name().name() == "rootfile")
                .collect();
            let has_package = roots
                .iter()
                .any(|n| n.attribute("media-type") == Some("application/oebps-package+xml"));
            let mut seen = HashSet::new();
            for node in roots {
                if has_package
                    && node.attribute("media-type") != Some("application/oebps-package+xml")
                {
                    continue;
                }
                let Some(path) = node.attribute("full-path").map(decode_href) else {
                    continue;
                };
                if self.entry_name(&path).is_none() || !seen.insert(path.clone()) {
                    continue;
                }
                let attr = |name: &str| {
                    local_attribute(node, name)
                        .map(collapse)
                        .filter(|s| !s.is_empty())
                };
                found.push(RenditionMeta {
                    index: found.len(),
                    full_path: path,
                    label: attr("label"),
                    media: attr("media"),
                    layout: attr("layout"),
                    language: attr("language"),
                    access_mode: attr("accessMode"),
                    rtl: false,
                    writing: None,
                });
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
        let mut names: Vec<_> = self
            .exact
            .iter()
            .filter(|name| name.to_lowercase().ends_with(".opf"))
            .collect();
        names.sort();
        let path = names
            .first()
            .map(|name| name.to_string())
            .ok_or_else(|| corrupt("it has no package file"))?;
        Ok(vec![RenditionMeta {
            index: 0,
            full_path: path,
            ..Default::default()
        }])
    }

    /// Resolves an href against the document it appears in. Gives the real entry
    /// name when it exists, so paths from different places compare equal.
    fn resolve(&self, from: &str, href: &str) -> Link {
        let (href, fragment) = match href.split_once('#') {
            Some((href, fragment)) => (href, Some(decode_href(fragment))),
            None => (href, None),
        };
        let dir = from.rsplit_once('/').map_or("", |(dir, _)| dir);
        let decoded = join(dir, &decode_href(href));
        let raw = join(dir, href);
        let path = [&decoded, &raw]
            .iter()
            .find_map(|candidate| self.entry_name(candidate))
            .map_or(decoded.clone(), str::to_string);
        Link { path, fragment }
    }
}

struct Link {
    path: String,
    fragment: Option<String>,
}

fn decode_href(href: &str) -> String {
    percent_decode_str(href).decode_utf8_lossy().into_owned()
}

fn join(dir: &str, href: &str) -> String {
    let href = href.replace('\\', "/");
    let mut parts: Vec<&str> = if href.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').filter(|part| !part.is_empty()).collect()
    };
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// True for hrefs that point outside the book.
fn is_external(href: &str) -> bool {
    match href.split_once(':') {
        Some((scheme, _)) => scheme.chars().all(|c| c.is_ascii_alphanumeric()),
        None => false,
    }
}

struct Item {
    id: String,
    path: String,
    media_type: String,
    properties: String,
    /// The id of the item holding this document's media overlay (its SMIL).
    media_overlay: Option<String>,
}

impl Item {
    fn is_text(&self) -> bool {
        self.media_type.contains("html") || self.media_type.is_empty()
    }

    fn is_image(&self) -> bool {
        self.media_type.starts_with("image/") && !self.media_type.contains("svg")
    }

    fn has_property(&self, property: &str) -> bool {
        self.properties.split_whitespace().any(|p| p == property)
    }
}

struct SpineItem {
    /// Optional `id` on `<itemref id="...">`, used by EPUB CFI spine assertions (`/6/4[ct]`).
    id: Option<String>,
    path: String,
    linear: bool,
    /// A page of a fixed layout, and its side.
    page: Option<crate::PageSide>,
}

/// The parts of the package file that are used here.
struct Opf {
    path: String,
    /// The spine's page-progression-direction is rtl.
    rtl: bool,
    /// It is ltr, said outright (not left to the reading system).
    ltr: bool,
    /// The book's unique identifier, which keys IDPF font obfuscation.
    unique_id: Option<String>,
    /// Every dc:identifier, for Adobe's obfuscation, keyed by a UUID among them.
    identifiers: Vec<String>,
    title: Option<String>,
    author: Option<String>,
    language: Option<String>,
    items: Vec<Item>,
    spine: Vec<SpineItem>,
    ncx_id: Option<String>,
    cover_meta: Option<String>,
    guide: Vec<(String, String)>,
    /// Who reads the book's narration, if it has one.
    narrator: Option<String>,
}

impl Opf {
    fn parse<R: Read + Seek>(text: &str, path: &str, book: &Archive<R>) -> Result<Opf, Error> {
        let document = parse_xml(text).map_err(|_| corrupt("its package file is not valid"))?;
        let named = |name: &'static str| {
            document
                .descendants()
                .filter(move |n| n.is_element() && n.tag_name().name() == name)
        };

        let mut items = Vec::new();
        for node in named("item") {
            let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) else {
                continue;
            };
            items.push(Item {
                id: id.to_string(),
                path: book.resolve(path, href).path,
                media_type: node.attribute("media-type").unwrap_or("").to_lowercase(),
                properties: node.attribute("properties").unwrap_or("").to_string(),
                media_overlay: node.attribute("media-overlay").map(str::to_string),
            });
        }
        // A fixed layout (`rendition:layout` pre-paginated), the whole book's or an item's.
        let rendition = |name: &str| {
            named("meta")
                .find(|n| n.attribute("property") == Some(name))
                .map(node_text)
                .unwrap_or_default()
        };
        let fixed = rendition("rendition:layout") == "pre-paginated";
        let no_spreads = rendition("rendition:spread") == "none";
        let spine = named("itemref")
            .filter_map(|node| {
                let id = node.attribute("idref")?;
                let item = items.iter().find(|item| item.id == id)?;
                let said: Vec<&str> = node
                    .attribute("properties")
                    .unwrap_or("")
                    .split_whitespace()
                    .collect();
                let has = |property: &str| said.contains(&property);
                let paged = (fixed && !has("rendition:layout-reflowable"))
                    || has("rendition:layout-pre-paginated");
                let page = paged.then(|| {
                    if has("page-spread-left") {
                        crate::PageSide::Left
                    } else if has("page-spread-right") {
                        crate::PageSide::Right
                    } else if has("rendition:spread-none")
                        || (no_spreads
                            && !has("rendition:spread-auto")
                            && !has("rendition:spread-both"))
                    {
                        crate::PageSide::Alone
                    } else {
                        crate::PageSide::Any
                    }
                });
                // A picture may be a page of its own (a manga's, SVG in the spine).
                (item.is_text() || item.media_type.starts_with("image/")).then(|| SpineItem {
                    id: node.attribute("id").map(str::to_string),
                    path: item.path.clone(),
                    linear: node.attribute("linear") != Some("no"),
                    page,
                })
            })
            .collect();
        let guide = named("reference")
            .filter_map(|node| {
                let kind = node.attribute("type")?.to_lowercase();
                let link = book.resolve(path, node.attribute("href")?);
                Some((kind, link.path))
            })
            .collect();
        let cover_meta = named("meta")
            .find(|n| {
                n.attribute("name")
                    .is_some_and(|n| n.eq_ignore_ascii_case("cover"))
            })
            .and_then(|n| n.attribute("content"))
            .map(str::to_string);

        let language = named("language")
            .map(node_text)
            .find(|lang| !lang.is_empty() && !lang.eq_ignore_ascii_case("und"));
        let unique = document.root_element().attribute("unique-identifier");
        let identifiers: Vec<(Option<String>, String)> = named("identifier")
            .map(|n| (n.attribute("id").map(str::to_string), node_text(n)))
            .collect();
        let unique_id = identifiers
            .iter()
            .find(|(id, _)| id.as_deref() == unique && unique.is_some())
            .or(identifiers.first())
            .map(|(_, value)| value.clone());
        let progression = named("spine")
            .next()
            .and_then(|spine| spine.attribute("page-progression-direction"));
        let rtl = progression == Some("rtl");
        let ltr = progression == Some("ltr");
        Ok(Opf {
            path: path.to_string(),
            rtl,
            ltr,
            unique_id,
            identifiers: identifiers.into_iter().map(|(_, value)| value).collect(),
            title: named("title")
                .map(node_text)
                .find(|title| !title.is_empty()),
            author: authors(&document),
            language,
            items,
            spine,
            ncx_id: named("spine")
                .next()
                .and_then(|n| n.attribute("toc"))
                .map(str::to_string),
            cover_meta,
            guide,
            narrator: narrator(&document),
        })
    }

    fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }
}

/// The narrator: `media:narrator` for the whole book, else a contributor whose role is `nrt`.
fn narrator(document: &Document<'_>) -> Option<String> {
    let metas = || {
        document
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "meta")
    };
    let named = metas()
        .filter(|n| n.attribute("property") == Some("media:narrator"))
        .find(|n| n.attribute("refines").is_none())
        .map(node_text)
        // A single letter is a placeholder (kusamakura's is "c"), not a name.
        .filter(|name| name.chars().count() > 1);
    named.or_else(|| {
        let roles: HashSet<&str> = metas()
            .filter(|n| n.attribute("property") == Some("role") && node_text(*n) == "nrt")
            .filter_map(|n| n.attribute("refines"))
            .map(|id| id.trim_start_matches('#'))
            .collect();
        document
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "contributor")
            .find(|n| {
                n.attribute("id").is_some_and(|id| roles.contains(id))
                    || local_attribute(*n, "role") == Some("nrt")
            })
            .map(node_text)
            .filter(|name| !name.is_empty())
    })
}

fn node_text(node: Node<'_, '_>) -> String {
    let text: String = node
        .descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    collapse(&text)
}

fn local_attribute<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Joins the creators, keeping only the authors when roles say who they are.
fn authors(document: &Document<'_>) -> Option<String> {
    let roles: HashMap<&str, String> = document
        .descendants()
        .filter(|n| n.tag_name().name() == "meta" && n.attribute("property") == Some("role"))
        .filter_map(|n| {
            Some((
                n.attribute("refines")?.trim_start_matches('#'),
                node_text(n),
            ))
        })
        .collect();
    let creators: Vec<(String, Option<String>)> = document
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "creator")
        .map(|n| {
            let role = local_attribute(n, "role")
                .map(str::to_string)
                .or_else(|| n.attribute("id").and_then(|id| roles.get(id).cloned()));
            (node_text(n), role)
        })
        .filter(|(name, _)| !name.is_empty() && !name.eq_ignore_ascii_case("unknown"))
        .collect();
    let any_author = creators
        .iter()
        .any(|(_, role)| role.as_deref() == Some("aut"));
    let names: Vec<&str> = creators
        .iter()
        .filter(|(_, role)| !any_author || role.as_deref() == Some("aut"))
        .map(|(name, _)| name.as_str())
        .collect();
    (!names.is_empty()).then(|| names.join(", "))
}

struct TocEntry {
    title: String,
    depth: u8,
    /// A part named above this entry that links nowhere itself.
    section: Option<String>,
    path: String,
    fragment: Option<String>,
}

/// Reads the EPUB 3 nav document, then the EPUB 2 NCX.
fn load_toc<R: Read + Seek>(book: &mut Archive<R>, opf: &Opf) -> Result<Vec<TocEntry>, Error> {
    if let Some(item) = opf.items.iter().find(|item| item.has_property("nav"))
        && let Some(text) = book.read_text(&item.path)?
    {
        let entries = parse_nav(&text, &item.path, book);
        if !entries.is_empty() {
            return Ok(entries);
        }
    }
    let ncx = opf
        .ncx_id
        .as_deref()
        .and_then(|id| opf.item(id))
        .or_else(|| opf.items.iter().find(|i| i.media_type.contains("dtbncx")))
        .or_else(|| {
            opf.items
                .iter()
                .find(|i| i.path.to_lowercase().ends_with(".ncx"))
        });
    if let Some(item) = ncx
        && let Some(text) = book.read_text(&item.path)?
    {
        return Ok(parse_ncx(&text, &item.path, book));
    }
    Ok(Vec::new())
}

/// Reads print page numbers from the EPUB 3 nav (`<nav epub:type="page-list">`) or EPUB 2 NCX
/// (`<pageList>`). Resolves both fragment hrefs and intra-publication EPUB CFIs.
fn load_pagelist<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
) -> Result<Option<Vec<RawPage>>, Error> {
    let resolve_from = |from: &str, href: &str, book: &Archive<R>| -> RawTarget {
        let link = book.resolve(from, href);
        if let Some(fragment) = link.fragment.as_deref()
            && fragment.starts_with("epubcfi(")
            && let Some(cfi) = pagelist::parse_cfi(fragment, &|id, index| {
                id.and_then(|id| {
                    opf.spine
                        .iter()
                        .find(|item| item.id.as_deref() == Some(id))
                        .map(|item| item.path.clone())
                })
                .or_else(|| index.and_then(|i| opf.spine.get(i).map(|item| item.path.clone())))
            })
        {
            return cfi;
        }
        let target = match link.fragment.filter(|f| !f.is_empty()) {
            Some(fragment) => format!("{}#{fragment}", link.path),
            None => link.path,
        };
        RawTarget::Href(target)
    };
    if let Some(item) = opf.items.iter().find(|item| item.has_property("nav"))
        && let Some(text) = book.read_text(&item.path)?
        && let Ok(document) = parse_xml(&text)
    {
        let pages =
            pagelist::parse_nav_pagelist(&document, &|href| resolve_from(&item.path, href, book));
        if !pages.is_empty() {
            return Ok(Some(pages));
        }
    }
    let ncx = opf
        .ncx_id
        .as_deref()
        .and_then(|id| opf.item(id))
        .or_else(|| opf.items.iter().find(|i| i.media_type.contains("dtbncx")))
        .or_else(|| {
            opf.items
                .iter()
                .find(|i| i.path.to_lowercase().ends_with(".ncx"))
        });
    if let Some(item) = ncx
        && let Some(text) = book.read_text(&item.path)?
        && let Ok(document) = parse_xml(&text)
    {
        let pages =
            pagelist::parse_ncx_pagelist(&document, &|href| resolve_from(&item.path, href, book));
        if !pages.is_empty() {
            return Ok(Some(pages));
        }
    }
    Ok(None)
}

fn parse_nav<R: Read + Seek>(text: &str, path: &str, book: &Archive<R>) -> Vec<TocEntry> {
    let Ok(document) = parse_xml(text) else {
        return Vec::new();
    };
    let navs: Vec<_> = document
        .descendants()
        .filter(|n| n.tag_name().name() == "nav")
        .collect();
    let toc = navs
        .iter()
        .find(|n| local_attribute(**n, "type").is_some_and(|t| t.contains("toc")))
        .or_else(|| navs.iter().find(|n| n.attribute("role") == Some("doc-toc")))
        .or(navs.first());
    let mut entries = Vec::new();
    if let Some(list) = toc.and_then(|nav| child(*nav, "ol")) {
        nav_list(list, 1, path, book, &mut entries);
    }
    entries
}

fn child<'a, 'b>(node: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    node.children().find(|n| n.tag_name().name() == name)
}

fn nav_list<R: Read + Seek>(
    list: Node<'_, '_>,
    depth: usize,
    path: &str,
    book: &Archive<R>,
    entries: &mut Vec<TocEntry>,
) {
    for item in list.children().filter(|n| n.tag_name().name() == "li") {
        let first = entries.len();
        let link = child(item, "a");
        if let Some(link) = link {
            let href = link.attribute("href").unwrap_or("");
            push_entry(entries, book, path, href, node_text(link), depth);
        }
        if depth < MAX_TOC_DEPTH
            && let Some(nested) = child(item, "ol")
        {
            nav_list(nested, depth + 1, path, book, entries);
        }
        // A heading with no link of its own names what follows it.
        if link.is_none()
            && let Some(entry) = entries.get_mut(first)
        {
            entry.section = child(item, "span").map(node_text);
        }
    }
}

fn parse_ncx<R: Read + Seek>(text: &str, path: &str, book: &Archive<R>) -> Vec<TocEntry> {
    let Ok(document) = parse_xml(text) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    let map = document
        .descendants()
        .find(|n| n.tag_name().name() == "navMap");
    if let Some(map) = map {
        ncx_points(map, 1, path, book, &mut entries);
    }
    entries
}

fn ncx_points<R: Read + Seek>(
    parent: Node<'_, '_>,
    depth: usize,
    path: &str,
    book: &Archive<R>,
    entries: &mut Vec<TocEntry>,
) {
    for point in parent
        .children()
        .filter(|n| n.tag_name().name() == "navPoint")
    {
        let title = child(point, "navLabel").map(node_text).unwrap_or_default();
        let href = child(point, "content")
            .and_then(|n| n.attribute("src"))
            .unwrap_or("");
        push_entry(entries, book, path, href, title, depth);
        if depth < MAX_TOC_DEPTH {
            ncx_points(point, depth + 1, path, book, entries);
        }
    }
}

fn push_entry<R: Read + Seek>(
    entries: &mut Vec<TocEntry>,
    book: &Archive<R>,
    from: &str,
    href: &str,
    title: String,
    depth: usize,
) {
    if href.is_empty() || is_external(href) {
        return;
    }
    let link = book.resolve(from, href);
    entries.push(TocEntry {
        title,
        depth: depth.saturating_sub(1) as u8,
        section: None,
        path: link.path,
        fragment: link.fragment.filter(|f| !f.is_empty()),
    });
}

/// Assembles chapters by walking the spine in reading order.
fn build_chapters<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
    toc: &[TocEntry],
    pictures: &mut Pictures,
) -> Result<Vec<Chapter>, Error> {
    let mut listed: HashMap<&str, Vec<&TocEntry>> = HashMap::new();
    for entry in toc {
        listed.entry(entry.path.as_str()).or_default().push(entry);
    }
    let listed_documents = opf
        .spine
        .iter()
        .filter(|item| listed.contains_key(item.path.as_str()))
        .count();
    let mut chapters = Assembler {
        book_title: opf.title.as_deref().unwrap_or(""),
        has_toc: listed_documents > 0,
        sparse_toc: listed_documents * SPARSE_TOC_RATIO < opf.spine.len(),
        ..Assembler::default()
    };

    let mut seen = HashSet::new();
    let mut css_cache: HashMap<String, String> = HashMap::new();
    for item in &opf.spine {
        let entries = listed
            .get(item.path.as_str())
            .map_or(&[][..], Vec::as_slice);
        if (!item.linear && entries.is_empty()) || !seen.insert(item.path.as_str()) {
            continue;
        }
        // A picture in the spine is a page of its own: a manga's, a picture book's.
        let declared = opf.items.iter().find(|i| i.path == item.path);
        if declared.is_some_and(|i| i.media_type.starts_with("image/")) {
            let figure = Block::figure(Picture {
                file: item.path.clone(),
                alt: String::new(),
                width: 0,
                height: 0,
                page: None,
            });
            let mut blocks = pictures.take(book, opf, &item.path, vec![figure])?;
            as_page(&mut blocks, item.page);
            pictures.with_page_words(&mut blocks, None);
            qualify(book, &item.path, &mut blocks);
            match entries.first() {
                Some(entry) => chapters.add_listed(&entry.title, entry.depth, blocks),
                None => chapters.add_unlisted(blocks),
            }
            continue;
        }
        let Some(text) = book.read_text(&item.path)? else {
            continue;
        };
        let document = html::parse_document(&text);
        let inline_css = doc_inline_css(book, &item.path, &text, &mut css_cache)?;
        let anchors: HashSet<String> = entries.iter().filter_map(|e| e.fragment.clone()).collect();
        let mut found =
            html::extract_styled(html::body(&document), &anchors, &|_| false, &inline_css);
        let blocks = std::mem::take(&mut found.blocks);
        found.blocks = pictures.take_marked(book, opf, &item.path, blocks, &mut found.marks)?;
        as_page(&mut found.blocks, item.page);
        mark_page_overlay(&mut found.blocks, item.page);
        if item.page.is_some()
            && let Some(size) = viewport(&document)
        {
            sized_by_viewport(&mut found.blocks, size);
        }
        pictures.with_page_words(&mut found.blocks, Some(&mut found.marks));
        qualify(book, &item.path, &mut found.blocks);

        let cuts = cut_points(entries, &found.marks);
        let Some(first) = cuts.first().map(|cut| cut.start) else {
            chapters.add_unlisted(found.blocks);
            continue;
        };
        let mut blocks = found.blocks;
        let mut tail = blocks.split_off(first.min(blocks.len()));
        chapters.add_unlisted(blocks);
        for (index, cut) in cuts.iter().enumerate() {
            let rest = match cuts.get(index + 1) {
                Some(next) => tail.split_off((next.start - cut.start).min(tail.len())),
                None => Vec::new(),
            };
            let entry = cut.entry;
            chapters.section = chapters
                .section
                .take()
                .or_else(|| entry.section.clone())
                .or_else(|| cut.parent.and_then(|parent| parent.section.clone()))
                .or_else(|| cut.parent.map(|parent| parent.title.clone()));
            let text = std::mem::replace(&mut tail, rest);
            chapters.add_listed(&entry.title, entry.depth, text);
        }
    }
    Ok(chapters.finish())
}

/// Where a table of contents entry starts within a document.
struct Cut<'a> {
    start: usize,
    entry: &'a TocEntry,
    /// An entry above this one in the contents that starts on the same block, so has no text
    /// of its own: it names this chapter's part, as an unlinked heading would.
    parent: Option<&'a TocEntry>,
}

/// Where each table of contents entry starts within a document, in reading order.
/// When two entries land on one block the later, more specific one wins, and an entry it
/// nests under is kept as its part.
fn cut_points<'a>(entries: &[&'a TocEntry], marks: &HashMap<String, usize>) -> Vec<Cut<'a>> {
    let mut starts: Vec<(usize, &TocEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let start = match &entry.fragment {
                None => Some(0),
                Some(fragment) => marks
                    .get(fragment)
                    .copied()
                    .or((entries.len() == 1).then_some(0)),
            };
            Some((start?, *entry))
        })
        .collect();
    starts.sort_by_key(|&(start, _)| start);
    let mut cuts: Vec<Cut> = Vec::new();
    for group in starts.chunk_by(|a, b| a.0 == b.0) {
        let &(start, entry) = group.last().expect("chunks are never empty");
        let parent = group
            .iter()
            .map(|&(_, above)| above)
            .find(|above| above.depth < entry.depth);
        cuts.push(Cut {
            start,
            entry,
            parent,
        });
    }
    cuts
}

/// Collects chapters in reading order, deciding what each run of text is.
#[derive(Default)]
struct Assembler<'a> {
    chapters: Vec<Chapter>,
    /// Text left out as front matter, in case it proves to be all the book has.
    dropped: Vec<Block>,
    book_title: &'a str,
    has_toc: bool,
    sparse_toc: bool,
    /// A part waiting for the next chapter to open it.
    section: Option<String>,
}

impl Assembler<'_> {
    /// Adds a chapter the table of contents names, unless it has no reading text.
    fn add_listed(&mut self, title: &str, depth: u8, blocks: Vec<Block>) {
        if self.is_non_chapter(title, &blocks) {
            self.dropped.extend(blocks);
        } else if !blocks.is_empty() {
            self.push(title, depth, blocks);
        }
    }

    fn is_non_chapter(&self, title: &str, blocks: &[Block]) -> bool {
        let words = count_words(blocks);
        let lower = title.to_lowercase();
        let lower = lower.trim_end_matches(['.', ':']);
        (NON_CHAPTERS.contains(&lower) && words < MAX_NON_CHAPTER_WORDS)
            || (title.eq_ignore_ascii_case(self.book_title) && words < MAX_TITLE_PAGE_WORDS)
            || (lower.contains("project gutenberg") && lower.contains("licen"))
    }

    /// Places text the table of contents does not name. It usually continues the
    /// chapter before it, or is front matter when no chapter has started.
    fn add_unlisted(&mut self, blocks: Vec<Block>) {
        if blocks.is_empty() {
            return;
        }
        let words = count_words(&blocks);
        let opens_with_heading = blocks[0].kind == BlockKind::Heading;
        let own_chapter = if !self.has_toc {
            words >= MIN_CHAPTER_WORDS
        } else if self.chapters.is_empty() {
            words >= FRONT_MATTER_WORDS
        } else {
            self.sparse_toc && opens_with_heading && words >= UNLISTED_CHAPTER_WORDS
        };
        if own_chapter {
            let depth = self.chapters.last().map_or(0, |last| last.depth);
            self.push("", depth, blocks);
        } else if let Some(last) = self.chapters.last_mut() {
            last.blocks.extend(blocks);
        } else {
            self.dropped.extend(blocks);
        }
    }

    fn finish(mut self) -> Vec<Chapter> {
        if self.chapters.is_empty() && !self.dropped.is_empty() {
            let blocks = std::mem::take(&mut self.dropped);
            self.push(self.book_title, 0, blocks);
        }
        self.chapters
    }

    fn push(&mut self, title: &str, depth: u8, blocks: Vec<Block>) {
        let title = if title.is_empty() {
            fallback_title(&blocks, self.chapters.len())
        } else {
            title.to_string()
        };
        let mut chapter = Chapter {
            title,
            blocks,
            depth,
            section: self.section.take(),
        };
        // Headings that spell the title ("Population." under "Population", "194" over "THE
        // NIGHTINGALE") become one heading saying the title exactly, which every Luce's opener
        // takes (`reading_blocks`), so none shows it twice and all count the same tokens.
        let run = chapter.heading_spelling_title();
        if run > 0 {
            let ids = chapter.blocks[..run]
                .iter_mut()
                .flat_map(|block| std::mem::take(&mut block.ids))
                .collect();
            chapter.blocks.splice(
                ..run,
                [Block {
                    kind: BlockKind::Heading,
                    text: chapter.title.clone(),
                    ids,
                    ..Default::default()
                }],
            );
        }
        self.chapters.push(chapter);
    }
}

/// A fixed layout's page as the reader can set it: the picture it opens with (a manga's page, a
/// painting set full screen, an SVG page) is the page, drawn whole on its side of a spread; any
/// words after it flow under it. A page that opens with words stays flowing text (the reader
/// has no way to place words where a fixed page sets them).
/// A fixed layout document's page size, from its `<meta name="viewport" content="width=1474,
/// height=2324">`: both, in CSS pixels, each from 1 to 20,000.
fn viewport(document: &scraper::Html) -> Option<(u32, u32)> {
    let selector = Selector::parse("meta").ok()?;
    let content = document
        .select(&selector)
        .find(|meta| {
            meta.value()
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case("viewport"))
        })?
        .value()
        .attr("content")?;
    let mut size = (None, None);
    for part in content.split([',', ';']) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_end_matches("px").parse::<f32>().ok();
        let value = value
            .filter(|v| (1. ..=20_000.).contains(v))
            .map(|v| v.round() as u32);
        match key.trim().to_ascii_lowercase().as_str() {
            "width" => size.0 = value,
            "height" => size.1 = value,
            _ => {}
        }
    }
    Some((size.0?, size.1?))
}

/// A fixed layout's page takes its document's viewport as its size: its picture is drawn
/// whole inside that page (`object-fit: contain`), so a page whose picture is a different shape
/// stands at the page's own (EPUB rest left the picture's size as the page's).
fn sized_by_viewport(blocks: &mut [Block], (width, height): (u32, u32)) {
    if let Some(picture) = blocks.iter_mut().find_map(|block| {
        block
            .picture
            .as_mut()
            .filter(|picture| picture.page.is_some())
    }) {
        (picture.width, picture.height) = (width, height);
    }
}

fn as_page(blocks: &mut [Block], page: Option<crate::PageSide>) {
    let Some(side) = page else {
        return;
    };
    if let Some(picture) = blocks
        .iter_mut()
        .find(|block| !block.text.trim().is_empty())
        .filter(|block| block.kind == BlockKind::Figure)
        .and_then(|block| block.picture.as_mut())
    {
        picture.page = Some(side);
    }
}

/// On a fixed-layout XHTML page that opens with a full-bleed picture (`picture.page.is_some()`)
/// and carries text/captions (and optional detail images) after it (e.g. `cole-voyage-of-life-tol`),
/// flags those trailing blocks as `page_overlay` so the reader draws them as an overlay card on
/// the painting instead of pushing them onto another page. Tokens stay unchanged.
fn mark_page_overlay(blocks: &mut [Block], page: Option<crate::PageSide>) {
    if page.is_none() || blocks.len() <= 1 {
        return;
    }
    let Some(first) = blocks
        .iter()
        .position(|block| !block.text.trim().is_empty())
    else {
        return;
    };
    let opens_with_page = blocks[first]
        .picture
        .as_deref()
        .is_some_and(|picture| picture.page.is_some());
    if !opens_with_page {
        return;
    }
    let has_text_after = blocks[first + 1..]
        .iter()
        .any(|block| block.kind != BlockKind::Figure && !block.text.trim().is_empty());
    if has_text_after {
        for block in &mut blocks[first + 1..] {
            block.page_overlay = true;
        }
    }
}

/// Collects inline CSS dress rules (`text-emphasis`, `text-combine-upright`) from a document's
/// non-alternate linked stylesheets and `<style>` blocks, caching each sheet once.
fn doc_inline_css<R: Read + Seek>(
    book: &mut Archive<R>,
    doc_path: &str,
    source: &str,
    cache: &mut HashMap<String, String>,
) -> Result<crate::writing::InlineCss, Error> {
    let page = crate::writing::page_style(source);
    if page.linked.is_empty() && page.inline.is_empty() {
        return Ok(crate::writing::InlineCss::default());
    }
    let mut paths = Vec::with_capacity(page.linked.len());
    for href in &page.linked {
        let path = book.resolve(doc_path, href).path;
        if !cache.contains_key(&path) {
            let text = book.read_text(&path)?.unwrap_or_default();
            cache.insert(path.clone(), text);
        }
        paths.push(path);
    }
    let sheets: Vec<&str> = paths.iter().map(|path| cache[path].as_str()).collect();
    Ok(crate::writing::InlineCss::from_sheets(
        &sheets,
        &page.inline,
    ))
}

/// Reads EPUB 3 Region-Based Navigation (`data-nav` item or `<nav epub:type="region-based">` in
/// `nav`) and maps panels onto the assembled chapters before `resolve_links` clears `block.ids`.
fn read_regions<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
    chapters: &[Chapter],
) -> Option<crate::Regions> {
    let candidates: Vec<String> = opf
        .items
        .iter()
        .filter(|item| item.has_property("data-nav"))
        .chain(opf.items.iter().filter(|item| item.has_property("nav")))
        .map(|item| item.path.clone())
        .collect();
    let mut raw = Vec::new();
    for path in candidates {
        let Ok(Some(text)) = book.read_text(&path) else {
            continue;
        };
        let from = path.clone();
        let found = crate::regions::parse_region_nav(&text, &|href| {
            let link = book.resolve(&from, href);
            (link.path, link.fragment)
        });
        if !found.is_empty() {
            raw = found;
            break;
        }
    }
    if raw.is_empty() {
        return None;
    }
    crate::regions::place(chapters, &raw)
}

/// Whether a book runs right to left only because it is written down the page (Japanese or
/// Chinese, `vertical-rl`): Luce sets its words across, left to right, so its pages turn that way
/// too (kusamakura turned right to left under lines read left to right). A book of pictures
/// (a manga) keeps the way its pages run.
fn set_across(opf: &Opf, chapters: &[Chapter]) -> bool {
    let vertical_script = opf.language.as_deref().is_some_and(|tag| {
        let primary = tag
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        matches!(primary.as_str(), "ja" | "zh" | "ko")
    });
    let words: usize = chapters
        .iter()
        .flat_map(|chapter| &chapter.blocks)
        .filter(|block| block.kind != BlockKind::Figure)
        .map(|block| crate::words::count(&block.text))
        .sum();
    vertical_script && words >= 200
}

/// The first heading when there is a sensible one, else "Chapter N".
fn fallback_title(blocks: &[Block], index: usize) -> String {
    blocks
        .iter()
        .take(3)
        .find(|b| b.kind == BlockKind::Heading && b.text.chars().count() <= 120)
        .map_or_else(|| format!("Chapter {}", index + 1), |b| b.text.clone())
}

fn find_cover<R: Read + Seek>(book: &mut Archive<R>, opf: &Opf) -> Result<Option<Vec<u8>>, Error> {
    let by_property = opf.items.iter().find(|i| i.has_property("cover-image"));
    let by_meta = opf.cover_meta.as_deref().and_then(|id| {
        opf.item(id).or_else(|| {
            let link = book.resolve(&opf.path, id);
            opf.items.iter().find(|item| item.path == link.path)
        })
    });
    for item in [by_property, by_meta].into_iter().flatten() {
        // One the book names as its cover may be a drawing: SVG with the painting inside it.
        if item.media_type.starts_with("image/")
            && let Some(bytes) = book.read(&item.path)?.filter(|b| !b.is_empty())
        {
            return Ok(Some(bytes));
        }
    }

    let guide = opf
        .guide
        .iter()
        .find(|(kind, _)| kind == "cover")
        .map(|(_, path)| path.as_str());
    let pages = guide
        .into_iter()
        .chain(opf.spine.first().map(|s| s.path.as_str()));
    for page in pages {
        if let Some(bytes) = cover_from_page(book, opf, page)? {
            return Ok(Some(bytes));
        }
    }

    let named = opf.items.iter().find(|i| {
        i.is_image()
            && (i.id.to_lowercase().contains("cover") || file_name(&i.path).contains("cover"))
    });
    match named {
        Some(item) => book.read(&item.path),
        None => Ok(None),
    }
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_lowercase()
}

/// Treats a page as a cover when it holds one image and hardly any text.
fn cover_from_page<R: Read + Seek>(
    book: &mut Archive<R>,
    opf: &Opf,
    page: &str,
) -> Result<Option<Vec<u8>>, Error> {
    if opf.items.iter().any(|i| i.path == page && i.is_image()) {
        return book.read(page);
    }
    let Some(text) = book.read_text(page)? else {
        return Ok(None);
    };
    let document = html::parse_document(&text);
    let root = html::body(&document);
    let words: usize = root.text().map(|t| t.split_whitespace().count()).sum();
    let images = page_images(root);
    let [image] = images.as_slice() else {
        return Ok(None);
    };
    if words > MIN_CHAPTER_WORDS {
        return Ok(None);
    }
    let path = book.resolve(page, image).path;
    book.read(&path)
}

fn page_images(root: ElementRef<'_>) -> Vec<String> {
    let Ok(selector) = Selector::parse("img, image") else {
        return Vec::new();
    };
    root.select(&selector)
        .filter_map(|el| {
            // SVG's xlink:href sits in a namespace, so a plain attr lookup misses it.
            el.value()
                .attrs()
                .find(|(name, _)| matches!(*name, "src" | "href"))
                .map(|(_, value)| value.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-cover";

    fn scratch(name: &str) -> crate::test_dir::TestFile {
        crate::test_dir::TestFile::new("epub", name)
    }

    fn write_epub(name: &str, files: &[(&str, &[u8])]) -> crate::test_dir::TestFile {
        let path = scratch(name);
        let file = File::create(&path).expect("create epub");
        let mut zip = zip::ZipWriter::new(file);
        for (entry, bytes) in files {
            zip.start_file(*entry, SimpleFileOptions::default())
                .expect("start");
            zip.write_all(bytes).expect("write");
        }
        zip.finish().expect("finish");
        path
    }

    fn parse_files(name: &str, files: &[(&str, &[u8])]) -> Result<Parsed, Error> {
        let path = write_epub(name, files);
        let result = parse(&path);
        std::fs::remove_file(path).ok();
        result
    }

    const CONTAINER: &[u8] = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    const OPF3: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Modern Book</dc:title>
    <dc:creator id="c1">Ann Author</dc:creator>
    <meta refines="#c1" property="role">aut</meta>
    <dc:creator id="c2">Ed Itor</dc:creator>
    <meta refines="#c2" property="role">edt</meta>
    <dc:creator id="c3">Bo Writer</dc:creator>
    <meta refines="#c3" property="role">aut</meta>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="img" href="images/front%20cover.png" media-type="image/png" properties="cover-image"/>
    <item id="coverpage" href="cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="title" href="title.xhtml" media-type="application/xhtml+xml"/>
    <item id="one" href="text/one%20a.xhtml" media-type="application/xhtml+xml"/>
    <item id="split" href="text/split.xhtml" media-type="application/xhtml+xml"/>
    <item id="notes" href="text/notes.xhtml" media-type="application/xhtml+xml"/>
    <item id="extra" href="text/extra.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="coverpage" linear="no"/>
    <itemref idref="title"/>
    <itemref idref="one"/>
    <itemref idref="split"/>
    <itemref idref="notes" linear="no"/>
    <itemref idref="extra" linear="no"/>
  </spine>
</package>"##;

    const NAV: &str = r#"<?xml version="1.0"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
<nav epub:type="landmarks"><ol><li><a href="title.xhtml">Start</a></li></ol></nav>
<nav epub:type="toc"><h1>Contents</h1><ol>
  <li><a href="cover.xhtml">Cover</a></li>
  <li><a href="text/one%20a.xhtml"><span>The</span> First</a></li>
  <li><span>Part Two</span><ol>
    <li><a href="text/split.xhtml#two">Second</a></li>
    <li><a href="text/split.xhtml#three">Third</a></li>
  </ol></li>
  <li><a href="text/notes.xhtml">Notes</a></li>
</ol></nav></body></html>"#;

    fn page(body: &str) -> Vec<u8> {
        format!("<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title/></head><body>{body}</body></html>")
            .into_bytes()
    }

    fn epub3_files(opf: &str) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("META-INF/container.xml", CONTAINER.to_vec()),
            ("OEBPS/content.opf", opf.as_bytes().to_vec()),
            ("OEBPS/nav.xhtml", NAV.as_bytes().to_vec()),
            ("OEBPS/images/front cover.png", PNG.to_vec()),
            (
                "OEBPS/cover.xhtml",
                page("<img src='images/front%20cover.png'/>"),
            ),
            (
                "OEBPS/title.xhtml",
                page("<h1>Modern Book</h1><p>by Ann</p>"),
            ),
            (
                "OEBPS/text/one a.xhtml",
                page("<h1>The First</h1><p>Alpha text.</p>"),
            ),
            (
                "OEBPS/text/split.xhtml",
                page(
                    "<p>Tail of the first.</p><h2 id='two'>Second</h2><p>Beta.</p>\
                     <div id='three'><h2>Third</h2><p>Gamma.</p></div>",
                ),
            ),
            ("OEBPS/text/notes.xhtml", page("<p>Note text.</p>")),
            ("OEBPS/text/extra.xhtml", page("<p>Hidden extra.</p>")),
        ]
    }

    fn borrowed<'a>(files: &'a [(&'a str, Vec<u8>)]) -> Vec<(&'a str, &'a [u8])> {
        files.iter().map(|(n, b)| (*n, b.as_slice())).collect()
    }

    fn titles(book: &Parsed) -> Vec<&str> {
        book.chapters.iter().map(|c| c.title.as_str()).collect()
    }

    fn text_of(chapter: &Chapter) -> Vec<&str> {
        chapter.blocks.iter().map(|b| b.text.as_str()).collect()
    }

    #[test]
    fn epub3_nav_splits_at_fragments_and_merges_front_matter() {
        let files = epub3_files(OPF3);
        let book = parse_files("nav.epub", &borrowed(&files)).expect("parse");
        assert_eq!(book.kind, Kind::Epub);
        assert_eq!(book.title, "Modern Book");
        assert_eq!(book.author.as_deref(), Some("Ann Author, Bo Writer"));
        assert_eq!(book.language.as_deref(), Some("en"));
        assert_eq!(book.cover.as_deref(), Some(PNG));
        assert_eq!(titles(&book), ["The First", "Second", "Third", "Notes"]);
        assert_eq!(
            text_of(&book.chapters[0]),
            ["The First", "Alpha text.", "Tail of the first."]
        );
        assert_eq!(text_of(&book.chapters[1]), ["Second", "Beta."]);
        assert_eq!(text_of(&book.chapters[2]), ["Third", "Gamma."]);
        assert!(book.chapters.iter().all(|c| !c.blocks.is_empty()));
        assert!(book.words() > 5);
    }

    const OPF2: &str = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" xmlns:opf="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Old Book</dc:title>
    <dc:creator opf:role="trl">Terry Translator</dc:creator>
    <dc:creator opf:role="aut">Old Author</dc:creator>
    <meta name="cover" content="cov"/>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="cov" href="c.jpg" media-type="image/jpeg"/>
    <item id="a" href="a.html" media-type="application/xhtml+xml"/>
    <item id="b" href="b.html" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx"><itemref idref="a"/><itemref idref="b"/></spine>
</package>"#;

    const NCX: &str = r#"<?xml version="1.0"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap>
  <navPoint id="1" playOrder="1"><navLabel><text>Opening</text></navLabel><content src="a.html"/></navPoint>
  <navPoint id="2" playOrder="2"><navLabel><text>Closing</text></navLabel><content src="b.html#end"/></navPoint>
</navMap></ncx>"#;

    #[test]
    fn epub2_ncx_and_meta_cover() {
        let a = page("<p>One.</p>");
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "ncx.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/c.jpg", PNG),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        assert_eq!(book.author.as_deref(), Some("Old Author"));
        assert_eq!(book.cover.as_deref(), Some(PNG));
        assert_eq!(titles(&book), ["Opening", "Closing"]);
        assert_eq!(text_of(&book.chapters[0]), ["One.", "Before."]);
    }

    /// A nav whose entries share files: what Contents gets, as (title, depth, part) per chapter.
    #[test]
    fn a_parent_sharing_its_childs_first_block_names_its_part() {
        let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Lamp and River</dc:title></metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
    <item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="a"/><itemref idref="b"/></spine>
</package>"#;
        let a = page(
            "<h1 id='top'>Chapter 1: The Bridge</h1><p>Bridge text.</p>\
             <h2 id='mid'>Later</h2><p>More bridge.</p>",
        );
        let b = page("<h1>Chapter 2: The River</h1><p>River text.</p>");
        let cases: [(&str, &[(&str, u8, Option<&str>)]); 5] = [
            // The child points at the parent's file: the QA book.
            (
                r#"<li><a href="a.xhtml">Chapter 1: The Bridge</a><ol>
                     <li><a href="a.xhtml">The Bridge, part one</a></li></ol></li>
                   <li><a href="b.xhtml">Chapter 2: The River</a></li>"#,
                &[
                    ("The Bridge, part one", 1, Some("Chapter 1: The Bridge")),
                    ("Chapter 2: The River", 0, None),
                ],
            ),
            // The child's anchor is the parent's first block.
            (
                r#"<li><a href="a.xhtml">Chapter 1: The Bridge</a><ol>
                     <li><a href="a.xhtml#top">The Bridge, part one</a></li></ol></li>
                   <li><a href="b.xhtml">Chapter 2: The River</a></li>"#,
                &[
                    ("The Bridge, part one", 1, Some("Chapter 1: The Bridge")),
                    ("Chapter 2: The River", 0, None),
                ],
            ),
            // The child starts further in: the parent keeps its own text and row.
            (
                r#"<li><a href="a.xhtml">Chapter 1: The Bridge</a><ol>
                     <li><a href="a.xhtml#mid">Later</a></li></ol></li>
                   <li><a href="b.xhtml">Chapter 2: The River</a></li>"#,
                &[
                    ("Chapter 1: The Bridge", 0, None),
                    ("Later", 1, None),
                    ("Chapter 2: The River", 0, None),
                ],
            ),
            // Two entries at one depth on one block: the later one wins, and is no part.
            (
                r#"<li><a href="a.xhtml">Lamp and River</a></li>
                   <li><a href="a.xhtml#top">Chapter 1: The Bridge</a></li>
                   <li><a href="b.xhtml">Chapter 2: The River</a></li>"#,
                &[
                    ("Chapter 1: The Bridge", 0, None),
                    ("Chapter 2: The River", 0, None),
                ],
            ),
            // An unlinked part above keeps its name; the parent's is the one let go.
            (
                r#"<li><span>Part One</span><ol>
                     <li><a href="a.xhtml">Chapter 1: The Bridge</a><ol>
                       <li><a href="a.xhtml">The Bridge, part one</a></li></ol></li>
                     <li><a href="b.xhtml">Chapter 2: The River</a></li></ol></li>"#,
                &[
                    ("The Bridge, part one", 2, Some("Part One")),
                    ("Chapter 2: The River", 1, None),
                ],
            ),
        ];
        for (list, want) in cases {
            let nav = format!(
                "<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\" \
                 xmlns:epub=\"http://www.idpf.org/2007/ops\"><body>\
                 <nav epub:type=\"toc\"><ol>{list}</ol></nav></body></html>"
            );
            let book = parse_files(
                "shared.epub",
                &[
                    ("META-INF/container.xml", CONTAINER),
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/nav.xhtml", nav.as_bytes()),
                    ("OEBPS/a.xhtml", &a),
                    ("OEBPS/b.xhtml", &b),
                ],
            )
            .expect("parse");
            let got: Vec<(&str, u8, Option<&str>)> = book
                .chapters
                .iter()
                .map(|c| (c.title.as_str(), c.depth, c.section.as_deref()))
                .collect();
            assert_eq!(got, want, "nav: {list}");
        }
    }

    #[test]
    fn depth_and_unlinked_parts_come_through_from_the_nav() {
        let files = epub3_files(OPF3);
        let book = parse_files("nav.epub", &borrowed(&files)).expect("parse");
        let depths: Vec<u8> = book.chapters.iter().map(|c| c.depth).collect();
        assert_eq!(depths, [0, 1, 1, 0]);
        assert_eq!(book.chapters[1].section.as_deref(), Some("Part Two"));
        assert_eq!(book.chapters[2].section, None);
    }

    #[test]
    fn no_toc_uses_headings_and_numbers() {
        let opf = OPF2.replace(
            "<item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>",
            "",
        );
        let long = "word ".repeat(40);
        let a = page(&format!("<h1>Named</h1><p>{long}</p>"));
        let b = page(&format!("<p>{long}</p>"));
        let book = parse_files(
            "notoc.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        assert_eq!(titles(&book), ["Named", "Chapter 2"]);
        assert!(book.cover.is_none());
    }

    #[test]
    fn pages_that_are_not_chapters_are_dropped() {
        let opf = OPF2.replace("<dc:title>Old Book", "<dc:title>Opening");
        let a = page("<h1>Opening</h1><p>by someone</p>");
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "titlepage.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        assert_eq!(titles(&book), ["Closing"]);

        let assembler = Assembler {
            book_title: "Book",
            has_toc: true,
            ..Assembler::default()
        };
        let short = vec![Block {
            kind: BlockKind::Paragraph,
            text: "a list".to_string(),
            ..Default::default()
        }];
        let long = vec![Block {
            kind: BlockKind::Paragraph,
            text: "word ".repeat(2000),
            ..Default::default()
        }];
        assert!(assembler.is_non_chapter("Table of Contents", &short));
        assert!(assembler.is_non_chapter("Cover", &short));
        assert!(assembler.is_non_chapter("THE FULL PROJECT GUTENBERG™ LICENSE", &long));
        assert!(!assembler.is_non_chapter("Cover", &long));
        assert!(!assembler.is_non_chapter("Copyright", &short));
    }

    #[test]
    fn unlisted_documents_follow_the_shape_of_the_toc() {
        let heading = Block {
            kind: BlockKind::Heading,
            text: "Section".to_string(),
            ..Default::default()
        };
        let body = Block {
            kind: BlockKind::Paragraph,
            text: "word ".repeat(300),
            ..Default::default()
        };
        let section = vec![heading, body];

        let mut full = Assembler {
            has_toc: true,
            ..Assembler::default()
        };
        full.add_listed("One", 0, section.clone());
        full.add_unlisted(section.clone());
        assert_eq!(full.chapters.len(), 1);
        assert_eq!(full.chapters[0].blocks.len(), 4);

        let mut sparse = Assembler {
            has_toc: true,
            sparse_toc: true,
            ..Assembler::default()
        };
        sparse.add_listed("One", 0, section.clone());
        sparse.add_unlisted(section);
        assert_eq!(sparse.chapters.len(), 2);
        assert_eq!(sparse.chapters[1].title, "Section");
    }

    #[test]
    fn short_books_are_not_lost_as_front_matter() {
        let mut only = Assembler {
            book_title: "Tiny",
            has_toc: true,
            ..Assembler::default()
        };
        only.add_unlisted(vec![Block {
            kind: BlockKind::Paragraph,
            text: "Short.".to_string(),
            ..Default::default()
        }]);
        let chapters = only.finish();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "Tiny");
    }

    #[test]
    fn a_drawn_cover_is_a_cover() {
        let opf = OPF2
            .replace("<meta name=\"cover\" content=\"cov\"/>", "")
            .replace("</manifest>", "<item id='d' href='d.svg' media-type='image/svg+xml' properties='cover-image'/></manifest>");
        let a = page("<p>One.</p>");
        let files: &[(&str, &[u8])] = &[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/toc.ncx", NCX.as_bytes()),
            ("OEBPS/c.jpg", PNG),
            ("OEBPS/d.svg", b"<svg/>"),
            ("OEBPS/a.html", &a),
            ("OEBPS/b.html", &a),
        ];
        let book = parse_files("drawn.epub", files).expect("parse");
        assert_eq!(book.cover.as_deref(), Some(b"<svg/>".as_slice()));
    }

    #[test]
    fn guide_and_first_page_covers() {
        let opf = OPF2
            .replace("<meta name=\"cover\" content=\"cov\"/>", "")
            .replace(
                "</spine>",
                "</spine><guide><reference type=\"cover\" href=\"p.html\"/></guide>",
            )
            .replace("id=\"cov\" href=\"c.jpg\"", "id=\"pic\" href=\"c.jpg\"")
            .replace(
                "<item id=\"a\"",
                "<item id=\"p\" href=\"p.html\" media-type=\"text/html\"/><item id=\"a\"",
            );
        let cover_page = page("<svg xmlns:xlink='x'><image xlink:href='c.jpg'/></svg>");
        let a = page("<p>One.</p>");
        let files: &[(&str, &[u8])] = &[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/toc.ncx", NCX.as_bytes()),
            ("OEBPS/c.jpg", PNG),
            ("OEBPS/p.html", &cover_page),
            ("OEBPS/a.html", &a),
            ("OEBPS/b.html", &a),
        ];
        assert_eq!(
            parse_files("guide.epub", files)
                .expect("parse")
                .cover
                .as_deref(),
            Some(PNG)
        );

        let spine_first = opf
            .replace(
                "<guide><reference type=\"cover\" href=\"p.html\"/></guide>",
                "",
            )
            .replace(
                "<spine toc=\"ncx\">",
                "<spine toc=\"ncx\"><itemref idref=\"p\"/>",
            );
        let mut files = files.to_vec();
        files[1].1 = spine_first.as_bytes();
        let book = parse_files("first.epub", &files).expect("parse");
        assert_eq!(book.cover.as_deref(), Some(PNG));
    }

    fn encryption(algorithm: &str) -> Vec<u8> {
        format!(
            r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"
                xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
              <enc:EncryptedData><enc:EncryptionMethod Algorithm="{algorithm}"/>
              <enc:CipherData><enc:CipherReference URI="OEBPS/x"/></enc:CipherData></enc:EncryptedData>
            </encryption>"#
        )
        .into_bytes()
    }

    #[test]
    fn drm_is_detected() {
        let encrypted = encryption("http://www.w3.org/2001/04/xmlenc#aes128-cbc");
        let mut files = epub3_files(OPF3);
        files.push(("META-INF/encryption.xml", encrypted));
        let result = parse_files("drm.epub", &borrowed(&files));
        assert!(matches!(result, Err(Error::Locked)));

        let mut files = epub3_files(OPF3);
        files.push(("META-INF/rights.xml", b"<rights/>".to_vec()));
        let result = parse_files("rights.epub", &borrowed(&files));
        assert!(matches!(result, Err(Error::Locked)));
    }

    #[test]
    fn font_obfuscation_is_not_drm() {
        for algorithm in FONT_OBFUSCATION {
            let mut files = epub3_files(OPF3);
            files.push(("META-INF/encryption.xml", encryption(algorithm)));
            parse_files("fonts.epub", &borrowed(&files)).expect("not drm");
        }
    }

    #[test]
    fn damaged_books_give_errors() {
        let path = scratch("junk.epub");
        std::fs::write(&path, b"this is not a zip").expect("write");
        assert!(matches!(parse(&path), Err(Error::Corrupt(_))));
        std::fs::remove_file(path).ok();

        let bad_opf: &[(&str, &[u8])] = &[
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", b"<package><oops"),
        ];
        assert!(matches!(
            parse_files("bad.epub", bad_opf),
            Err(Error::Corrupt(_))
        ));

        let no_opf: &[(&str, &[u8])] = &[("mimetype", b"application/epub+zip")];
        assert!(matches!(
            parse_files("none.epub", no_opf),
            Err(Error::Corrupt(_))
        ));
    }

    #[test]
    fn image_only_books_are_refused() {
        let opf = OPF2;
        let cover_only = page("<img src='c.jpg'/>");
        let result = parse_files(
            "images.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &cover_only),
                ("OEBPS/b.html", &cover_only),
            ],
        );
        assert!(matches!(result, Err(Error::Unsupported(_))));
    }

    /// A real PNG of this size, for figures that must decode.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbImage::new(width, height)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode");
        bytes
    }

    #[test]
    fn figures_keep_their_pictures_sizes_and_captions() {
        let a = page(
            "<p>Before the map.</p>\
             <figure><img src='img/map.png' alt='A  map of\n the bay'/>\
             <figcaption>The bay, 1880.</figcaption></figure>\
             <p><img src='img/map.png' width='100'/> again, half size.</p>\
             <img src='img/rule.png'/><img src='img/gone.png'/>",
        );
        // A picture that can't be shown, ahead of the anchor that cuts the next chapter.
        let b = page(
            "<p>Before.</p><p><img src='img/gone.png'/></p><h1 id='end'>Closing</h1><p>Two.</p>",
        );
        let map = png(200, 120);
        let rule = png(300, 2);
        let book = parse_files(
            "figures.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/img/map.png", &map),
                ("OEBPS/img/rule.png", &rule),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let blocks = &book.chapters[0].blocks;
        let kinds: Vec<BlockKind> = blocks.iter().map(|b| b.kind).collect();
        use BlockKind::*;
        // The last is b.html's "Before.", ahead of its anchor.
        assert_eq!(
            kinds,
            [Paragraph, Figure, Caption, Figure, Paragraph, Paragraph]
        );
        let first = blocks[1].picture.as_deref().expect("picture");
        assert_eq!(
            (
                first.file.as_str(),
                first.alt.as_str(),
                first.width,
                first.height
            ),
            ("p1.png", "A map of the bay", 200, 120)
        );
        assert_eq!(blocks[1].text, crate::FIGURE);
        // Shown twice, kept once; the markup's width keeps the picture's shape.
        let second = blocks[3].picture.as_deref().expect("picture");
        assert_eq!(
            (second.file.as_str(), second.width, second.height),
            ("p1.png", 100, 60)
        );
        // The 2-pixel rule is a spacer and the missing file is nothing: both go.
        assert_eq!(book.pictures.len(), 1);
        assert_eq!(book.pictures[0], ("p1.png".to_string(), map.clone()));
        // A figure counts as a word, so marks keep their places.
        assert_eq!(book.chapters[0].words(), 3 + 1 + 3 + 1 + 3 + 1);
        // The anchor after the dropped one still cuts Closing at its heading.
        assert_eq!(book.chapters[1].title, "Closing");
        let texts: Vec<&str> = book.chapters[1]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(texts, ["Closing", "Two."]);
    }

    #[test]
    fn an_inline_drawing_is_kept_as_its_own_svg() {
        let a = page(
            "<p>Before.</p><svg width='300pt' height='200' viewBox='0 0 300 200'>\
             <title>A sail</title><path d='M0 0L10 10'/><text x='1' y='9'>Sail</text></svg>\
             <svg width='4' height='4'><path d='M0 0'/><path d='M1 1'/><path d='M2 2'/></svg>",
        );
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "inline-svg.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let picture = book.chapters[0].blocks[1]
            .picture
            .as_deref()
            .expect("drawing");
        assert_eq!(
            (picture.file.as_str(), picture.alt.as_str()),
            ("p1.svg", "A sail")
        );
        assert_eq!((picture.width, picture.height), (300, 200));
        // The 4 by 4 one is a mark, not a drawing.
        assert_eq!(book.pictures.len(), 1);
        let svg = String::from_utf8(book.pictures[0].1.clone()).unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("<text"), "{svg}");
    }

    #[test]
    fn links_land_and_footnotes_wait_at_the_end() {
        let a = page(
            "<p>Hail<a epub:type='noteref' href='#n1'>1</a> and see \
             <a href='b.html#end'>the close</a> or <a href='https://example.com'>the web</a>.</p>\
             <aside epub:type='footnote' id='n1'><p>A hailstorm, 1880.</p></aside>\
             <p>After the note.</p>",
        );
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "links.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let opening = &book.chapters[0];
        let texts: Vec<&str> = opening.blocks.iter().map(|b| b.text.as_str()).collect();
        // The footnote leaves the text and waits after it (b.html's "Before." joins after that).
        assert_eq!(
            texts,
            [
                "Hail1 and see the close or the web.",
                "After the note.",
                "A hailstorm, 1880.",
                "Before."
            ]
        );
        let links = &opening.blocks[0].links;
        assert_eq!(links.len(), 2, "the web link goes: {links:?}");
        let text = &opening.blocks[0].text;
        let words = |link: &TextLink| &text[link.start as usize..link.end as usize];
        assert_eq!(words(&links[0]), "1");
        assert!(links[0].note);
        assert_eq!((links[0].chapter, links[0].block), (0, 2));
        assert_eq!(words(&links[1]), "the close");
        assert!(!links[1].note);
        assert_eq!((links[1].chapter, links[1].block), (1, 0));
        // Nothing of the parse is left over.
        assert!(
            book.chapters
                .iter()
                .flat_map(|c| &c.blocks)
                .all(|b| b.ids.is_empty())
        );
        assert!(links.iter().all(|link| link.href.is_empty()));
    }

    #[test]
    fn pages_run_right_to_left_by_the_spine_or_the_language() {
        let a = page("<p>One.</p>");
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let parse_with = |opf: &str| {
            parse_files(
                "direction.epub",
                &[
                    ("META-INF/container.xml", CONTAINER),
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/toc.ncx", NCX.as_bytes()),
                    ("OEBPS/a.html", &a),
                    ("OEBPS/b.html", &b),
                ],
            )
            .expect("parse")
        };
        assert!(!parse_with(OPF2).rtl);
        let manga = OPF2.replace(
            "<spine toc=\"ncx\">",
            "<spine toc=\"ncx\" page-progression-direction=\"rtl\">",
        );
        assert!(parse_with(&manga).rtl);
        let hebrew = OPF2.replace("<dc:title>", "<dc:language>he-IL</dc:language><dc:title>");
        assert!(parse_with(&hebrew).rtl);
        assert!(crate::rtl_language("ar") && !crate::rtl_language("ja-JP"));
    }

    #[test]
    fn a_japanese_book_written_down_the_page_turns_as_luce_sets_it_across() {
        let japanese = "吾輩は猫である。名前はまだ無い。".repeat(20);
        let a = page(&format!("<p>{japanese}</p>"));
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let opf = OPF2
            .replace("<dc:title>", "<dc:language>ja</dc:language><dc:title>")
            .replace(
                "<spine toc=\"ncx\">",
                "<spine toc=\"ncx\" page-progression-direction=\"rtl\">",
            );
        let book = parse_files(
            "vertical.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        assert!(!book.rtl, "set across, it turns left to right");
        assert_eq!(book.writing, crate::Writing::Across);
    }

    #[test]
    fn a_book_whose_own_stylesheet_sets_it_down_the_page_is_vertical_and_turns_right_to_left() {
        let japanese = "吾輩は猫である。名前はまだ無い。".repeat(20);
        let head = r#"<link rel="stylesheet" type="text/css" href="v.css"/><link rel="alternate stylesheet" type="text/css" href="h.css"/>"#;
        let with_sheet = |body: &str| {
            format!(
                "<?xml version='1.0' encoding='utf-8'?><html xmlns='http://www.w3.org/1999/xhtml'><head><title>t</title>{head}</head><body>{body}</body></html>"
            )
            .into_bytes()
        };
        let a = with_sheet(&format!("<p>{japanese}</p>"));
        let b = with_sheet("<p>二の章。</p><h1 id='end'>終</h1><p>終わり。</p>");
        let book = |spine: &str, vertical: &str| {
            let opf = OPF2
                .replace("<dc:title>", "<dc:language>ja</dc:language><dc:title>")
                .replace("<spine toc=\"ncx\">", spine);
            parse_files(
                "vertical-css.epub",
                &[
                    ("META-INF/container.xml", CONTAINER),
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/toc.ncx", NCX.as_bytes()),
                    ("OEBPS/a.html", &a),
                    ("OEBPS/b.html", &b),
                    ("OEBPS/v.css", vertical.as_bytes()),
                    (
                        "OEBPS/h.css",
                        "html { -epub-writing-mode: horizontal-tb; }".as_bytes(),
                    ),
                ],
            )
            .expect("parse")
        };
        let rtl_spine = "<spine toc=\"ncx\" page-progression-direction=\"rtl\">";
        let down = book(rtl_spine, "html { -epub-writing-mode: vertical-rl; }");
        assert_eq!(down.writing, crate::Writing::DownRtl);
        assert!(
            down.rtl,
            "the spine's rtl stands for a book set down the page"
        );
        // vertical-rl with no direction in the spine still turns right to left.
        let unsaid = book("<spine toc=\"ncx\">", "body { writing-mode: vertical-rl }");
        assert!(unsaid.writing.is_vertical() && unsaid.rtl);
        // Only the alternate sheet says vertical: across, set across, turning left to right.
        let across = book(rtl_spine, "p { color: black }");
        assert_eq!(across.writing, crate::Writing::Across);
        assert!(!across.rtl);
        // The words are the same either way: writing mode is beside the text, not in it.
        assert_eq!(
            down.chapters.iter().map(Chapter::words).sum::<usize>(),
            across.chapters.iter().map(Chapter::words).sum::<usize>()
        );
    }

    /// The types `text.json` was read with by main `52bd8dc`, the Luce before figures, copied as
    /// they were, with its rule for the tokens a chapter has.
    mod before_figures {
        use serde::Deserialize;

        #[derive(Debug, Deserialize)]
        pub struct Chapter {
            pub title: String,
            pub blocks: Vec<Block>,
            #[serde(default)]
            #[allow(dead_code)]
            pub depth: u8,
            #[serde(default)]
            #[allow(dead_code)]
            pub section: Option<String>,
        }

        #[derive(Debug, Deserialize)]
        pub struct Block {
            pub kind: BlockKind,
            pub text: String,
        }

        #[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
        pub enum BlockKind {
            Heading,
            Paragraph,
            Quote,
            Verse,
        }

        pub fn tokens(chapter: &Chapter) -> Vec<String> {
            let same = |text: &str| text.trim().eq_ignore_ascii_case(chapter.title.trim());
            let skip = usize::from(
                chapter.blocks.len() > 1
                    && chapter.blocks[0].kind == BlockKind::Heading
                    && same(&chapter.blocks[0].text),
            );
            chapter.blocks[skip..]
                .iter()
                .flat_map(|block| crate::words::split(&block.text))
                .map(str::to_owned)
                .collect()
        }
    }

    /// The made narrated book (`tests/fixtures/narrated`), with these bytes as its audio.
    pub(crate) fn narrated_files(audio: &[u8], smil: bool) -> Vec<(&'static str, Vec<u8>)> {
        let mut files = vec![
            ("META-INF/container.xml", CONTAINER.to_vec()),
            (
                "OEBPS/content.opf",
                include_bytes!("../tests/fixtures/narrated/content.opf").to_vec(),
            ),
            (
                "OEBPS/nav.xhtml",
                include_bytes!("../tests/fixtures/narrated/nav.xhtml").to_vec(),
            ),
            (
                "OEBPS/c1.xhtml",
                include_bytes!("../tests/fixtures/narrated/c1.xhtml").to_vec(),
            ),
            (
                "OEBPS/c2.xhtml",
                include_bytes!("../tests/fixtures/narrated/c2.xhtml").to_vec(),
            ),
            ("OEBPS/audio/told.wav", audio.to_vec()),
        ];
        if smil {
            files.push((
                "OEBPS/c1.smil",
                include_bytes!("../tests/fixtures/narrated/c1.smil").to_vec(),
            ));
        }
        files
    }

    #[test]
    fn a_books_narration_lands_on_its_tokens() {
        let files = narrated_files(b"RIFF", true);
        let book = parse_files("narrated.epub", &borrowed(&files)).expect("parse");
        let overlay = book.overlay.as_ref().expect("an overlay");
        assert_eq!(overlay.narrator.as_deref(), Some("Ann Reader"));
        assert_eq!(overlay.audio, ["OEBPS/audio/told.wav"]);
        let tokens = crate::layout::tokens_of(&book.chapters[0]);
        assert_eq!(tokens[..3], ["Call", "me", "Ishmael."]);
        let runs: Vec<(u32, u32, bool, u32, u32)> = overlay
            .clips
            .iter()
            .map(|c| (c.first, c.last, c.title, c.begin, c.end))
            .collect();
        assert_eq!(
            runs,
            [
                (0, 0, true, 0, 1000),
                (0, 0, false, 1000, 1400),
                (1, 1, false, 1400, 1700),
                (2, 2, false, 1700, 2400),
                // "Some years ago, never mind how long."
                (3, 9, false, 2400, 5000),
                // A paragraph's id: all its words.
                (10, 14, false, 5300, 8000),
            ]
        );
        assert_eq!(tokens[9], "long.");
        assert_eq!(tokens[14], "city.");
        assert_eq!(overlay.chapters(), [0]);
        assert!(overlay.fits(&book.chapters));
        assert!(!overlay.fits(&book.chapters[..1]));
        // The parse-time ids and spans are gone once the book is assembled.
        assert!(
            book.chapters
                .iter()
                .flat_map(|c| &c.blocks)
                .all(|b| b.ids.is_empty())
        );
    }

    #[test]
    fn narration_leaves_the_text_and_its_tokens_as_they_were() {
        let with = parse_files(
            "narrated-with.epub",
            &borrowed(&narrated_files(b"RIFF", true)),
        )
        .expect("parse");
        let without = parse_files(
            "narrated-without.epub",
            &borrowed(&narrated_files(b"RIFF", false)),
        )
        .expect("parse");
        assert!(with.overlay.is_some() && without.overlay.is_none());
        // text.json is the same bytes either way.
        let json = serde_json::to_vec(&with.chapters).unwrap();
        assert_eq!(json, serde_json::to_vec(&without.chapters).unwrap());
        let older: Vec<before_figures::Chapter> = serde_json::from_slice(&json).unwrap();
        for (old, new) in older.iter().zip(&with.chapters) {
            let new_tokens: Vec<String> = crate::layout::tokens_of(new)
                .into_iter()
                .map(str::to_owned)
                .collect();
            assert_eq!(before_figures::tokens(old), new_tokens);
        }
        assert!(!String::from_utf8_lossy(&json).contains("spans"));
    }

    #[test]
    fn an_id_running_over_several_blocks_says_up_to_the_next_clip() {
        let mut files = narrated_files(b"RIFF", true);
        let c1 = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title/></head><body>\
            <h1>Chapter 1. Loomings.</h1><div id='all'><p>One two.</p><p>Three four.</p></div>\
            <p><span id='last'>Five six.</span></p></body></html>";
        let smil = r#"<smil xmlns="http://www.w3.org/ns/SMIL" version="3.0"><body><seq>
            <par><text src="c1.xhtml#all"/><audio src="audio/told.wav" clipBegin="1" clipEnd="3"/></par>
            <par><text src="c1.xhtml#last"/><audio src="audio/told.wav" clipBegin="3"/></par>
            </seq></body></smil>"#;
        for (name, bytes) in &mut files {
            match *name {
                "OEBPS/c1.xhtml" => *bytes = c1.as_bytes().to_vec(),
                "OEBPS/c1.smil" => *bytes = smil.as_bytes().to_vec(),
                _ => {}
            }
        }
        let book = parse_files("narrated-run.epub", &borrowed(&files)).expect("parse");
        let clips = &book.overlay.expect("an overlay").clips;
        let runs: Vec<(u32, u32, u32, u32)> = clips
            .iter()
            .map(|c| (c.first, c.last, c.begin, c.end))
            .collect();
        assert_eq!(runs, [(0, 3, 1000, 3000), (4, 5, 3000, u32::MAX)]);
    }

    #[test]
    fn an_older_luce_reads_the_new_text_with_the_same_tokens() {
        let a = page(
            "<h1>Open</h1><h1>ing</h1><p>Before the map.</p>\
             <figure><img src='img/map.png' alt='The bay'/><figcaption>The bay, 1880.</figcaption></figure>\
             <p>Gulls<a epub:type='noteref' href='#n1'>1</a> and <a href='b.html#end'>the close</a>.</p>\
             <aside epub:type='footnote' id='n1'><p>Herring gulls.</p></aside>\
             <p>So <math><mfrac><mi>a</mi><mi>b</mi></mfrac></math> it is.</p>\
             <video><source src='sea-film.mp4'/><track src='cap/sea.vtt' srclang='en' label='English' default=''/>\
             <track src='cap/none.vtt' srclang='fr'/><track kind='chapters' src='cap/sea.vtt'/></video>\
             <p>The <ruby>gull<rp>(</rp><rt>kamome</rt><rp>)</rp></ruby> cried.</p>",
        );
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let map = png(200, 120);
        let book = parse_files(
            "older-luce.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/img/map.png", &map),
                ("OEBPS/sea-film.mp4", b"\0\0\0\x18ftypmp42"),
                (
                    "OEBPS/cap/sea.vtt",
                    b"WEBVTT\n\n00:01.000 --> 00:02.500\nThe sea.\n",
                ),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        // Everything new is here to be written.
        let blocks = || book.chapters.iter().flat_map(|c| &c.blocks);
        assert!(blocks().any(|b| b.kind == BlockKind::Figure));
        assert!(blocks().any(|b| b.kind == BlockKind::Caption));
        assert!(blocks().any(|b| !b.links.is_empty()));
        assert!(blocks().any(|b| !b.math.is_empty()), "the formula's shape");
        let film = blocks().find_map(|b| b.media.as_deref()).expect("the film");
        assert!(film.video && film.file.starts_with('m'));
        assert!(
            book.pictures.iter().any(|(name, _)| *name == film.file),
            "its file kept"
        );
        // Its captions: the one subtitles track found, read; the missing one and chapters gone.
        assert_eq!(film.tracks.len(), 1);
        let track = &film.tracks[0];
        assert_eq!(
            (track.label.as_str(), track.lang.as_str(), track.default),
            ("English", "en", true)
        );
        assert!(track.src.is_empty());
        assert_eq!(track.cues[0].text, "The sea.");
        assert_eq!((track.cues[0].start, track.cues[0].end), (1000, 2500));
        let glossed = blocks().find(|b| !b.ruby.is_empty()).expect("ruby");
        assert_eq!(
            glossed.text, "The gull cried.",
            "the base alone, as main read it"
        );
        // As import writes it (store::import::write_text).
        let json = serde_json::to_vec(&book.chapters).unwrap();
        let older: Vec<before_figures::Chapter> =
            serde_json::from_slice(&json).expect("an older Luce reads it");
        let newer: Vec<Chapter> = serde_json::from_slice(&json).unwrap();
        assert_eq!(
            newer, book.chapters,
            "and this one reads back what it wrote"
        );
        assert_eq!(older.len(), newer.len());
        for (old, new) in older.iter().zip(&newer) {
            let new_tokens: Vec<String> = crate::layout::tokens_of(new)
                .into_iter()
                .map(str::to_owned)
                .collect();
            assert_eq!(before_figures::tokens(old), new_tokens, "{}", new.title);
        }
        // The split heading became one saying the title, which both openers take.
        assert_eq!(newer[0].blocks[0].text, "Opening");
        assert_ne!(newer[0].blocks[1].kind, BlockKind::Heading);
    }

    #[test]
    fn an_older_luce_reads_a_book_with_tables_with_the_same_tokens() {
        let a = page(
            "<h1>Open</h1><p>Before the table.</p>\
             <table><caption>High water</caption><thead><tr><th>Day</th><th>Morning</th></tr></thead>\
             <tbody><tr><td>Monday</td><td>6:12</td></tr>\
             <tr><td>Tuesday</td><td><p>6:58</p><p>(spring)</p></td></tr></tbody></table>\
             <p>After.</p>",
        );
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "older-luce-tables.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let blocks = || book.chapters.iter().flat_map(|c| &c.blocks);
        assert_eq!(blocks().filter(|b| b.kind == BlockKind::Table).count(), 3);
        let json = serde_json::to_vec(&book.chapters).unwrap();
        // Rows are written as the paragraphs they always were, with their part beside them.
        let text = String::from_utf8_lossy(&json);
        assert!(
            !text.contains("\"Table\""),
            "no kind an older Luce doesn't know"
        );
        let older: Vec<before_figures::Chapter> =
            serde_json::from_slice(&json).expect("an older Luce reads it");
        let newer: Vec<Chapter> = serde_json::from_slice(&json).unwrap();
        assert_eq!(
            newer, book.chapters,
            "and this one reads back what it wrote"
        );
        for (old, new) in older.iter().zip(&newer) {
            let new_tokens: Vec<String> = crate::layout::tokens_of(new)
                .into_iter()
                .map(str::to_owned)
                .collect();
            assert_eq!(before_figures::tokens(old), new_tokens, "{}", new.title);
        }
    }

    #[test]
    fn a_picture_in_the_spine_is_a_page() {
        let opf = OPF2.replace(
            r#"<item id="a" href="a.html" media-type="application/xhtml+xml"/>"#,
            r#"<item id="a" href="a.png" media-type="image/png"/>"#,
        );
        let ncx = NCX.replace("a.html", "a.png");
        let sheet = png(60, 90);
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "spine-picture.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", ncx.as_bytes()),
                ("OEBPS/a.png", &sheet),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        assert_eq!(book.chapters[0].title, "Opening");
        let picture = book.chapters[0].blocks[0]
            .picture
            .as_deref()
            .expect("picture");
        assert_eq!((picture.width, picture.height), (60, 90));
        assert_eq!(book.pictures.len(), 1);
    }

    #[test]
    fn a_fixed_pages_viewport_is_its_size() {
        let doc = html::parse_document(
            "<html><head><meta name='Viewport' content='width=1474, height=2324px'/></head><body></body></html>",
        );
        assert_eq!(viewport(&doc), Some((1474, 2324)));
        let partial = html::parse_document(
            "<html><head><meta name='viewport' content='width=device-width'/></head></html>",
        );
        assert_eq!(viewport(&partial), None);
        let mut blocks = vec![Block::figure(Picture {
            file: "p.jpg".into(),
            alt: String::new(),
            width: 600,
            height: 800,
            page: Some(crate::PageSide::Right),
        })];
        sized_by_viewport(&mut blocks, (1474, 2324));
        let picture = blocks[0].picture.as_deref().unwrap();
        assert_eq!((picture.width, picture.height), (1474, 2324));
    }

    #[test]
    fn a_fixed_layouts_pages_know_their_sides() {
        let opf = OPF2
            .replace(
                r#"<item id="a" href="a.html" media-type="application/xhtml+xml"/>"#,
                r#"<item id="a" href="a.png" media-type="image/png"/>"#,
            )
            .replace(
                "</metadata>",
                r#"<meta property="rendition:layout">pre-paginated</meta></metadata>"#,
            )
            .replace(
                r#"<itemref idref="a"/>"#,
                r#"<itemref idref="a" properties="page-spread-right"/>"#,
            );
        let ncx = NCX.replace("a.html", "a.png");
        let sheet = png(60, 90);
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "fixed.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", ncx.as_bytes()),
                ("OEBPS/a.png", &sheet),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let picture = book.chapters[0].blocks[0]
            .picture
            .as_deref()
            .expect("picture");
        assert_eq!(picture.page, Some(crate::PageSide::Right));
        // A page that opens with words stays flowing text.
        assert!(
            book.chapters
                .iter()
                .flat_map(|c| &c.blocks)
                .filter(|b| b.picture.is_none())
                .count()
                > 0
        );
    }

    #[test]
    fn base64_is_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn an_svg_page_keeps_the_picture_it_links() {
        let opf = OPF2.replace(
            r#"<item id="a" href="a.html" media-type="application/xhtml+xml"/>"#,
            r#"<item id="a" href="pages/a.svg" media-type="image/svg+xml"/>"#,
        );
        let ncx = NCX.replace("a.html", "pages/a.svg");
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="60" height="90"><image width="60" height="90" xlink:href="../img/p.png"/></svg>"#;
        let picture = png(60, 90);
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Two.</p>");
        let book = parse_files(
            "svg-page.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/toc.ncx", ncx.as_bytes()),
                ("OEBPS/pages/a.svg", svg),
                ("OEBPS/img/p.png", &picture),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse");
        let (_, kept) = book
            .pictures
            .iter()
            .find(|(name, _)| name.ends_with(".svg"))
            .expect("the page");
        let kept = String::from_utf8_lossy(kept);
        assert!(
            kept.contains(r#"xlink:href="data:image/png;base64,"#),
            "{kept}"
        );
    }

    #[test]
    fn paths_resolve_like_urls() {
        assert_eq!(join("OEBPS/text", "../images/a.png"), "OEBPS/images/a.png");
        assert_eq!(join("OEBPS", "/root.html"), "root.html");
        assert_eq!(join("", "./a/b.html"), "a/b.html");
        assert!(is_external("https://example.com/x"));
        assert!(!is_external("a.html#b:c"));
    }

    #[test]
    fn epub3_pagelist_and_cfi_and_ncx_pagelist_land_on_tokens() {
        let opf3 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="u">urn:uuid:pagelist-test</dc:identifier>
    <dc:title>Page List Book</dc:title>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref id="sp1" idref="c1"/></spine>
</package>"#;
        let nav = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="toc"><ol><li><a href="c1.xhtml">Chapter One</a></li></ol></nav>
  <nav epub:type="page-list"><ol>
    <li><a href="c1.xhtml#p10">10</a></li>
    <li><a href="c1.xhtml#p11">11</a></li>
    <li><a href="package.opf#epubcfi(/6/2[sp1]!/4/2[para2]/1:6[alpha ,beta])">12</a></li>
  </ol></nav>
</body></html>"#;
        let c1 = page(
            "<h1>Chapter One</h1>\
             <p><span epub:type='pagebreak' id='p10'>10</span>First two words \
             <span epub:type='pagebreak' id='p11'>11</span>third fourth.</p>\
             <p id='para2'>alpha beta gamma.</p>",
        );
        let book = parse_files(
            "pagelist3.epub",
            &[
                ("META-INF/container.xml", br#"<?xml version="1.0"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles><rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#),
                ("OEBPS/package.opf", opf3.as_bytes()),
                ("OEBPS/nav.xhtml", nav.as_bytes()),
                ("OEBPS/c1.xhtml", &c1),
            ],
        )
        .expect("parse");
        let list = book.pagelist.expect("page-list");
        assert!(list.fits(&book.chapters));
        assert_eq!(list.pages.len(), 3);
        assert_eq!(
            (list.pages[0].label.as_str(), list.pages[0].token),
            ("10", 0)
        );
        // Mid-paragraph pagebreak lands right on "third" (token 3: First=0, two=1, words=2, third=3).
        assert_eq!(
            (list.pages[1].label.as_str(), list.pages[1].token),
            ("11", 3)
        );
        // CFI text assertion [alpha ,beta] lands right on "beta" (token 6: alpha=5, beta=6).
        assert_eq!(
            (list.pages[2].label.as_str(), list.pages[2].token),
            ("12", 6)
        );

        // EPUB 2 NCX <pageList>.
        let ncx_with_pages = NCX.replace(
            "</ncx>",
            r#"<pageList><pageTarget id="pt1" type="normal" value="iv"><navLabel><text>iv</text></navLabel><content src="a.html"/></pageTarget><pageTarget id="pt2" type="normal" value="5"><navLabel><text>5</text></navLabel><content src="b.html#end"/></pageTarget></pageList></ncx>"#,
        );
        let a = page("<h1>Opening</h1><p>One two three.</p>");
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>Four five.</p>");
        let epub2 = parse_files(
            "pagelist2.epub",
            &[
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", ncx_with_pages.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
            ],
        )
        .expect("parse epub2");
        let list2 = epub2.pagelist.expect("ncx pageList");
        assert_eq!(list2.pages.len(), 2);
        assert_eq!(
            (list2.pages[0].label.as_str(), list2.pages[0].chapter),
            ("iv", 0)
        );
        assert_eq!(
            (list2.pages[1].label.as_str(), list2.pages[1].chapter),
            ("5", 1)
        );
    }

    #[test]
    fn multiple_renditions_keep_primary_and_parse_extras() {
        let container = br#"<?xml version="1.0"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
    <rootfile xmlns:rendition="http://www.idpf.org/2013/rendition"
      full-path="OEBPS/alt.opf"
      media-type="application/oebps-package+xml"
      rendition:label="Braille edition"
      rendition:accessMode="tactile"
      rendition:layout="reflowable"
      rendition:language="en"
      rendition:media="(min-width: 600px)"/>
  </rootfiles>
</container>"#;
        let alt_opf = OPF2
            .replace("a.html", "alt.html")
            .replace("toc.ncx", "alt.ncx")
            .replace(r#"<itemref idref="b"/>"#, "");
        let alt_ncx = NCX.replace("a.html", "alt.html");
        let a = page("<h1>Opening</h1><p>Primary text words here.</p>");
        let b = page("<p>Before.</p><h1 id='end'>Closing</h1><p>More primary words.</p>");
        let alt = page("<h1>Opening</h1><p>Alternate rendition text.</p>");
        let book = parse_files(
            "multi.epub",
            &[
                ("META-INF/container.xml", container),
                ("OEBPS/content.opf", OPF2.as_bytes()),
                ("OEBPS/toc.ncx", NCX.as_bytes()),
                ("OEBPS/alt.opf", alt_opf.as_bytes()),
                ("OEBPS/alt.ncx", alt_ncx.as_bytes()),
                ("OEBPS/a.html", &a),
                ("OEBPS/b.html", &b),
                ("OEBPS/alt.html", &alt),
            ],
        )
        .expect("parse multi");
        assert!(
            book.chapters[0]
                .blocks
                .iter()
                .any(|b| b.text.contains("Primary text"))
        );
        let rends = book.renditions.expect("renditions");
        assert_eq!(rends.entries.len(), 2);
        assert_eq!(rends.entries[0].full_path, "OEBPS/content.opf");
        assert_eq!(rends.entries[0].display_label(), "Default");
        assert_eq!(rends.entries[1].full_path, "OEBPS/alt.opf");
        assert_eq!(rends.entries[1].label.as_deref(), Some("Braille edition"));
        assert_eq!(rends.entries[1].access_mode.as_deref(), Some("tactile"));
        assert_eq!(rends.entries[1].layout.as_deref(), Some("reflowable"));
        assert_eq!(rends.entries[1].language.as_deref(), Some("en"));
        assert_eq!(
            rends.entries[1].media.as_deref(),
            Some("(min-width: 600px)")
        );
        assert_eq!(rends.extras.len(), 1);
        assert!(
            rends.extras[0].chapters[0]
                .blocks
                .iter()
                .any(|b| b.text.contains("Alternate rendition text"))
        );
    }
}
