//! EPUB 3 Region-Based Navigation (`data-nav` / `<nav epub:type="region-based">`): manga and
//! fixed-layout panel regions in reading order (`#xywh=percent:x,y,w,h`, `#xywh=pixel:...`, or
//! `#xyn=percent:...`). Kept beside the book's text in `regions.json` so `text.json` and its
//! tokens stay untouched.

use std::collections::HashMap;

use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};

use crate::{BlockKind, Chapter};

/// The format of `regions.json`.
pub const REGIONS_VERSION: u32 = 1;

/// One panel region on a fixed-layout page, in normalized coordinates (`0.0..=1.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelRegion {
    pub chapter: u32,
    /// Paragraph index among `chapter.reading_blocks()` non-empty blocks (matches `BookView` `para`).
    pub para: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// All panel regions of a book in reading order, tied to its chapters' word counts so regions
/// never land on a different text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Regions {
    pub version: u32,
    pub words: Vec<u32>,
    pub panels: Vec<PanelRegion>,
}

impl Regions {
    /// Whether these regions belong to `chapters` (same version, chapter count and words).
    pub fn fits(&self, chapters: &[Chapter]) -> bool {
        self.version == REGIONS_VERSION
            && self.words.len() == chapters.len()
            && self
                .words
                .iter()
                .zip(chapters)
                .all(|(kept, chapter)| *kept == chapter.words() as u32)
    }

    /// The panels on a specific `(chapter, para)` page, with their global indices.
    pub fn on_page(
        &self,
        chapter: usize,
        para: usize,
    ) -> impl Iterator<Item = (usize, &PanelRegion)> {
        self.panels.iter().enumerate().filter(move |(_, panel)| {
            panel.chapter as usize == chapter && panel.para as usize == para
        })
    }
}

/// A panel parsed from a `region-based` nav before its document path is resolved to a chapter
/// and paragraph.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawRegion {
    pub path: String,
    pub coords: Coords,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Coords {
    /// Already normalized to `0.0..=1.0`.
    Percent(f32, f32, f32, f32),
    /// Pixel coordinates on the target page's image/viewport.
    Pixel(f32, f32, f32, f32),
}

fn local_attr<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attr| attr.name() == name)
        .map(|attr| attr.value())
}

fn has_epub_type(node: Node<'_, '_>, wanted: &str) -> bool {
    local_attr(node, "type")
        .is_some_and(|value| value.split_whitespace().any(|word| word == wanted))
}

/// Parses an EPUB 3 media-fragment spatial region (`xywh=percent:...`, `xywh=pixel:...`,
/// `xywh=...`, or `xyn=percent:...` polygon bounding box).
pub(crate) fn parse_fragment(fragment: &str) -> Option<Coords> {
    let fragment = fragment.trim().trim_start_matches('#');
    for part in fragment.split('&') {
        if let Some(rest) = part.strip_prefix("xywh=") {
            let (percent, nums) = if let Some(v) = rest.strip_prefix("percent:") {
                (true, v)
            } else if let Some(v) = rest.strip_prefix("pixel:") {
                (false, v)
            } else {
                (false, rest)
            };
            let vals: Vec<f32> = nums
                .split(',')
                .filter_map(|s| s.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .collect();
            if vals.len() != 4 || vals[2] <= 0. || vals[3] <= 0. {
                continue;
            }
            return Some(if percent {
                let x = (vals[0] / 100.).clamp(0., 1.);
                let y = (vals[1] / 100.).clamp(0., 1.);
                let w = (vals[2] / 100.).clamp(0., 1. - x);
                let h = (vals[3] / 100.).clamp(0., 1. - y);
                if w <= 0. || h <= 0. {
                    continue;
                }
                Coords::Percent(x, y, w, h)
            } else {
                Coords::Pixel(vals[0].max(0.), vals[1].max(0.), vals[2], vals[3])
            });
        }
        if let Some(rest) = part.strip_prefix("xyn=") {
            let (percent, nums) = if let Some(v) = rest.strip_prefix("percent:") {
                (true, v)
            } else if let Some(v) = rest.strip_prefix("pixel:") {
                (false, v)
            } else {
                (false, rest)
            };
            let vals: Vec<f32> = nums
                .split(',')
                .filter_map(|s| s.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .collect();
            if vals.len() < 4 || !vals.len().is_multiple_of(2) {
                continue;
            }
            let (mut min_x, mut min_y, mut max_x, mut max_y) =
                (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for pair in vals.as_chunks::<2>().0 {
                min_x = min_x.min(pair[0]);
                max_x = max_x.max(pair[0]);
                min_y = min_y.min(pair[1]);
                max_y = max_y.max(pair[1]);
            }
            let (w, h) = (max_x - min_x, max_y - min_y);
            if w <= 0. || h <= 0. {
                continue;
            }
            return Some(if percent {
                let x = (min_x / 100.).clamp(0., 1.);
                let y = (min_y / 100.).clamp(0., 1.);
                let w = (w / 100.).clamp(0., 1. - x);
                let h = (h / 100.).clamp(0., 1. - y);
                if w <= 0. || h <= 0. {
                    continue;
                }
                Coords::Percent(x, y, w, h)
            } else {
                Coords::Pixel(min_x.max(0.), min_y.max(0.), w, h)
            });
        }
    }
    None
}

/// Reads `<nav epub:type="region-based">` panel entries from an XHTML nav document.
/// `resolve` turns an `href` into `(book_wide_path, optional_fragment)`.
pub(crate) fn parse_region_nav(
    xml: &str,
    resolve: &dyn Fn(&str) -> (String, Option<String>),
) -> Vec<RawRegion> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(document) = Document::parse_with_options(xml.trim_start_matches('\u{feff}'), options)
    else {
        return Vec::new();
    };
    let Some(nav) = document.descendants().find(|n| {
        n.is_element() && n.tag_name().name() == "nav" && has_epub_type(*n, "region-based")
    }) else {
        return Vec::new();
    };
    let Some(ol) = nav
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "ol")
    else {
        return Vec::new();
    };
    let items: Vec<Node<'_, '_>> = ol
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "li")
        .collect();
    let has_panel_type = items.iter().any(|li| has_epub_type(*li, "panel"));
    let mut found = Vec::new();
    for li in items {
        if has_panel_type && !has_epub_type(li, "panel") {
            continue;
        }
        let Some(link) = li
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "a")
        else {
            continue;
        };
        let Some(href) = link.attribute("href") else {
            continue;
        };
        let (path, fragment) = resolve(href);
        let Some(coords) = fragment.as_deref().and_then(parse_fragment) else {
            continue;
        };
        found.push(RawRegion { path, coords });
    }
    found
}

/// Maps raw regions onto the assembled chapters (before `resolve_links` clears `block.ids`),
/// returning `None` if no panel landed on a fixed-layout page figure.
pub(crate) fn place(chapters: &[Chapter], raw: &[RawRegion]) -> Option<Regions> {
    // Map each document path (from `block.ids`) to its `(chapter, para, width, height)` for the
    // page figure block.
    let mut by_path: HashMap<&str, (u32, u32, u32, u32)> = HashMap::new();
    for (ci, chapter) in chapters.iter().enumerate() {
        let mut para = 0u32;
        for block in chapter
            .reading_blocks()
            .iter()
            .filter(|b| !b.text.trim().is_empty())
        {
            if block.kind == BlockKind::Figure
                && let Some(pic) = block.picture.as_deref()
            {
                for id in &block.ids {
                    if !id.contains('#') {
                        by_path
                            .entry(id.as_str())
                            .or_insert((ci as u32, para, pic.width, pic.height));
                    }
                }
            }
            para += 1;
        }
    }
    let mut panels = Vec::new();
    for item in raw {
        let Some(&(chapter, para, pw, ph)) = by_path.get(item.path.as_str()) else {
            continue;
        };
        let (x, y, w, h) = match item.coords {
            Coords::Percent(x, y, w, h) => (x, y, w, h),
            Coords::Pixel(px, py, rw, rh) => {
                if pw == 0 || ph == 0 {
                    continue;
                }
                let (fw, fh) = (pw as f32, ph as f32);
                let x = (px / fw).clamp(0., 1.);
                let y = (py / fh).clamp(0., 1.);
                let w = (rw / fw).clamp(0., 1. - x);
                let h = (rh / fh).clamp(0., 1. - y);
                if w <= 0. || h <= 0. {
                    continue;
                }
                (x, y, w, h)
            }
        };
        panels.push(PanelRegion {
            chapter,
            para,
            x,
            y,
            w,
            h,
        });
    }
    if panels.is_empty() {
        return None;
    }
    let words = chapters.iter().map(|c| c.words() as u32).collect();
    Some(Regions {
        version: REGIONS_VERSION,
        words,
        panels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, PageSide, Picture};

    const SAMPLE_NAV: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" epub:prefix="" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="region-based">
    <ol>
      <li epub:type="panel">
        <a href="p01.xhtml#xywh=percent:0,0,100,43.5"></a>
        <ol>
          <li epub:type="balloon"><a href="p01.xhtml#xywh=percent:70,10,20,15"></a></li>
        </ol>
      </li>
      <li epub:type="panel">
        <a href="p01.xhtml#xywh=percent:44,43.5,56,22"></a>
      </li>
      <li epub:type="panel">
        <a href="p02.xhtml#xyn=percent:10,20,60,20,60,80,10,80"></a>
      </li>
    </ol>
  </nav>
</body>
</html>"#;

    #[test]
    fn parses_haruko_style_region_nav_and_ignores_nested_balloons() {
        let raw = parse_region_nav(SAMPLE_NAV, &|href| {
            let (p, f) = href.split_once('#').unwrap();
            (format!("OPS/xhtml/{p}"), Some(f.to_string()))
        });
        assert_eq!(raw.len(), 3);
        assert_eq!(raw[0].path, "OPS/xhtml/p01.xhtml");
        assert_eq!(raw[0].coords, Coords::Percent(0., 0., 1., 0.435));
        assert_eq!(raw[2].path, "OPS/xhtml/p02.xhtml");
        assert_eq!(raw[2].coords, Coords::Percent(0.1, 0.2, 0.5, 0.6));
    }

    #[test]
    fn places_regions_on_fixed_pages_and_checks_fits() {
        let raw = parse_region_nav(SAMPLE_NAV, &|href| {
            let (p, f) = href.split_once('#').unwrap();
            (format!("OPS/xhtml/{p}"), Some(f.to_string()))
        });
        let mut p1 = Block::figure(Picture {
            file: "p1.jpg".into(),
            alt: String::new(),
            width: 600,
            height: 837,
            page: Some(PageSide::Left),
        });
        p1.ids.push("OPS/xhtml/p01.xhtml".into());
        let mut p2 = Block::figure(Picture {
            file: "p2.jpg".into(),
            alt: String::new(),
            width: 600,
            height: 837,
            page: Some(PageSide::Right),
        });
        p2.ids.push("OPS/xhtml/p02.xhtml".into());
        let chapters = vec![Chapter {
            title: "Manga".into(),
            blocks: vec![p1, p2],
            depth: 0,
            section: None,
        }];
        let placed = place(&chapters, &raw).expect("regions");
        assert_eq!(placed.panels.len(), 3);
        assert_eq!((placed.panels[0].chapter, placed.panels[0].para), (0, 0));
        assert_eq!((placed.panels[1].chapter, placed.panels[1].para), (0, 0));
        assert_eq!((placed.panels[2].chapter, placed.panels[2].para), (0, 1));
        assert!(placed.fits(&chapters));
        assert!(!placed.fits(&[]));
    }

    #[test]
    fn parses_pixel_fragments_normalized_by_picture_size() {
        assert_eq!(
            parse_fragment("xywh=pixel:100,200,300,400"),
            Some(Coords::Pixel(100., 200., 300., 400.))
        );
        assert_eq!(
            parse_fragment("xywh=0,0,50,50"),
            Some(Coords::Pixel(0., 0., 50., 50.))
        );
        assert_eq!(parse_fragment("xywh=percent:10,20,0,50"), None);
    }
}
