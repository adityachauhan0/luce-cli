//! Multiple renditions (`META-INF/container.xml` with more than one `<rootfile>`).
//!
//! The first rendition stays the primary `text.json`.
//! Additional renditions are stored in a side folder `renditions/` alongside `renditions.json`.

use serde::{Deserialize, Serialize};

use crate::{Chapter, PageList, Writing};

/// The shape of `renditions/renditions.json`.
pub const RENDITIONS_VERSION: u32 = 1;

/// Metadata for one `<rootfile>` entry in `META-INF/container.xml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenditionMeta {
    /// 0 for the primary rendition (`text.json`), 1.. for additional renditions (`renditions/r<n>/`).
    pub index: usize,
    pub full_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_mode: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rtl: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writing: Option<String>,
}

impl RenditionMeta {
    /// A concise human-readable name for the switcher UI.
    pub fn display_label(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return label.to_owned();
        }
        if self.index == 0 {
            return match self.layout.as_deref() {
                Some("pre-paginated") => "Fixed layout".into(),
                _ => "Default".into(),
            };
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(mode) = self
            .access_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(sentence_case(mode));
        }
        if let Some(layout) = self
            .layout
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let name = match layout {
                "pre-paginated" => "Fixed layout".into(),
                "reflowable" => "Reflowable".into(),
                other => sentence_case(other),
            };
            parts.push(name);
        }
        if let Some(lang) = self
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(lang.to_owned());
        }
        if !parts.is_empty() {
            return parts.join(", ");
        }
        format!("Edition {}", self.index + 1)
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Manifest stored in `renditions/renditions.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenditionManifest {
    pub version: u32,
    pub entries: Vec<RenditionMeta>,
}

/// Parsed content of an additional rendition (`index >= 1`).
#[derive(Debug, Clone)]
pub struct ExtraRendition {
    pub index: usize,
    pub chapters: Vec<Chapter>,
    pub pictures: Vec<(String, Vec<u8>)>,
    pub face: Option<String>,
    pub fonts: Vec<(String, Vec<u8>)>,
    pub rtl: bool,
    pub writing: Writing,
    pub pagelist: Option<PageList>,
}

/// All renditions of a multi-rendition EPUB. Present on `Parsed` only when a book has > 1 rendition.
#[derive(Debug, Clone)]
pub struct Renditions {
    /// Metadata for every rendition, starting with index 0 (the primary rendition).
    pub entries: Vec<RenditionMeta>,
    /// Parsed payloads for additional renditions (`index >= 1`).
    pub extras: Vec<ExtraRendition>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_labels_prefer_rendition_label_then_traits() {
        let primary = RenditionMeta {
            index: 0,
            full_path: "EPUB/package.opf".into(),
            ..Default::default()
        };
        assert_eq!(primary.display_label(), "Default");

        let braille = RenditionMeta {
            index: 1,
            full_path: "EPUB/package-braille.opf".into(),
            label: Some("Pre-translated to braille".into()),
            access_mode: Some("tactile".into()),
            ..Default::default()
        };
        assert_eq!(braille.display_label(), "Pre-translated to braille");

        let fixed = RenditionMeta {
            index: 1,
            full_path: "EPUB/fixed.opf".into(),
            layout: Some("pre-paginated".into()),
            ..Default::default()
        };
        assert_eq!(fixed.display_label(), "Fixed layout");
    }
}
