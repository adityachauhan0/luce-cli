//! A KF8 book (`.azw3`, or the KF8 half of a combined `.mobi`/`.azw`): skeletons with fragments
//! put back into their documents, flows (stylesheets, SVG) from the FDST, resources (pictures,
//! fonts) from their records, `kindle:` links made ordinary, and the NCX index as Contents.

use std::collections::{HashMap, HashSet};

use super::indx;
use super::markup::{add_attribute, attribute, tag_end, tag_name};
use super::pack::{self, Book, Point};
use super::pdb::{self, Header, NONE, Pdb, be32};
use crate::Error;

struct Fragment {
    /// Where it goes, in the text as if every document were laid end to end.
    insert: usize,
}

struct Part {
    name: String,
    /// Its span of the text, skeleton and fragments.
    start: usize,
    end: usize,
    text: Vec<u8>,
}

pub(crate) fn book(pdb: &Pdb<'_>, base: usize, header: &Header) -> Result<Book, Error> {
    let text = pdb::text(pdb, header, base + 1)?;
    let flows = flows(pdb, base, header, text.len());
    let main = &text[flows[0].0..flows[0].1];

    let skeletons = if header.skeleton_index != NONE {
        indx::read(pdb, base + header.skeleton_index as usize).entries
    } else {
        Vec::new()
    };
    let fragment_index = if header.fragment_index != NONE {
        indx::read(pdb, base + header.fragment_index as usize).entries
    } else {
        Vec::new()
    };

    let mut fragments: Vec<Fragment> = Vec::new();
    let mut parts: Vec<Part> = Vec::new();
    let mut next = 0usize;
    for (n, skeleton) in skeletons.iter().enumerate() {
        let count = skeleton.tag(1, 0).unwrap_or(0) as usize;
        let (Some(start), Some(length)) = (skeleton.tag(6, 0), skeleton.tag(6, 1)) else {
            continue;
        };
        let (start, length) = (start as usize, length as usize);
        let Some(skeleton_text) = main.get(start..start + length) else {
            continue;
        };
        let mut built = skeleton_text.to_vec();
        let mut cursor = start + length;
        for _ in 0..count {
            let Some(entry) = fragment_index.get(next) else {
                break;
            };
            next += 1;
            let insert: usize = String::from_utf8_lossy(&entry.label)
                .trim()
                .parse()
                .unwrap_or(0);
            let length = entry.tag(6, 1).unwrap_or(0) as usize;
            let slice = main
                .get(cursor..(cursor + length).min(main.len()))
                .unwrap_or(&[]);
            let mut at = insert.saturating_sub(start).min(built.len());
            // An insert point inside a tag: after that tag instead.
            let head = &built[..at];
            if head.iter().rposition(|&c| c == b'<') > head.iter().rposition(|&c| c == b'>') {
                at = tag_end(&built, head.iter().rposition(|&c| c == b'<').unwrap_or(0));
            }
            built.splice(at..at, slice.iter().copied());
            fragments.push(Fragment { insert: start + at });
            cursor += length;
        }
        parts.push(Part {
            name: format!("part{n:04}.xhtml"),
            start,
            end: cursor,
            text: built,
        });
    }
    if parts.is_empty() {
        parts.push(Part {
            name: "part0000.xhtml".to_string(),
            start: 0,
            end: main.len(),
            text: main.to_vec(),
        });
    }

    let resources = super::resource_base(pdb, base, header);
    let mut book = Book::default();
    let mut names = Names::default();
    // Flows other than the text: stylesheets and SVG.
    let mut flow_names: HashMap<usize, String> = HashMap::new();
    for (n, &(start, end)) in flows.iter().enumerate().skip(1) {
        let bytes = &text[start..end];
        let svg = bytes.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg"));
        flow_names.insert(n, format!("flow{n:04}.{}", if svg { "svg" } else { "css" }));
    }
    let resolver = Resolver {
        parts: &parts,
        fragments: &fragments,
    };
    let mut linked: HashMap<usize, HashSet<String>> = HashMap::new();
    for (n, &(start, end)) in flows.iter().enumerate().skip(1) {
        let rewritten = rewrite(
            &text[start..end],
            &resolver,
            &flow_names,
            &mut names,
            pdb,
            resources,
            &mut linked,
        );
        book.files.push((flow_names[&n].clone(), rewritten));
    }
    let mut documents = Vec::new();
    for part in &parts {
        documents.push(rewrite(
            &part.text,
            &resolver,
            &flow_names,
            &mut names,
            pdb,
            resources,
            &mut linked,
        ));
    }
    for (n, part) in parts.iter().enumerate() {
        let markup = with_ids(&documents[n], linked.get(&n));
        let markup = header.decode(&markup);
        book.documents.push((part.name.clone(), markup));
    }
    for (name, bytes) in names.files {
        book.files.push((name, bytes));
    }

    if header.ncx_index != NONE {
        let index = indx::read(pdb, base + header.ncx_index as usize);
        for (entry, depth) in super::toc_order(&index) {
            let Some(label) = entry.tag(3, 0) else {
                continue;
            };
            let title = super::label(&index, header, label);
            let position = match (entry.tag(6, 0), entry.tag(6, 1)) {
                (Some(fid), Some(off)) => resolver.position(fid as usize, off as usize),
                _ => entry.tag(1, 0).map(|p| p as usize),
            };
            let Some(href) = position.and_then(|p| resolver.link(p, &mut linked)) else {
                continue;
            };
            if !title.is_empty() {
                book.toc.push(Point { title, href, depth });
            }
        }
        // Ids that only Contents asked for.
        for (n, part) in parts.iter().enumerate() {
            if let Some(ids) = linked.get(&n)
                && !ids.is_empty()
            {
                let markup = with_ids(&documents[n], Some(ids));
                book.documents[n] = (part.name.clone(), header.decode(&markup));
            }
        }
    }
    drop_made_contents(&mut book);
    book.merge_unlisted();
    Ok(book)
}

/// Takes out the Contents page a converter wrote into the book (Calibre's
/// `calibre_generated_inline_toc`) when Contents doesn't list it: Luce has its own, and the
/// EPUB the book came from didn't have it.
pub(crate) fn drop_made_contents(book: &mut Book) {
    let made: Vec<String> = book
        .documents
        .iter()
        .filter(|(name, markup)| {
            markup.contains("calibre_generated_inline_toc") && !book.listed(name)
        })
        .map(|(name, _)| name.clone())
        .collect();
    if made.len() < book.documents.len() {
        book.documents.retain(|(name, _)| !made.contains(name));
    }
}

/// The flows the FDST names (the text first), else the whole text as one.
fn flows(pdb: &Pdb<'_>, base: usize, header: &Header, length: usize) -> Vec<(usize, usize)> {
    let mut flows = Vec::new();
    if header.fdst_index != NONE {
        let record = pdb.record(base + header.fdst_index as usize);
        if record.get(0..4) == Some(b"FDST") {
            let table = be32(record, 4) as usize;
            let count = be32(record, 8) as usize;
            for n in 0..count.min(4096) {
                let start = be32(record, table + n * 8) as usize;
                let end = be32(record, table + n * 8 + 4) as usize;
                if start <= end && end <= length {
                    flows.push((start, end));
                } else if n == 0 {
                    break;
                }
            }
        }
    }
    if flows.is_empty() {
        flows.push((0, length));
    }
    flows
}

#[derive(Default)]
struct Names {
    /// Resource number to its file name, or None for one that's no picture or font.
    known: HashMap<usize, Option<String>>,
    files: Vec<(String, Vec<u8>)>,
}

impl Names {
    fn resource(&mut self, pdb: &Pdb<'_>, resources: usize, n: usize) -> Option<String> {
        if let Some(found) = self.known.get(&n) {
            return found.clone();
        }
        let record = n
            .checked_sub(1)
            .map_or(&[][..], |i| pdb.record(resources + i));
        let found = if let Some((_, extension)) = pack::image_type(record) {
            let name = format!("image{n:05}.{extension}");
            self.files.push((name.clone(), record.to_vec()));
            Some(name)
        } else if let Some(font) = super::font(record) {
            let extension = if font.starts_with(b"OTTO") {
                "otf"
            } else {
                "ttf"
            };
            let name = format!("font{n:05}.{extension}");
            self.files.push((name.clone(), font));
            Some(name)
        } else {
            None
        };
        self.known.insert(n, found.clone());
        found
    }
}

struct Resolver<'a> {
    parts: &'a [Part],
    fragments: &'a [Fragment],
}

impl Resolver<'_> {
    fn position(&self, fragment: usize, offset: usize) -> Option<usize> {
        self.fragments.get(fragment).map(|f| f.insert + offset)
    }

    /// A link to a place in the text: its document and the nearest named element at or before
    /// it. Elements known only by `aid` are given an id (`aid-…`), noted in `linked`.
    fn link(
        &self,
        position: usize,
        linked: &mut HashMap<usize, HashSet<String>>,
    ) -> Option<String> {
        let (n, part) = self
            .parts
            .iter()
            .enumerate()
            .find(|(_, p)| p.start <= position && position < p.end.max(p.start + 1))?;
        let text = &part.text;
        let mut at = (position - part.start).min(text.len());
        // At a tag, or inside one: count that tag in.
        let next_lt = text[at..].iter().position(|&c| c == b'<').map(|p| at + p);
        let next_gt = text[at..].iter().position(|&c| c == b'>').map(|p| at + p);
        if next_lt == Some(at)
            || matches!((next_gt, next_lt), (Some(gt), Some(lt)) if gt < lt)
            || (next_gt.is_some() && next_lt.is_none())
        {
            at = next_gt.map_or(text.len(), |gt| gt + 1);
        }
        let mut end = at;
        while let Some(open) = text[..end].iter().rposition(|&c| c == b'<') {
            let tag = &text[open..tag_end(text, open).min(text.len())];
            end = open;
            if tag.get(1) == Some(&b'/') {
                continue;
            }
            for key in ["id", "name"] {
                if let Some((_, _, id)) = attribute(tag, key)
                    && !id.is_empty()
                {
                    return Some(format!("{}#{id}", part.name));
                }
            }
            if let Some((_, _, aid)) = attribute(tag, "aid")
                && !aid.is_empty()
            {
                linked.entry(n).or_default().insert(aid.clone());
                return Some(format!("{}#aid-{aid}", part.name));
            }
        }
        Some(part.name.clone())
    }
}

fn base32(text: &str) -> Option<usize> {
    usize::from_str_radix(text, 32).ok()
}

/// Markup with every `kindle:` reference made a file name or a link.
fn rewrite(
    bytes: &[u8],
    resolver: &Resolver<'_>,
    flows: &HashMap<usize, String>,
    names: &mut Names,
    pdb: &Pdb<'_>,
    resources: usize,
    linked: &mut HashMap<usize, HashSet<String>>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(found) = bytes[i..]
        .windows(7)
        .position(|w| w == b"kindle:")
        .map(|p| i + p)
    {
        out.extend_from_slice(&bytes[i..found]);
        let end = bytes[found..]
            .iter()
            .position(|&c| {
                matches!(c, b'"' | b'\'' | b')' | b'<' | b'>') || c.is_ascii_whitespace()
            })
            .map_or(bytes.len(), |p| found + p);
        let reference = String::from_utf8_lossy(&bytes[found..end]).into_owned();
        let bare = reference.split('?').next().unwrap_or("");
        let pieces: Vec<&str> = bare.split(':').collect();
        let replacement = match pieces.as_slice() {
            ["kindle", "embed", n, ..] => base32(n).and_then(|n| names.resource(pdb, resources, n)),
            ["kindle", "flow", n, ..] => base32(n).and_then(|n| flows.get(&n).cloned()),
            ["kindle", "pos", "fid", fid, "off", off, ..] => match (base32(fid), base32(off)) {
                (Some(fid), Some(off)) => resolver
                    .position(fid, off)
                    .and_then(|p| resolver.link(p, linked)),
                _ => None,
            },
            _ => Some(reference.clone()),
        };
        out.extend_from_slice(replacement.unwrap_or_default().as_bytes());
        i = end;
    }
    out.extend_from_slice(&bytes[i..]);
    out
}

/// A document with `id="aid-…"` on each element a link needs that has only its `aid`.
fn with_ids(bytes: &[u8], aids: Option<&HashSet<String>>) -> Vec<u8> {
    let Some(aids) = aids.filter(|aids| !aids.is_empty()) else {
        return bytes.to_vec();
    };
    let mut out = Vec::with_capacity(bytes.len() + aids.len() * 16);
    let mut i = 0;
    while let Some(open) = bytes[i..].iter().position(|&c| c == b'<').map(|p| i + p) {
        out.extend_from_slice(&bytes[i..open]);
        let end = tag_end(bytes, open);
        let tag = &bytes[open..end];
        match attribute(tag, "aid") {
            Some((_, _, aid))
                if aids.contains(&aid)
                    && attribute(tag, "id").is_none()
                    && !tag_name(tag).is_empty() =>
            {
                out.extend(add_attribute(tag, &format!("id=\"aid-{aid}\"")));
            }
            _ => out.extend_from_slice(tag),
        }
        i = end;
    }
    out.extend_from_slice(&bytes[i..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_go_on_linked_aids_only() {
        let aids: HashSet<String> = ["B".to_string()].into();
        let out = with_ids(
            b"<p aid=\"A\">x</p><p aid=\"B\">y</p><p id=\"z\" aid=\"B\">",
            Some(&aids),
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "<p aid=\"A\">x</p><p aid=\"B\" id=\"aid-B\">y</p><p id=\"z\" aid=\"B\">"
        );
    }

    #[test]
    fn base32_reads_kindles_numbers() {
        assert_eq!(base32("0001"), Some(1));
        assert_eq!(base32("000V"), Some(31));
        assert_eq!(base32("0010"), Some(32));
    }
}
