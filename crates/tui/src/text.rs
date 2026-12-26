//! What text is made of: the clusters a person sees as one letter, words, sentences, and where a
//! line may end. Positions are UTF-8 bytes throughout, as everywhere in Luce.

use std::ops::Range;

use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

/// Cells a tab takes.
const TAB: u16 = 4;

/// Cells one cluster takes on screen.
pub fn width_of(cluster: &str) -> u16 {
    match cluster {
        "\t" => TAB,
        _ if cluster.starts_with(char::is_control) => 0,
        _ => cluster.width().min(2) as u16,
    }
}

pub fn width(text: &str) -> u16 {
    text.graphemes(true)
        .map(width_of)
        .fold(0, u16::saturating_add)
}

/// `text` cut to `room` cells, with an ellipsis when something was left out.
pub fn cut(text: &str, room: u16) -> String {
    if width(text) <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for cluster in text.graphemes(true) {
        let wide = width_of(cluster);
        if used + wide + 1 > room {
            break;
        }
        used += wide;
        out.push_str(cluster);
    }
    let kept = out.trim_end().len();
    out.truncate(kept);
    if room > 0 {
        out.push('…');
    }
    out
}

/// The nearest place at or before `at` where a caret may stand.
pub fn settle(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    if cursor.is_boundary(text, 0).unwrap_or(true) {
        at
    } else {
        before(text, at)
    }
}

pub fn before(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true)
        .prev_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(0)
}

pub fn after(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true)
        .next_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(text.len())
}

/// Every word, without the spaces and stops between.
pub fn words(text: &str) -> impl DoubleEndedIterator<Item = Range<usize>> {
    text.unicode_word_indices()
        .map(|(at, word)| at..at + word.len())
}

/// Titles whose stop doesn't end a sentence.
const SHORT: [&str; 13] = [
    "Mr.", "Mrs.", "Ms.", "Dr.", "St.", "Prof.", "Rev.", "Capt.", "Col.", "Gen.", "No.", "vs.",
    "Sr.",
];

/// Every sentence, without the space after it.
pub fn sentences(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut joins = false;
    for (at, piece) in text.split_sentence_bound_indices() {
        let end = at + piece.trim_end().len();
        if end == at {
            continue;
        }
        match out.last_mut() {
            Some(last) if joins => last.end = end,
            _ => out.push(at..end),
        }
        let last = text[..end].rsplit(char::is_whitespace).next().unwrap_or("");
        let last = last.trim_start_matches(|c: char| !c.is_alphanumeric());
        // "J. R. R. Tolkien": a single letter and its stop.
        let initial = last.chars().count() == 2
            && last.ends_with('.')
            && last.starts_with(char::is_uppercase);
        joins = SHORT.contains(&last) || initial;
    }
    out
}

/// The word, or whatever stands there, that a double click means.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    let mut last = 0..0;
    for (start, piece) in text.split_word_bound_indices() {
        last = start..start + piece.len();
        if at < last.end {
            break;
        }
    }
    last
}

pub fn word_before(text: &str, at: usize) -> usize {
    words(text)
        .rev()
        .find(|word| word.start < at)
        .map_or(0, |word| word.start)
}

pub fn word_after(text: &str, at: usize) -> usize {
    words(text)
        .find(|word| word.end > at)
        .map_or(text.len(), |word| word.end)
}

/// Breaks text into lines no wider than `width` cells, `first` for the first one. Lines join up:
/// each starts where the last ended, so every byte is on one. Spaces at the end of a line hang
/// past the edge. A word wider than a line is broken where it must be.
pub fn wrap(text: &str, first: u16, width: u16) -> Vec<Range<usize>> {
    let (first, width) = (first.max(2), width.max(2));
    let mut out = Vec::new();
    let (mut start, mut used, mut room) = (0, 0u16, first);
    let mut from = 0;
    let mut forced = false;
    for (to, kind) in linebreaks(text) {
        let piece = &text[from..to];
        let bare = piece.trim_end().len();
        let wide = self::width(&piece[..bare]);
        let whole = self::width(piece);
        if used > 0 && used.saturating_add(wide) > room {
            out.push(start..from);
            (start, used, room) = (from, 0, width);
        }
        if wide > room {
            for (at, cluster) in piece.grapheme_indices(true) {
                let wide = width_of(cluster);
                if at < bare && used > 0 && used + wide > room {
                    out.push(start..from + at);
                    (start, used, room) = (from + at, 0, width);
                }
                used += wide;
            }
        } else {
            used = used.saturating_add(whole);
        }
        from = to;
        // The end of the text counts as a forced break, but only a real one starts a new line.
        forced = kind == BreakOpportunity::Mandatory
            && text[..to].ends_with([
                '\n', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}', '\r', '\u{85}',
            ]);
        if forced {
            out.push(start..to);
            (start, used, room) = (to, 0, width);
        }
    }
    if start < text.len() || out.is_empty() || forced {
        out.push(start..text.len());
    }
    out
}

/// Whether the letters around a byte stand from right to left.
pub fn reads_left(text: &str, at: usize) -> bool {
    if !has_rtl(text) {
        return false;
    }
    let info = unicode_bidi::BidiInfo::new(text, None);
    let near = if at < text.len() {
        at
    } else {
        before(text, at)
    };
    info.levels.get(near).is_some_and(|level| level.is_rtl())
}

pub fn has_rtl(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, width: u16) -> Vec<&str> {
        wrap(text, width, width)
            .into_iter()
            .map(|line| &text[line])
            .collect()
    }

    #[test]
    fn lines_hold_whole_words_and_every_byte() {
        let text = "Alice was beginning to get very tired of sitting by her sister";
        let got = lines(text, 20);
        assert!(
            got.iter().all(|line| width(line.trim_end()) <= 20),
            "{got:?}"
        );
        assert_eq!(got.concat(), text);
        assert_eq!(got[0], "Alice was beginning ");
        assert_eq!(lines("", 20), [""]);
    }

    #[test]
    fn long_words_and_wide_letters_break() {
        assert_eq!(
            lines("incomprehensibilities", 8),
            ["incompre", "hensibil", "ities"]
        );
        assert_eq!(
            lines("吾輩は猫である。名前はまだ無い。", 10),
            ["吾輩は猫で", "ある。名前", "はまだ無", "い。"]
        );
    }

    #[test]
    fn a_new_line_at_the_end_is_a_line() {
        assert_eq!(lines("a\nb", 9), ["a\n", "b"]);
        assert_eq!(lines("a\n", 9), ["a\n", ""]);
    }

    #[test]
    fn clusters_stay_whole() {
        let family = "a👨‍👩‍👧e\u{301}";
        assert_eq!(after(family, 1), 1 + "👨‍👩‍👧".len());
        assert_eq!(before(family, family.len()), family.len() - 3);
        assert_eq!(settle(family, 7), 1);
        assert_eq!(width(family), 4);
    }

    #[test]
    fn sentences_pass_titles() {
        let text = "“Mr. Bennet!” said J. R. Smith. She left.  Then rain.";
        let got: Vec<_> = sentences(text).into_iter().map(|at| &text[at]).collect();
        assert_eq!(got.last(), Some(&"Then rain."));
        assert!(
            got.iter().any(|one| one.ends_with("J. R. Smith.")),
            "{got:?}"
        );
    }

    #[test]
    fn cut_says_so() {
        assert_eq!(cut("The Yellow Wallpaper", 11), "The Yellow…");
        assert_eq!(cut("short", 11), "short");
    }
}
