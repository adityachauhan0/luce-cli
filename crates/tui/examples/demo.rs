//! The terminal app on an invented library held in memory. Nothing is saved.
//! `cargo run -p luce-tui --features fake --example demo`

fn main() -> std::io::Result<()> {
    luce_tui::run(std::sync::Arc::new(luce_tui::fake::Fake::new()))
}
