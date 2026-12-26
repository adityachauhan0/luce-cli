//! What a token is: the one definition the reader, its counts and its marks share.
//!
//! Text with spaces is split at its spaces, exactly as `split_whitespace` does, so a Latin book's
//! tokens are what they always were. Scripts that write no spaces are cut further, where a line
//! may end: Chinese and Japanese at the break opportunities of UAX #14, held by kinsoku so that
//! no line starts with 、。」） and no line ends with 「（; Thai, Lao, Khmer and Burmese, which need
//! a dictionary for their words, between grapheme clusters, so a line never runs off the column.

use std::ops::Range;

use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

/// One token of a text: where it lies, and whether a space follows it there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub range: Range<usize>,
    /// True when whitespace follows before the next token. False for the last token, and between
    /// two tokens cut from one run of Chinese, Japanese or Thai.
    pub spaced: bool,
}

/// Whether a text reads right to left: its first strong letter is Hebrew, Arabic, Syriac,
/// Thaana or N'Ko (the Unicode bidi rule for a paragraph, P2, for the scripts books use).
/// Digits and punctuation have no say; a text with no letters is left to right.
pub fn right_to_left(text: &str) -> bool {
    for c in text.chars() {
        let code = c as u32;
        let rtl = matches!(code,
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF);
        if rtl && c.is_alphabetic() {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

/// The tokens of a text, in order.
pub fn pieces(text: &str) -> Vec<Piece> {
    let mut found = Vec::new();
    let mut chunks = chunks(text).peekable();
    while let Some(chunk) = chunks.next() {
        let start = chunk.as_ptr() as usize - text.as_ptr() as usize;
        let cuts = cut(chunk);
        let last = cuts.len() - 1;
        for (index, range) in cuts.into_iter().enumerate() {
            found.push(Piece {
                range: start + range.start..start + range.end,
                spaced: index == last && chunks.peek().is_some(),
            });
        }
    }
    found
}

/// The tokens of a text, as words.
pub fn split(text: &str) -> Vec<&str> {
    pieces(text)
        .into_iter()
        .map(|piece| &text[piece.range])
        .collect()
}

/// How many tokens a text holds.
pub fn count(text: &str) -> usize {
    chunks(text).map(|chunk| cut(chunk).len()).sum()
}

fn chunks(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
}

/// Cuts one run of text with no whitespace into tokens. A run with nothing in a script that
/// writes no spaces stays whole, and so does an empty one.
pub fn cut(chunk: &str) -> Vec<Range<usize>> {
    if !chunk.chars().any(|c| unspaced(c) || complex(c)) {
        return vec![0..chunk.len()];
    }
    let mut cuts = Vec::new();
    let mut start = 0;
    let allowed: Vec<usize> = linebreaks(chunk)
        .filter(|(_, kind)| *kind == BreakOpportunity::Allowed)
        .map(|(at, _)| at)
        .collect();
    let clusters: Vec<usize> = chunk
        .grapheme_indices(true)
        .map(|(at, _)| at)
        .skip(1)
        .collect();
    for at in clusters {
        let before = chunk[..at].chars().next_back().unwrap_or(' ');
        let after = chunk[at..].chars().next().unwrap_or(' ');
        if may_break(before, after, || allowed.binary_search(&at).is_ok()) {
            cuts.push(start..at);
            start = at;
        }
    }
    cuts.push(start..chunk.len());
    cuts
}

/// Whether a line may end between two characters inside a run with no space. Only next to a
/// character of a script that writes no spaces: between two letters of any other, never.
fn may_break(before: char, after: char, uax14: impl FnOnce() -> bool) -> bool {
    if no_start(after) || no_end(before) {
        return false;
    }
    if complex(before) || complex(after) {
        // Thai and its neighbours: any cluster, but not after a vowel written before its
        // consonant, which belongs to what follows.
        return !leading_vowel(before);
    }
    (unspaced(before) || unspaced(after)) && uax14()
}

/// Chinese, Japanese and the punctuation and forms they are written with: set without spaces,
/// and about twice as wide as a Latin letter.
pub fn unspaced(c: char) -> bool {
    matches!(c,
        '\u{2e80}'..='\u{2fdf}'     // radicals
        | '\u{2ff0}'..='\u{2fff}'   // ideographic description
        | '\u{3000}'..='\u{303f}'   // CJK symbols and punctuation
        | '\u{3040}'..='\u{309f}'   // hiragana
        | '\u{30a0}'..='\u{30ff}'   // katakana
        | '\u{3100}'..='\u{312f}'   // bopomofo
        | '\u{3190}'..='\u{31ff}'   // kanbun, bopomofo extended, strokes, katakana extension
        | '\u{3200}'..='\u{33ff}'   // enclosed and compatibility
        | '\u{3400}'..='\u{4dbf}'   // extension A
        | '\u{4e00}'..='\u{9fff}'   // unified ideographs
        | '\u{f900}'..='\u{faff}'   // compatibility ideographs
        | '\u{fe30}'..='\u{fe4f}'   // compatibility forms
        | '\u{ff00}'..='\u{ffef}'   // halfwidth and fullwidth forms
        | '\u{20000}'..='\u{3ffff}' // extensions B onwards
    )
}

/// Whether a line break between two characters is no space in the text: both are of scripts
/// set without spaces, so a file hard-wrapped there joins them touching.
pub fn joins_touching(before: char, after: char) -> bool {
    let touching = |c| unspaced(c) || complex(c);
    touching(before) && touching(after)
}

/// Scripts whose words need a dictionary to find: Thai, Lao, Burmese and Khmer.
fn complex(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}')
}

/// Thai and Lao vowels written before the consonant they follow in speech.
fn leading_vowel(c: char) -> bool {
    matches!(c, '\u{0e40}'..='\u{0e44}' | '\u{0ec0}'..='\u{0ec4}')
}

/// Kinsoku: what may not start a line. Closing brackets and quotes, stops and commas, the long
/// vowel mark, iteration marks and small kana.
fn no_start(c: char) -> bool {
    matches!(c,
        '、' | '。' | '，' | '．' | '：' | '；' | '？' | '！' | '‼' | '⁇' | '⁈' | '⁉' | '・'
        | 'ー' | '～' | '〜' | '…' | '‥' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | '々' | '〻' | '゛' | '゜'
        | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ'
        | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ'
        | '\u{31f0}'..='\u{31ff}'
        | '）' | '〕' | '］' | '｝' | '〉' | '》' | '」' | '』' | '】' | '〙' | '〗' | '〟'
        | '’' | '”' | '｠' | '»' | ')' | ']' | '}' | ',' | '.' | ':' | ';' | '?' | '!'
        | '｡' | '｣' | '､' | '･' | 'ｰ' | '\u{ff67}'..='\u{ff6f}'
        | 'ๆ' | 'ฯ'
    )
}

/// Kinsoku: what may not end a line. Opening brackets and quotes.
fn no_end(c: char) -> bool {
    matches!(
        c,
        '（' | '〔'
            | '［'
            | '｛'
            | '〈'
            | '《'
            | '「'
            | '『'
            | '【'
            | '〘'
            | '〖'
            | '〝'
            | '‘'
            | '“'
            | '｟'
            | '«'
            | '('
            | '['
            | '{'
            | '｢'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paragraph_reads_the_way_its_first_letter_does() {
        assert!(right_to_left("«שלום» world"));
        assert!(right_to_left("12, الخلية"));
        assert!(!right_to_left("Hello שלום"));
        assert!(!right_to_left("2024 — 草枕"));
        assert!(!right_to_left("1, 2"));
    }

    #[test]
    fn spaced_text_splits_as_it_always_did() {
        let text = "Call me Ishmael. Some years ago—never mind how long precisely—water-gazers \
                    non\u{a0}breaking  “quoted” (aside) 1,000 e.g. Dr. ½d café naïve";
        assert_eq!(split(text), text.split_whitespace().collect::<Vec<_>>());
        assert_eq!(count(text), text.split_whitespace().count());
        assert!(split("").is_empty());
        assert_eq!(split("  "), Vec::<&str>::new());
    }

    #[test]
    fn spaced_scripts_stay_words() {
        for text in [
            "Привет мир, как дела",
            "नमस्ते दुनिया",
            "مرحبا بالعالم",
            "안녕하세요 세계",
        ] {
            assert_eq!(split(text), text.split_whitespace().collect::<Vec<_>>());
        }
    }

    #[test]
    fn chinese_breaks_between_characters() {
        // Lu Xun, 狂人日记 (1918).
        let text = "今天晚上，很好的月光。我不见他，已是三十多年；今天见了，精神分外爽快。";
        let words = split(text);
        assert_eq!(&words[..5], ["今", "天", "晚", "上，", "很"]);
        assert!(words.contains(&"光。"));
        assert!(words.contains(&"年；"));
        assert_eq!(words.concat(), text);
        assert_eq!(count(text), words.len());
    }

    #[test]
    fn kinsoku_keeps_punctuation_with_its_neighbours() {
        // Natsume Soseki, 吾輩は猫である (1905).
        let text = "吾輩は猫である。名前はまだ無い。「どこで生れたかとんと見当がつかぬ。」\
                    ニャーニャー泣いていた事だけは記憶している。ちょっと";
        let words = split(text);
        assert_eq!(words.concat(), text);
        for word in &words {
            let first = word.chars().next().unwrap();
            let last = word.chars().next_back().unwrap();
            assert!(!no_start(first), "{word} starts with {first}");
            assert!(
                !no_end(last) || *word == words[words.len() - 1],
                "{word} ends with {last}"
            );
        }
        assert!(words.contains(&"る。"));
        assert!(words.contains(&"「ど"));
        assert!(words.contains(&"ぬ。」"));
        assert!(words.contains(&"ニャー"));
        assert!(words.contains(&"ちょっ"));
    }

    #[test]
    fn latin_inside_chinese_stays_whole() {
        let text = "他用Rust写了一个e-book阅读器，叫Luce。";
        let words = split(text);
        assert!(words.contains(&"Rust"));
        assert!(words.contains(&"e-book"));
        assert!(words.contains(&"Luce。"));
        assert_eq!(words.concat(), text);
    }

    #[test]
    fn spaces_say_where_they_were() {
        let text = "这是 Rust 语言";
        let found = pieces(text);
        let spaced: Vec<(&str, bool)> = found
            .iter()
            .map(|piece| (&text[piece.range.clone()], piece.spaced))
            .collect();
        assert_eq!(
            spaced,
            [
                ("这", false),
                ("是", true),
                ("Rust", true),
                ("语", false),
                ("言", false)
            ]
        );
    }

    #[test]
    fn thai_breaks_between_clusters_not_after_a_leading_vowel() {
        let text = "ภาษาไทยเป็นภาษาที่ไม่มีการเว้นวรรค";
        let words = split(text);
        assert!(words.len() > 10);
        assert_eq!(words.concat(), text);
        for word in &words {
            let last = word.chars().next_back().unwrap();
            assert!(!leading_vowel(last), "{word}");
            // A mark never starts a token: clusters hold it.
            let first = word.chars().next().unwrap();
            assert!(
                !matches!(first, '\u{0e31}' | '\u{0e34}'..='\u{0e3a}' | '\u{0e47}'..='\u{0e4e}')
            );
        }
    }
}
