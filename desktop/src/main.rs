//! Navigator for macOS: one window that keeps Project repositories in the
//! Firm's shared folder by running the embedded `navigator project watch`.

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
