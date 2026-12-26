//! One door for every book file: read it, and when its pages are pictures, read those too.
//!
//! The order of work is Luce 1's (`src/store/ocr.rs` there), without its disk: a page at a time,
//! then one build of the text from every page.

use std::fmt;
use std::path::Path;

use luce_ingest::layout::{Origin, Sheet, align};
use luce_ingest::{Error, Kind, Parsed, PdfFile, parse, parse_scan, text_chapters};

use crate::{OcrError, Reader, is_ready, read_sheet};

/// Why a book file couldn't be read.
#[derive(Debug)]
pub enum ReadError {
    /// The file itself: locked, damaged, of a kind Luce doesn't read.
    File(Error),
    /// The file is a scan, and its pages couldn't be read. `OcrError::NotReady` when the models
    /// aren't here: fetch them with `ensure` and ask again.
    Pages(OcrError),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => error.fmt(f),
            Self::Pages(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::File(error)
    }
}

/// Reads any book file Luce knows. `models` is the folder that holds `ocr/`, as `ensure` takes it.
/// Nothing is ever fetched here. `progress` hears pages read and pages to read, only while pages
/// that are pictures are being read.
///
/// - A scan comes back with its text. A scan with nothing to read on any page comes back with
///   empty chapters, a book of pictures.
/// - A PDF with text on some pages has the others read too. If they can't be (no models), the
///   text it has comes back and those sheets stay `Origin::Unread`.
/// - A PDF's words come back with their places in the text (`Word::at`).
pub fn read_file(
    path: &Path,
    models: &Path,
    progress: &dyn Fn(usize, usize),
) -> Result<Parsed, ReadError> {
    let (mut parsed, scan) = match parse(path) {
        Err(Error::Scanned) => (parse_scan(path)?, true),
        other => (other?, false),
    };
    if parsed.kind == Kind::Pdf && parsed.sheets.iter().any(is_unread) {
        let read = read_pictures(&mut parsed, path, models, progress);
        match read {
            Err(ReadError::Pages(_)) if !scan => {}
            read => read?,
        }
    }
    let Parsed {
        chapters, sheets, ..
    } = &mut parsed;
    align(chapters, sheets);
    Ok(parsed)
}

fn is_unread(sheet: &Sheet) -> bool {
    sheet.origin == Origin::Unread
}

fn read_pictures(
    parsed: &mut Parsed,
    path: &Path,
    models: &Path,
    progress: &dyn Fn(usize, usize),
) -> Result<(), ReadError> {
    if !is_ready(models) {
        return Err(ReadError::Pages(OcrError::NotReady));
    }
    let mut reader = Reader::load(models).map_err(ReadError::Pages)?;
    let file = PdfFile::open(path)?;
    fill(parsed, &file, progress, &mut |page| {
        read_sheet(&mut reader, &file, page)
    })
}

/// Reads each page without text through `read`, then builds the text again from all of them.
/// Leaves `parsed` as it was when a page fails.
fn fill(
    parsed: &mut Parsed,
    file: &PdfFile,
    progress: &dyn Fn(usize, usize),
    read: &mut dyn FnMut(usize) -> crate::Result<Sheet>,
) -> Result<(), ReadError> {
    let mut sheets = parsed.sheets.clone();
    let pending: Vec<usize> = (0..sheets.len())
        .filter(|page| is_unread(&sheets[*page]))
        .collect();
    let mut found = false;
    for (done, &page) in pending.iter().enumerate() {
        progress(done, pending.len());
        match read(page) {
            Ok(sheet) => sheets[page] = sheet,
            // A page that won't draw has nothing to read, and shouldn't hold up the rest.
            Err(OcrError::Page(_)) => sheets[page].origin = Origin::Ocr,
            Err(error) => return Err(ReadError::Pages(error)),
        }
        found |= !sheets[page].lines.is_empty();
    }
    progress(pending.len(), pending.len());
    // With nothing found, the text the book has is all there is.
    if found {
        match text_chapters(file, &sheets) {
            Ok(chapters) => parsed.chapters = chapters,
            Err(Error::Scanned) => {}
            Err(error) => return Err(error.into()),
        }
    }
    parsed.sheets = sheets;
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::cell::RefCell;

    use luce_ingest::layout::{Line, Rect, Word};

    use super::*;
    use crate::test_dir;

    /// A PDF whose pages say these lines; a page with none is blank.
    fn pdf(name: &str, pages: &[&str]) -> test_dir::TestFile {
        let file = test_dir::TestFile::new("ocr-book", name);
        let kids: Vec<String> = (0..pages.len())
            .map(|n| format!("{} 0 R", 10 + n * 2))
            .collect();
        let mut objects = vec![
            (1, "<< /Type /Catalog /Pages 2 0 R >>".to_owned()),
            (
                2,
                format!(
                    "<< /Type /Pages /Kids [{}] /Count {} >>",
                    kids.join(" "),
                    pages.len()
                ),
            ),
            (
                3,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".to_owned(),
            ),
        ];
        for (n, text) in pages.iter().enumerate() {
            let id = 10 + n * 2;
            let stream = if text.is_empty() {
                String::new()
            } else {
                format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET\n")
            };
            objects.push((
                id,
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
                 /Resources << /Font << /F1 3 0 R >> >> >>",
                    id + 1
                ),
            ));
            objects.push((
                id + 1,
                format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
            ));
        }
        let mut out = String::from("%PDF-1.4\n");
        let mut table = String::from("xref\n0 1\n0000000000 65535 f \n");
        for (id, body) in &objects {
            table.push_str(&format!("{id} 1\n{:010} 00000 n \n", out.len()));
            out.push_str(&format!("{id} 0 obj\n{body}\nendobj\n"));
        }
        let start = out.len();
        out.push_str(&format!(
            "{table}trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            10 + pages.len() * 2
        ));
        std::fs::write(&*file, out).unwrap();
        file
    }

    /// A page read from its picture: one line.
    fn seen(text: &str) -> Sheet {
        let words = text.split(' ').enumerate().map(|(n, word)| Word {
            text: word.to_owned(),
            rect: Rect {
                x0: 72. + n as f32 * 50.,
                y0: 72.,
                x1: 112. + n as f32 * 50.,
                y1: 84.,
            },
            at: None,
        });
        Sheet {
            width: 612.,
            height: 792.,
            origin: Origin::Ocr,
            lines: vec![Line {
                words: words.collect(),
            }],
        }
    }

    fn text(parsed: &Parsed) -> Vec<&str> {
        parsed
            .chapters
            .iter()
            .flat_map(luce_ingest::layout::tokens_of)
            .collect()
    }

    #[test]
    fn a_scan_is_read_page_by_page_and_built_as_one_book() {
        let path = pdf("scan.pdf", &["", "", ""]);
        let mut parsed = parse_scan(&path).unwrap();
        let file = PdfFile::open(&path).unwrap();
        let heard = RefCell::new(Vec::new());
        fill(
            &mut parsed,
            &file,
            &|done, total| heard.borrow_mut().push((done, total)),
            &mut |page| match page {
                0 => Ok(seen("The first page says this.")),
                1 => Err(OcrError::Page(1)),
                _ => Ok(seen("The last page says that.")),
            },
        )
        .unwrap();
        assert_eq!(
            text(&parsed).join(" "),
            "The first page says this. The last page says that."
        );
        assert_eq!(*heard.borrow(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
        assert!(
            parsed
                .sheets
                .iter()
                .all(|sheet| sheet.origin == Origin::Ocr)
        );
    }

    #[test]
    fn a_scan_with_nothing_on_it_stays_a_book_of_pictures() {
        let path = pdf("blank.pdf", &["", ""]);
        let mut parsed = parse_scan(&path).unwrap();
        let file = PdfFile::open(&path).unwrap();
        let blank = Sheet {
            origin: Origin::Ocr,
            ..Default::default()
        };
        fill(&mut parsed, &file, &|_, _| {}, &mut |_| Ok(blank.clone())).unwrap();
        assert!(!parsed.chapters.is_empty() && text(&parsed).is_empty());
    }

    #[test]
    fn a_page_of_picture_among_text_joins_in_its_place() {
        let path = pdf(
            "mixed.pdf",
            &["Printed words come first.", "", "Printed words end it."],
        );
        let mut parsed = parse(&path).unwrap();
        let file = PdfFile::open(&path).unwrap();
        fill(&mut parsed, &file, &|_, _| {}, &mut |page| {
            assert_eq!(page, 1);
            Ok(seen("A picture speaks here."))
        })
        .unwrap();
        assert_eq!(
            text(&parsed).join(" "),
            "Printed words come first. A picture speaks here. Printed words end it."
        );
    }

    #[test]
    fn without_models_a_scan_says_so_and_a_mixed_file_gives_its_text() {
        let nowhere = Path::new("/no/models/here");
        let scan = pdf("scan.pdf", &["", ""]);
        let error = read_file(&scan, nowhere, &|_, _| {}).unwrap_err();
        assert!(matches!(error, ReadError::Pages(OcrError::NotReady)));

        let mixed = pdf("mixed.pdf", &["Printed words come first.", ""]);
        let parsed = read_file(&mixed, nowhere, &|_, _| {}).unwrap();
        assert_eq!(text(&parsed).join(" "), "Printed words come first.");
        assert_eq!(parsed.sheets[1].origin, Origin::Unread);
        // The words know where they stand in the text.
        assert_eq!(parsed.sheets[0].words().nth(2).unwrap().at, Some((0, 2)));
    }
}
