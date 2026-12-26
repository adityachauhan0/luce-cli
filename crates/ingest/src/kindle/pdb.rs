//! The Palm database a Mobipocket book is kept in, its record 0 headers (PalmDoc, MOBI, EXTH),
//! and its text's compression (PalmDoc LZ77, Mobipocket's Huffman with its phrase dictionary).
//!
//! Written from the format as publicly described (the MobileRead wiki's MOBI and PDB pages).

use crate::Error;

use super::corrupt;

/// A Palm database: its type and creator, and its records.
pub(crate) struct Pdb<'a> {
    /// The database's own name (32 bytes, NUL ended), often the title with `_` for spaces.
    pub(crate) name: String,
    pub(crate) kind: [u8; 8],
    records: Vec<&'a [u8]>,
}

impl<'a> Pdb<'a> {
    pub(crate) fn read(bytes: &'a [u8]) -> Result<Pdb<'a>, Error> {
        if bytes.len() < 78 {
            return Err(corrupt("it is too short to be a Kindle book"));
        }
        let mut kind = [0; 8];
        kind.copy_from_slice(&bytes[60..68]);
        let count = be16(bytes, 76) as usize;
        let list_end = 78 + count * 8;
        if count == 0 || bytes.len() < list_end {
            return Err(corrupt("its list of records is cut short"));
        }
        let starts: Vec<usize> = (0..count)
            .map(|i| be32(bytes, 78 + i * 8) as usize)
            .collect();
        let mut records = Vec::with_capacity(count);
        for (i, &start) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(bytes.len());
            // A record past the end, or before the one before it, is empty: read what's there.
            let start = start.min(bytes.len());
            let end = end.clamp(start, bytes.len());
            records.push(&bytes[start..end]);
        }
        let name: String = bytes[..32]
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| if c == b'_' { ' ' } else { c as char })
            .collect();
        Ok(Pdb {
            name: name.trim().to_string(),
            kind,
            records,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// A record, or empty when there's no such record.
    pub(crate) fn record(&self, index: usize) -> &'a [u8] {
        self.records.get(index).copied().unwrap_or(&[])
    }
}

pub(crate) fn be16(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..at + 2)
        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

pub(crate) fn be32(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// No record: how MOBI headers say a field is unused.
pub(crate) const NONE: u32 = 0xFFFF_FFFF;

/// Record 0 of a Mobipocket book (or of a KF8 part of a combined file): the PalmDoc header, the
/// MOBI header and the EXTH records.
#[derive(Debug, Default, Clone)]
pub(crate) struct Header {
    /// 1 none, 2 PalmDoc LZ77, 17480 (`DH`) Huffman with a phrase dictionary.
    pub(crate) compression: u16,
    pub(crate) text_length: u32,
    pub(crate) text_records: u16,
    /// 0 none; 1 and 2 are Mobipocket's DRM.
    pub(crate) encryption: u16,
    /// There's a MOBI header (a PalmDoc file has only the first 16 bytes).
    pub(crate) mobi: bool,
    pub(crate) mobi_type: u32,
    /// 65001 UTF-8, else Windows-1252.
    pub(crate) encoding: u32,
    pub(crate) version: u32,
    pub(crate) full_name: Option<String>,
    pub(crate) first_resource: u32,
    pub(crate) huff_record: u32,
    pub(crate) huff_count: u32,
    pub(crate) drm_offset: u32,
    pub(crate) drm_count: u32,
    pub(crate) extra_flags: u16,
    pub(crate) ncx_index: u32,
    // KF8 only.
    pub(crate) fdst_index: u32,
    pub(crate) fragment_index: u32,
    pub(crate) skeleton_index: u32,
    pub(crate) exth: Vec<(u32, Vec<u8>)>,
}

impl Header {
    pub(crate) fn read(record: &[u8]) -> Result<Header, Error> {
        if record.len() < 16 {
            return Err(corrupt("its first record is cut short"));
        }
        let mut header = Header {
            compression: be16(record, 0),
            text_length: be32(record, 4),
            text_records: be16(record, 8),
            encryption: be16(record, 12),
            first_resource: NONE,
            huff_record: NONE,
            drm_offset: NONE,
            ncx_index: NONE,
            fdst_index: NONE,
            fragment_index: NONE,
            skeleton_index: NONE,
            encoding: 1252,
            ..Header::default()
        };
        if record.get(16..20) != Some(b"MOBI") {
            return Ok(header);
        }
        header.mobi = true;
        let length = be32(record, 20) as usize;
        let field = |at: usize| {
            if at + 4 <= 16 + length {
                be32(record, at)
            } else {
                NONE
            }
        };
        header.mobi_type = be32(record, 24);
        header.encoding = be32(record, 28);
        header.version = be32(record, 36);
        let (name_at, name_len) = (be32(record, 84) as usize, be32(record, 88) as usize);
        header.first_resource = field(108);
        header.huff_record = field(112);
        header.huff_count = field(116).min(4096);
        header.drm_offset = field(168);
        header.drm_count = field(172);
        if 16 + length >= 0xF4 {
            header.extra_flags = be16(record, 242);
        }
        header.ncx_index = field(244);
        if header.version >= 8 {
            header.fdst_index = field(192);
            header.fragment_index = field(248);
            header.skeleton_index = field(252);
        }
        let exth_flags = be32(record, 128);
        let exth_at = 16 + length;
        if exth_flags & 0x40 != 0 && record.get(exth_at..exth_at + 4) == Some(b"EXTH") {
            let count = be32(record, exth_at + 8) as usize;
            let mut at = exth_at + 12;
            for _ in 0..count.min(4096) {
                let kind = be32(record, at);
                let size = be32(record, at + 4) as usize;
                if size < 8 || at + size > record.len() {
                    break;
                }
                header.exth.push((kind, record[at + 8..at + size].to_vec()));
                at += size;
            }
        }
        if name_len > 0
            && let Some(name) = record.get(name_at..name_at + name_len)
        {
            let name = header.decode(name);
            let name = name.trim();
            if !name.is_empty() {
                header.full_name = Some(name.to_string());
            }
        }
        Ok(header)
    }

    pub(crate) fn utf8(&self) -> bool {
        self.encoding == 65001
    }

    /// Text in the book's own encoding.
    pub(crate) fn decode(&self, bytes: &[u8]) -> String {
        let encoding = if self.utf8() {
            encoding_rs::UTF_8
        } else {
            encoding_rs::WINDOWS_1252
        };
        encoding.decode_without_bom_handling(bytes).0.into_owned()
    }

    /// Every EXTH record of a type, as text.
    pub(crate) fn texts(&self, kind: u32) -> Vec<String> {
        self.exth
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, value)| self.decode(value).trim().to_string())
            .filter(|text| !text.is_empty())
            .collect()
    }

    pub(crate) fn text(&self, kind: u32) -> Option<String> {
        self.texts(kind).into_iter().next()
    }

    /// An EXTH record of a type holding a number.
    pub(crate) fn number(&self, kind: u32) -> Option<u32> {
        self.exth
            .iter()
            .find(|(k, _)| *k == kind)
            .and_then(|(_, value)| match value.len() {
                4 => Some(be32(value, 0)),
                2 => Some(be16(value, 0) as u32),
                1 => Some(value[0] as u32),
                _ => None,
            })
    }

    /// Locked to a reader: Mobipocket's encryption, or a DRM block the header points at.
    pub(crate) fn locked(&self) -> bool {
        self.encryption != 0
            || (self.drm_offset != NONE && self.drm_count != 0 && self.drm_count != NONE)
    }
}

/// How many bytes at a text record's end are trailing entries, not text: each flag bit above
/// the first is an entry sized by a backward variable-width number at the end; the first bit is
/// multibyte overlap, sized by its last byte's low two bits.
pub(crate) fn trailing_size(record: &[u8], flags: u16) -> usize {
    let mut size = 0usize;
    let mut bits = flags >> 1;
    while bits != 0 {
        if bits & 1 != 0 {
            let end = record.len().saturating_sub(size);
            size += backward_number(&record[..end]);
        }
        bits >>= 1;
    }
    if flags & 1 != 0 {
        let end = record.len().saturating_sub(size);
        if end > 0 {
            size += (record[end - 1] & 3) as usize + 1;
        }
    }
    size.min(record.len())
}

/// A variable-width number read backward from a slice's end: seven bits a byte, the first byte
/// (furthest back) marked by its high bit.
fn backward_number(bytes: &[u8]) -> usize {
    let mut value = 0usize;
    let mut shift = 0;
    for &byte in bytes.iter().rev().take(4) {
        value |= ((byte & 0x7F) as usize) << shift;
        shift += 7;
        if byte & 0x80 != 0 {
            break;
        }
    }
    value
}

/// A variable-width number read forward: seven bits a byte, the last marked by its high bit.
/// The number and how many bytes it took.
pub(crate) fn forward_number(bytes: &[u8], at: usize) -> (u32, usize) {
    let mut value = 0u32;
    let mut used = 0;
    while let Some(&byte) = bytes.get(at + used) {
        used += 1;
        value = (value << 7) | (byte & 0x7F) as u32;
        if byte & 0x80 != 0 || used >= 5 {
            break;
        }
    }
    (value, used)
}

/// PalmDoc's LZ77.
pub(crate) fn palmdoc(input: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        i += 1;
        match c {
            1..=8 => {
                let end = (i + c as usize).min(input.len());
                out.extend_from_slice(&input[i..end]);
                i = end;
            }
            0x80..=0xBF => {
                let Some(&next) = input.get(i) else { break };
                i += 1;
                let pair = (((c as usize) << 8) | next as usize) & 0x3FFF;
                let distance = pair >> 3;
                let length = (pair & 7) + 3;
                if distance == 0 || distance > out.len() - start {
                    continue;
                }
                for _ in 0..length {
                    let byte = out[out.len() - distance];
                    out.push(byte);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(c ^ 0x80);
            }
            _ => out.push(c),
        }
    }
}

/// Mobipocket's Huffman coding over a dictionary of phrases (the `HUFF` record and its `CDIC`s).
pub(crate) struct Huffman {
    /// By the code's top byte: its length, whether that length is final, its largest code.
    table: Vec<(u32, bool, u64)>,
    min_code: [u64; 33],
    max_code: [u64; 33],
    /// Each phrase, and whether it's already plain (else it's coded itself).
    phrases: Vec<Phrase>,
}

#[derive(Clone)]
enum Phrase {
    Plain(Vec<u8>),
    Coded(Vec<u8>),
    /// Being expanded: a phrase that names itself is damage.
    Busy,
}

impl Huffman {
    pub(crate) fn new(huff: &[u8], cdics: &[&[u8]]) -> Result<Huffman, Error> {
        let bad = || corrupt("its text's dictionary is damaged");
        if huff.get(0..4) != Some(b"HUFF") || huff.len() < 24 {
            return Err(bad());
        }
        let (cache, base) = (be32(huff, 8) as usize, be32(huff, 12) as usize);
        if huff.len() < cache + 1024 || huff.len() < base + 256 {
            return Err(bad());
        }
        let mut table = Vec::with_capacity(256);
        for i in 0..256 {
            let v = be32(huff, cache + i * 4);
            let length = v & 0x1F;
            if length == 0 {
                return Err(bad());
            }
            let max = (((v >> 8) as u64 + 1) << (32 - length)) - 1;
            table.push((length, v & 0x80 != 0, max));
        }
        let mut min_code = [0u64; 33];
        let mut max_code = [0u64; 33];
        for length in 1..=32usize {
            let lo = be32(huff, base + (length - 1) * 8) as u64;
            let hi = be32(huff, base + (length - 1) * 8 + 4) as u64;
            min_code[length] = lo << (32 - length);
            max_code[length] = ((hi + 1) << (32 - length)).wrapping_sub(1);
        }
        let mut phrases = Vec::new();
        for cdic in cdics {
            if cdic.get(0..4) != Some(b"CDIC") || cdic.len() < 16 {
                return Err(bad());
            }
            let total = be32(cdic, 8) as usize;
            let bits = be32(cdic, 12).min(31);
            let count = (1usize << bits).min(total.saturating_sub(phrases.len()));
            for n in 0..count {
                let at = 16 + be16(cdic, 16 + n * 2) as usize;
                let word = be16(cdic, at) as usize;
                let len = word & 0x7FFF;
                let Some(bytes) = cdic.get(at + 2..at + 2 + len) else {
                    return Err(bad());
                };
                phrases.push(if word & 0x8000 != 0 {
                    Phrase::Plain(bytes.to_vec())
                } else {
                    Phrase::Coded(bytes.to_vec())
                });
            }
        }
        Ok(Huffman {
            table,
            min_code,
            max_code,
            phrases,
        })
    }

    pub(crate) fn unpack(
        &mut self,
        data: &[u8],
        out: &mut Vec<u8>,
        depth: u32,
    ) -> Result<(), Error> {
        if depth > 32 {
            return Err(corrupt("its text's dictionary loops"));
        }
        let mut padded = data.to_vec();
        padded.extend_from_slice(&[0; 8]);
        let word = |at: usize| u64::from_be_bytes(padded[at..at + 8].try_into().unwrap_or([0; 8]));
        let mut left = data.len() as i64 * 8;
        let mut at = 0usize;
        let mut x = word(at);
        let mut n: i32 = 32;
        loop {
            if n <= 0 {
                at += 4;
                if at + 8 > padded.len() {
                    break;
                }
                x = word(at);
                n += 32;
            }
            let code = (x >> n) & 0xFFFF_FFFF;
            let (mut length, terminal, mut max) = self.table[(code >> 24) as usize];
            if !terminal {
                while length < 32 && code < self.min_code[length as usize] {
                    length += 1;
                }
                max = self.max_code[length as usize];
            }
            n -= length as i32;
            left -= length as i64;
            if left < 0 {
                break;
            }
            let index = (max.wrapping_sub(code) >> (32 - length)) as usize;
            let Some(phrase) = self.phrases.get(index).cloned() else {
                return Err(corrupt("its text names a phrase it doesn't have"));
            };
            match phrase {
                Phrase::Plain(bytes) => out.extend_from_slice(&bytes),
                Phrase::Coded(bytes) => {
                    self.phrases[index] = Phrase::Busy;
                    let mut plain = Vec::new();
                    self.unpack(&bytes, &mut plain, depth + 1)?;
                    out.extend_from_slice(&plain);
                    self.phrases[index] = Phrase::Plain(plain);
                }
                Phrase::Busy => return Err(corrupt("its text's dictionary loops")),
            }
        }
        Ok(())
    }
}

/// The text records of a book (from `first`, `header.text_records` of them), uncompressed and
/// joined.
pub(crate) fn text(pdb: &Pdb<'_>, header: &Header, first: usize) -> Result<Vec<u8>, Error> {
    let mut huffman = if header.compression == 17480 {
        let huff_at = first - 1 + header.huff_record as usize;
        if header.huff_record == NONE || header.huff_count == 0 {
            return Err(corrupt("its text's dictionary is missing"));
        }
        let cdics: Vec<&[u8]> = (1..header.huff_count as usize)
            .map(|i| pdb.record(huff_at + i))
            .collect();
        Some(Huffman::new(pdb.record(huff_at), &cdics)?)
    } else {
        None
    };
    let mut out = Vec::with_capacity(header.text_length as usize);
    for index in first..first + header.text_records as usize {
        let record = pdb.record(index);
        let flags = if header.mobi { header.extra_flags } else { 0 };
        let body = &record[..record.len() - trailing_size(record, flags)];
        match header.compression {
            1 => out.extend_from_slice(body),
            2 => palmdoc(body, &mut out),
            17480 => {
                if let Some(huffman) = huffman.as_mut() {
                    huffman.unpack(body, &mut out, 0)?;
                }
            }
            other => {
                return Err(Error::Unsupported(format!(
                    "this Kindle book's text is compressed a way luce doesn't know ({other})"
                )));
            }
        }
    }
    if header.text_length > 0 && (header.text_length as usize) < out.len() {
        out.truncate(header.text_length as usize);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palmdoc_expands_literals_spaces_and_copies() {
        // "ab", a run of 2 literals, space+'c', then copy distance 3 length 3.
        let mut out = Vec::new();
        palmdoc(&[b'a', b'b', 2, b'x', b'y', 0xE3, 0x80, 0x1B], &mut out);
        // 0x80 0x1B: pair 27, distance 3, length 6.
        assert_eq!(&out[..6], b"abxy c");
        assert_eq!(out.len(), 12);
        assert_eq!(&out[6..], b"y cy c");
    }

    #[test]
    fn trailing_entries_are_cut_from_a_record() {
        // Text "hello", a multibyte byte saying only itself overlaps, then one trailing entry
        // of 3 bytes (its size, 0x83, last).
        let mut record = b"hello".to_vec();
        record.push(0x00);
        record.extend_from_slice(&[0xAA, 0xBB, 0x83]);
        let size = trailing_size(&record, 0b11);
        assert_eq!(size, 4);
        assert_eq!(&record[..record.len() - size], b"hello");
        assert_eq!(trailing_size(b"hello", 0), 0);
    }

    #[test]
    fn numbers_read_both_ways() {
        assert_eq!(forward_number(&[0x01, 0x82], 0), (130, 2));
        assert_eq!(backward_number(&[0x81, 0x02]), 130);
    }
}
