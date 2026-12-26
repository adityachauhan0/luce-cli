//! Kindle books: Mobipocket (`.mobi`, `.azw`, `.prc`), KF8 (`.azw3`, and the KF8 half of a
//! combined file), KFX (`.kfx`, and KFX-ZIP), and PalmDoc (`.pdb`, `.prc` of plain text).
//!
//! Each is laid out as an EPUB in memory (`pack.rs`) and read by the EPUB pipeline, so figures,
//! links and notes, tables, ruby, formulas, the book's own face and Contents with depth work the
//! same. A book locked to a Kindle (DRM) is refused, never opened: Luce holds no keys.
//!
//! Written from the formats as publicly described. No code from GPL tools (Calibre, KindleUnpack,
//! KFX Input) is used.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use crate::{Error, Kind, Parsed};

mod indx;
pub(crate) mod ion;
mod kf8;
mod kfx;
mod markup;
mod mobi6;
pub(crate) mod pack;
mod pdb;

use indx::{Entry, Index};
use pdb::{Header, NONE, Pdb};

/// The largest Kindle file read whole.
const MAX_BYTES: u64 = 1024 * 1024 * 1024;

pub(crate) fn corrupt(reason: &str) -> Error {
    Error::Corrupt(reason.to_string())
}

pub(crate) fn parse(path: &Path) -> Result<Parsed, Error> {
    if fs::metadata(path)?.len() > MAX_BYTES {
        return Err(Error::Unsupported(
            "this Kindle book is far too large".to_string(),
        ));
    }
    let bytes = fs::read(path)?;
    let stem = crate::clean_stem(path);
    let (kind, book) = read(&bytes)?;
    let epub = book.to_epub();
    let mut parsed = crate::epub::parse_reader(Cursor::new(epub), stem)?;
    parsed.kind = kind;
    parsed.overlay = None;
    Ok(parsed)
}

/// Which Kindle format a file is, from its bytes, and the book in it.
pub(crate) fn read(bytes: &[u8]) -> Result<(Kind, pack::Book), Error> {
    if bytes.starts_with(b"\xEA\x44\x52\x4D\x49\x4F\x4E\xEE") || bytes.starts_with(b"DRMION") {
        return Err(Error::Locked);
    }
    if bytes.starts_with(b"CONT") || bytes.starts_with(b"PK\x03\x04") {
        return Ok((Kind::Kfx, kfx::book(bytes)?));
    }
    if bytes.starts_with(b"TPZ") {
        return Err(Error::Unsupported(
            "this is a Topaz Kindle book, which luce can't read".to_string(),
        ));
    }
    let pdb = Pdb::read(bytes)?;
    match &pdb.kind {
        b"BOOKMOBI" => mobi(&pdb),
        b"TEXtREAd" => palmdoc(&pdb),
        _ => Err(Error::Unsupported(
            "this Palm file isn't a book luce can read".to_string(),
        )),
    }
}

fn mobi(pdb: &Pdb<'_>) -> Result<(Kind, pack::Book), Error> {
    let header = Header::read(pdb.record(0))?;
    if header.locked() {
        return Err(Error::Locked);
    }
    // A combined file: its KF8 half after the boundary, which is the better reading.
    let kf8 = if header.version >= 8 {
        Some((0, header.clone()))
    } else {
        header
            .number(121)
            .filter(|&at| at != NONE && at > 0 && (at as usize) < pdb.len())
            .map(|at| at as usize)
            .and_then(|at| {
                let inner = Header::read(pdb.record(at)).ok()?;
                (inner.mobi && inner.version >= 8).then_some((at, inner))
            })
    };
    let mut book = match &kf8 {
        Some((base, inner)) => {
            if inner.locked() {
                return Err(Error::Locked);
            }
            kf8::book(pdb, *base, inner)?
        }
        None => {
            let raw = pdb::text(pdb, &header, 1)?;
            mobi6::book(pdb, &header, &raw, resource_base(pdb, 0, &header))
        }
    };
    describe(&mut book, pdb, &header, kf8.as_ref().map(|(base, _)| *base));
    let kind = if kf8.is_some() {
        Kind::Azw3
    } else {
        Kind::Mobi
    };
    Ok((kind, book))
}

/// A PalmDoc: plain text, compressed, in Windows-1252. Its paragraphs and chapters are found as a
/// text file's are, each chapter then a document of its own.
fn palmdoc(pdb: &Pdb<'_>) -> Result<(Kind, pack::Book), Error> {
    let header = Header::read(pdb.record(0))?;
    if header.encryption != 0 {
        return Err(Error::Locked);
    }
    let raw = pdb::text(pdb, &header, 1)?;
    let name = if pdb.name.is_empty() {
        "Untitled"
    } else {
        pdb.name.as_str()
    };
    let text = crate::plain::parse_text(&crate::plain::decode(&raw)?, name.to_string())?;
    let mut book = pack::Book {
        title: Some(text.title.clone()),
        authors: text.author.into_iter().collect(),
        ..pack::Book::default()
    };
    for (n, chapter) in text.chapters.iter().enumerate() {
        let mut body = String::new();
        for block in &chapter.blocks {
            let tag = if block.kind == crate::BlockKind::Heading {
                "h2"
            } else {
                "p"
            };
            body.push_str(&format!("<{tag}>{}</{tag}>\n", pack::escape(&block.text)));
        }
        let file = format!("part{n:04}.xhtml");
        book.toc.push(pack::Point {
            title: chapter.title.clone(),
            href: file.clone(),
            depth: 0,
        });
        book.documents
            .push((file, pack::page(&text.title, &[], &body)));
    }
    Ok((Kind::Mobi, book))
}

/// Title, authors, language, cover, direction, from the EXTH (the KF8 half's own first).
fn describe(book: &mut pack::Book, pdb: &Pdb<'_>, header: &Header, kf8: Option<usize>) {
    let inner = kf8.and_then(|base| Header::read(pdb.record(base)).ok());
    let headers: Vec<&Header> = inner.iter().chain(std::iter::once(header)).collect();
    let first = |kind: u32| headers.iter().find_map(|h| h.text(kind));
    book.title = Some(title(pdb, headers[0]));
    book.authors = headers
        .iter()
        .map(|h| h.texts(100))
        .find(|a| !a.is_empty())
        .unwrap_or_default();
    book.language = first(524);
    book.identifier = first(113).or_else(|| first(112)).or_else(|| first(104));
    book.rtl = first(527).is_some_and(|d| d.eq_ignore_ascii_case("rtl"));
    book.fixed = first(122).is_some_and(|f| f.eq_ignore_ascii_case("true"));
    // The cover: EXTH 201, counted from the first resource.
    for (h, base) in headers
        .iter()
        .zip(kf8.into_iter().chain(std::iter::once(0)))
    {
        let Some(offset) = h.number(201).filter(|&o| o != NONE) else {
            continue;
        };
        let record = pdb.record(resource_base(pdb, base, h) + offset as usize);
        if let Some((_, extension)) = pack::image_type(record) {
            let name = format!("cover.{extension}");
            book.files.push((name.clone(), record.to_vec()));
            book.cover = Some(name);
            break;
        }
    }
}

/// The book's title: EXTH 503, else the header's full name, else the database's.
fn title(pdb: &Pdb<'_>, header: &Header) -> String {
    header
        .text(503)
        .or_else(|| header.full_name.clone())
        .unwrap_or_else(|| pdb.name.clone())
}

/// The record where resources (pictures, fonts) start for a header at `base`. A combined file's
/// KF8 half may count from its own start or the file's; the one that lands on a resource wins.
fn resource_base(pdb: &Pdb<'_>, base: usize, header: &Header) -> usize {
    if header.first_resource == NONE {
        return pdb.len();
    }
    let first = header.first_resource as usize;
    let candidates = [base + first, first];
    candidates
        .into_iter()
        .find(|&at| looks_like_resource(pdb.record(at)))
        .unwrap_or(base + first)
}

fn looks_like_resource(record: &[u8]) -> bool {
    pack::image_type(record).is_some()
        || [
            b"FONT", b"RESC", b"FLIS", b"FCIS", b"FDST", b"DATP", b"SRCS", b"CMET", b"PAGE",
            b"CRES", b"kind", b"BOUN", b"CONT", b"AUDI", b"VIDE",
        ]
        .iter()
        .any(|magic| record.starts_with(*magic))
}

/// A KF8 font record (`FONT`): unmasked (the first 1040 bytes XORed with its key) and inflated.
fn font(record: &[u8]) -> Option<Vec<u8>> {
    if !record.starts_with(b"FONT") || record.len() < 24 {
        return None;
    }
    let flags = pdb::be32(record, 8);
    let data_at = pdb::be32(record, 12) as usize;
    let key_len = pdb::be32(record, 16) as usize;
    let key_at = pdb::be32(record, 20) as usize;
    let mut data = record.get(data_at..)?.to_vec();
    if flags & 2 != 0 {
        let key = record.get(key_at..key_at + key_len)?;
        if key.is_empty() {
            return None;
        }
        for (n, byte) in data.iter_mut().take(1040).enumerate() {
            *byte ^= key[n % key.len()];
        }
    }
    if flags & 1 != 0 {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(&data[..])
            .take(64 * 1024 * 1024)
            .read_to_end(&mut out)
            .ok()?;
        data = out;
    }
    let sfnt =
        data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"OTTO") || data.starts_with(b"true");
    sfnt.then_some(data)
}

/// An index entry's label (a `CNCX` string), in the index's encoding.
fn label(index: &Index, header: &Header, offset: u32) -> String {
    let Some(bytes) = index.string(offset) else {
        return String::new();
    };
    let text = if index.encoding == 65001 || header.utf8() {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        encoding_rs::WINDOWS_1252
            .decode_without_bom_handling(bytes)
            .0
            .into_owned()
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A table of contents' entries in reading order, each with its depth: the tree its parent and
/// child tags make, else the order given with each entry's own level.
fn toc_order(index: &Index) -> Vec<(&Entry, u8)> {
    let entries = &index.entries;
    let has_tree = entries
        .iter()
        .any(|e| e.tags.contains_key(&22) || e.tags.contains_key(&21));
    if !has_tree {
        let mut flat: Vec<(&Entry, u8)> = entries
            .iter()
            .map(|e| (e, e.tag(4, 0).unwrap_or(0).min(8) as u8))
            .collect();
        flat.sort_by_key(|(e, _)| e.tag(1, 0).or(e.tag(6, 0)).unwrap_or(0));
        return flat;
    }
    let mut out = Vec::new();
    let mut seen = vec![false; entries.len()];
    fn walk<'a>(
        entries: &'a [Entry],
        at: usize,
        depth: u8,
        seen: &mut Vec<bool>,
        out: &mut Vec<(&'a Entry, u8)>,
    ) {
        if at >= entries.len() || seen[at] || depth > 16 {
            return;
        }
        seen[at] = true;
        out.push((&entries[at], depth));
        let entry = &entries[at];
        if let (Some(first), Some(last)) = (entry.tag(22, 0), entry.tag(23, 0)) {
            for child in first as usize..=(last as usize).min(entries.len().saturating_sub(1)) {
                walk(entries, child, depth + 1, seen, out);
            }
        }
    }
    for (n, entry) in entries.iter().enumerate() {
        if !entry.tags.contains_key(&21) {
            walk(entries, n, 0, &mut seen, &mut out);
        }
    }
    // Entries the tree never reached, in their own order.
    for (n, entry) in entries.iter().enumerate() {
        if !seen[n] {
            out.push((entry, entry.tag(4, 0).unwrap_or(0).min(8) as u8));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::{BlockKind, layout};

    pub(crate) fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/kindle")
            .join(name)
    }

    fn tokens(parsed: &Parsed) -> Vec<String> {
        parsed
            .chapters
            .iter()
            .flat_map(|c| {
                layout::tokens_of(c)
                    .into_iter()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// A Palm database of these records.
    pub(crate) fn pdb(kind: &[u8; 8], records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0u8; 78];
        out[..4].copy_from_slice(b"Test");
        out[60..68].copy_from_slice(kind);
        out[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
        let mut at = 78 + 8 * records.len() + 2;
        for (n, record) in records.iter().enumerate() {
            out.extend_from_slice(&(at as u32).to_be_bytes());
            out.extend_from_slice(&[0, 0, 0, n as u8]);
            at += record.len();
        }
        out.extend_from_slice(&[0, 0]);
        for record in records {
            out.extend_from_slice(record);
        }
        out
    }

    fn records(bytes: &[u8]) -> Vec<Vec<u8>> {
        let pdb = Pdb::read(bytes).unwrap();
        (0..pdb.len()).map(|n| pdb.record(n).to_vec()).collect()
    }

    /// Record 0 of a MOBI 6 book: PalmDoc header, a MOBI header of 232 bytes, EXTH, full name.
    fn record0(
        compression: u16,
        text_len: usize,
        text_records: u16,
        encryption: u16,
        huff: Option<(u32, u32)>,
    ) -> Vec<u8> {
        let mut r = vec![0u8; 16 + 232];
        r[0..2].copy_from_slice(&compression.to_be_bytes());
        r[4..8].copy_from_slice(&(text_len as u32).to_be_bytes());
        r[8..10].copy_from_slice(&text_records.to_be_bytes());
        r[10..12].copy_from_slice(&4096u16.to_be_bytes());
        r[12..14].copy_from_slice(&encryption.to_be_bytes());
        r[16..20].copy_from_slice(b"MOBI");
        r[20..24].copy_from_slice(&232u32.to_be_bytes());
        r[24..28].copy_from_slice(&2u32.to_be_bytes());
        r[28..32].copy_from_slice(&65001u32.to_be_bytes());
        r[36..40].copy_from_slice(&6u32.to_be_bytes());
        for at in [108, 168, 244] {
            r[at..at + 4].copy_from_slice(&NONE.to_be_bytes());
        }
        if let Some((record, count)) = huff {
            r[112..116].copy_from_slice(&record.to_be_bytes());
            r[116..120].copy_from_slice(&count.to_be_bytes());
        }
        r[128..132].copy_from_slice(&0x40u32.to_be_bytes());
        let title = "A Made Book".as_bytes();
        let mut exth = b"EXTH".to_vec();
        let entries: Vec<(u32, &[u8])> = vec![(100, b"Ada Writer"), (524, b"en")];
        let size: usize = 12 + entries.iter().map(|(_, v)| 8 + v.len()).sum::<usize>();
        exth.extend_from_slice(&(size as u32).to_be_bytes());
        exth.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (kind, value) in entries {
            exth.extend_from_slice(&kind.to_be_bytes());
            exth.extend_from_slice(&((8 + value.len()) as u32).to_be_bytes());
            exth.extend_from_slice(value);
        }
        r.extend_from_slice(&exth);
        let name_at = r.len() as u32;
        r.extend_from_slice(title);
        r.extend_from_slice(&[0, 0]);
        r[84..88].copy_from_slice(&name_at.to_be_bytes());
        r[88..92].copy_from_slice(&(title.len() as u32).to_be_bytes());
        r
    }

    const MADE: &str = "<html><head><guide></guide></head><body><h1>One</h1><p>The first chapter has words, and a <a filepos=TWO>link onward</a>.</p><mbp:pagebreak/><h1>Two</h1><p>The second chapter.</p></body></html>";

    fn made_html() -> Vec<u8> {
        let at = MADE.find("<h1>Two").unwrap();
        // Same length as "TWO" padded: filepos values are written with leading zeros.
        let width = 10;
        let text = MADE.replace("TWO", &format!("{:0width$}", 0));
        let at = at + (width - 3);
        text.replace(&format!("{:0width$}", 0), &format!("{at:0width$}"))
            .into_bytes()
    }

    fn read_bytes(bytes: &[u8]) -> Result<(Kind, Parsed), Error> {
        let (kind, book) = read(bytes)?;
        let parsed = crate::epub::parse_reader(Cursor::new(book.to_epub()), "stem".to_string())?;
        Ok((kind, parsed))
    }

    #[test]
    fn a_kf8_book_reads_with_its_title_author_and_text() {
        let book = crate::parse(&fixture("yellow-wallpaper.azw3")).unwrap();
        assert_eq!(book.kind, Kind::Azw3);
        assert_eq!(book.title, "The Yellow Wallpaper");
        assert_eq!(book.author.as_deref(), Some("Charlotte Perkins Gilman"));
        assert_eq!(book.language.as_deref(), Some("en"));
        assert!(book.cover.is_some(), "the cover from EXTH 201");
        assert_eq!(
            book.chapters.len(),
            1,
            "{:?}",
            book.chapters.iter().map(|c| &c.title).collect::<Vec<_>>()
        );
        assert_eq!(book.chapters[0].title, "The Yellow Wallpaper");
        assert!(book.words() > 6000);
        let text: String = book.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("It is very seldom that mere ordinary people like John and myself secure ancestral halls"));
        assert!(!text.contains("kindle:"), "no kindle: reference is left");
    }

    #[test]
    fn mobi_and_azw3_of_one_book_read_to_the_same_tokens() {
        for name in ["yellow-wallpaper", "alice-rackham"] {
            let azw3 = crate::parse(&fixture(&format!("{name}.azw3"))).unwrap();
            let mobi = crate::parse(&fixture(&format!("{name}.mobi"))).unwrap();
            assert_eq!(mobi.kind, Kind::Mobi);
            let (a, m) = (tokens(&azw3), tokens(&mobi));
            // Calibre's MOBI 6 writes small capitals as capitals and keeps two more pictures:
            // the words are otherwise the same.
            let fold = |t: &[String]| {
                t.iter()
                    .filter(|t| *t != "\u{FFFC}")
                    .map(|t| t.to_lowercase())
                    .collect::<Vec<_>>()
            };
            let (a, m) = (fold(&a), fold(&m));
            if name == "yellow-wallpaper" {
                assert_eq!(a, m, "{name}");
            } else {
                // Calibre's MOBI 6 of the Rackham Alice also keeps "THE END" and a
                // transcriber's note at its end that its KF8 sets apart.
                assert!(
                    m.len() >= a.len() && m.len() - a.len() <= 4,
                    "{} {}",
                    a.len(),
                    m.len()
                );
                assert_eq!(a[..26_900], m[..26_900], "{name}");
            }
            assert_eq!(
                azw3.chapters.iter().map(|c| &c.title).collect::<Vec<_>>(),
                mobi.chapters.iter().map(|c| &c.title).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn kindle_pictures_links_and_contents_come_through() {
        for ext in ["azw3", "mobi"] {
            let book = crate::parse(&fixture(&format!("alice-rackham.{ext}"))).unwrap();
            let blocks: Vec<_> = book.chapters.iter().flat_map(|c| &c.blocks).collect();
            let figures = blocks
                .iter()
                .filter(|b| b.kind == BlockKind::Figure)
                .count();
            assert!(figures >= 28, "{ext}: {figures} figures");
            for block in blocks.iter().filter(|b| b.kind == BlockKind::Figure) {
                let picture = block.picture.as_deref().unwrap();
                assert!(
                    book.pictures.iter().any(|(name, _)| *name == picture.file),
                    "{ext}: {}",
                    picture.file
                );
            }
            let links: Vec<_> = blocks.iter().flat_map(|b| &b.links).collect();
            assert_eq!(links.len(), 13, "{ext}");
            assert!(
                links
                    .iter()
                    .all(|l| (l.chapter as usize) < book.chapters.len())
            );
            assert_eq!(book.chapters.len(), 4, "{ext}");
        }
    }

    #[test]
    fn a_book_locked_to_kindle_is_refused() {
        let mut bytes = std::fs::read(fixture("yellow-wallpaper.mobi")).unwrap();
        let first = u32::from_be_bytes(bytes[78..82].try_into().unwrap()) as usize;
        bytes[first + 12..first + 14].copy_from_slice(&2u16.to_be_bytes());
        let error = read_bytes(&bytes).unwrap_err();
        assert!(matches!(error, Error::Locked));
        assert_eq!(
            error.to_string(),
            "This book is locked to the store it came from. Luce opens books that aren't locked."
        );
        // A KF8 half locked on its own.
        let mut bytes = std::fs::read(fixture("yellow-wallpaper.azw3")).unwrap();
        let first = u32::from_be_bytes(bytes[78..82].try_into().unwrap()) as usize;
        bytes[first + 12..first + 14].copy_from_slice(&1u16.to_be_bytes());
        assert!(matches!(read_bytes(&bytes), Err(Error::Locked)));
        // KFX's DRMION.
        assert!(matches!(
            read(b"\xEADRMION\xEE\x00\x00"),
            Err(Error::Locked)
        ));
    }

    #[test]
    fn a_combined_file_is_read_by_its_kf8_half() {
        let mobi = records(&std::fs::read(fixture("yellow-wallpaper.mobi")).unwrap());
        let kf8 = records(&std::fs::read(fixture("yellow-wallpaper.azw3")).unwrap());
        let boundary = mobi.len() + 1;
        let mut all = mobi.clone();
        // EXTH 204 (the maker's version, four bytes) becomes 121, the KF8 boundary.
        let r0 = &mut all[0];
        let exth = 16 + pdb::be32(r0, 20) as usize;
        let count = pdb::be32(r0, exth + 8) as usize;
        let mut at = exth + 12;
        for _ in 0..count {
            let size = pdb::be32(r0, at + 4) as usize;
            if pdb::be32(r0, at) == 204 {
                r0[at..at + 4].copy_from_slice(&121u32.to_be_bytes());
                r0[at + 8..at + 12].copy_from_slice(&(boundary as u32).to_be_bytes());
            }
            at += size;
        }
        all.push(b"BOUNDARY".to_vec());
        all.extend(kf8);
        let (kind, joined) = read_bytes(&pdb(b"BOOKMOBI", &all)).unwrap();
        assert_eq!(kind, Kind::Azw3);
        let alone = crate::parse(&fixture("yellow-wallpaper.azw3")).unwrap();
        assert_eq!(tokens(&joined), tokens(&alone));
    }

    #[test]
    fn a_made_mobi_splits_at_page_breaks_and_links_by_filepos() {
        let html = made_html();
        let r0 = record0(1, html.len(), 1, 0, None);
        let (kind, book) = read_bytes(&pdb(b"BOOKMOBI", &[r0, html])).unwrap();
        assert_eq!(kind, Kind::Mobi);
        assert_eq!(book.title, "A Made Book");
        assert_eq!(book.author.as_deref(), Some("Ada Writer"));
        let titles: Vec<_> = book.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two"]);
        let link = &book.chapters[0]
            .blocks
            .iter()
            .flat_map(|b| &b.links)
            .next()
            .cloned()
            .unwrap();
        assert_eq!(link.chapter, 1, "the filepos link lands on chapter two");
    }

    #[test]
    fn huffman_coded_text_is_read() {
        // Every code is a byte; byte c is phrase 255 - c. Phrase 0 is itself coded: phrases 1, 2.
        let mut huff = b"HUFF".to_vec();
        huff.extend_from_slice(&24u32.to_be_bytes());
        huff.extend_from_slice(&24u32.to_be_bytes());
        huff.extend_from_slice(&(24 + 1024u32).to_be_bytes());
        huff.extend_from_slice(&[0; 8]);
        for _ in 0..256 {
            huff.extend_from_slice(&((255u32 << 8) | 0x80 | 8).to_be_bytes());
        }
        huff.extend_from_slice(&[0; 256]);
        let mut phrases: Vec<(bool, Vec<u8>)> = vec![
            (false, vec![254, 253]),
            (true, b"<p>Hello ".to_vec()),
            (true, b"world</p>".to_vec()),
        ];
        phrases.resize(256, (true, Vec::new()));
        let mut cdic = b"CDIC".to_vec();
        cdic.extend_from_slice(&16u32.to_be_bytes());
        cdic.extend_from_slice(&256u32.to_be_bytes());
        cdic.extend_from_slice(&8u32.to_be_bytes());
        let mut table = Vec::new();
        let mut entries = Vec::new();
        for (plain, bytes) in &phrases {
            table.extend_from_slice(&((512 + entries.len()) as u16).to_be_bytes());
            let word = bytes.len() as u16 | if *plain { 0x8000 } else { 0 };
            entries.extend_from_slice(&word.to_be_bytes());
            entries.extend_from_slice(bytes);
        }
        cdic.extend(table);
        cdic.extend(entries);
        let text = vec![255u8, 254, 253];
        let r0 = record0(17480, 0, 1, 0, Some((2, 2)));
        let (_, book) = read_bytes(&pdb(b"BOOKMOBI", &[r0, text, huff, cdic])).unwrap();
        let words: Vec<_> = book.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(words, ["Hello world", "Hello world"]);
    }

    #[test]
    fn a_palmdoc_reads_as_plain_text() {
        let text = b"First paragraph of a Palm book.\n\nSecond paragraph.".to_vec();
        let mut r0 = vec![0u8; 16];
        r0[0..2].copy_from_slice(&1u16.to_be_bytes());
        r0[4..8].copy_from_slice(&(text.len() as u32).to_be_bytes());
        r0[8..10].copy_from_slice(&1u16.to_be_bytes());
        let (kind, book) = read_bytes(&pdb(b"TEXtREAd", &[r0, text])).unwrap();
        assert_eq!(kind, Kind::Mobi);
        assert_eq!(book.title, "Test");
        let words: Vec<_> = book.chapters[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(
            words,
            ["First paragraph of a Palm book.", "Second paragraph."]
        );
    }

    fn made_palmdoc(text: &str) -> Vec<u8> {
        let mut r0 = vec![0u8; 16];
        r0[0..2].copy_from_slice(&1u16.to_be_bytes());
        r0[4..8].copy_from_slice(&(text.len() as u32).to_be_bytes());
        r0[8..10].copy_from_slice(&1u16.to_be_bytes());
        pdb(b"TEXtREAd", &[r0, text.as_bytes().to_vec()])
    }

    #[test]
    fn a_palmdoc_with_a_line_a_paragraph_keeps_its_paragraphs() {
        // As Palm converters wrote them: no wrapping, no blank lines.
        let long =
            "a long paragraph that runs on well past where any wrapped line would end, ".repeat(4);
        let (_, book) = read_bytes(&made_palmdoc(&format!(
            "{long}\n\"Yes,\" he said.\n\"No.\"\n{long}"
        )))
        .unwrap();
        assert_eq!(book.chapters[0].blocks.len(), 4);
        assert_eq!(book.chapters[0].blocks[1].text, "\"Yes,\" he said.");
    }

    #[test]
    fn a_palmdoc_has_the_chapters_its_text_has() {
        let prose = "Words enough to stand as a chapter of the book. ".repeat(8);
        let (_, book) = read_bytes(&made_palmdoc(&format!(
            "CHAPTER I\n\n{prose}\n\nCHAPTER II\n\n{prose}"
        )))
        .unwrap();
        let titles: Vec<_> = book.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["CHAPTER I", "CHAPTER II"]);
    }

    #[test]
    fn damaged_kindle_files_are_errors_not_panics() {
        let mut seed = 0x2545F491u32;
        for n in 0..240 {
            let name = ["yellow-wallpaper.azw3", "yellow-wallpaper.mobi"][n % 2];
            let whole = std::fs::read(fixture(name)).unwrap();
            let mut bytes = whole.clone();
            for _ in 0..8 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let at = seed as usize % bytes.len();
                bytes[at] = (seed >> 8) as u8;
            }
            if n % 10 == 0 {
                bytes.truncate(seed as usize % bytes.len());
            }
            let _ = read_bytes(&bytes);
        }
        assert!(read_bytes(b"BOOKMOBI").is_err());
    }
}
