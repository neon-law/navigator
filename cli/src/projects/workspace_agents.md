<!-- navigator: workspace AGENTS.md. `navigator sync` restores this file. -->

# Navigator workspace

This folder is a Navigator workspace root. Each child folder is one Project repository, named for its Project code.
`navigator sync` maintains everything else here.

## Rules from each Firm

Each Firm keeps its own rules and skills in its private Forgejo rules repository. `navigator sync` checks it out at
`.firm/<firm-slug>/`. When you work in a Project, Codex loads its combined Project and Firm instructions from
`AGENTS.override.md`. Claude loads the Firm rules from `.claude/rules/AGENTS.md`. Both files are local to the checkout
and maintained by sync. Never apply one Firm's rules, accounts, vendors, or skills to another Firm's Project.

## Layers

| Path | Holds | Owner |
| -- | -- | -- |
| `AGENTS.md` | This file | The `navigator` release |
| `.agents/skills/<skill>/` | Generic skills shared by every Firm | The `navigator` release |
| `.agents/skills/<firm-slug>/<skill>` | Links to one Firm's skills | `navigator sync` |
| `.firm/<firm-slug>/` | The Firm's rules and skills | The Firm, through reviewed changes |
| `<code>/.claude/skills/` | Generic skills plus that Project's Firm skills | `navigator sync` |
| `<code>/AGENTS.override.md` | The Project contract with its Firm rules, loaded by Codex | `navigator sync` |
| `<code>/.claude/rules/AGENTS.md` | A link to that Project's Firm's rules | `navigator sync` |

Edit a generic skill in Navigator, a Firm skill in its rules repository, and a matter's rules in its Project repository.
Navigator defaults take precedence when a Firm skill uses the same name. Edits made here are overwritten by the next
`navigator sync`.

## Always

- The installed `navigator` CLI is the authority. Check `navigator <verb> --help` before running a verb a skill names.
- Use the Gmail MCP connector for Gmail. Email stays an unsent draft for the lawyer to review and send.
- Legal documents, notes, and mail never enter Git. A Project repository commits pointers, not bytes.
- Do not name one matter inside another matter's repository, or in a commit, branch, or pull request.
- Linear issues carry no personal information: no client, matter, Project code, email, phone, or address.

## Project calendar events

Start every event title with the exact Project code and a colon and space, as in `<code>: Hearing`. Apply this rule to
every connector and CLI command. Before creating an event, list that day's events and reuse the one for the same
Project, start, and end. Rename an unprefixed match in place.

When tidying duplicates, keep the prefixed event. Read the other event's full guest list before deleting it. Preserve
every event with guests or an unknown guest list. Move events through a connector with both read and write access. If a
permission is missing, report it and use an authorized connector.

## Project meetings

Use the owning Firm's private Notion Project page and its filtered Meetings view. Before recording or transcribing,
document the client's affirmative opt-in and obtain consent from the other participants. Link the source transcript to
its existing meeting entry and verify the meeting's sharing. For every eligible meeting, check that the transcript is
accessible or flag it for the responsible lawyer. Keep permitted written notes when consent is absent or unclear. Hold
unattributed meetings in the Firm's private intake until the Project is verified.

Use authorized transcripts as dated source material. Attribute statements to their speakers, label inferences, and
confirm deadlines, commitments, and client instructions against the Project record before acting. Keep transcript text
and private Notion addresses within their authorized Project audience and out of Git.
