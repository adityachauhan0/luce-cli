//! Reads a real page with the real models. Ignored by default: it needs them on disk.
//!
//!     LUCE_OCR_ROOT=<folder holding ocr/> LUCE_OCR_PDF=<a PDF with a text layer> \\
//!         cargo test -p luce-ocr --release --test real_model -- --ignored

use std::path::PathBuf;

use luce_ingest::PdfFile;
use luce_ingest::layout::Origin;
use luce_ocr::{Reader, read_sheet};

#[test]
#[ignore = "needs the models and a PDF"]
fn a_drawn_page_reads_back_as_its_own_words_and_books_can_follow_each_other() {
    let root = PathBuf::from(std::env::var("LUCE_OCR_ROOT").expect("LUCE_OCR_ROOT"));
    let file = PdfFile::open(&PathBuf::from(
        std::env::var("LUCE_OCR_PDF").expect("LUCE_OCR_PDF"),
    ))
    .expect("open");
    let truth = file.sheet(0);
    let wanted = truth.words().count();
    // A second reader, as the next book in the queue has. ONNX Runtime allows one environment.
    for _ in 0..2 {
        let mut reader = Reader::load(&root).expect("load");
        let sheet = read_sheet(&mut reader, &file, 0).expect("read");
        assert_eq!(sheet.origin, Origin::Ocr);
        let found = sheet.words().count();
        assert!(found * 10 >= wanted * 9, "{found} of {wanted} words");
        // Words land in the page's points, inside the page.
        assert!(
            sheet.words().all(|word| {
                word.rect.x1 <= sheet.width + 2. && word.rect.y1 <= sheet.height + 2.
            })
        );
    }
}
