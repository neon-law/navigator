//! Navigator for macOS: local files, demo chats, and Project sync.

#[cfg(target_os = "macos")]
mod app;

#[cfg(target_os = "macos")]
fn main() {
    app::launch();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The Navigator app runs on macOS. Use `navigator project watch` here.");
    std::process::exit(2);
}
