//! Bounded runs of the local text tools.

use std::io::Read as _;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};

/// One page of a large scan takes seconds. A tool still running after this
/// is stuck on a malformed file.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Run `command` with only `PATH` and the Tesseract data directory from this
/// process's environment, so a parser of untrusted bytes never holds a
/// credential.
pub(crate) fn output(command: &mut Command) -> Result<Output> {
    output_within(command, TIMEOUT)
}

fn output_within(command: &mut Command, timeout: Duration) -> Result<Output> {
    command.env_clear().env("OMP_THREAD_LIMIT", "1");
    for key in ["PATH", "TESSDATA_PREFIX"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().context("tool has no stdout")?;
    let mut stderr = child.stderr.take().context("tool has no stderr")?;
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            child.kill()?;
            child.wait()?;
            return Err(anyhow!("the tool did not finish in {}s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok(Output {
        status,
        stdout: collected(out)?,
        stderr: collected(err)?,
    })
}

/// What a pipe's reader thread collected.
fn collected(reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| anyhow!("reading the tool's output failed"))?
        .context("read the tool's output")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_sees_no_inherited_secret_and_cannot_run_forever() {
        // Cargo sets this for every test process, so it stands in for a secret.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let seen = output(Command::new("sh").args(["-c", "env"])).unwrap();
        let seen = String::from_utf8(seen.stdout).unwrap();
        assert!(seen.contains("OMP_THREAD_LIMIT=1") && !seen.contains("CARGO_MANIFEST_DIR"));
        let error = output_within(Command::new("sleep").arg("5"), Duration::from_millis(50));
        assert!(error.unwrap_err().to_string().contains("did not finish"));
    }

    #[test]
    fn a_reader_that_fails_or_panics_reports_the_unread_output() {
        let failed = |reader: fn() -> std::io::Result<Vec<u8>>| {
            collected(std::thread::spawn(reader))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            failed(|| Err(std::io::Error::other("synthetic"))),
            "read the tool's output"
        );
        assert_eq!(
            failed(|| panic!("synthetic reader panic")),
            "reading the tool's output failed"
        );
    }
}
