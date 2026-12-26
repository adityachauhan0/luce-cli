//! EPUB 3 media overlays: a book's own recorded narration, and which words each stretch of it
//! says. Read from the package's SMIL files and laid onto the reader's tokens, so the lit line
//! can follow a human narrator word by word.
//!
//! What comes out is an [`Overlay`]: the audio files by their names in the EPUB, and clips in
//! reading order, each a run of a chapter's tokens (as `layout::tokens_of` counts them) and the
//! milliseconds of a file that say them. Luce keeps it as `overlay.json` beside `text.json`,
//! which it never touches.

use std::collections::HashMap;

use roxmltree::Document;
use serde::{Deserialize, Serialize};

use crate::{Chapter, words};

/// The shape of `overlay.json`. Raised only if what's there changes meaning.
pub const OVERLAY_VERSION: u32 = 1;

/// A book's narration laid onto its tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overlay {
    pub version: u32,
    /// Who reads it, as the package names them (`media:narrator`, else a contributor in the
    /// narrator's role).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrator: Option<String>,
    /// The audio files, as entries of the EPUB.
    pub audio: Vec<String>,
    /// In reading order.
    pub clips: Vec<OverlayClip>,
    /// Each chapter's words (`Chapter::words`) in the text the clips were laid on: a text that
    /// doesn't match isn't narrated by them.
    #[serde(default)]
    pub words: Vec<u32>,
}

/// One stretch of narration and the words it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayClip {
    pub chapter: u32,
    /// First and last token said, inclusive, in the chapter's reading tokens. Both 0 for a title.
    pub first: u32,
    pub last: u32,
    /// It says the heading the chapter's opener shows (`Chapter::reading_blocks` leaves it out
    /// of the tokens).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub title: bool,
    /// Index into `Overlay::audio`.
    pub audio: u32,
    /// Milliseconds into the file. `end` is `u32::MAX` when the clip runs to the file's end.
    pub begin: u32,
    pub end: u32,
}

impl Overlay {
    /// Whether the clips were laid on this text.
    pub fn fits(&self, chapters: &[Chapter]) -> bool {
        self.words.len() == chapters.len()
            && chapters
                .iter()
                .zip(&self.words)
                .all(|(chapter, words)| chapter.words() as u32 == *words)
    }

    /// The chapters it narrates, each once, in order.
    pub fn chapters(&self) -> Vec<u32> {
        let mut found: Vec<u32> = self.clips.iter().map(|clip| clip.chapter).collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// A `<par>` as the SMIL file gives it, its paths resolved to entries of the EPUB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawClip {
    /// The text it says: `path#id`, or `path` for a whole document.
    pub text: String,
    pub audio: String,
    pub begin: u32,
    pub end: Option<u32>,
}

/// Reads one SMIL file. `resolve(src)` turns a `src` into an entry path with its fragment, as
/// `path#id` or `path`. A `par` with no text or no audio is passed over, as is a file that isn't
/// XML.
pub(crate) fn parse_smil(text: &str, resolve: &dyn Fn(&str) -> String) -> Vec<RawClip> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(document) = Document::parse_with_options(text.trim_start_matches('\u{feff}'), options)
    else {
        return Vec::new();
    };
    let mut clips = Vec::new();
    for par in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "par")
    {
        let child = |name: &str| {
            par.children()
                .find(|node| node.is_element() && node.tag_name().name() == name)
        };
        let (Some(text), Some(audio)) = (child("text"), child("audio")) else {
            continue;
        };
        let (Some(text_src), Some(audio_src)) = (text.attribute("src"), audio.attribute("src"))
        else {
            continue;
        };
        let begin = audio.attribute("clipBegin").map_or(Some(0), clock);
        let end = audio.attribute("clipEnd").map(clock);
        let (Some(begin), end) = (begin, end) else {
            continue;
        };
        let end = match end {
            Some(Some(end)) if end > begin => Some(end),
            Some(_) => continue,
            None => None,
        };
        clips.push(RawClip {
            text: resolve(text_src.trim()),
            audio: resolve(audio_src.trim())
                .split('#')
                .next()
                .unwrap_or_default()
                .to_string(),
            begin,
            end,
        });
    }
    clips
}

/// A SMIL clock value in milliseconds: `h:mm:ss.fff`, `mm:ss.fff`, or a count with a metric
/// (`12.5s`, `500ms`, `2min`, `1h`; seconds when it has none). `None` when it isn't one.
pub fn clock(value: &str) -> Option<u32> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let seconds = if value.contains(':') {
        let parts: Vec<&str> = value.split(':').collect();
        if parts.len() > 3 {
            return None;
        }
        let mut total = 0.0f64;
        for (index, part) in parts.iter().enumerate() {
            let last = index + 1 == parts.len();
            let number: f64 = if last {
                part.parse().ok()?
            } else {
                part.parse::<u32>().ok()?.into()
            };
            if number < 0.0 || (index > 0 && number >= 60.0) {
                return None;
            }
            total = total * 60.0 + number;
        }
        total
    } else {
        let split = value
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(value.len());
        let (number, metric) = value.split_at(split);
        let number: f64 = number.trim().parse().ok()?;
        let scale = match metric.trim() {
            "" | "s" => 1.0,
            "ms" => 0.001,
            "min" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        number * scale
    };
    (seconds.is_finite() && seconds >= 0.0 && seconds < f64::from(u32::MAX) / 1000.0)
        .then(|| (seconds * 1000.0).round() as u32)
}

/// Where an id lands once a book is assembled: a block of a chapter, and the bytes of the
/// block's text its element held, when it held text there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Landing {
    chapter: usize,
    block: usize,
    bytes: Option<(usize, usize)>,
}

/// Lays clips onto the chapters' tokens. Call before `resolve_links` clears the parse-time ids.
/// Clips whose text lands nowhere (a page left out) are dropped; `None` when none land.
pub(crate) fn place(
    chapters: &[Chapter],
    raw: &[RawClip],
    narrator: Option<String>,
) -> Option<Overlay> {
    if raw.is_empty() {
        return None;
    }
    let mut at: HashMap<&str, Landing> = HashMap::new();
    for (chapter, found) in chapters.iter().enumerate() {
        for (block, found) in found.blocks.iter().enumerate() {
            for span in &found.spans {
                at.entry(span.id.as_str()).or_insert(Landing {
                    chapter,
                    block,
                    bytes: Some((
                        span.start as usize,
                        if span.end == u32::MAX {
                            usize::MAX
                        } else {
                            span.end as usize
                        },
                    )),
                });
            }
        }
    }
    for (chapter, found) in chapters.iter().enumerate() {
        for (block, found) in found.blocks.iter().enumerate() {
            for id in &found.ids {
                at.entry(id.as_str()).or_insert(Landing {
                    chapter,
                    block,
                    bytes: None,
                });
            }
        }
    }
    let mut audio: Vec<String> = Vec::new();
    // Each clip, and whether its last token is known or runs to the next clip.
    let mut placed: Vec<(OverlayClip, bool)> = Vec::new();
    for clip in raw {
        let whole = clip.text.split('#').next().unwrap_or_default();
        let Some(landing) = at.get(clip.text.as_str()).or_else(|| at.get(whole)) else {
            continue;
        };
        let file = match audio.iter().position(|name| *name == clip.audio) {
            Some(index) => index,
            None => {
                audio.push(clip.audio.clone());
                audio.len() - 1
            }
        };
        let chapter = &chapters[landing.chapter];
        let skipped = chapter.blocks.len() - chapter.reading_blocks().len();
        let mut made = OverlayClip {
            chapter: landing.chapter as u32,
            first: 0,
            last: 0,
            title: false,
            audio: file as u32,
            begin: clip.begin,
            end: clip.end.unwrap_or(u32::MAX),
        };
        if landing.block < skipped {
            made.title = true;
            placed.push((made, true));
            continue;
        }
        let before: usize = chapter.blocks[skipped..landing.block]
            .iter()
            .map(|block| words::count(&block.text))
            .sum();
        let pieces = words::pieces(&chapter.blocks[landing.block].text);
        if pieces.is_empty() {
            continue;
        }
        let (first, last) = match landing.bytes {
            // Its element ran on past this block: it says up to the next clip.
            Some((start, usize::MAX)) => match pieces.iter().position(|p| p.range.end > start) {
                Some(first) => (first, None),
                None => continue,
            },
            Some((start, end)) => {
                let first = pieces.iter().position(|piece| piece.range.end > start);
                let last = pieces.iter().rposition(|piece| piece.range.start < end);
                match (first, last) {
                    (Some(first), Some(last)) if first <= last => (first, Some(last)),
                    _ => continue,
                }
            }
            None => (0, None),
        };
        made.first = (before + first) as u32;
        made.last = (before + last.unwrap_or(first)) as u32;
        placed.push((made, last.is_some()));
    }
    // A clip whose element held no text of its own (an id on a paragraph, a section) runs to
    // where the next clip in its chapter starts, or the chapter's end.
    for index in 0..placed.len() {
        let (clip, known) = placed[index];
        if known {
            continue;
        }
        let chapter = clip.chapter;
        let next = placed[index + 1..]
            .iter()
            .find(|(next, _)| next.chapter == chapter && !next.title && next.first > clip.first)
            .map(|(next, _)| next.first - 1);
        let tokens = chapters[chapter as usize]
            .reading_blocks()
            .iter()
            .map(|block| words::count(&block.text))
            .sum::<usize>() as u32;
        placed[index].0.last = next.unwrap_or(tokens.saturating_sub(1)).max(clip.first);
    }
    // A clip with no end runs to the next clip of its file, else the file's end.
    for index in 0..placed.len() {
        if placed[index].0.end != u32::MAX {
            continue;
        }
        let (file, begin) = (placed[index].0.audio, placed[index].0.begin);
        if let Some((next, _)) = placed[index + 1..]
            .iter()
            .find(|(next, _)| next.audio == file && next.begin > begin)
        {
            placed[index].0.end = next.begin;
        }
    }
    let clips: Vec<OverlayClip> = placed.into_iter().map(|(clip, _)| clip).collect();
    (!clips.is_empty()).then(|| Overlay {
        version: OVERLAY_VERSION,
        narrator,
        audio,
        clips,
        words: chapters
            .iter()
            .map(|chapter| chapter.words() as u32)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_values_in_every_form() {
        assert_eq!(clock("0:00:24.500"), Some(24_500));
        assert_eq!(clock("1:02:03.25"), Some(3_723_250));
        assert_eq!(clock("02:30"), Some(150_000));
        assert_eq!(clock("02:30.5"), Some(150_500));
        assert_eq!(clock("1.979"), Some(1_979));
        assert_eq!(clock("12.5s"), Some(12_500));
        assert_eq!(clock("500ms"), Some(500));
        assert_eq!(clock("2min"), Some(120_000));
        assert_eq!(clock("1.5h"), Some(5_400_000));
        assert_eq!(clock(" 3 "), Some(3_000));
        for bad in ["", "abc", "1:2:3:4", "0:61:00", "12furlongs", "-3", "1:-2"] {
            assert_eq!(clock(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_smil_file_gives_its_clips_in_order() {
        let smil = r#"<?xml version="1.0"?>
<smil xmlns="http://www.w3.org/ns/SMIL" version="3.0"><body>
  <seq epub:textref="c1.xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
    <par id="h"><text src="c1.xhtml#h1"/><audio src="../audio/a.mp4" clipBegin="0:00:24.500" clipEnd="0:00:29.268"/></par>
    <seq><par><text src="c1.xhtml#w1"/><audio src="../audio/a.mp4" clipBegin="29.268s" clipEnd="29441ms"/></par></seq>
    <par><text src="c1.xhtml#nothing"/></par>
    <par><text src="c1.xhtml#late"/><audio src="../audio/a.mp4" clipBegin="40"/></par>
    <par><text src="c1.xhtml#backwards"/><audio src="../audio/a.mp4" clipBegin="50" clipEnd="49"/></par>
  </seq></body></smil>"#;
        let resolve = |src: &str| format!("OPS/{src}").replace("OPS/../", "");
        let clips = parse_smil(smil, &resolve);
        assert_eq!(
            clips,
            vec![
                RawClip {
                    text: "OPS/c1.xhtml#h1".into(),
                    audio: "audio/a.mp4".into(),
                    begin: 24_500,
                    end: Some(29_268),
                },
                RawClip {
                    text: "OPS/c1.xhtml#w1".into(),
                    audio: "audio/a.mp4".into(),
                    begin: 29_268,
                    end: Some(29_441),
                },
                RawClip {
                    text: "OPS/c1.xhtml#late".into(),
                    audio: "audio/a.mp4".into(),
                    begin: 40_000,
                    end: None,
                },
            ]
        );
        assert!(parse_smil("not xml <", &resolve).is_empty());
    }
}
