//! Luce in a terminal: the library, reading, highlighting and writing, by keyboard and mouse.
//!
//! It holds nothing of its own. Everything shown comes from [`luce_api::Luce`], asked on other
//! threads so drawing never waits. What happens goes into [`app::App`] and cells come out, so all
//! of it runs in tests without a terminal. How the parts fit is in the crate's README.

// A list of one stretch is what is meant, not the numbers in it.
#![allow(clippy::single_range_in_vec_init)]

use std::io;
use std::sync::Arc;

use luce_api::Luce;

mod app;
mod bar;
mod clip;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
mod field;
mod files;
mod flow;
mod foot;
mod free;
mod grid;
mod html;
mod kept;
mod keys;
mod markdown;
mod maths;
mod moon;
mod page;
mod pictures;
mod reader;
mod rich;
mod room;
mod sheet;
mod shelf;
mod stage;
mod sync;
mod term;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod worker;
mod writer;

/// Runs the terminal app until it is quit. The terminal is put back however it ends.
pub fn run(luce: Arc<dyn Luce>) -> io::Result<()> {
    term::run(luce)
}
