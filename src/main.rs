#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod gui;

#[cfg(windows)]
fn main() -> eframe::Result<()> {
    gui::main()
}

/// The window app is Windows-only. On other systems use the command-line tool:
/// `cargo run --release --example clean -- <file.xlsx> <out_dir>`
#[cfg(not(windows))]
fn main() {
    eprintln!("DataPrep's window app runs on Windows. Use: cargo run --release --example clean -- <file.xlsx> <out_dir>");
}
