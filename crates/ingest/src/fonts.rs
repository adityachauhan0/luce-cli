//! A book's own type: the face its stylesheet sets its text in, when the book carries it.
//! Reads CSS for `@font-face` and the family on `body`, `html` or `p`; undoes font obfuscation
//! (IDPF and Adobe, OCF 3.0), WOFF 1.0's packing, and WOFF2's (`wuff`, for Brotli); names a
//! face by its own name table, which is what the type system knows it by.

use std::io::Read;

/// The IDPF algorithm: SHA-1 of the unique identifier, over the first 1040 bytes.
pub(crate) const IDPF: &str = "http://www.idpf.org/2008/embedding";
/// Adobe's: the 16 bytes of a UUID identifier, over the first 1024 bytes.
pub(crate) const ADOBE: &str = "http://ns.adobe.com/pdf/enc#RC";

/// An `@font-face` rule: the family it names and its first source.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FontFace {
    pub family: String,
    pub src: String,
}

/// What a stylesheet says about type: its faces, and the families set on the text's own
/// selectors (`body`, `html`, `p`), best first.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Sheet {
    pub faces: Vec<FontFace>,
    pub text: Vec<(u8, Vec<String>)>,
}

/// Reads the rules of a stylesheet that matter for type. Tolerant: comments, `@charset`,
/// `@import` and `@namespace` before a rule, and media blocks are passed over.
pub(crate) fn parse_css(css: &str) -> Sheet {
    let css = strip_comments(css);
    let mut sheet = Sheet::default();
    let mut rest = css.as_str();
    while let Some(open) = rest.find('{') {
        let head = &rest[..open];
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let body = &rest[open + 1..open + close];
        // A media block opens a rule inside: read its head as the inner rule's.
        let selector = head.rsplit(';').next().unwrap_or(head);
        let selector = selector.rsplit('{').next().unwrap_or(selector).trim();
        if selector.starts_with("@font-face") {
            if let (Some(family), Some(src)) =
                (property(body, "font-family"), property(body, "src"))
                && let Some(url) = first_url(&src)
            {
                sheet.faces.push(FontFace {
                    family: unquote(family.split(',').next().unwrap_or("")),
                    src: url,
                });
            }
        } else if let Some(families) = property(body, "font-family") {
            let rank = selector
                .split(',')
                .filter_map(|one| match one.trim() {
                    "body" => Some(0),
                    "html" => Some(1),
                    "p" => Some(2),
                    _ => None,
                })
                .min();
            if let Some(rank) = rank {
                let names = families.split(',').map(unquote).collect();
                sheet.text.push((rank, names));
            }
        }
        rest = &rest[open + close + 1..];
    }
    sheet
}

pub(crate) fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..]
            .find("*/")
            .map_or("", |end| &rest[start + 2 + end + 2..]);
    }
    out.push_str(rest);
    out
}

/// A declaration's value in a rule's body, the last one given.
fn property(body: &str, name: &str) -> Option<String> {
    body.split(';')
        .filter_map(|declaration| declaration.split_once(':'))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.replace("!important", "").trim().to_string())
        .next_back()
}

fn first_url(src: &str) -> Option<String> {
    let start = src.find("url(")? + 4;
    let end = src[start..].find(')')? + start;
    let url = unquote(&src[start..end]);
    (!url.is_empty() && !url.starts_with("data:")).then_some(url)
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).trim().to_string()
}

/// The family a book's text is set in, among the ones it carries: the best-ranked text rule
/// naming a family some `@font-face` gives, across every stylesheet.
#[cfg(test)]
pub(crate) fn text_family(sheets: &[Sheet]) -> Option<String> {
    text_family_of(&sheets.iter().collect::<Vec<_>>())
}

/// `text_family` over sheets held elsewhere.
pub(crate) fn text_family_of(sheets: &[&Sheet]) -> Option<String> {
    let carried = |family: &str| {
        sheets
            .iter()
            .flat_map(|sheet| &sheet.faces)
            .any(|face| face.family.eq_ignore_ascii_case(family))
    };
    let mut rules: Vec<&(u8, Vec<String>)> = sheets.iter().flat_map(|sheet| &sheet.text).collect();
    rules.sort_by_key(|(rank, _)| *rank);
    rules
        .iter()
        .flat_map(|(_, families)| families.iter())
        .find(|family| carried(family))
        .cloned()
}

/// Undoes IDPF obfuscation in place: the first 1040 bytes XORed with SHA-1 of the unique
/// identifier, its spaces, tabs and line ends removed.
pub(crate) fn unmask_idpf(bytes: &mut [u8], unique_id: &str) {
    let key: String = unique_id
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    let key = sha1_smol::Sha1::from(key.as_bytes()).digest().bytes();
    for (index, byte) in bytes.iter_mut().take(1040).enumerate() {
        *byte ^= key[index % key.len()];
    }
}

/// Undoes Adobe's obfuscation in place: the first 1024 bytes XORed with the 16 bytes of the
/// book's UUID. False when no identifier is a UUID.
pub(crate) fn unmask_adobe(bytes: &mut [u8], identifiers: &[String]) -> bool {
    let key = identifiers.iter().find_map(|id| {
        let hex: String = id
            .trim()
            .trim_start_matches("urn:uuid:")
            .chars()
            .filter(|c| *c != '-')
            .collect();
        (hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| {
            (0..16)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0))
                .collect::<Vec<u8>>()
        })
    });
    let Some(key) = key else {
        return false;
    };
    for (index, byte) in bytes.iter_mut().take(1024).enumerate() {
        *byte ^= key[index % 16];
    }
    true
}

/// A WOFF or WOFF2 file as the plain OpenType it packs; anything else as it is, if it's
/// OpenType.
pub(crate) fn sfnt(bytes: Vec<u8>) -> Option<Vec<u8>> {
    match bytes.get(..4) {
        Some(b"wOFF") => unwoff(&bytes),
        Some(b"wOF2") => wuff::decompress_woff2(&bytes).ok(),
        Some([0, 1, 0, 0] | b"OTTO" | b"true") => Some(bytes),
        _ => None,
    }
}

fn unwoff(woff: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(woff.get(at..at + 4)?.try_into().ok()?))
    };
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes(woff.get(at..at + 2)?.try_into().ok()?))
    };
    let flavor = u32_at(4)?;
    let count = u16_at(12)? as usize;
    let mut tables = Vec::with_capacity(count);
    for index in 0..count {
        let at = 44 + index * 20;
        let tag = u32_at(at)?;
        let offset = u32_at(at + 4)? as usize;
        let compressed = u32_at(at + 8)? as usize;
        let length = u32_at(at + 12)? as usize;
        let checksum = u32_at(at + 16)?;
        let packed = woff.get(offset..offset.checked_add(compressed)?)?;
        let data = if compressed < length {
            let mut out = Vec::with_capacity(length);
            flate2::read::ZlibDecoder::new(packed)
                .take(length as u64)
                .read_to_end(&mut out)
                .ok()?;
            (out.len() == length).then_some(out)?
        } else {
            packed.to_vec()
        };
        tables.push((tag, checksum, data));
    }
    // The OpenType header, its table directory, then each table on a 4-byte boundary.
    let mut out = Vec::new();
    let search = (count.max(1).ilog2()) as u16;
    let range = 16u16 << search;
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(count as u16).to_be_bytes());
    out.extend_from_slice(&range.to_be_bytes());
    out.extend_from_slice(&search.to_be_bytes());
    out.extend_from_slice(&((count as u16) * 16 - range).to_be_bytes());
    let mut offset = 12 + count * 16;
    for (tag, checksum, data) in &tables {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += data.len().next_multiple_of(4);
    }
    for (_, _, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

/// The family a font calls itself: its typographic family, else its family.
pub(crate) fn family_name(bytes: &[u8]) -> Option<String> {
    let face = ttf_parser::Face::parse(bytes, 0).ok()?;
    let names = face.names();
    let named = |id: u16| {
        names
            .into_iter()
            .filter(|name| name.name_id == id && name.is_unicode())
            .find_map(|name| name.to_string())
            .filter(|name| !name.trim().is_empty())
    };
    named(ttf_parser::name_id::TYPOGRAPHIC_FAMILY).or_else(|| named(ttf_parser::name_id::FAMILY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_family_is_the_body_s_when_the_book_carries_it() {
        let fonts = parse_css(
            "@charset \"UTF-8\"; /* type */\n@font-face { font-family: 'Old Standard'; \
             src: url(OldStandard.otf) format('opentype'); }\n\
             h1 { font-family: 'Display', serif }\n\
             body { margin: 0; font-family: 'Old Standard', serif !important; }",
        );
        assert_eq!(
            fonts.faces,
            [FontFace {
                family: "Old Standard".into(),
                src: "OldStandard.otf".into()
            }]
        );
        assert_eq!(text_family(&[fonts]).as_deref(), Some("Old Standard"));
        // A family the book doesn't carry is the reader's business.
        let system = parse_css("body { font-family: Georgia, serif }");
        assert_eq!(text_family(&[system]), None);
        // p counts when body says nothing; body wins when both do.
        let both = parse_css(
            "@font-face{font-family:A;src:url(a.ttf)}@font-face{font-family:B;src:url(b.ttf)}\
             p{font-family:B}body{font-family:A}",
        );
        assert_eq!(text_family(&[both]).as_deref(), Some("A"));
    }

    #[test]
    fn obfuscation_undoes_itself() {
        let font = b"OTTO"
            .iter()
            .copied()
            .chain((0..2000).map(|n| n as u8))
            .collect::<Vec<u8>>();
        let mut idpf = font.clone();
        unmask_idpf(&mut idpf, "urn:uuid:A1B2 \n");
        assert_ne!(idpf, font);
        unmask_idpf(&mut idpf, "urn:uuid:A1B2");
        assert_eq!(idpf, font, "whitespace in the identifier doesn't count");
        let ids = [
            "isbn:1".to_string(),
            "urn:uuid:0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into(),
        ];
        let mut adobe = font.clone();
        assert!(unmask_adobe(&mut adobe, &ids));
        assert_eq!(&adobe[1024..], &font[1024..]);
        assert!(unmask_adobe(&mut adobe, &ids));
        assert_eq!(adobe, font);
        assert!(!unmask_adobe(&mut adobe, &["isbn:1".to_string()]));
    }

    /// A real WOFF2, when one is named: `LUCE_WOFF2_SAMPLE=<file.woff2>`. None ships in the repo,
    /// as a font's own licence would come with it. Checked on Temml.woff2.
    #[test]
    fn a_real_woff2_unpacks_to_a_named_face() {
        let Some(path) = std::env::var_os("LUCE_WOFF2_SAMPLE") else {
            return;
        };
        let bytes = std::fs::read(path).expect("read");
        let font = sfnt(bytes).expect("unpacked");
        assert!(family_name(&font).is_some_and(|name| !name.is_empty()));
    }

    #[test]
    fn a_woff_unpacks_to_the_tables_it_packed() {
        use std::io::Write;
        // One table, "name", compressed; one, "head", stored.
        let name = b"a name table, long enough to be worth compressing a a a a a a a a a".to_vec();
        let head = b"head".to_vec();
        let mut packed = Vec::new();
        let mut zlib = flate2::write::ZlibEncoder::new(&mut packed, flate2::Compression::best());
        zlib.write_all(&name).unwrap();
        zlib.finish().unwrap();
        let mut woff = Vec::new();
        woff.extend_from_slice(b"wOFF");
        woff.extend_from_slice(b"OTTO");
        woff.extend_from_slice(&0u32.to_be_bytes()); // length, unread
        woff.extend_from_slice(&2u16.to_be_bytes());
        woff.resize(44, 0);
        let first = 44 + 2 * 20;
        let second = first + packed.len();
        for (tag, offset, stored, length) in [
            (*b"name", first, packed.len(), name.len()),
            (*b"head", second, head.len(), head.len()),
        ] {
            woff.extend_from_slice(&tag);
            woff.extend_from_slice(&(offset as u32).to_be_bytes());
            woff.extend_from_slice(&(stored as u32).to_be_bytes());
            woff.extend_from_slice(&(length as u32).to_be_bytes());
            woff.extend_from_slice(&7u32.to_be_bytes());
        }
        woff.extend_from_slice(&packed);
        woff.extend_from_slice(&head);
        let font = sfnt(woff).expect("unpacked");
        assert_eq!(&font[..4], b"OTTO");
        assert_eq!(u16::from_be_bytes([font[4], font[5]]), 2);
        let table = |index: usize| {
            let at = 12 + index * 16;
            let offset = u32::from_be_bytes(font[at + 8..at + 12].try_into().unwrap()) as usize;
            let length = u32::from_be_bytes(font[at + 12..at + 16].try_into().unwrap()) as usize;
            font[offset..offset + length].to_vec()
        };
        assert_eq!(table(0), name);
        assert_eq!(table(1), head);
        assert!(
            sfnt(b"wOF2broken".to_vec()).is_none(),
            "a broken WOFF2 is nothing"
        );
    }
}
