use std::process::Command;

#[test]
fn runner_controller_reaches_input_validation_with_otlp_enabled() {
    let output = Command::new(env!("CARGO_BIN_EXE_hudson"))
        .env_clear()
        // Keep the coverage destination in the otherwise isolated environment.
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|path| ("LLVM_PROFILE_FILE", path)))
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9")
        .args([
            "ops",
            "forgejo",
            "runner-controller",
            "--url",
            "https://forge.example",
            "--owner",
            "synthetic",
            "--runner-namespace",
            "synthetic-runners",
            "--egress-host",
            "forge.example",
            "--max-runners",
            "0",
        ])
        .output()
        .expect("run hudson with an OTLP endpoint");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--max-runners must be between 1 and 32"),
        "the controller must start telemetry and reject the invalid runner limit: {stderr}"
    );
}
