---
name: media-transcription
description: >-
  Save a client's audio and video evidence into a matter and transcribe it on this computer with open-source Whisper
  (whisper.cpp), so no client recording ever goes to a cloud transcription service. macOS only, installed with Homebrew.
  Covers first-time setup on a new employee's Mac, collecting files from Gmail attachments and iCloud Mail Drop links,
  the hashes and metadata to record, the transcript format, and silent video (a timestamped visual log instead). Trigger
  when the lawyer says "transcribe this", "make a transcript", "save the videos", "save the recordings", or a client
  sends voice memos, phone recordings, or surveillance footage.
---

# Transcribe client audio and video locally

**Client recordings never leave the machine.** Do not upload evidence to Descript, Otter, Rev, or any cloud speech API,
including through a connected MCP tool. Use whisper.cpp, an open-source (MIT) port of OpenAI's Whisper that runs offline
on an Apple Silicon Mac.

## 1. First-time setup (macOS, once per Mac)

**This skill runs on macOS only.** It needs an Apple Silicon Mac and [Homebrew](https://brew.sh), which installs
whisper.cpp and ffmpeg. Install Homebrew first if `brew --version` fails. There is no Linux or Windows path.

```bash
brew install whisper-cpp ffmpeg
mkdir -p ~/.cache/whisper-cpp
curl -L -o ~/.cache/whisper-cpp/ggml-large-v3-turbo.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin   # ~1.6 GB, model only
which whisper-cli ffprobe   # both must resolve
```

The model download is the only network step, and it sends no client data. `large-v3-turbo` takes about a minute per
three minutes of audio on an M-series Mac. Use `ggml-large-v3.bin` when the speech is hard to hear and accuracy matters
more than speed.

## 2. Collect the files into the matter

Work from the Project checkout under the configured workspace root. Put media in the git-ignored
`documents/client-production/<YYYY.MM.DD>_<topic>/`. Never commit media, and never commit transcripts either, because
they are client data.

- **Gmail attachments.** Use the Gmail connector's `download_gmail_attachment`. If it cannot save to disk, run
  `navigator mail save <message-id> --dir mail/<topic> --name <date>_<topic>.eml` and pull the parts out of the `.eml`
  with Python's `email` module. Run Python with `-I` and keep the script outside the download folder.
- **iCloud Mail Drop** (large Apple Mail attachments). The Gmail connector shows these as links, not attachments. Read
  the message with `get_thread` and `messageFormat: FULL_CONTENT`. Take each `data-url` from the `x-apple-maildrop` divs
  and fetch it with `curl -L -o "<filename>" '<data-url>'`. The links expire about 30 days after sending.
- **View-only district or Drive links.** These usually cannot be downloaded. Ask the client for a screen recording
  instead, and note the original link in the record.

Check that each saved size matches the size the message declares. Then record each file's facts:

```bash
shasum -a 256 <file>
ffprobe -v error -show_entries format=duration:format_tags -of default=nw=1 <file>
ffprobe -v error -show_entries stream=codec_type -of csv=p=0 <file>   # is there an audio stream at all?
```

An iPhone Voice Memo's `creation_time` tag can be when the memo was shared, not when it was recorded. Say so rather than
treating it as the recording time.

## 3. Transcribe

```bash
ffmpeg -nostdin -loglevel error -i "<file>" -ar 16000 -ac 1 -c:a pcm_s16le "$TMPDIR/<name>.wav"
whisper-cli -m ~/.cache/whisper-cpp/ggml-large-v3-turbo.bin -l en -f "$TMPDIR/<name>.wav" -otxt -osrt -of "$TMPDIR/<name>" -np
```

Put the intermediate WAVs in `$TMPDIR`, not in the matter folder. Use `-l es` (or another language code) for other
languages, or `-tr` to translate to English. Keep the original-language transcript too.

## 4. Write the transcript beside the recording

Write `<recording name> - transcript.md` and keep the `.srt`. The Markdown file opens with a table of:

- the source file and its SHA-256;
- the duration;
- the creation tag, with its caveat;
- how the file was received, including the Gmail message id;
- who speaks, by role;
- the method: "machine transcript made locally with whisper.cpp large-v3-turbo on <date>".

Then add the warning: **unverified machine transcript; check each line against the audio before quoting it.** Then add a
`Time | Speech` table built from the SRT.

Know Whisper's limits and say them in the file:

- It does not label speakers.
- It drops short or quiet answers. Children's "yeah" and "no" are the usual loss.
- When one segment spans many seconds, speech inside it was probably lost.
- It can hallucinate repeated phrases on silence or noise.

Never "clean up" a transcript into something the recording does not say.

## 5. Silent video gets a visual log, not a transcript

Surveillance and screen recordings often have no audio stream. If step 2's stream check shows only `video`, write
`<file> - visual-log.md`. Build it like this:

1. Make contact sheets: `ffmpeg -i <file> -vf "fps=1/10,scale=896:-2,tile=2x2" sheet_%03d.jpg`.
2. Review the sheets, then pull 1–2 s frames around each event with `ffmpeg -ss <offset> -frames:v 1`.
3. Write a `Clock | Offset | What is visible` table using the burned-in camera clock.
4. Add a "Not visible / could not determine" list.

Describe people neutrally, by clothing and role. Describe only what the frames show; use "holds the door handle", not
legal labels. Mark every inference as an inference. A long video is a good job for a subagent: give it these rules and
keep it on local tools only.

## 6. Record it and hand it to the lawyer

- Make a Navigator Task in the same turn for a person to verify the transcripts against the recordings (`navigator
  project task create`).
- File the media and transcripts through `navigator project sync`, or `navigator site document upload`, with
  `--visibility internal`. Do this only when the lawyer asks; until then they stay local.
- Tell the lawyer what the transcripts can and cannot show, including dropped answers, duplicate files, missing footage,
  and anything the video does not show.
