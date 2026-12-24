//! Tern can take over an interactive launch before the terminal UI starts.
#[path = "../../../packages/tern-plugin/mod.rs"]
mod tern;

fn main() {
    std::process::exit(tern::chat().unwrap_or_else(|| horon_tui::run(std::env::args_os())));
}
