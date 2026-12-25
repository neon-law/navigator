//! The application opens only on macOS.
#![cfg(not(target_os = "macos"))]

#[test]
fn the_application_names_the_command_that_works_here() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_navigator-desktop"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("navigator project watch"), "{message}");
}
