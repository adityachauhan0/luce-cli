//! A film's captions: the book's `<track>` files, WebVTT or TTML (timed text), read into cues.
//! Only subtitles and captions; descriptions, chapters and metadata tracks aren't shown.

use serde::{Deserialize, Serialize};

/// One captions track a film carries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// Its file as the markup gave it, while a document is read; empty once read.
    #[serde(skip)]
    pub src: String,
    /// What it's called (`label`), else its language.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Its language (`srclang`), as given.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lang: String,
    /// The book asked for it to show (`default`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    pub cues: Vec<Cue>,
}

/// A line of captions and when it shows, in milliseconds from the film's start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cue {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// At most this many cues a track, and this long a cue, from a file the book gives.
const MAX_CUES: usize = 5000;
const MAX_CUE: usize = 400;

/// The cues a captions file holds, WebVTT or TTML, in time order. Empty when it's neither or
/// holds none.
pub fn read(bytes: &[u8]) -> Vec<Cue> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut cues = if text.trim_start().starts_with("WEBVTT") {
        webvtt(text)
    } else if text.contains("<tt") {
        ttml(text)
    } else {
        Vec::new()
    };
    cues.retain(|cue| cue.end > cue.start && !cue.text.is_empty());
    cues.sort_by_key(|cue| cue.start);
    cues.truncate(MAX_CUES);
    cues
}

/// The cue showing at `ms`, if any.
pub fn at(cues: &[Cue], ms: u32) -> Option<&Cue> {
    let after = cues.partition_point(|cue| cue.start <= ms);
    cues[..after].iter().rev().take(4).find(|cue| ms < cue.end)
}

/// `hh:mm:ss.fff` or `mm:ss.fff` (WebVTT), or TTML's clock time (`hh:mm:ss.ff`, `hh:mm:ss:ff`
/// frames taken as 30 a second) and offset time (`12.5s`, `400ms`, `2m`, `1h`).
fn clock(text: &str) -> Option<u32> {
    let text = text.trim();
    for (unit, scale) in [("ms", 1.), ("s", 1000.), ("m", 60_000.), ("h", 3_600_000.)] {
        if let Some(number) = text.strip_suffix(unit)
            && let Ok(value) = number.parse::<f64>()
        {
            return (value >= 0.).then(|| (value * scale).round() as u32);
        }
    }
    let parts: Vec<&str> = text.split(':').collect();
    let (h, m, s, frames) = match parts.as_slice() {
        [m, s] => ("0", *m, *s, None),
        [h, m, s] => (*h, *m, *s, None),
        [h, m, s, f] => (*h, *m, *s, Some(*f)),
        _ => return None,
    };
    let h: u64 = h.parse().ok()?;
    let m: u64 = m.parse().ok()?;
    let s: f64 = s.replace(',', ".").parse().ok()?;
    let f: f64 = frames.map_or(Ok(0.), str::parse).ok()?;
    if m >= 60 || !(0. ..60.).contains(&s) {
        return None;
    }
    let ms = (h * 3600 + m * 60) as f64 * 1000. + s * 1000. + f * 1000. / 30.;
    (ms <= u32::MAX as f64).then(|| ms.round() as u32)
}

/// A cue's words, with tags (`<v Speaker>`, `<i>`, `<c.x>`, `<br/>`) and entities as text,
/// lines joined by a line break, held to `MAX_CUE` characters.
fn words(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in text.chars() {
        match (in_tag, c) {
            (false, '<') => {
                in_tag = true;
                tag.clear();
            }
            (true, '>') => {
                in_tag = false;
                if tag.trim_start_matches('/').starts_with("br") {
                    out.push('\n');
                }
            }
            (true, c) => tag.push(c),
            (false, c) => out.push(c),
        }
    }
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let lines: Vec<String> = out
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n").chars().take(MAX_CUE).collect()
}

fn webvtt(text: &str) -> Vec<Cue> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().skip_while(|line| !line.contains("-->"));
        let Some(timing) = lines.next() else {
            continue;
        };
        let Some((from, to)) = timing.split_once("-->") else {
            continue;
        };
        // Settings follow the end time: `00:01.000 --> 00:04.000 line:0 align:start`.
        let to = to.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (clock(from), clock(to)) else {
            continue;
        };
        let body: Vec<&str> = lines.collect();
        cues.push(Cue {
            start,
            end,
            text: words(&body.join("\n")),
        });
    }
    cues
}

fn ttml(text: &str) -> Vec<Cue> {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    let mut cues = Vec::new();
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        let Some(start) = p.attribute("begin").and_then(clock) else {
            continue;
        };
        let end = match (
            p.attribute("end").and_then(clock),
            p.attribute("dur").and_then(clock),
        ) {
            (Some(end), _) => end,
            (None, Some(dur)) => start.saturating_add(dur),
            (None, None) => continue,
        };
        let mut said = String::new();
        for node in p.descendants() {
            if node.is_text() {
                said.push_str(node.text().unwrap_or(""));
            } else if node.tag_name().name() == "br" {
                said.push('\n');
            }
        }
        let text = said
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .chars()
            .take(MAX_CUE)
            .collect();
        cues.push(Cue { start, end, text });
        if cues.len() > MAX_CUES {
            break;
        }
    }
    cues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webvtt_cues_with_settings_tags_and_short_clocks() {
        let vtt = "\u{feff}WEBVTT - shared\r\n\r\nNOTE a note\r\n\r\n1\r\n00:00:00.000 --> 00:00:05.000\r\nWhat does it mean\r\n\r\n\
                   00:05.500 --> 00:08.000 line:0 align:start\n<v Joi>A <i>shared</i> culture</v>\nsecond &amp; line\n\n\
                   bad --> worse\nskipped\n";
        let cues = read(vtt.as_bytes());
        assert_eq!(
            cues,
            vec![
                Cue {
                    start: 0,
                    end: 5000,
                    text: "What does it mean".into()
                },
                Cue {
                    start: 5500,
                    end: 8000,
                    text: "A shared culture\nsecond & line".into()
                },
            ]
        );
        assert_eq!(at(&cues, 4999).map(|c| c.start), Some(0));
        assert_eq!(at(&cues, 5200), None);
        assert_eq!(at(&cues, 6000).map(|c| c.start), Some(5500));
        assert_eq!(at(&cues, 9000), None);
    }

    #[test]
    fn ttml_cues_by_begin_and_dur_or_end() {
        let tt = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/2006/04/ttaf1"><head/><body><div>
  <p begin="00:00:00.00" dur="00:00:05.00">What does it mean to be human?</p>
  <p begin="5s" end="8.25s">One<br/>two  words</p>
  <p begin="00:00:10:15" dur="1000ms"><span>Frames</span></p>
  <p>no time</p>
</div></body></tt>"#;
        let cues = read(tt.as_bytes());
        assert_eq!(cues.len(), 3);
        assert_eq!(
            cues[0],
            Cue {
                start: 0,
                end: 5000,
                text: "What does it mean to be human?".into()
            }
        );
        assert_eq!(
            cues[1],
            Cue {
                start: 5000,
                end: 8250,
                text: "One\ntwo words".into()
            }
        );
        assert_eq!((cues[2].start, cues[2].end), (10500, 11500));
    }

    #[test]
    fn anything_else_has_no_cues() {
        assert!(read(b"").is_empty());
        assert!(read(b"1\n00:00:01,000 --> 00:00:02,000\nan srt").is_empty());
        assert!(read(b"<html><p begin='1s' end='2s'>x</p></html>").is_empty());
    }
}
