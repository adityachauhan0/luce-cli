//! Small byte-level helpers for the markup inside Kindle books, which is HTML of varying
//! hygiene: tags, attributes, and where a position falls.

/// The first place `needle` appears from `from`, ignoring ASCII case.
pub(crate) fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() || hay.len() - from < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len())
        .find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// Where a tag that starts at `start` (its `<`) ends: just past its `>`, quotes allowed for.
pub(crate) fn tag_end(text: &[u8], start: usize) -> usize {
    let mut quote = None;
    let mut i = start + 1;
    while i < text.len() {
        let c = text[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'>' => return i + 1,
            None if c == b'<' => return i,
            None => {}
        }
        i += 1;
    }
    text.len()
}

/// A tag's name, lowercased, without the `/` of a closing tag.
pub(crate) fn tag_name(tag: &[u8]) -> String {
    let body = tag.strip_prefix(b"<").unwrap_or(tag);
    let body = body.strip_prefix(b"/").unwrap_or(body);
    body.iter()
        .take_while(|c| !c.is_ascii_whitespace() && **c != b'>' && **c != b'/')
        .map(|c| c.to_ascii_lowercase() as char)
        .collect()
}

pub(crate) fn is_closing(tag: &[u8]) -> bool {
    tag.get(1) == Some(&b'/')
}

/// An attribute in a tag: where its whole `name=value` runs, and its value unquoted.
pub(crate) fn attribute(tag: &[u8], name: &str) -> Option<(usize, usize, String)> {
    let mut i = 1;
    // Past the tag's own name.
    while i < tag.len() && !tag[i].is_ascii_whitespace() && tag[i] != b'>' {
        i += 1;
    }
    while i < tag.len() {
        while i < tag.len() && (tag[i].is_ascii_whitespace() || tag[i] == b'/') {
            i += 1;
        }
        if i >= tag.len() || tag[i] == b'>' {
            return None;
        }
        let start = i;
        while i < tag.len()
            && !tag[i].is_ascii_whitespace()
            && !matches!(tag[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let key = &tag[start..i];
        while i < tag.len() && tag[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if tag.get(i) == Some(&b'=') {
            i += 1;
            while i < tag.len() && tag[i].is_ascii_whitespace() {
                i += 1;
            }
            match tag.get(i) {
                Some(&q) if q == b'"' || q == b'\'' => {
                    let from = i + 1;
                    let to = tag[from..]
                        .iter()
                        .position(|&c| c == q)
                        .map_or(tag.len(), |p| from + p);
                    value = String::from_utf8_lossy(&tag[from..to]).into_owned();
                    i = (to + 1).min(tag.len());
                }
                _ => {
                    let from = i;
                    while i < tag.len() && !tag[i].is_ascii_whitespace() && tag[i] != b'>' {
                        i += 1;
                    }
                    value = String::from_utf8_lossy(&tag[from..i]).into_owned();
                }
            }
        }
        if key.eq_ignore_ascii_case(name.as_bytes()) {
            return Some((start, i, value));
        }
    }
    None
}

/// A tag with one attribute replaced by `replacement` (an attribute, or nothing).
pub(crate) fn replace_attribute(tag: &[u8], name: &str, replacement: &str) -> Vec<u8> {
    match attribute(tag, name) {
        Some((start, end, _)) => {
            let mut out = tag[..start].to_vec();
            out.extend_from_slice(replacement.as_bytes());
            out.extend_from_slice(&tag[end..]);
            out
        }
        None => tag.to_vec(),
    }
}

/// A tag with an attribute added before its end.
pub(crate) fn add_attribute(tag: &[u8], added: &str) -> Vec<u8> {
    let end = if tag.ends_with(b"/>") {
        tag.len() - 2
    } else if tag.ends_with(b">") {
        tag.len() - 1
    } else {
        tag.len()
    };
    let mut out = tag[..end].to_vec();
    out.push(b' ');
    out.extend_from_slice(added.as_bytes());
    out.extend_from_slice(&tag[end..]);
    out
}

/// Where a position inside a tag moves to: that tag's `<`. Elsewhere it stays.
pub(crate) fn outside_tag(text: &[u8], at: usize) -> usize {
    let at = at.min(text.len());
    let before = &text[..at];
    match (
        before.iter().rposition(|&c| c == b'<'),
        before.iter().rposition(|&c| c == b'>'),
    ) {
        (Some(open), close) if close.is_none_or(|close| close < open) => open,
        _ => at,
    }
}

/// Text with its tags taken out and entities read, collapsed: a heading's words.
pub(crate) fn plain(markup: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for c in markup.chars() {
        match c {
            '<' => inside = true,
            '>' => {
                inside = false;
                text.push(' ');
            }
            c if !inside => text.push(c),
            _ => {}
        }
    }
    let text = text
        .replace("&nbsp;", " ")
        .replace("&#160;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The share of a document's words that are inside links, past its first heading: near 1 for a
/// Contents page.
pub(crate) fn link_share(markup: &str) -> f32 {
    let lower = markup.to_ascii_lowercase();
    let start = lower.find("<body").unwrap_or(0);
    let start = ["</h1", "</h2", "</h3"]
        .iter()
        .filter_map(|close| lower[start..].find(close).map(|p| start + p))
        .min()
        .unwrap_or(start);
    let (mut inside, mut outside) = (0usize, 0usize);
    let mut depth = 0i32;
    let mut i = start;
    let bytes = markup.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = tag_end(bytes, i);
            let tag = &bytes[i..end];
            if tag_name(tag) == "a" {
                if is_closing(tag) {
                    depth = (depth - 1).max(0);
                } else if attribute(tag, "href").is_some() || attribute(tag, "filepos").is_some() {
                    depth += 1;
                }
            }
            i = end;
            continue;
        }
        let next = bytes[i..]
            .iter()
            .position(|&c| c == b'<')
            .map_or(bytes.len(), |p| i + p);
        let words = String::from_utf8_lossy(&bytes[i..next])
            .split_whitespace()
            .count();
        if depth > 0 {
            inside += words;
        } else {
            outside += words;
        }
        i = next;
    }
    if inside + outside == 0 {
        0.
    } else {
        inside as f32 / (inside + outside) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_found_quoted_or_bare() {
        let tag = b"<a class=\"x\" filepos=0000012345 >";
        let (start, end, value) = attribute(tag, "filepos").unwrap();
        assert_eq!(value, "0000012345");
        assert_eq!(&tag[start..end], b"filepos=0000012345");
        assert_eq!(
            attribute(b"<img recindex='00003'/>", "recindex").unwrap().2,
            "00003"
        );
        assert!(attribute(b"<p>", "id").is_none());
        assert_eq!(
            replace_attribute(b"<a filepos=12>", "filepos", "href=\"#f12\""),
            b"<a href=\"#f12\">".to_vec()
        );
        assert_eq!(
            add_attribute(b"<br/>", "id=\"x\""),
            b"<br id=\"x\"/>".to_vec()
        );
    }

    #[test]
    fn a_position_inside_a_tag_moves_to_its_start() {
        let text = b"ab<p class=x>cd";
        assert_eq!(outside_tag(text, 5), 2);
        assert_eq!(outside_tag(text, 13), 13);
        assert_eq!(outside_tag(text, 1), 1);
    }
}
