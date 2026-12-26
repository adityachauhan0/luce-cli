//! Reads scanned pages with PP-OCRv5 mobile: find the lines, read them, put them in reading order.
//!
//! Text lines and word boxes come back in the same `Sheet` form a PDF's text layer gives, so the
//! rest of Luce doesn't know the difference. No UI here.

mod book;
mod detect;
mod model;
mod read;
mod recognize;

use std::fmt;
use std::path::PathBuf;

pub use book::{ReadError, read_file};
pub use luce_fetch::FetchError;
pub use model::{ModelFile, TOTAL_BYTES, ensure, folder, is_ready};
pub use read::{Reader, read_sheet};

/// Why a page couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrError {
    /// The models could not be fetched. What arrived stays for next time.
    Download(FetchError),
    /// The models are not here yet: `ensure` fetches them.
    NotReady,
    /// The models wouldn't load, or failed on a page.
    Model(String),
    /// The page could not be drawn.
    Page(usize),
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Download(error) => write!(f, "{error}"),
            Self::NotReady => f.write_str("The reading model hasn't been fetched yet"),
            Self::Model(detail) => write!(f, "The reading model failed: {detail}"),
            Self::Page(page) => write!(f, "Page {} could not be drawn", page + 1),
        }
    }
}

impl std::error::Error for OcrError {}

impl From<FetchError> for OcrError {
    fn from(error: FetchError) -> Self {
        Self::Download(error)
    }
}

impl From<ort::Error> for OcrError {
    fn from(error: ort::Error) -> Self {
        Self::Model(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, OcrError>;

/// Where the models live under a library's root.
pub fn root_folder(root: &std::path::Path) -> PathBuf {
    folder(root)
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../ingest/tests/support/test_dir.rs"]
mod test_dir;
