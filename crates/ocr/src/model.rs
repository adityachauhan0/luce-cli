//! The two model files, fetched once into `<root>/ocr/` at a pinned revision.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use luce_fetch::{Fetch, fetch, hub_url};

use crate::Result;

/// One file to fetch and how to check it.
pub struct ModelFile {
    pub repo: &'static str,
    pub revision: &'static str,
    pub path: &'static str,
    /// Where it goes under `<root>/ocr/`.
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

const DET: &str = "PaddlePaddle/PP-OCRv5_mobile_det_onnx";
const DET_REVISION: &str = "e6f4fa85f00e168c862bc462aebca69eef9b3d3d";
const REC: &str = "PaddlePaddle/PP-OCRv5_mobile_rec_onnx";
const REC_REVISION: &str = "ed152b8b495f84de93cda5709d768548a9127622";

/// Everything the reader needs. `inference.yml` is the dictionary.
pub const FILES: [ModelFile; 3] = [
    ModelFile {
        repo: DET,
        revision: DET_REVISION,
        path: "inference.onnx",
        name: "det.onnx",
        bytes: 4826518,
        sha256: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
    },
    ModelFile {
        repo: REC,
        revision: REC_REVISION,
        path: "inference.onnx",
        name: "rec.onnx",
        bytes: 16534782,
        sha256: "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
    },
    ModelFile {
        repo: REC,
        revision: REC_REVISION,
        path: "inference.yml",
        name: "rec.yml",
        bytes: 148345,
        sha256: "5dfeb2777f6d0db8177d8128a8acfcf6e6276dc4ac73ea3bf0dc06d6a5e85d8e",
    },
];

/// All the files, in bytes.
pub const TOTAL_BYTES: u64 = FILES[0].bytes + FILES[1].bytes + FILES[2].bytes;

/// Where the models live under a library's root.
pub fn folder(root: &Path) -> PathBuf {
    root.join("ocr")
}

/// True when every file is here. Size alone: `ensure` checks the hash when it fetches.
pub fn is_ready(root: &Path) -> bool {
    FILES.iter().all(|file| {
        folder(root)
            .join(file.name)
            .metadata()
            .is_ok_and(|found| found.len() == file.bytes)
    })
}

/// Fetches what isn't here yet, picking up any `.part` left behind. `progress` gets the bytes held
/// so far across all the files. Stops with `Cancelled` when `cancel` is set.
pub fn ensure(root: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Result<()> {
    let mut before = 0;
    for file in &FILES {
        let job = Fetch {
            url: url_of(file),
            dest: folder(root).join(file.name),
            bytes: file.bytes,
            sha256: file.sha256,
        };
        fetch(&job, cancel, &mut |have| progress(before + have))?;
        before += file.bytes;
    }
    Ok(())
}

fn url_of(file: &ModelFile) -> String {
    // Tests stand in a server of their own.
    match std::env::var("LUCE_OCR_MIRROR") {
        Ok(mirror) => format!("{mirror}/{}", file.name),
        Err(_) => hub_url(file.repo, file.revision, file.path),
    }
}

/// The characters the recogniser can give, in the order of its outputs, from `inference.yml`.
pub(crate) fn read_dictionary(yml: &str) -> Vec<String> {
    let mut lines = yml
        .lines()
        .skip_while(|line| !line.contains("character_dict:"));
    lines.next();
    lines
        .take_while(|line| line.trim_start().starts_with("- "))
        .filter_map(|line| line.trim_start().strip_prefix("- "))
        .map(unquote)
        .collect()
}

/// A YAML scalar as written in that list.
fn unquote(item: &str) -> String {
    let item = item.trim_end();
    if item.len() >= 2 && item.starts_with('\'') && item.ends_with('\'') {
        return item[1..item.len() - 1].replace("''", "'");
    }
    if item.len() >= 2 && item.starts_with('"') && item.ends_with('"') {
        let inner = &item[1..item.len() - 1];
        let mut text = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                text.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => text.push('\n'),
                Some('t') => text.push('\t'),
                Some('u') => {
                    let code: String = chars.by_ref().take(4).collect();
                    text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                }
                Some('U') => {
                    let code: String = chars.by_ref().take(8).collect();
                    text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                }
                Some('x') => {
                    let code: String = chars.by_ref().take(2).collect();
                    text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                }
                Some(other) => text.push(other),
                None => {}
            }
        }
        return text;
    }
    item.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dictionary_reads_quoted_and_plain_items() {
        let yml = "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - a\n  - '''\n  - '#'\n  - \"\\\\\"\n  - \"\\u3000\"\n  - 字\nOther: 1\n";
        assert_eq!(
            read_dictionary(yml),
            ["a", "'", "#", "\\", "\u{3000}", "字"]
        );
    }
}
