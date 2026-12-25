//! Local audio transcription. Media, conversion, model use, and draft output stay on the workstation.
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};

const MAX_INPUT_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_DURATION: f64 = 10_800.0;
pub(crate) const UNVERIFIED: &str = "Unverified machine transcript";

pub async fn run(file: PathBuf, model: PathBuf, out: PathBuf) -> ExitCode {
    let work = move || transcribe(&file, &model, &out, Path::new(""));
    finish_blocking("local transcription", Box::new(work)).await
}

type Work = Box<dyn FnOnce() -> Result<()> + Send>;

/// Run long local `work` off the async threads and report how it ended.
pub(crate) async fn finish_blocking(label: &str, work: Work) -> ExitCode {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(error)) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("navigator: {label} stopped: {error}");
            ExitCode::from(2)
        }
    }
}

pub(crate) fn known_format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "wav" => Some("wav"),
        "mp3" => Some("mp3"),
        "mp4" | "m4a" | "mov" => Some("mov"),
        "mkv" | "webm" => Some("matroska"),
        "aif" | "aiff" => Some("aiff"),
        "flac" => Some("flac"),
        "ogg" | "opus" => Some("ogg"),
        _ => None,
    }
}

fn new_draft_path(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.extension().is_some_and(|ext| ext == "md"),
        "draft output must have an .md extension"
    );
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .context("resolve the draft output directory")?;
    let path = parent.join(path.file_name().context("output has no filename")?);
    let root = std::env::current_dir()?;
    if crate::projects::manifest::read(&root).is_some() && path.starts_with(&root) {
        ensure!(
            path.starts_with(root.join("documents")),
            "save the draft under git-ignored documents/ or outside the checkout"
        );
        crate::document_sync::ensure_managed_copy_target(&root, &path)?;
    }
    ensure!(
        path.symlink_metadata().is_err(),
        "choose a new draft output path"
    );
    Ok(path)
}

fn local_command(command: &mut Command, operation: &str) -> Result<Output> {
    let output = command
        .output()
        .with_context(|| format!("run {operation}"))?;
    ensure!(
        output.status.success(),
        "{operation} could not process the local recording"
    );
    Ok(output)
}

/// Hash the exact private snapshot that reaches ffprobe and ffmpeg.
fn snapshot(source: &Path, target: &Path) -> Result<String> {
    ensure!(
        source.symlink_metadata()?.is_file(),
        "choose a regular local recording"
    );
    let mut source = std::fs::File::open(source)?.take(MAX_INPUT_BYTES + 1);
    let mut target = std::fs::File::create(target)?;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        ensure!(
            size <= MAX_INPUT_BYTES,
            "recording exceeds the 1 GiB local processing limit"
        );
        let bytes = &buffer[..count];
        target.write_all(bytes)?;
        digest.update(bytes);
    }
    ensure!(size > 0, "the recording is empty");
    let mut hex = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

#[derive(serde::Deserialize)]
struct Recording {
    streams: Vec<MediaStream>,
    format: MediaFormat,
}

#[derive(serde::Deserialize)]
struct MediaStream {
    codec_type: String,
}

#[derive(serde::Deserialize)]
struct MediaFormat {
    duration: String,
}

fn inspect_recording(source: &Path, format: &str, tools: &Path) -> Result<f64> {
    let result = local_command(
        Command::new(tools.join("ffprobe"))
            .args(["-v", "error", "-protocol_whitelist", "file", "-f", format])
            .args([
                "-of",
                "json",
                "-show_entries",
                "stream=codec_type:format=duration",
                "-i",
            ])
            .arg(source),
        "ffprobe",
    )?;
    let probe: Recording = serde_json::from_slice(&result.stdout)
        .context("read the recording's streams and duration")?;
    ensure!(
        probe
            .streams
            .iter()
            .any(|stream| stream.codec_type == "audio"),
        "the recording has no audio stream; make a timecoded visual log instead"
    );
    let duration: f64 = probe.format.duration.parse()?;
    ensure!(
        duration.is_finite() && duration > 0.0 && duration <= MAX_DURATION,
        "recording duration must be within three hours"
    );
    Ok(duration)
}

/// `tools` is the directory holding ffprobe, ffmpeg, and whisper-cli; empty searches `PATH`.
fn transcribe(file: &Path, model: &Path, output: &Path, tools: &Path) -> Result<()> {
    let format = known_format(file)
        .context("choose a WAV, MP3, M4A, MP4, MOV, WebM, MKV, AIFF, FLAC, or Ogg recording")?;
    let output = new_draft_path(output)?;
    let model = model
        .canonicalize()
        .context("supply an installed whisper.cpp model file with --model")?;
    ensure!(
        model.is_file(),
        "supply an installed whisper.cpp model file"
    );
    let scratch = tempfile::tempdir().context("create private transcription directory")?;
    let input = scratch.path().join("recording");
    let sha = snapshot(file, &input)?;
    let duration = inspect_recording(&input, format, tools)?;
    let wave = scratch.path().join("recording.wav");
    local_command(
        Command::new(tools.join("ffmpeg"))
            .args([
                "-v",
                "error",
                "-nostdin",
                "-protocol_whitelist",
                "file",
                "-f",
                format,
                "-i",
            ])
            .arg(&input)
            .args([
                "-map",
                "0:a:0",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-c:a",
                "pcm_s16le",
                "-f",
                "wav",
            ])
            .arg(&wave),
        "FFmpeg local audio conversion",
    )?;
    let briefing = scratch.path().join("recognized");
    local_command(
        Command::new(tools.join("whisper-cli"))
            .arg("-m")
            .arg(&model)
            .arg("-f")
            .arg(wave)
            .args(["-osrt", "-of"])
            .arg(&briefing),
        "local whisper.cpp",
    )?;
    let srt = std::fs::read_to_string(briefing.with_extension("srt"))
        .context("read local Whisper timecodes")?;
    let draft = render_draft(&srt, &sha, duration);
    let mut tmp =
        tempfile::NamedTempFile::new_in(output.parent().context("draft output directory")?)?;
    tmp.write_all(draft.as_bytes())?;
    tmp.persist_noclobber(&output)
        .context("save a new transcript draft")?;
    println!(
        "Saved local transcript draft at {}. Verify it against the recording before filing.",
        output.display()
    );
    Ok(())
}

fn render_draft(srt: &str, sha: &str, duration: f64) -> String {
    let mut markdown = format!(
        "# Recording transcript\n\n> {UNVERIFIED}. Check every line, including short answers and speakers, against the recording.\n\nSource SHA-256: `{sha}`\n\nDuration: {duration:.3} seconds\n\n| Time | Transcript |\n| --- | --- |\n"
    );
    let normalized = srt.replace("\r\n", "\n");
    let mut segments = 0_usize;
    for block in normalized.split("\n\n") {
        let mut lines = block.lines();
        if lines
            .next()
            .is_none_or(|line| line.trim().parse::<u32>().is_err())
        {
            continue;
        }
        let Some(time) = lines
            .next()
            .filter(|line| line.contains(" --> ") && !line.contains('|'))
        else {
            continue;
        };
        let text = lines
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .replace('\\', "\\\\")
            .replace('|', "\\|")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        if !text.is_empty() {
            let _ = writeln!(markdown, "| {time} | {text} |");
            segments += 1;
        }
    }
    if segments == 0 {
        markdown.push_str("| — | No speech was recognized. Listen to the original. |\n");
    }
    markdown
}

pub(crate) fn verify_review(text: &str, hash: &str) -> Result<()> {
    ensure!(
        !text.contains(UNVERIFIED)
            && text.lines().any(|line| line == format!("Source SHA-256: `{hash}`"))
            && text.lines().any(|line| line == "Reviewed against the recording."),
        "review the transcript against the recording, keep its original SHA-256, and replace the unverified warning with 'Reviewed against the recording.'"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The real tool `named` in the environment, or `stand_in` when none is. A named tool never falls back.
    pub(crate) fn named_tool(
        named: Option<std::ffi::OsString>,
        stand_in: &Path,
    ) -> std::ffi::OsString {
        let tool = named.unwrap_or_else(|| stand_in.into());
        eprintln!("running {}", tool.display());
        tool
    }

    #[test]
    fn a_named_tool_never_falls_back_to_its_stand_in() {
        let stand_in = Path::new("stand-in");
        assert_eq!(named_tool(None, stand_in), "stand-in");
        let named = Some("/nonexistent/tool".into());
        assert_eq!(named_tool(named, stand_in), "/nonexistent/tool");
    }

    /// Write an executable shell script standing in for a local tool.
    pub(crate) fn fake_tool(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn sine_wav(path: &Path) -> Vec<u8> {
        let count = 16_000_u32 * 30;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&(36 + count * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&[16, 0, 0, 0, 1, 0, 1, 0]);
        bytes.extend_from_slice(&16_000_u32.to_le_bytes());
        bytes.extend_from_slice(&32_000_u32.to_le_bytes());
        bytes.extend_from_slice(&[2, 0, 16, 0]);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(count * 2).to_le_bytes());
        for index in 0..count {
            let sample = if index % 56 < 28 { 500_i16 } else { -500_i16 };
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, &bytes).unwrap();
        bytes
    }

    const WHISPER: &str = r#"test "$1" = -m && test -f "$2" && test "$3" = -f && test -s "$4" &&
test "$5" = -osrt && test "$6" = -of || exit 2
printf '1\n00:00:02,000 --> 00:00:04,000\nSynthetic | speech\n\n' > "$7.srt""#;

    struct Fixture {
        scratch: tempfile::TempDir,
        tools: PathBuf,
        source: PathBuf,
        model: PathBuf,
        output: PathBuf,
    }

    const FFMPEG: &str = r#"for last; do :; done; printf 'RIFF' > "$last""#;

    /// A recording, a model, and a tool directory whose ffprobe reports `probe`.
    fn fixture(probe: &str, whisper: &str) -> Fixture {
        let scratch = tempfile::tempdir().unwrap();
        let tools = scratch.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        fake_tool(&tools, "ffprobe", &format!("printf '%s' '{probe}'"));
        fake_tool(&tools, "ffmpeg", FFMPEG);
        fake_tool(&tools, "whisper-cli", whisper);
        let source = scratch.path().join("recording.m4a");
        std::fs::write(&source, b"synthetic recording bytes").unwrap();
        let model = scratch.path().join("model.bin");
        std::fs::write(&model, b"synthetic model fixture").unwrap();
        let output = scratch.path().join("review.md");
        Fixture {
            scratch,
            tools,
            source,
            model,
            output,
        }
    }

    const AUDIO: &str = r#"{"streams":[{"codec_type":"video"},{"codec_type":"audio"}],"format":{"duration":"12.5"}}"#;

    fn transcribed(fixture: &Fixture) -> Result<()> {
        transcribe(
            &fixture.source,
            &fixture.model,
            &fixture.output,
            &fixture.tools,
        )
    }

    #[test]
    fn a_draft_records_the_source_hash_duration_and_escaped_segments() {
        let srt = r#"printf '1\r\n00:00:01,000 --> 00:00:02,000\r\nA <b>bold</b> \\ answer\r\n\r\nnot-a-number\n00:00:03,000 --> 00:00:04,000\nskipped\n\n2\nno arrow here\nskipped\n\n3\n00:00:05,000 --> 00:00:06,000\n\n4\n00:00:07,000 --> 00:00:08,000\nSecond\nline\n\n' > "$7.srt""#;
        let fixture = fixture(AUDIO, srt);
        transcribed(&fixture).unwrap();
        let draft = std::fs::read_to_string(&fixture.output).unwrap();
        let hash = model::documents::sha256_hex(b"synthetic recording bytes");
        assert!(draft.contains(&format!("Source SHA-256: `{hash}`")));
        assert!(draft.contains("Duration: 12.500 seconds"));
        assert!(draft
            .contains("| 00:00:01,000 --> 00:00:02,000 | A &lt;b&gt;bold&lt;/b&gt; \\\\ answer |"));
        assert!(draft.contains("| 00:00:07,000 --> 00:00:08,000 | Second line |"));
        assert!(!draft.contains("skipped"));
        assert!(!draft.contains("No speech was recognized"));
        let refused = transcribed(&fixture).unwrap_err().to_string();
        assert!(refused.contains("new draft output path"), "{refused}");
    }

    #[test]
    fn silence_produces_a_draft_that_sends_the_reader_to_the_recording() {
        let fixture = fixture(AUDIO, r#"printf '' > "$7.srt""#);
        transcribed(&fixture).unwrap();
        let draft = std::fs::read_to_string(&fixture.output).unwrap();
        assert!(draft.contains("No speech was recognized. Listen to the original."));
    }

    #[test]
    fn recordings_without_audio_or_beyond_three_hours_are_refused() {
        for (probe, expected) in [
            (
                r#"{"streams":[{"codec_type":"video"}],"format":{"duration":"12"}}"#,
                "no audio stream",
            ),
            (
                r#"{"streams":[{"codec_type":"audio"}],"format":{"duration":"10800.5"}}"#,
                "within three hours",
            ),
            (
                r#"{"streams":[{"codec_type":"audio"}],"format":{"duration":"0"}}"#,
                "within three hours",
            ),
            ("not json", "streams and duration"),
        ] {
            let fixture = fixture(probe, WHISPER);
            let error = format!("{:#}", transcribed(&fixture).unwrap_err());
            assert!(error.contains(expected), "{error}");
            assert!(!fixture.output.exists());
        }
    }

    #[test]
    fn a_failing_local_tool_leaves_no_draft() {
        let fixture = fixture(AUDIO, "exit 1");
        let error = transcribed(&fixture).unwrap_err().to_string();
        assert!(
            error.contains("local whisper.cpp could not process"),
            "{error}"
        );
        assert!(!fixture.output.exists());
        fake_tool(&fixture.tools, "ffmpeg", "exit 1");
        let error = transcribed(&fixture).unwrap_err().to_string();
        assert!(error.contains("FFmpeg local audio conversion could not"));
        let missing = fixture.scratch.path().join("no-tools");
        let error = transcribe(&fixture.source, &fixture.model, &fixture.output, &missing)
            .unwrap_err()
            .to_string();
        assert_eq!(error, "run ffprobe");
    }

    #[test]
    fn inputs_and_outputs_are_checked_before_any_tool_runs() {
        let fixture = fixture(AUDIO, WHISPER);
        let dir = fixture.scratch.path();
        let refuse = |file: &Path, model: &Path, output: &Path| {
            format!(
                "{:#}",
                transcribe(file, model, output, &fixture.tools).unwrap_err()
            )
        };
        let text = dir.join("notes.txt");
        std::fs::write(&text, b"text").unwrap();
        assert!(refuse(&text, &fixture.model, &fixture.output).contains("choose a WAV"));
        assert!(
            refuse(&fixture.source, &fixture.model, &dir.join("review.txt"))
                .contains(".md extension")
        );
        assert!(
            refuse(&fixture.source, &dir.join("absent.bin"), &fixture.output).contains("--model")
        );
        assert!(refuse(&fixture.source, dir, &fixture.output).contains("model file"));
        let empty = dir.join("empty.wav");
        std::fs::write(&empty, b"").unwrap();
        assert!(refuse(&empty, &fixture.model, &fixture.output).contains("recording is empty"));
        let folder = dir.join("folder.wav");
        std::fs::create_dir(&folder).unwrap();
        assert!(refuse(&folder, &fixture.model, &fixture.output).contains("regular local"));
        assert!(!fixture.output.exists());
    }

    #[test]
    fn recognized_containers_map_to_their_demuxer() {
        for (name, format) in [
            ("a.WAV", Some("wav")),
            ("a.mp3", Some("mp3")),
            ("a.m4a", Some("mov")),
            ("a.webm", Some("matroska")),
            ("a.aiff", Some("aiff")),
            ("a.flac", Some("flac")),
            ("a.opus", Some("ogg")),
            ("a.txt", None),
            ("noextension", None),
        ] {
            assert_eq!(known_format(Path::new(name)), format, "{name}");
        }
    }

    #[tokio::test]
    async fn local_work_ends_with_the_code_its_outcome_names() {
        let done: super::Work = Box::new(|| Ok(()));
        let refused: super::Work = Box::new(|| anyhow::bail!("refused"));
        let stopped: super::Work = Box::new(|| std::panic::resume_unwind(Box::new(())));
        for (work, code) in [
            (done, ExitCode::SUCCESS),
            (refused, ExitCode::from(2)),
            (stopped, ExitCode::from(2)),
        ] {
            assert_eq!(super::finish_blocking("sample", work).await, code);
        }
    }

    #[tokio::test]
    async fn run_reports_a_refused_recording_as_exit_code_two() {
        let dir = tempfile::tempdir().unwrap();
        let code = run(
            dir.path().join("notes.txt"),
            dir.path().join("model.bin"),
            dir.path().join("review.md"),
        )
        .await;
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn a_draft_inside_a_project_checkout_belongs_under_documents() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_draft_inside_a_project_checkout_belongs_under_documents"
        )) {
            return;
        }
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().canonicalize().unwrap();
        std::fs::write(
            root.join(crate::projects::manifest::FILE),
            "project: sample-estate\n",
        )
        .unwrap();
        std::env::set_current_dir(&root).unwrap();
        let refused = new_draft_path(&root.join("review.md")).unwrap_err();
        assert!(refused.to_string().contains("documents/"), "{refused}");
        let init = ["init", "--quiet"];
        assert!(crate::projects::lifecycle::git(&root, &init).is_ok());
        std::fs::write(root.join(".gitignore"), "documents/\n").unwrap();
        std::fs::create_dir(root.join("documents")).unwrap();
        let kept = root.join("documents/review.md");
        assert_eq!(new_draft_path(&kept).unwrap(), kept);
        let outside = tempfile::tempdir().unwrap();
        let elsewhere = new_draft_path(&outside.path().join("review.md")).unwrap();
        assert_eq!(elsewhere.file_name().unwrap(), "review.md");
    }

    /// The pipeline runs over stand-ins everywhere, and over the installed
    /// `FFmpeg` where there is one.
    #[test]
    fn local_audio_pipeline_binds_a_timecoded_draft_to_the_source() {
        let probe = format!("printf '%s' '{}'", AUDIO.replace("12.5", "30"));
        let installed = ["ffmpeg", "ffprobe"]
            .iter()
            .all(|program| Command::new(program).arg("-version").output().is_ok());
        let real = (r#"exec ffmpeg "$@""#, r#"exec ffprobe "$@""#);
        for (ffmpeg, ffprobe) in [(FFMPEG, probe.as_str())]
            .into_iter()
            .chain(installed.then_some(real))
        {
            binds_a_timecoded_draft(ffmpeg, ffprobe);
        }
    }

    fn binds_a_timecoded_draft(ffmpeg: &str, ffprobe: &str) {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("recording.wav");
        let model = scratch.path().join("synthetic-model.bin");
        let output = scratch.path().join("review.md");
        let tools = scratch.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        fake_tool(&tools, "whisper-cli", WHISPER);
        fake_tool(&tools, "ffmpeg", ffmpeg);
        fake_tool(&tools, "ffprobe", ffprobe);
        let bytes = sine_wav(&source);
        let hash = model::documents::sha256_hex(&bytes);
        std::fs::write(&model, b"synthetic model fixture").unwrap();
        transcribe(&source, &model, &output, &tools).unwrap();
        let draft = std::fs::read_to_string(&output).unwrap();
        assert!(draft.contains(&format!("Source SHA-256: `{hash}`")));
        assert!(draft.contains("Duration: 30.000 seconds"));
        assert!(draft.contains("00:00:02,000 --> 00:00:04,000 | Synthetic \\| speech"));
        assert!(verify_review(&draft, &hash).is_err());
        let reviewed = draft
            .lines()
            .map(|line| {
                if line.contains(UNVERIFIED) {
                    "Reviewed against the recording."
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        verify_review(&reviewed, &hash).unwrap();
        assert!(verify_review(&reviewed, &"0".repeat(64)).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(transcribe(&source, &model, &output, &tools).is_err());
    }

    #[test]
    fn known_format_names_the_container_from_the_extension() {
        for (name, format) in [
            ("a.wav", "wav"),
            ("a.MP3", "mp3"),
            ("a.m4a", "mov"),
            ("a.mp4", "mov"),
            ("a.MOV", "mov"),
            ("a.mkv", "matroska"),
            ("a.webm", "matroska"),
            ("a.aif", "aiff"),
            ("a.aiff", "aiff"),
            ("a.flac", "flac"),
            ("a.ogg", "ogg"),
            ("a.opus", "ogg"),
        ] {
            assert_eq!(known_format(Path::new(name)), Some(format), "{name}");
        }
        assert_eq!(known_format(Path::new("notes.md")), None);
        assert_eq!(known_format(Path::new("recording")), None);
    }

    #[test]
    fn render_draft_escapes_table_cells_and_keeps_an_empty_recording_row() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\nHello | <world>\r\n\r\nnot-a-cue\n\n2\n00:00:03,000 --> 00:00:04,000\n\n";
        let draft = render_draft(srt, "abc", 1.5);
        assert!(draft.contains(UNVERIFIED));
        assert!(draft.contains("Source SHA-256: `abc`"));
        assert!(draft.contains("Duration: 1.500 seconds"));
        assert!(draft.contains("| 00:00:01,000 --> 00:00:02,000 | Hello \\| &lt;world&gt; |"));
        assert!(!draft.contains("not-a-cue"));
        let empty = render_draft("garbage", "abc", 0.0);
        assert!(empty.contains("No speech was recognized"));
    }

    #[test]
    fn snapshot_hashes_a_regular_file_and_refuses_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("take.wav");
        let target = dir.path().join("copy");
        std::fs::write(&source, b"abc").unwrap();
        let hex = snapshot(&source, &target).unwrap();
        assert_eq!(hex, model::documents::sha256_hex(b"abc"));
        assert_eq!(std::fs::read(&target).unwrap(), b"abc");
        std::fs::write(&source, b"").unwrap();
        assert!(snapshot(&source, &target)
            .unwrap_err()
            .to_string()
            .contains("empty"));
    }

    #[test]
    fn new_draft_path_requires_markdown_and_a_free_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(new_draft_path(&dir.path().join("notes.txt"))
            .unwrap_err()
            .to_string()
            .contains(".md"));
        let draft = dir.path().join("review.md");
        let resolved = new_draft_path(&draft).unwrap();
        assert_eq!(resolved.file_name().unwrap(), "review.md");
        std::fs::write(&resolved, b"taken").unwrap();
        assert!(new_draft_path(&draft)
            .unwrap_err()
            .to_string()
            .contains("new draft"));
    }

    #[test]
    fn verify_review_keeps_the_source_hash_and_drops_the_unverified_banner() {
        let hash = "a".repeat(64);
        let draft = render_draft("1\n00:00:00,000 --> 00:00:01,000\nHi\n", &hash, 1.0);
        assert!(verify_review(&draft, &hash).is_err());
        let reviewed = draft.replace(
            &format!("> {UNVERIFIED}. Check every line, including short answers and speakers, against the recording."),
            "Reviewed against the recording.",
        );
        verify_review(&reviewed, &hash).unwrap();
        assert!(verify_review(&reviewed, &"b".repeat(64)).is_err());
    }

    /// The command finds its tools on `PATH`, writes the draft, and succeeds;
    /// a second run refuses to overwrite it.
    #[tokio::test]
    async fn the_command_writes_a_draft_once_with_the_tools_on_the_path() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_command_writes_a_draft_once_with_the_tools_on_the_path"
        )) {
            return;
        }
        let fixture = fixture(AUDIO, WHISPER);
        let paths = std::env::join_paths(
            std::iter::once(fixture.tools.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        std::env::set_var("PATH", paths);
        let again = || {
            run(
                fixture.source.clone(),
                fixture.model.clone(),
                fixture.output.clone(),
            )
        };
        assert_eq!(again().await, ExitCode::SUCCESS);
        let draft = std::fs::read_to_string(&fixture.output).unwrap();
        assert!(draft.contains("Synthetic \\| speech"));
        assert_eq!(again().await, ExitCode::from(2));
        assert_eq!(std::fs::read_to_string(&fixture.output).unwrap(), draft);
    }
}
