//! PDF text unwrapping and native PDF annotation import / export (macOS PDFKit).

use std::io;
use std::path::Path;

use crate::layout::Rect;
use crate::words;

/// Kind of PDF annotation imported from or exported to a PDF file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfAnnotationKind {
    Highlight,
    Underline,
    Note,
}

/// An existing highlight, underline, or text note read from a PDF file.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedPdfHighlight {
    /// Zero-based page index in the PDF.
    pub page: usize,
    pub kind: PdfAnnotationKind,
    /// Bounding rectangle in Luce sheet coordinates (points from top-left, rotation & crop applied).
    pub bounds: Rect,
    /// Individual line/quad rectangles in Luce sheet coordinates (points from top-left).
    /// Falls back to `[bounds]` when the annotation carries no `/QuadPoints`.
    pub rects: Vec<Rect>,
    /// Extracted & unwrapped text under the highlight/underline (empty for standalone `/Text` notes).
    pub quote: String,
    /// Optional user note/comment stored in the annotation's `/Contents`.
    pub note: String,
}

/// A Luce mark prepared for baking into an exported PDF as a native PDF annotation.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfExportMark {
    /// Zero-based page index in the PDF.
    pub page: usize,
    pub kind: PdfAnnotationKind,
    /// Line rectangles in Luce sheet coordinates (points from top-left).
    pub rects: Vec<Rect>,
    /// Optional note/comment body stored in the annotation's `/Contents`.
    pub note: String,
    /// sRGB RGBA color components in `0.0..=1.0`.
    pub color: [f32; 4],
}

/// Standalone English first-elements that commonly form real hyphenated compounds across a line
/// break (e.g. `well-\nknown` -> `well-known`), unless followed by a bound inflectional/derivational
/// suffix (e.g. `well-\nness` -> `wellness`, `self-\nish` -> `selfish`).
const COMPOUND_PREFIXES: &[&str] = &[
    "all", "anti", "back", "best", "bottom", "co", "cross", "day", "deep", "far", "fast", "first",
    "five", "four", "free", "front", "full", "half", "hand", "hard", "high", "least", "left",
    "life", "long", "low", "most", "multi", "near", "new", "night", "non", "old", "one", "open",
    "pseudo", "quasi", "real", "right", "second", "self", "short", "side", "slow", "soft", "step",
    "third", "three", "time", "top", "two", "vice", "well", "wide", "world", "worst", "year",
    "zero",
];

/// Bound suffixes that indicate a broken word rather than a compound even after a prefix in
/// [`COMPOUND_PREFIXES`] (e.g. `self-\nish` -> `selfish`, `long-\ning` -> `longing`).
const BOUND_SUFFIXES: &[&str] = &[
    "able", "al", "ed", "er", "es", "est", "ful", "ible", "ic", "ing", "ish", "ity", "ive", "less",
    "ly", "ment", "ness", "ous", "s", "sion", "tion",
];

/// Collapses runs of horizontal whitespace (`' '`, `'\t'`, NBSP) inside a single line into single
/// ASCII spaces and trims both ends.
fn clean_line_spaces(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_space = false;
    for ch in line.trim().chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

/// Returns true when a trailing hyphen at the end of `current` before `next_line` should be kept
/// rather than stripped (real compound hyphen, numeric/uppercase continuation, etc.).
fn keep_line_end_hyphen(current: &str, next_line: &str) -> bool {
    let Some(first_next) = next_line.chars().next() else {
        return true;
    };
    let without_hyphen =
        &current[..current.len() - current.chars().next_back().map_or(0, char::len_utf8)];
    let Some(before_hyphen) = without_hyphen.chars().next_back() else {
        return true;
    };
    // Hyphen preceded by space is a standalone dash, not a word break.
    if before_hyphen.is_whitespace() {
        return true;
    }
    // Continuation into digits or uppercase (e.g. `UTF-\n8`, `X-\nRay`, `2020-\n2025`).
    if before_hyphen.is_ascii_digit() || first_next.is_ascii_digit() || first_next.is_uppercase() {
        return true;
    }
    if !before_hyphen.is_alphabetic() || !first_next.is_lowercase() {
        return true;
    }
    // Extract the word stem directly before the trailing hyphen.
    let stem = without_hyphen
        .rsplit(|c: char| {
            c.is_whitespace() || matches!(c, '(' | '[' | '"' | '“' | '\'' | '‘' | '/')
        })
        .next()
        .unwrap_or("");
    // Already hyphenated compound like `up-to-\ndate` or `state-of-the-\nart`.
    if stem.contains('-') || stem.contains('\u{2010}') {
        return true;
    }
    let stem_lower = stem.to_ascii_lowercase();
    if !COMPOUND_PREFIXES.contains(&stem_lower.as_str()) {
        return false;
    }
    let next_word: String = next_line
        .chars()
        .take_while(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect();
    !next_word.is_empty() && !BOUND_SUFFIXES.contains(&next_word.as_str())
}

/// Unwraps PDF line breaks and soft hyphenation into clean prose while preserving true paragraph
/// breaks (`\n\n`).
///
/// - Normalizes `\r\n`, `\r`, U+2028 (line separator), and U+2029 (paragraph separator).
/// - Joins soft-wrapped lines inside a paragraph.
/// - Rejoins hyphenated line-end words (`foo-\nbar` -> `foobar`, `foo\u{ad}\nbar` -> `foobar`)
///   while preserving real compound hyphens (`well-\nknown` -> `well-known`, `up-to-\ndate` ->
///   `up-to-date`, `UTF-\n8` -> `UTF-8`).
/// - Collapses stray double spaces / tabs inside lines.
/// - Preserves blank-line paragraph breaks as `\n\n`.
pub fn unwrap_pdf_text(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    let normalized = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{2029}', "\n\n")
        .replace('\u{2028}', "\n");

    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();

    for raw_line in normalized.split('\n') {
        let line = clean_line_spaces(raw_line);
        if line.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
            continue;
        }
        if current.is_empty() {
            current.push_str(&line);
            continue;
        }

        let last_char = current.chars().next_back();
        let first_char = line.chars().next();

        match last_char {
            // Soft hyphen U+00AD is always an invisible break hint: strip and join directly.
            Some('\u{00ad}') => {
                current.pop();
                current.push_str(&line);
            }
            // ASCII hyphen or Unicode hyphen U+2010 at end of line.
            Some('-' | '\u{2010}') => {
                let preceded_by_space = current[..current.len() - last_char.unwrap().len_utf8()]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                if preceded_by_space {
                    current.push(' ');
                    current.push_str(&line);
                } else if keep_line_end_hyphen(&current, &line) {
                    // Preserve the hyphen itself, join directly without space.
                    current.push_str(&line);
                } else {
                    // Wrapped word break: strip the hyphen and rejoin.
                    current.pop();
                    current.push_str(&line);
                }
            }
            // Em-dash / en-dash attached directly to the previous word: join without extra space.
            Some('\u{2013}' | '\u{2014}') => {
                let preceded_by_space = current[..current.len() - last_char.unwrap().len_utf8()]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                if preceded_by_space {
                    current.push(' ');
                }
                current.push_str(&line);
            }
            _ => {
                let touching = last_char
                    .zip(first_char)
                    .is_some_and(|(a, b)| words::joins_touching(a, b));
                if !touching {
                    current.push(' ');
                }
                current.push_str(&line);
            }
        }
    }

    if !current.is_empty() {
        paragraphs.push(current);
    }

    paragraphs.join("\n\n")
}

/// Reads existing `/Highlight`, `/Underline`, and `/Text` note annotations from a PDF file.
pub fn pdf_highlights(path: &Path) -> Vec<ImportedPdfHighlight> {
    platform::pdf_highlights(path)
}

/// Writes a copy of `original` to `dest` with `annotations` baked in as native PDF annotations.
pub fn export_annotated_pdf(
    original: &Path,
    dest: &Path,
    annotations: &[PdfExportMark],
) -> io::Result<()> {
    platform::export_annotated_pdf(original, dest, annotations)
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;

    pub(super) fn pdf_highlights(_path: &Path) -> Vec<ImportedPdfHighlight> {
        Vec::new()
    }

    pub(super) fn export_annotated_pdf(
        _original: &Path,
        _dest: &Path,
        _annotations: &[PdfExportMark],
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PDF annotation export requires macOS",
        ))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::panic::AssertUnwindSafe;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{AnyThread, exception, msg_send};
    use objc2_core_foundation::{CGPoint, CGSize};
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSString, NSURL, NSValue};
    use objc2_pdf_kit::{PDFDisplayBox, PDFDocument, PDFPage};

    use super::*;

    /// Coordinate transform between PDF page space (bottom-left, unrotated) and Luce sheet space
    /// (top-left, cropped & rotated as displayed). Matches `pdf::platform::View`.
    pub(crate) struct PageView {
        pub(crate) x: f64,
        pub(crate) y: f64,
        pub(crate) box_width: f64,
        pub(crate) box_height: f64,
        pub(crate) rotation: isize,
    }

    impl PageView {
        pub(crate) fn of(page: &PDFPage) -> Self {
            // SAFETY: plain getters on a live PDFPage.
            let (bounds, rotation) = unsafe {
                (
                    page.boundsForBox(PDFDisplayBox::CropBox),
                    page.rotation().rem_euclid(360),
                )
            };
            Self {
                x: bounds.origin.x,
                y: bounds.origin.y,
                box_width: bounds.size.width,
                box_height: bounds.size.height,
                rotation,
            }
        }

        /// Page-space `NSRect` -> Luce sheet-space `Rect` (top-left origin).
        pub(crate) fn place(&self, rect: NSRect) -> Rect {
            if rect.size.width <= 0. && rect.size.height <= 0. {
                return Rect::default();
            }
            let (left, bottom) = (rect.origin.x - self.x, rect.origin.y - self.y);
            let (right, top) = (left + rect.size.width, bottom + rect.size.height);
            let (x0, y0, x1, y1) = match self.rotation {
                90 => (bottom, left, top, right),
                180 => (self.box_width - right, bottom, self.box_width - left, top),
                270 => (
                    self.box_height - top,
                    self.box_width - right,
                    self.box_height - bottom,
                    self.box_width - left,
                ),
                _ => (left, self.box_height - top, right, self.box_height - bottom),
            };
            Rect {
                x0: x0.min(x1) as f32,
                y0: y0.min(y1) as f32,
                x1: x0.max(x1) as f32,
                y1: y0.max(y1) as f32,
            }
        }

        /// Luce sheet-space `Rect` (top-left origin) -> page-space `NSRect` (bottom-left origin).
        pub(crate) fn unplace(&self, rect: Rect) -> NSRect {
            if rect.is_empty() {
                return NSRect::new(CGPoint::new(0., 0.), CGSize::new(0., 0.));
            }
            let (x0, y0, x1, y1) = (
                f64::from(rect.x0),
                f64::from(rect.y0),
                f64::from(rect.x1),
                f64::from(rect.y1),
            );
            let (left, bottom, right, top) = match self.rotation {
                90 => (y0, x0, y1, x1),
                180 => (self.box_width - x1, y0, self.box_width - x0, y1),
                270 => (
                    self.box_width - y1,
                    self.box_height - x1,
                    self.box_width - y0,
                    self.box_height - x0,
                ),
                _ => (x0, self.box_height - y1, x1, self.box_height - y0),
            };
            let min_x = left.min(right);
            let max_x = left.max(right);
            let min_y = bottom.min(top);
            let max_y = bottom.max(top);
            NSRect::new(
                CGPoint::new(self.x + min_x, self.y + min_y),
                CGSize::new((max_x - min_x).max(0.), (max_y - min_y).max(0.)),
            )
        }
    }

    fn union_nsrects(rects: &[NSRect]) -> NSRect {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for r in rects {
            if r.size.width <= 0. || r.size.height <= 0. {
                continue;
            }
            min_x = min_x.min(r.origin.x);
            min_y = min_y.min(r.origin.y);
            max_x = max_x.max(r.origin.x + r.size.width);
            max_y = max_y.max(r.origin.y + r.size.height);
        }
        if !min_x.is_finite() {
            return NSRect::new(CGPoint::new(0., 0.), CGSize::new(0., 0.));
        }
        NSRect::new(
            CGPoint::new(min_x, min_y),
            CGSize::new((max_x - min_x).max(0.), (max_y - min_y).max(0.)),
        )
    }

    /// Reads quad rects in page space from a `PDFAnnotation`'s `quadrilateralPoints`.
    /// PDFKit stores `quadrilateralPoints` relative to `bounds.origin` (4 `NSValue` points per quad).
    unsafe fn annotation_quad_rects(annot: &AnyObject, bounds: NSRect) -> Vec<NSRect> {
        let quads: Option<Retained<NSArray<NSValue>>> =
            unsafe { msg_send![annot, quadrilateralPoints] };
        let Some(quads) = quads else {
            return Vec::new();
        };
        let count = quads.count();
        if count < 4 {
            return Vec::new();
        }
        let mut points: Vec<NSPoint> = Vec::with_capacity(count);
        for i in 0..count {
            let val = quads.objectAtIndex(i);
            let pt: NSPoint = unsafe { msg_send![&*val, pointValue] };
            points.push(pt);
        }
        // PDFKit documents quadrilateralPoints as relative to bounds.origin, though some PDF
        // producers/versions can yield page-absolute points when bounds.origin != (0, 0). Detect
        // whether points fall inside the local bounds box [0..w, 0..h] vs page-space bounds.
        let local_fits = points.iter().all(|p| {
            p.x >= -2.0
                && p.x <= bounds.size.width + 2.0
                && p.y >= -2.0
                && p.y <= bounds.size.height + 2.0
        });
        let (ox, oy) = if local_fits {
            (bounds.origin.x, bounds.origin.y)
        } else {
            (0.0, 0.0)
        };
        let mut rects = Vec::with_capacity(count / 4);
        for chunk in points.as_chunks::<4>().0 {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for p in chunk {
                let x = ox + p.x;
                let y = oy + p.y;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            if max_x > min_x && max_y > min_y {
                rects.push(NSRect::new(
                    CGPoint::new(min_x, min_y),
                    CGSize::new(max_x - min_x, max_y - min_y),
                ));
            }
        }
        rects
    }

    /// Extracts text covered by `rect` on `page` using PDFKit's `selectionForRect:`.
    /// Slightly insets vertically when the rect is tall enough to avoid grabbing adjacent lines.
    unsafe fn selection_text_for_rect(page: &PDFPage, rect: NSRect) -> String {
        if rect.size.width <= 0.5 || rect.size.height <= 0.5 {
            return String::new();
        }
        let inset_y = (rect.size.height * 0.12).min(2.0);
        let probe = if rect.size.height > inset_y * 2.5 {
            NSRect::new(
                CGPoint::new(rect.origin.x, rect.origin.y + inset_y),
                CGSize::new(rect.size.width, rect.size.height - inset_y * 2.0),
            )
        } else {
            rect
        };
        let text = unsafe { page.selectionForRect(probe) }
            .and_then(|sel| unsafe { sel.string() })
            .map(|s| s.to_string())
            .unwrap_or_default();
        if !text.trim().is_empty() {
            return text;
        }
        unsafe { page.selectionForRect(rect) }
            .and_then(|sel| unsafe { sel.string() })
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    pub(super) fn pdf_highlights(path: &Path) -> Vec<ImportedPdfHighlight> {
        if !path.is_file() {
            return Vec::new();
        }
        autoreleasepool(|_| {
            exception::catch(AssertUnwindSafe(|| read_highlights_inner(path))).unwrap_or_default()
        })
    }

    fn read_highlights_inner(path: &Path) -> Vec<ImportedPdfHighlight> {
        let path_str = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&path_str);
        // SAFETY: valid file URL on current thread.
        let Some(document) = (unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) })
        else {
            return Vec::new();
        };
        let (locked, page_count) = unsafe {
            (
                document.isEncrypted() && document.isLocked(),
                document.pageCount(),
            )
        };
        if locked || page_count == 0 {
            return Vec::new();
        }

        let mut out = Vec::new();
        for page_index in 0..page_count {
            autoreleasepool(|_| {
                let Some(page) = (unsafe { document.pageAtIndex(page_index) }) else {
                    return;
                };
                let view = PageView::of(&page);
                // SAFETY: `annotations` returns NSArray<PDFAnnotation> on a live PDFPage.
                let annotations: Retained<NSArray<AnyObject>> =
                    unsafe { msg_send![&page, annotations] };
                let count = annotations.count();
                for i in 0..count {
                    let annot = annotations.objectAtIndex(i);
                    let subtype: Option<Retained<NSString>> = unsafe { msg_send![&*annot, type] };
                    let Some(subtype) = subtype else {
                        continue;
                    };
                    let subtype_str = subtype.to_string();
                    let kind = match subtype_str.trim_start_matches('/') {
                        "Highlight" => PdfAnnotationKind::Highlight,
                        "Underline" => PdfAnnotationKind::Underline,
                        "Text" => PdfAnnotationKind::Note,
                        _ => continue,
                    };

                    let bounds_page: NSRect = unsafe { msg_send![&*annot, bounds] };
                    let bounds = view.place(bounds_page);
                    let note_raw: Option<Retained<NSString>> =
                        unsafe { msg_send![&*annot, contents] };
                    let note = note_raw
                        .map(|s| unwrap_pdf_text(&s.to_string()))
                        .unwrap_or_default();

                    let (rects, quote) = match kind {
                        PdfAnnotationKind::Highlight | PdfAnnotationKind::Underline => {
                            let quad_page_rects =
                                unsafe { annotation_quad_rects(&annot, bounds_page) };
                            let (page_rects, sheet_rects) = if quad_page_rects.is_empty() {
                                (vec![bounds_page], vec![bounds])
                            } else {
                                let placed: Vec<Rect> = quad_page_rects
                                    .iter()
                                    .map(|r| view.place(*r))
                                    .filter(|r| !r.is_empty())
                                    .collect();
                                (quad_page_rects, placed)
                            };
                            let mut pieces = Vec::new();
                            for r in &page_rects {
                                let piece = unsafe { selection_text_for_rect(&page, *r) };
                                if !piece.trim().is_empty() {
                                    pieces.push(piece);
                                }
                            }
                            let raw_quote = if pieces.is_empty() {
                                unsafe { selection_text_for_rect(&page, bounds_page) }
                            } else {
                                pieces.join("\n")
                            };
                            (sheet_rects, unwrap_pdf_text(&raw_quote))
                        }
                        PdfAnnotationKind::Note => {
                            let rects = if bounds.is_empty() {
                                Vec::new()
                            } else {
                                vec![bounds]
                            };
                            (rects, String::new())
                        }
                    };

                    // Skip completely empty annotations (no text and no note).
                    if quote.is_empty() && note.is_empty() {
                        continue;
                    }
                    out.push(ImportedPdfHighlight {
                        page: page_index,
                        kind,
                        bounds,
                        rects,
                        quote,
                        note,
                    });
                }
            });
        }
        out
    }

    pub(super) fn export_annotated_pdf(
        original: &Path,
        dest: &Path,
        annotations: &[PdfExportMark],
    ) -> io::Result<()> {
        if !original.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("original PDF not found: {}", original.display()),
            ));
        }
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        autoreleasepool(|_| {
            exception::catch(AssertUnwindSafe(|| {
                export_inner(original, dest, annotations)
            }))
            .unwrap_or_else(|_| {
                Err(io::Error::other(
                    "PDFKit raised an exception while exporting",
                ))
            })
        })
    }

    fn export_inner(original: &Path, dest: &Path, annotations: &[PdfExportMark]) -> io::Result<()> {
        let orig_url = NSURL::fileURLWithPath(&NSString::from_str(&original.to_string_lossy()));
        let document = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &orig_url) }
            .ok_or_else(|| io::Error::other("could not open original PDF"))?;
        let (locked, page_count) = unsafe {
            (
                document.isEncrypted() && document.isLocked(),
                document.pageCount(),
            )
        };
        if locked {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "PDF is encrypted and locked",
            ));
        }

        let annot_cls = AnyClass::get(c"PDFAnnotation")
            .ok_or_else(|| io::Error::other("PDFAnnotation class unavailable"))?;
        let color_cls = AnyClass::get(c"NSColor")
            .ok_or_else(|| io::Error::other("NSColor class unavailable"))?;
        let value_cls = AnyClass::get(c"NSValue")
            .ok_or_else(|| io::Error::other("NSValue class unavailable"))?;

        for mark in annotations {
            if mark.page >= page_count {
                continue;
            }
            let Some(page) = (unsafe { document.pageAtIndex(mark.page) }) else {
                continue;
            };
            let view = PageView::of(&page);
            let page_rects: Vec<NSRect> = mark
                .rects
                .iter()
                .filter(|r| !r.is_empty())
                .map(|r| view.unplace(*r))
                .filter(|r| r.size.width > 0. && r.size.height > 0.)
                .collect();
            if page_rects.is_empty() {
                continue;
            }
            let bounds = union_nsrects(&page_rects);
            if bounds.size.width <= 0. || bounds.size.height <= 0. {
                continue;
            }

            let subtype = match mark.kind {
                PdfAnnotationKind::Highlight => NSString::from_str("Highlight"),
                PdfAnnotationKind::Underline => NSString::from_str("Underline"),
                PdfAnnotationKind::Note => NSString::from_str("Text"),
            };

            // SAFETY: PDFAnnotation `-initWithBounds:forType:withProperties:` is standard PDFKit API.
            let annot: Option<Retained<AnyObject>> = unsafe {
                let alloc: *mut AnyObject = msg_send![annot_cls, alloc];
                let raw: *mut AnyObject = msg_send![
                    alloc,
                    initWithBounds: bounds,
                    forType: &*subtype,
                    withProperties: std::ptr::null::<AnyObject>()
                ];
                Retained::from_raw(raw)
            };
            let Some(annot) = annot else {
                continue;
            };

            // Set annotation color using sRGB NSColor.
            let [r, g, b, a] = mark.color.map(|c| f64::from(c.clamp(0.0, 1.0)));
            let ns_color: Retained<AnyObject> = unsafe {
                msg_send![
                    color_cls,
                    colorWithSRGBRed: r,
                    green: g,
                    blue: b,
                    alpha: a
                ]
            };
            unsafe {
                let _: () = msg_send![&*annot, setColor: &*ns_color];
                let _: () = msg_send![&*annot, setShouldDisplay: true];
                let _: () = msg_send![&*annot, setShouldPrint: true];
            }

            // For markup annotations, attach exact per-line quadrilateral points relative to bounds.
            if matches!(
                mark.kind,
                PdfAnnotationKind::Highlight | PdfAnnotationKind::Underline
            ) {
                let mut quad_values: Vec<Retained<NSValue>> =
                    Vec::with_capacity(page_rects.len() * 4);
                for pr in &page_rects {
                    let x0 = pr.origin.x - bounds.origin.x;
                    let y0 = pr.origin.y - bounds.origin.y;
                    let x1 = x0 + pr.size.width;
                    let y1 = y0 + pr.size.height;
                    // PDF spec QuadPoints order: top-left, top-right, bottom-left, bottom-right.
                    for pt in [
                        CGPoint::new(x0, y1),
                        CGPoint::new(x1, y1),
                        CGPoint::new(x0, y0),
                        CGPoint::new(x1, y0),
                    ] {
                        let val: Retained<NSValue> =
                            unsafe { msg_send![value_cls, valueWithPoint: pt] };
                        quad_values.push(val);
                    }
                }
                let quads = NSArray::from_retained_slice(&quad_values);
                unsafe {
                    let _: () = msg_send![&*annot, setQuadrilateralPoints: Some(&*quads)];
                }
            }

            if !mark.note.is_empty() {
                let contents = NSString::from_str(&mark.note);
                unsafe {
                    let _: () = msg_send![&*annot, setContents: Some(&*contents)];
                }
            }

            unsafe {
                let _: () = msg_send![&page, addAnnotation: &*annot];
            }
        }

        let dest_url = NSURL::fileURLWithPath(&NSString::from_str(&dest.to_string_lossy()));
        let ok = unsafe { document.writeToURL(&dest_url) };
        if !ok {
            return Err(io::Error::other(format!(
                "PDFKit could not write annotated PDF to {}",
                dest.display()
            )));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_view_roundtrip(
        x: f64,
        y: f64,
        box_width: f64,
        box_height: f64,
        rotation: isize,
        rect: Rect,
    ) -> Rect {
        let view = PageView {
            x,
            y,
            box_width,
            box_height,
            rotation,
        };
        view.place(view.unplace(rect))
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) use platform::test_view_roundtrip;
