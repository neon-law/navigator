use std::fs;
use std::io::Read;

use flate2::read::GzDecoder;

use super::*;

const VERSION_BUDGET: Duration = Duration::from_secs(10);

#[tokio::test]
#[ignore = "downloads the pinned reference engine when the workspace CI job requests it"]
async fn acquire_pinned_duckdb() -> Result<()> {
    let destination = PathBuf::from(
        std::env::var_os("NAVIGATOR_TEST_DUCKDB_BIN").context("set the DuckDB fixture path")?,
    );
    let pins: Pins = serde_json::from_str(include_str!("../ephemeris_duckdb_pins.json"))?;
    ensure!(pins.schema_version == 1, "unsupported DuckDB pin schema");
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64-gnu",
        ("macos", "aarch64") => "macos-arm64",
        _ => bail!("no DuckDB fixture for this host"),
    };
    let pin = pins
        .binaries
        .iter()
        .find(|pin| pin.platform == platform)
        .context("DuckDB fixture platform is missing from the pins")?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let archive = fetch_archive(&client, pin).await?;
    install(&destination, &archive, pin, &pins.engine_version).await
}

async fn fetch_archive(client: &reqwest::Client, pin: &BinaryPin) -> Result<Vec<u8>> {
    for attempt in 1..5 {
        match download(client, pin).await {
            Ok(archive) => return Ok(archive),
            Err(error) => {
                eprintln!("DuckDB fixture fetch attempt {attempt} failed: {error}; retrying");
            }
        }
        tokio::time::sleep(Duration::from_secs(10 * attempt)).await;
    }
    download(client, pin).await
}

async fn download(client: &reqwest::Client, pin: &BinaryPin) -> Result<Vec<u8>> {
    let cap = usize::try_from(pin.archive_bytes)? + 1;
    let mut response = client
        .get(&pin.archive_url)
        .send()
        .await?
        .error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let available = cap - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(available)]);
        if bytes.len() == cap {
            break;
        }
    }
    Ok(bytes)
}

fn extract(archive: &[u8], pin: &BinaryPin) -> Result<Vec<u8>> {
    ensure!(
        archive.len() as u64 == pin.archive_bytes && digest(archive) == pin.archive_sha256,
        "DuckDB fixture archive differs from its pin"
    );
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    let mut members = archive.entries()?;
    let mut member = members
        .next()
        .context("DuckDB fixture archive is empty")??;
    ensure!(
        member.path_bytes().as_ref() == b"duckdb"
            && member.header().entry_type().is_file()
            && member.size() == pin.binary_bytes,
        "DuckDB fixture archive inventory differs"
    );
    let mut bytes = Vec::new();
    member.read_to_end(&mut bytes)?;
    ensure!(
        members.next().is_none(),
        "DuckDB fixture archive inventory differs"
    );
    ensure!(
        bytes.len() as u64 == pin.binary_bytes && digest(&bytes) == pin.binary_sha256,
        "DuckDB fixture executable differs from its pin"
    );
    Ok(bytes)
}

async fn install(destination: &Path, archive: &[u8], pin: &BinaryPin, version: &str) -> Result<()> {
    let bytes = extract(archive, pin)?;
    let directory = destination
        .parent()
        .context("DuckDB fixture needs an output directory")?;
    let mut candidate = tempfile::NamedTempFile::new_in(directory)?;
    candidate.write_all(&bytes)?;
    candidate.as_file().sync_all()?;
    fs::set_permissions(candidate.path(), fs::Permissions::from_mode(0o555))?;
    // Close the writable descriptor before running the verified file.
    let candidate = candidate.into_temp_path();
    let mut command = tokio::process::Command::new(&candidate);
    command
        .args(["-no-init", "-no-agent", "-version"])
        .env_clear()
        .env("HOME", directory)
        .kill_on_drop(true);
    let output = tokio::time::timeout(VERSION_BUDGET, command.output()).await??;
    ensure!(
        output.status.success()
            && std::str::from_utf8(&output.stdout)?.starts_with(&format!("{version} ")),
        "DuckDB fixture engine version differs"
    );
    candidate.persist_noclobber(destination)?;
    Ok(())
}

fn synthetic_archive(entries: &[(&str, &[u8])], expected: &[u8]) -> (Vec<u8>, BinaryPin) {
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(gzip);
    for (name, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o500);
        header.set_cksum();
        archive.append_data(&mut header, name, *bytes).unwrap();
    }
    let archive = archive.into_inner().unwrap().finish().unwrap();
    let pin = BinaryPin {
        platform: String::new(),
        archive_url: String::new(),
        archive_bytes: archive.len() as u64,
        archive_sha256: digest(&archive),
        binary_bytes: expected.len() as u64,
        binary_sha256: digest(expected),
    };
    (archive, pin)
}

#[tokio::test]
async fn publishes_verified_fixture_once_and_rejects_wrong_engine_version() -> Result<()> {
    let script = b"#!/bin/sh\nprintf 'v2.0.0 synthetic engine\\n'\n";
    let (archive, pin) = synthetic_archive(&[("duckdb", script)], script);
    let directory = private_directory()?;
    let destination = directory.path().join("duckdb");

    assert!(install(&destination, &archive, &pin, "v0.0.0")
        .await
        .is_err());
    assert!(!destination.exists());
    install(&destination, &archive, &pin, "v2.0.0").await?;
    assert_eq!(fs::read(&destination)?, script);
    assert!(install(&destination, &archive, &pin, "v2.0.0")
        .await
        .is_err());
    Ok(())
}

#[test]
fn rejects_unpinned_archive_and_extra_or_corrupted_executable() {
    let script = b"synthetic executable";
    let (mut archive, pin) = synthetic_archive(&[("duckdb", script)], script);
    archive[0] ^= 1;
    let error = extract(&archive, &pin).unwrap_err();
    assert!(error.to_string().contains("archive differs"));

    let (archive, pin) = synthetic_archive(&[("duckdb", script), ("extra", b"")], script);
    let error = extract(&archive, &pin).unwrap_err();
    assert!(error.to_string().contains("inventory differs"));

    let (archive, mut pin) = synthetic_archive(&[("duckdb", script)], script);
    pin.binary_sha256 = digest(b"modified");
    let error = extract(&archive, &pin).unwrap_err();
    assert!(error.to_string().contains("executable differs"));
}
