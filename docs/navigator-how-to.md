# Navigator how-to

Use Navigator from an AI assistant through MCP or from a terminal with the Navigator CLI. In a Project repository,
Jujutsu (`jj`) manages local changes and publishes them to the Project's Git forge for review.

## Connect to Navigator from chat

For public Template discovery, add a custom **Streamable HTTP** MCP server in your assistant and enter
`https://www.neonlaw.com/portal/mcp`. Ask “List Navigator’s public Templates.” You can browse without signing in.

Follow the [ChatGPT setup and Nevada LLC walkthrough](connect-navigator-to-chatgpt.md) for a first request.

To register the public catalog in Codex, run:

```sh
codex mcp add navigator-public --url https://www.neonlaw.com/portal/mcp
```

For Firm tools, connect to the tailnet and configure your client to send your short-lived access token as an HTTPS
bearer credential. In Codex, supply the token through its launch environment as `NAVIGATOR_MCP_TOKEN`, then run:

```sh
codex mcp add navigator --url https://www.guiebshook.com/app/mcp --bearer-token-env-var NAVIGATOR_MCP_TOKEN
```

Start a new Codex session and ask “List my Projects.” Navigator applies your account's access rules. Refresh the
credential when it expires. Keep tokens out of chat, command arguments, and repository files.

## Check your calendar and billing

Run `navigator calendar` for your agenda and `navigator billing` for the claims that need your attention, followed by
your time. Both use your signed-in account, including inside a Project checkout. Run `navigator project calendar` for
the matter's shared calendar or `navigator project billing` for its timekeepers, fees and claims. Outside the checkout,
use `--project <code>` on either Project command.

Run `navigator calendar --date today` for a dated agenda with calendar events, court priorities and overdue Deadlines.
Use an ISO date to review a different day. Add `--timezone` to choose an IANA time zone and `--json` for structured
output. The agenda reports calendar and Deadline coverage independently.

The agenda and `navigator project deadline brief` read open Projects where you participate on the Firm side, across
Firms on the same host. A server that cannot confirm that scope leaves the report incomplete. Add `--all-hosts` to the
brief to read every stored session. The report names expired sessions and failed reads.

Use `navigator project status --all` for readiness across participating open and pitch Projects on one host. It lists
open Deadlines in due order for each Project, marks overdue rows, and shows the next seven days across Projects. It
indexes drafts and shows recorded readiness actions with the Project’s Lawyer DRI. Use `--json` to inspect onboarding
agreements, billing, calendar access, and incomplete reads. Shared blockers distinguish access refusals, missing
records, and unavailable services.

## Set up local recording transcription

Install the media tools on your Mac:

```sh
brew install whisper-cpp ffmpeg
```

Follow the [whisper.cpp model instructions](https://github.com/ggml-org/whisper.cpp#quick-start) to download
`ggml-large-v3-turbo.bin` once. Keep the model on your Mac and pass its local path to Navigator.

```sh
navigator site document transcribe-media --file ./recording.wav --model /path/to/model.bin --out ./recording-review.md
```

The recording and conversion stay local. The Markdown draft records the source SHA-256 and timecodes. Check quiet or
short answers and identify speakers against the recording. For a video with no audio, keep a timecoded visual log.

In the Project checkout, file the source recording as internal. Keep the draft's SHA-256 line and replace its warning
with `Reviewed against the recording.` after comparing the transcript with the recording. File the reviewed text by
naming the recording's Pointer.

```sh
navigator site document transcribe blobs/path/recording.wav.yaml --text-file ./recording-review.md
```

## Create a local audiobook on macOS

Install FFmpeg and list the narration voices installed on your Mac.

```sh
brew install ffmpeg
say -v '?'
```

Give each chapter a Markdown heading and narration in the reviewed script. Pick a new `.m4b` output path.

```sh
navigator audiobook --file ./script.md --voice Samantha --out ./book.m4b
```

Navigator narrates the script on your Mac and adds a QuickTime chapter track to the AAC audiobook. Open the file in
Apple Books to navigate by chapter. Keep private scripts and audiobooks in approved local storage.

## Set up a Project checkout with Jujutsu

On macOS, get the repository URL from the Project’s Navigator page. Replace the example URL and code in these commands
with the Project’s values.

```sh
git clone https://forge.example/firm/sample-project sample-project
cd sample-project
navigator jj setup
jj status
```

The setup command installs Jujutsu through Homebrew if needed and colocates it with Git. It copies the checkout's Git
identity and signing settings. To inspect the remote repository's review policy, run `navigator jj policy --dry-run`.

[Jujutsu Git compatibility guide](https://docs.jj-vcs.dev/latest/git-compatibility/)

Start a change from the refreshed `main@origin` in a clean checkout. The delivery command uses the Project's `origin`
remote.

```sh
jj git fetch --remote origin
jj new main@origin
```

Edit `navigator.yaml`, reusable Drafts under `drafts/`, or document Pointers under `blobs/`. Preview changed Matter
Pages and run the Project gate before publishing.

```sh
hudson preview
```

Stop the preview when done, then run:

```sh
jj status
navigator project gate
jj diff
jj describe -m "Describe the Project source change"
```

Before publishing, refresh the base and rebase the single change if `main` advanced. Resolve conflicts, rerun the gate,
and verify the final change carries the required signature. Then publish only the reviewed change.

```sh
navigator jj push
```

The command opens or resumes a pull request to `main` on the configured forge, follows the required check and merge, and
reports the deployment run for the exact merge commit. Once that merge is on `origin/main`, the working copy rests on
it. Re-run with the same revision to resume after an interruption. Review client-facing Matter Page lenses and document
Pointer visibility before pushing.

## Give agents the Project rules

Preserve the Project's generated `AGENTS.md` and approved local instructions when adding the Jujutsu workflow.

[Jujutsu Project example](examples/jujutsu-project/AGENTS.md)

The `navigator project repository sync-skills` command restores the canonical `AGENTS.md`. Keep a copy of any Jujutsu
instructions you want to reapply. See the [Project repository contract](project-repositories.md).
