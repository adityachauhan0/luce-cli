//! Luce's engine: the `.luce` file, the library, the command list and the door.
//!
//! Start with [`connect`]. It gives a [`luce_api::Luce`] whether or not another Luce already has the
//! library open. Everything Luce can do is in `commands.rs`; nothing else is a way in.

mod books;
mod commands;
pub mod convert;
pub mod door;
mod engine;
pub mod file;
mod import;
mod index;

use std::path::PathBuf;

pub use door::{connect, connect_within};
pub use engine::Engine;

/// Where the library is: `$LUCE_HOME`, else `~/.luce`.
pub fn default_home() -> PathBuf {
    if let Some(home) = std::env::var_os("LUCE_HOME").filter(|home| !home.is_empty()) {
        return home.into();
    }
    std::env::home_dir().unwrap_or_default().join(".luce")
}

/// Milliseconds since 1970.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

/// A short id nothing else has: 80 random bits, in letters that can't be misread.
pub fn new_id() -> String {
    const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system gives random numbers");
    bytes
        .iter()
        .map(|byte| LETTERS[(byte & 31) as usize] as char)
        .collect()
}

/// A fault that isn't the caller's.
pub(crate) fn oops(error: impl std::fmt::Display) -> luce_api::Error {
    let text = error.to_string();
    let message = if text.contains("disk is full") || text.contains("No space left") {
        "The disk is full. Nothing was changed.".to_string()
    } else if text.contains("readonly database") || text.contains("Permission denied") {
        "Luce isn't allowed to write there. Nothing was changed.".to_string()
    } else {
        format!("Something went wrong inside Luce: {text}")
    };
    luce_api::Error::new(luce_api::Code::Internal, message)
}
