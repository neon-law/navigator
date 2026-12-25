//! Local chaptered audiobook export from reviewed Markdown.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use anyhow::{ensure, Context, Result};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

const SAMPLE_RATE: u32 = 24_000;

#[derive(Debug, Default, PartialEq, Eq)]
struct Chapter {
    title: String,
    narration: String,
}

pub async fn run(file: PathBuf, voice: String, out: PathBuf) -> ExitCode {
    let work = move || export_on(std::env::consts::OS, &file, &voice, &out);
    crate::media_transcribe::finish_blocking("local audiobook export", Box::new(work)).await
}

/// Narration comes from the `say` command, which only macOS has.
fn export_on(system: &str, file: &Path, voice: &str, out: &Path) -> Result<()> {
    ensure!(
        system == "macos",
        "audiobook export requires macOS narration"
    );
    export(file, voice, out, Path::new(""))
}

fn chapters(markdown: &str) -> Result<Vec<Chapter>> {
    let mut chapters = Vec::<Chapter>::new();
    let mut preamble = String::new();
    let mut in_heading = false;

    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { .. }) => {
                chapters.push(Chapter::default());
                in_heading = true;
            }
            Event::End(TagEnd::Heading(_)) => in_heading = false,
            other => {
                let text = match other {
                    Event::Text(ref text) | Event::Code(ref text) => text,
                    Event::SoftBreak | Event::HardBreak if in_heading => " ",
                    Event::SoftBreak
                    | Event::HardBreak
                    | Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::CodeBlock) => "\n",
                    _ => continue,
                };
                match chapters.last_mut() {
                    Some(chapter) if in_heading => chapter.title.push_str(text),
                    Some(chapter) => chapter.narration.push_str(text),
                    None => preamble.push_str(text),
                }
            }
        }
    }

    ensure!(
        preamble.trim().is_empty(),
        "put the first chapter heading before any narration"
    );
    ensure!(
        !chapters.is_empty(),
        "add a Markdown heading for each chapter"
    );
    for (index, chapter) in chapters.iter_mut().enumerate() {
        chapter.title = chapter.title.trim().to_owned();
        chapter.narration = chapter.narration.trim().to_owned();
        ensure!(
            !chapter.title.is_empty() && !chapter.narration.is_empty(),
            "chapter {} needs a title and narration",
            index + 1
        );
    }
    Ok(chapters)
}

#[derive(serde::Deserialize)]
struct WaveProbe {
    streams: Vec<WaveStream>,
}

#[derive(serde::Deserialize)]
struct WaveStream {
    duration_ts: u64,
    time_base: String,
}

fn command(program: &str, tools: &Path, scratch: &Path) -> Command {
    let mut command = Command::new(tools.join(program));
    command.current_dir(scratch);
    command
}

fn local_output(command: &mut Command, program: &str, failure: &str) -> Result<Output> {
    let output = command.output().with_context(|| {
        format!("start local {program}; check that it is installed and on PATH")
    })?;
    ensure!(output.status.success(), "{failure}");
    Ok(output)
}

fn frames(wave: &str, tools: &Path, scratch: &Path) -> Result<u64> {
    let output = local_output(
        command("ffprobe", tools, scratch).args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "wav",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=duration_ts,time_base",
            "-of",
            "json",
            "-i",
            wave,
        ]),
        "ffprobe",
        "FFprobe could not read the local narration",
    )?;
    let probe: WaveProbe =
        serde_json::from_slice(&output.stdout).context("read narration timing")?;
    let stream = probe
        .streams
        .first()
        .context("the chapter has no narration audio")?;
    ensure!(
        stream.time_base == format!("1/{SAMPLE_RATE}") && stream.duration_ts > 0,
        "the chapter has no usable {SAMPLE_RATE} Hz narration"
    );
    Ok(stream.duration_ts)
}

fn append_chapter(metadata: &mut String, title: &str, start: u64, end: u64) {
    let title = title.chars().flat_map(|character| {
        let escape = matches!(character, '\\' | '=' | ';' | '#').then_some('\\');
        escape.into_iter().chain(std::iter::once(character))
    });
    let _ = write!(
        metadata,
        "[CHAPTER]\nTIMEBASE=1/{SAMPLE_RATE}\nSTART={start}\nEND={end}\ntitle="
    );
    metadata.extend(title);
    metadata.push('\n');
}

fn export(file: &Path, voice: &str, out: &Path, tools: &Path) -> Result<()> {
    ensure!(
        out.extension().is_some_and(|extension| extension == "m4b"),
        "audiobook output must have an .m4b extension"
    );
    match out.symlink_metadata() {
        Ok(_) => anyhow::bail!("choose a new audiobook output path"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("check the audiobook output path"),
    }
    let chapters =
        chapters(&std::fs::read_to_string(file).context("read the local Markdown script")?)?;
    let parent = out
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .context("resolve the audiobook output directory")?;
    let out = parent.join(
        out.file_name()
            .context("audiobook output must have a filename")?,
    );
    let scratch = tempfile::tempdir_in(parent).context("create a private audiobook directory")?;
    let result = tempfile::NamedTempFile::new_in(scratch.path())
        .context("prepare a private audiobook file")?;

    let mut concat = String::from("ffconcat version 1.0\n");
    let mut metadata = String::from(";FFMETADATA1\n");
    let mut start = 0_u64;

    for (index, chapter) in chapters.iter().enumerate() {
        let script = format!("{index}.txt");
        let wave = format!("{index}.wav");
        std::fs::write(
            scratch.path().join(&script),
            format!("{}\n\n{}", chapter.title, chapter.narration),
        )
        .context("write chapter text in the private audiobook directory")?;
        local_output(
            command("say", tools, scratch.path()).args([
                "-v",
                voice,
                "--file-format=WAVE",
                &format!("--data-format=LEI16@{SAMPLE_RATE}"),
                "-f",
                &script,
                "-o",
                &wave,
            ]),
            "say",
            "macOS narration failed; choose an installed voice from `say -v '?'`",
        )?;
        let end = start
            .checked_add(frames(&wave, tools, scratch.path())?)
            .context("audiobook narration duration is too large")?;
        append_chapter(&mut metadata, &chapter.title, start, end);
        start = end;
        let _ = writeln!(concat, "file '{wave}'");
    }

    std::fs::write(scratch.path().join("audio.txt"), concat).context("write narration order")?;
    std::fs::write(scratch.path().join("chapters.txt"), metadata)
        .context("write chapter timing")?;
    mux_audiobook(result.path(), tools, scratch.path())?;
    result
        .persist_noclobber(out)
        .context("save the audiobook at a new output path")?;
    Ok(())
}

fn mux_audiobook(output: &Path, tools: &Path, scratch: &Path) -> Result<()> {
    local_output(
        command("ffmpeg", tools, scratch)
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-protocol_whitelist",
                "file",
                "-f",
                "concat",
                "-safe",
                "1",
                "-i",
                "audio.txt",
                "-protocol_whitelist",
                "file",
                "-f",
                "ffmetadata",
                "-i",
                "chapters.txt",
                "-map",
                "0:a:0",
                "-map_metadata:g",
                "1:g",
                "-map_chapters",
                "1",
                "-c:a",
                "aac",
                "-b:a",
                "64k",
                "-movflags",
                "+faststart+disable_chpl",
                "-metadata",
                "media_type=2",
                "-f",
                "ipod",
            ])
            .arg(output),
        "ffmpeg",
        "FFmpeg could not assemble the chaptered audiobook",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn reads_nested_markdown_and_keeps_the_final_chapter() {
        let script = "# First **chapter**\n\nA [link](https://example.test) and `code`.\n\n\
                      ```txt\n# Not a chapter\n```\n\n\
                      Second chapter\n--------------\n\nLast sentence.";
        let chapters = chapters(script).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "First chapter");
        assert!(chapters[0].narration.contains("A link and code."));
        assert!(chapters[0].narration.contains("# Not a chapter"));
        assert_eq!(chapters[1].title, "Second chapter");
        assert_eq!(chapters[1].narration, "Last sentence.");
    }

    #[test]
    fn refuses_missing_or_empty_chapters_and_unheaded_narration() {
        for input in [
            "unheaded words",
            "preamble\n\n# Heading\nNarration",
            "# Title",
            "#\n\nNarration",
            "# First\n\n# Second\n\nNarration",
        ] {
            assert!(chapters(input).is_err(), "{input}");
        }
    }

    fn tool(dir: &Path, name: &str, script: &str) {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn passes_every_chapter_to_the_muxer_with_exact_sample_boundaries() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("book.m4b");
        let input = temp.path().join("book.md");
        std::fs::write(
            &input,
            "# First\n\nOpening words.\n\n# Final = #;\n\nThe last line.",
        )
        .unwrap();
        tool(temp.path(), "say", "test \"$2\" = 'Synthetic Voice'");
        tool(
            temp.path(),
            "ffprobe",
            r#"for last; do :; done
case "$last" in
  0.wav) frames=259200001 ;;
  1.wav) frames=24017 ;;
  *) exit 1 ;;
esac
printf '{"streams":[{"time_base":"1/24000","duration_ts":%s}]}' "$frames""#,
        );
        tool(
            temp.path(),
            "ffmpeg",
            r#"for last; do :; done
/bin/cat 0.txt 1.txt audio.txt chapters.txt > "$last""#,
        );

        export(&input, "Synthetic Voice", &output, temp.path()).unwrap();
        let muxed = std::fs::read_to_string(output).unwrap();
        assert!(muxed.contains("First\n\nOpening words."));
        assert!(muxed.contains("Final = #;\n\nThe last line."));
        assert!(muxed.contains("file '0.wav'\nfile '1.wav'\n"));
        assert!(muxed.contains("START=0\nEND=259200001\ntitle=First"));
        assert!(muxed.contains("START=259200001\nEND=259224018\ntitle=Final \\= \\#\\;"));
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 5);
    }

    #[test]
    fn preserves_existing_output_and_leaves_no_partial_file_on_failure() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("book.m4b");
        let input = temp.path().join("book.md");
        std::fs::write(&input, "# Chapter\n\nSpoken words.").unwrap();
        std::fs::write(&output, b"existing audiobook").unwrap();
        assert!(export(&input, "missing", &output, temp.path())
            .unwrap_err()
            .to_string()
            .contains("new audiobook"));
        assert_eq!(std::fs::read(&output).unwrap(), b"existing audiobook");

        std::fs::remove_file(&output).unwrap();
        assert!(export(&input, "missing", &output, temp.path())
            .unwrap_err()
            .to_string()
            .contains("start local say"));
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
        tool(temp.path(), "say", "exit 10");
        assert!(export(&input, "missing", &output, temp.path())
            .unwrap_err()
            .to_string()
            .contains("installed voice"));
        tool(temp.path(), "say", "exit 0");
        tool(temp.path(), "ffprobe", "exit 1");
        assert!(export(&input, "Synthetic Voice", &output, temp.path())
            .unwrap_err()
            .to_string()
            .contains("FFprobe could not read"));
        tool(
            temp.path(),
            "ffprobe",
            r#"printf '{"streams":[{"time_base":"1/24000","duration_ts":24000}]}'"#,
        );
        tool(
            temp.path(),
            "ffmpeg",
            r#"for last; do :; done
printf 'partial output' > "$last"
exit 1"#,
        );
        assert!(export(&input, "Synthetic Voice", &output, temp.path())
            .unwrap_err()
            .to_string()
            .contains("could not assemble"));
        assert!(!output.exists());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 4);
    }

    /// An output below a file is refused before the script is read.
    #[test]
    fn an_output_that_cannot_be_checked_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("script.md");
        std::fs::write(&file, "# One\n\nWords.\n").unwrap();
        let error = export(&file, "Sample", &file.join("book.m4b"), dir.path()).unwrap_err();
        assert_eq!(error.to_string(), "check the audiobook output path");
    }

    #[test]
    fn only_macos_reaches_the_export() {
        let reached = |system| {
            export_on(
                system,
                Path::new("book.md"),
                "Sample",
                Path::new("book.mp3"),
            )
            .unwrap_err()
            .to_string()
        };
        assert!(reached("linux").contains("requires macOS"));
        assert!(reached("macos").contains(".m4b"));
    }

    #[tokio::test]
    async fn run_reports_a_refused_export_as_exit_code_two() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            run(
                dir.path().join("missing.md"),
                "Samantha".into(),
                dir.path().join("book.m4b"),
            )
            .await,
            ExitCode::from(2)
        );
        assert!(!dir.path().join("book.m4b").exists());
    }
}
