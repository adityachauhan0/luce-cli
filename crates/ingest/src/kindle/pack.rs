//! A Kindle book laid out as an EPUB in memory (package, NCX, documents, stylesheets, pictures,
//! fonts), so it is read by the very pipeline an EPUB is: figures, links and notes, tables,
//! ruby, formulas, the book's own face, Contents with depth.

use std::io::{Cursor, Write};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

/// One Contents entry: its title, where it goes (`file#id`) and how deep it sits.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Point {
    pub(crate) title: String,
    pub(crate) href: String,
    pub(crate) depth: u8,
}

#[derive(Debug, Default)]
pub(crate) struct Book {
    pub(crate) title: Option<String>,
    pub(crate) authors: Vec<String>,
    pub(crate) language: Option<String>,
    pub(crate) identifier: Option<String>,
    /// Documents in reading order: file name and markup.
    pub(crate) documents: Vec<(String, String)>,
    /// Everything else: file name and bytes (stylesheets, pictures, fonts, SVG).
    pub(crate) files: Vec<(String, Vec<u8>)>,
    pub(crate) toc: Vec<Point>,
    /// The cover's file name among `files`.
    pub(crate) cover: Option<String>,
    pub(crate) rtl: bool,
    /// Pre-paginated (a comic, a children's book set page by page).
    pub(crate) fixed: bool,
}

/// The media type a file is declared as, from its bytes or its name.
pub(crate) fn media_type(name: &str, bytes: &[u8]) -> &'static str {
    if let Some(kind) = image_type(bytes) {
        return kind.0;
    }
    let lower = name.to_ascii_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "xhtml" | "html" => "application/xhtml+xml",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// A picture's media type and extension from its first bytes.
pub(crate) fn image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.starts_with(b"BM") && bytes.len() > 26 {
        Some(("image/bmp", "bmp"))
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// A document's markup wrapped as a page of its own.
pub(crate) fn page(title: &str, styles: &[String], body: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><meta charset=\"utf-8\"/>",
    );
    out.push_str(&format!("<title>{}</title>", escape(title)));
    for sheet in styles {
        out.push_str(&format!(
            "<link rel=\"stylesheet\" type=\"text/css\" href=\"{}\"/>",
            escape(sheet)
        ));
    }
    out.push_str("</head><body>");
    out.push_str(body);
    out.push_str("</body></html>");
    out
}

/// Contents covering fewer documents than one in this many is sparse: the EPUB pipeline then
/// keeps unlisted documents as chapters of their own (`epub.rs`, `SPARSE_TOC_RATIO`).
const SPARSE: usize = 4;

impl Book {
    /// Whether Contents lists a document (any entry in it).
    pub(crate) fn listed(&self, name: &str) -> bool {
        self.toc
            .iter()
            .any(|point| point.href.split('#').next() == Some(name))
    }

    /// Puts documents Contents doesn't list back into the one before, when Contents isn't
    /// sparse. A converter splits a chapter's file at its page breaks (Calibre makes a KF8 part,
    /// or a MOBI page, of each), and a listed part holding only the chapter's heading would read
    /// as a title page and be dropped, its chapter taking the next heading for its name. The
    /// EPUB the book came from had them as one file. Links into a merged document are moved.
    pub(crate) fn merge_unlisted(&mut self) {
        let listed = self
            .documents
            .iter()
            .filter(|(name, _)| self.listed(name))
            .count();
        if listed == 0 || listed * SPARSE < self.documents.len() {
            return;
        }
        let mut merged: Vec<(String, String)> = Vec::new();
        let mut moves: Vec<(String, String)> = Vec::new();
        let mut seen_listed = false;
        for (name, markup) in std::mem::take(&mut self.documents) {
            let is_listed = self.listed(&name);
            seen_listed |= is_listed;
            let into = merged.last_mut().filter(|_| seen_listed && !is_listed);
            match (into, body(&markup)) {
                (Some((host, host_markup)), Some(inner)) => match body(host_markup) {
                    Some(_) => {
                        let close = host_markup
                            .to_ascii_lowercase()
                            .rfind("</body")
                            .unwrap_or(host_markup.len());
                        let start = format!("start-{}", name.trim_end_matches(".xhtml"));
                        let mut joined = host_markup[..close].to_string();
                        joined.push_str(&format!("<div id=\"{start}\"></div>"));
                        joined.push_str(inner);
                        joined.push_str(&host_markup[close..]);
                        // The merged document's stylesheets, where the host lacks them.
                        for sheet in stylesheet_links(&markup) {
                            if !joined.contains(&sheet)
                                && let Some(at) = joined.to_ascii_lowercase().find("</head")
                            {
                                joined.insert_str(at, &sheet);
                            }
                        }
                        *host_markup = joined;
                        moves.push((name.clone(), format!("{host}#{start}")));
                    }
                    None => merged.push((name, markup)),
                },
                _ => merged.push((name, markup)),
            }
        }
        if !moves.is_empty() {
            for (_, markup) in &mut merged {
                for (from, to) in &moves {
                    let (to_file, _) = to.split_once('#').unwrap_or((to, ""));
                    *markup = markup
                        .replace(&format!("{from}#"), &format!("{to_file}#"))
                        .replace(&format!("{from}\""), &format!("{to}\""));
                }
            }
        }
        self.documents = merged;
    }

    /// The book as EPUB bytes.
    pub(crate) fn to_epub(&self) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut put = |name: &str, bytes: &[u8]| {
            // An in-memory write can't fail but for a name used twice, which is skipped.
            if zip.start_file(name, stored).is_ok() {
                zip.write_all(bytes).ok();
            }
        };
        put("mimetype", b"application/epub+zip");
        put(
            "META-INF/container.xml",
            br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        );
        put("OEBPS/content.opf", self.opf().as_bytes());
        put("OEBPS/toc.ncx", self.ncx().as_bytes());
        for (name, markup) in &self.documents {
            put(&format!("OEBPS/{name}"), markup.as_bytes());
        }
        for (name, bytes) in &self.files {
            put(&format!("OEBPS/{name}"), bytes);
        }
        zip.finish().map(Cursor::into_inner).unwrap_or_default()
    }

    fn opf(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
        );
        if let Some(title) = &self.title {
            out.push_str(&format!("<dc:title>{}</dc:title>", escape(title)));
        }
        for author in &self.authors {
            out.push_str(&format!("<dc:creator>{}</dc:creator>", escape(author)));
        }
        if let Some(language) = &self.language {
            out.push_str(&format!("<dc:language>{}</dc:language>", escape(language)));
        }
        out.push_str(&format!(
            "<dc:identifier id=\"uid\">{}</dc:identifier>",
            escape(self.identifier.as_deref().unwrap_or("kindle"))
        ));
        if self.cover.is_some() {
            out.push_str("<meta name=\"cover\" content=\"cover-image\"/>");
        }
        if self.fixed {
            out.push_str("<meta property=\"rendition:layout\">pre-paginated</meta>");
        }
        out.push_str("</metadata><manifest><item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>");
        for (n, (name, _)) in self.documents.iter().enumerate() {
            out.push_str(&format!(
                "<item id=\"d{n}\" href=\"{}\" media-type=\"application/xhtml+xml\"/>",
                escape(name)
            ));
        }
        for (n, (name, bytes)) in self.files.iter().enumerate() {
            let id = if self.cover.as_deref() == Some(name.as_str()) {
                "cover-image".to_string()
            } else {
                format!("f{n}")
            };
            let properties = if id == "cover-image" {
                " properties=\"cover-image\""
            } else {
                ""
            };
            out.push_str(&format!(
                "<item id=\"{id}\" href=\"{}\" media-type=\"{}\"{properties}/>",
                escape(name),
                media_type(name, bytes)
            ));
        }
        let direction = if self.rtl {
            " page-progression-direction=\"rtl\""
        } else {
            ""
        };
        out.push_str(&format!("</manifest><spine toc=\"ncx\"{direction}>"));
        for n in 0..self.documents.len() {
            out.push_str(&format!("<itemref idref=\"d{n}\"/>"));
        }
        out.push_str("</spine></package>");
        out
    }

    fn ncx(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\"><head/><docTitle><text>",
        );
        out.push_str(&escape(self.title.as_deref().unwrap_or("")));
        out.push_str("</text></docTitle><navMap>");
        let mut open: Vec<u8> = Vec::new();
        for (n, point) in self.toc.iter().enumerate() {
            // Deeper than one below the last is taken as one below.
            let depth = point.depth.min(open.last().map_or(0, |d| d + 1));
            while open.last().is_some_and(|&d| d >= depth) {
                out.push_str("</navPoint>");
                open.pop();
            }
            out.push_str(&format!(
                "<navPoint id=\"n{n}\" playOrder=\"{}\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/>",
                n + 1,
                escape(&point.title),
                escape(&point.href)
            ));
            open.push(depth);
        }
        for _ in open {
            out.push_str("</navPoint>");
        }
        out.push_str("</navMap></ncx>");
        out
    }
}

/// The markup between a document's `<body …>` and `</body>`.
fn body(markup: &str) -> Option<&str> {
    let lower = markup.to_ascii_lowercase();
    let open = lower.find("<body")?;
    let start = open + markup[open..].find('>')? + 1;
    let end = lower.rfind("</body")?;
    (start <= end).then(|| &markup[start..end])
}

/// A document's `<link …>` tags for stylesheets, as written.
fn stylesheet_links(markup: &str) -> Vec<String> {
    let lower = markup.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = lower[at..].find("<link").map(|p| at + p) {
        let end = markup[found..]
            .find('>')
            .map_or(markup.len(), |p| found + p + 1);
        let tag = &markup[found..end];
        if tag.to_ascii_lowercase().contains("stylesheet") {
            out.push(tag.to_string());
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_nest_by_depth() {
        let book = Book {
            toc: vec![
                Point {
                    title: "One".into(),
                    href: "a.xhtml".into(),
                    depth: 0,
                },
                Point {
                    title: "One.1".into(),
                    href: "a.xhtml#x".into(),
                    depth: 1,
                },
                Point {
                    title: "Two & more".into(),
                    href: "b.xhtml".into(),
                    depth: 0,
                },
            ],
            ..Book::default()
        };
        let ncx = book.ncx();
        assert!(ncx.contains("One</text></navLabel><content src=\"a.xhtml\"/><navPoint id=\"n1\""));
        assert!(ncx.contains("</navPoint></navPoint><navPoint id=\"n2\""));
        assert!(ncx.contains("Two &amp; more"));
        roxmltree::Document::parse(&ncx).unwrap();
        roxmltree::Document::parse(&book.opf()).unwrap();
    }

    #[test]
    fn unlisted_parts_join_the_part_before() {
        let doc = |link: &str, body: &str| page("t", &[link.to_string()], body);
        let mut book = Book {
            documents: vec![
                ("p0.xhtml".into(), doc("a.css", "<h1 id=\"h\">One</h1>")),
                (
                    "p1.xhtml".into(),
                    doc("b.css", "<p>more <a href=\"p2.xhtml\">x</a></p>"),
                ),
                (
                    "p2.xhtml".into(),
                    doc("a.css", "<h1 id=\"t\">Two</h1><a href=\"p1.xhtml#q\">y</a>"),
                ),
            ],
            toc: vec![
                Point {
                    title: "One".into(),
                    href: "p0.xhtml#h".into(),
                    depth: 0,
                },
                Point {
                    title: "Two".into(),
                    href: "p2.xhtml#t".into(),
                    depth: 0,
                },
            ],
            ..Book::default()
        };
        book.merge_unlisted();
        assert_eq!(book.documents.len(), 2);
        let first = &book.documents[0].1;
        assert!(
            first.contains("One</h1><div id=\"start-p1\"></div><p>more"),
            "{first}"
        );
        assert!(first.contains("href=\"b.css\""), "{first}");
        assert!(book.documents[1].1.contains("href=\"p0.xhtml#q\""));
    }
}
