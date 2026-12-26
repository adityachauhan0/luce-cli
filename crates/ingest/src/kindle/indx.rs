//! Mobipocket indexes (`INDX` records with a `TAGX` table and `CNCX` strings): the table of
//! contents, and KF8's skeletons and fragments.

use std::collections::HashMap;

use super::pdb::{Pdb, be16, be32, forward_number};

/// One entry: its label, and its tags' values.
#[derive(Debug, Clone, Default)]
pub(crate) struct Entry {
    pub(crate) label: Vec<u8>,
    pub(crate) tags: HashMap<u8, Vec<u32>>,
}

impl Entry {
    pub(crate) fn tag(&self, tag: u8, at: usize) -> Option<u32> {
        self.tags
            .get(&tag)
            .and_then(|values| values.get(at))
            .copied()
    }
}

/// An index read whole: its entries, and its strings by offset.
#[derive(Debug, Default)]
pub(crate) struct Index {
    pub(crate) entries: Vec<Entry>,
    pub(crate) strings: HashMap<u32, Vec<u8>>,
    /// 65001 when the strings are UTF-8.
    pub(crate) encoding: u32,
}

impl Index {
    pub(crate) fn string(&self, offset: u32) -> Option<&[u8]> {
        self.strings.get(&offset).map(Vec::as_slice)
    }
}

struct Tag {
    tag: u8,
    per_entry: u32,
    mask: u8,
    end: bool,
}

/// Reads the index whose first record is `first`. Empty when it isn't one.
pub(crate) fn read(pdb: &Pdb<'_>, first: usize) -> Index {
    let head = pdb.record(first);
    if head.get(0..4) != Some(b"INDX") {
        return Index::default();
    }
    let header_len = be32(head, 4) as usize;
    let records = be32(head, 24) as usize;
    let encoding = be32(head, 28);
    let cncx_count = be32(head, 52) as usize;
    // TAGX sits after the first record's header.
    let (control_bytes, tags) = tag_table(head, header_len);
    let mut index = Index {
        encoding,
        ..Index::default()
    };
    for n in 0..cncx_count.min(64) {
        let record = pdb.record(first + records + 1 + n);
        read_strings(record, (n as u32) << 16, &mut index.strings);
    }
    for r in first + 1..=first + records.min(4096) {
        let data = pdb.record(r);
        if data.get(0..4) != Some(b"INDX") {
            continue;
        }
        let idxt = be32(data, 20) as usize;
        let count = be32(data, 24) as usize;
        if data.get(idxt..idxt + 4) != Some(b"IDXT") {
            continue;
        }
        let mut starts: Vec<usize> = (0..count)
            .map(|j| be16(data, idxt + 4 + 2 * j) as usize)
            .collect();
        starts.push(idxt);
        for j in 0..count {
            let (start, end) = (starts[j], starts[j + 1]);
            if start >= data.len() || end > data.len() || start >= end {
                continue;
            }
            let length = data[start] as usize;
            let Some(label) = data.get(start + 1..start + 1 + length) else {
                continue;
            };
            let tags = tag_values(data, control_bytes, &tags, start + 1 + length, end);
            index.entries.push(Entry {
                label: label.to_vec(),
                tags,
            });
        }
    }
    index
}

fn tag_table(head: &[u8], at: usize) -> (usize, Vec<Tag>) {
    if head.get(at..at + 4) != Some(b"TAGX") {
        return (0, Vec::new());
    }
    let first_entry = be32(head, at + 4) as usize;
    let control_bytes = be32(head, at + 8) as usize;
    let mut tags = Vec::new();
    let mut i = 12;
    while i + 4 <= first_entry && at + i + 4 <= head.len() {
        let b = &head[at + i..at + i + 4];
        tags.push(Tag {
            tag: b[0],
            per_entry: b[1] as u32,
            mask: b[2],
            end: b[3] & 1 != 0,
        });
        i += 4;
    }
    (control_bytes, tags)
}

fn tag_values(
    data: &[u8],
    control_bytes: usize,
    table: &[Tag],
    start: usize,
    end: usize,
) -> HashMap<u8, Vec<u32>> {
    enum Count {
        Values(u32),
        Bytes(u32),
    }
    let mut found = Vec::new();
    let mut control = 0usize;
    let mut at = start + control_bytes;
    for tag in table {
        if tag.end {
            control += 1;
            continue;
        }
        let Some(&byte) = data.get(start + control) else {
            break;
        };
        let mut value = byte & tag.mask;
        if value == 0 {
            continue;
        }
        if value == tag.mask {
            if tag.mask.count_ones() > 1 {
                let (bytes, used) = forward_number(data, at);
                at += used;
                found.push((tag.tag, tag.per_entry, Count::Bytes(bytes)));
            } else {
                found.push((tag.tag, tag.per_entry, Count::Values(1)));
            }
        } else {
            let mut mask = tag.mask;
            while mask & 1 == 0 {
                mask >>= 1;
                value >>= 1;
            }
            found.push((tag.tag, tag.per_entry, Count::Values(value as u32)));
        }
    }
    let mut tags = HashMap::new();
    for (tag, per_entry, count) in found {
        let mut values = Vec::new();
        match count {
            Count::Values(n) => {
                for _ in 0..(n * per_entry).min(1024) {
                    if at >= end {
                        break;
                    }
                    let (value, used) = forward_number(data, at);
                    at += used;
                    values.push(value);
                }
            }
            Count::Bytes(bytes) => {
                let stop = (at + bytes as usize).min(end);
                while at < stop {
                    let (value, used) = forward_number(data, at);
                    at += used;
                    values.push(value);
                }
            }
        }
        tags.insert(tag, values);
    }
    tags
}

/// A `CNCX` record's strings, each a variable-width length then its bytes, keyed by offset.
fn read_strings(record: &[u8], base: u32, strings: &mut HashMap<u32, Vec<u8>>) {
    let mut at = 0;
    while at < record.len() {
        if record[at] == 0 {
            break;
        }
        let (length, used) = forward_number(record, at);
        let start = at + used;
        let Some(text) = record.get(start..start + length as usize) else {
            break;
        };
        strings.insert(base + at as u32, text.to_vec());
        at = start + length as usize;
    }
}
