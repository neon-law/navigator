# Neon Law Navigator

Neon Law Navigator is an agentic lawyering system where workflows are triggered around the clock to mise en place legal
judgment for counsel so they can act faster on completing legal projects. Our collective goal to solve as many projects
as possible furthers our goal of doing what we can to improve access to justice.

If you are new, review our workshops for [lawyers](https://www.neonlaw.com/workshops/use-the-navigator), [operators or
firm owners](https://www.neonlaw.com/workshops/deploy-the-navigator), or
[engineers](https://www.neonlaw.com/workshops/contribute-to-the-navigator). Each matter is a Git repository of
declarations that Navigator renders and gates, so an agent edits YAML and Markdown, not application code.

## Supported platforms

Navigator is built for **Macs** and **containers in the cloud**. The CLI ships for Apple silicon macOS (Homebrew or a
`.tar.gz`) and x86_64 Linux, and every service image is `linux/amd64` for GKE. Windows is not supported: there is no
Windows build, release archive, or CI job.

## Run it on your machine

```bash
git clone https://github.com/neon-law/navigator.git
cd navigator
cargo run -p hudson -- quickstart
```

`quickstart` takes no flags. It checks the host tools, including a running Docker runtime, and prints one `brew install`
line for anything missing. It then brings up a KIND cluster for this checkout with PostgreSQL and Forgejo, and seeds the
Guieb & Shook P.C. firm with sample matters. Finally it builds the website and opens it. Every service gets its own
port, and the closing summary lists them all with the sample sign-ins. The first run builds `hudson`, the operator CLI,
from source and takes a while. `brew trust neon-law/navigator` lets Homebrew load the tap's formulas; then `brew install
neon-law/navigator/navigator` installs `navigator`, the everyday CLI, and `brew install neon-law/navigator/hudson`
installs a prebuilt `hudson`.

You can see the omnichannel inbox, social scheduling, case management, notations, and several example websites. Copy
`.env.example` to `.env` to add your own Meta, TikTok, or other provider keys, and use your own brand. To have Navigator
skinned for your firm, [contact us](https://www.neonlaw.com/contact). We help you write token-efficient prompts.

The signature loop runs locally with no DocuSign credentials: `NAVIGATOR_SIGNATURE_PROVIDER` defaults to `fake`, whose
envelopes persist under `$HOME/.navigator/fake-signature`, whose sign pages are served locally, and whose completion
webhooks are HMAC-signed and verified fail-closed — set `DOCUSIGN_HMAC_KEY` to loop them into the local receiver. To
rehearse the REAL provider against DocuSign demo, run `script/ceremony-docusign.sh` after filling the `DOCUSIGN_*`
block; it is the one credentialed piece and never runs in CI.

The source and the sample matters are cloned anonymously from public GitHub repositories:
[`neon-law/navigator`](https://github.com/neon-law/navigator) and the read-only `neon-law/sample-*` snapshots. No GitHub
account or token is needed.

You can also start an agentic session and prompt "spin up the server".

## Build from a clone

To build and run from source without any Neon Law credentials, follow [self-hosting](docs/self-hosting.md):

```bash
cargo run -p hudson -- dev up --path "$PWD"
set -a; source .devx/env; set +a
cargo run -p neon
```

[CONTRIBUTING](CONTRIBUTING.md) covers the change workflow.

## License

Navigator's first-party source is licensed under [MIT OR Apache-2.0](LICENSE), at your option, including original
template material. The [MIT text](LICENSE-MIT) and the [Apache-2.0 text](LICENSE-APACHE-2) are the standard texts. Both
include warranty disclaimers and limits on liability. Third-party components and fonts retain their own terms; see
[licensing](docs/licensing.md). See [contributor terms](CONTRIBUTORS.md) for accepted contribution terms and [security
reporting](SECURITY.md) for private vulnerability reports.

The source is public at [neon-law/navigator](https://github.com/neon-law/navigator). The CLI's archives, checksums, and
install script are attached to this repository's [Releases](https://github.com/neon-law/navigator/releases). `brew
install neon-law/navigator/navigator` resolves the formula in
[`neon-law/homebrew-navigator`](https://github.com/neon-law/homebrew-navigator), which holds no binaries and no source.
The [Zed extension](https://github.com/neon-law/zed-navigator-lsp) attaches the Navigator language server. The
PostgreSQL image is built from [`images/postgres`](images/postgres/README.md) and published weekly to
`ghcr.io/neon-law/navigator/postgres`. Navigator's service images live in a private Artifact Registry repository and are
mirrored to GHCR; see [self-hosting](docs/self-hosting.md#images).

Font licensing is separate: see the [GORP Serif notice](server/public/fonts/gorp-serif/LICENSE.txt) and the [Tinos
OFL](pdf/assets/fonts/Tinos/OFL.txt).

Copyright (C) 2026 **Neon Law IP LLC**.

## Trademark

**NEON LAW** is a registered trademark, U.S. Reg. No. 6,325,650, owned by **Neon Law IP LLC**. Use is unauthorized
unless we grant you written permission.

## No legal advice

This repository is not legal advice, and using it does not create an attorney-client relationship.
