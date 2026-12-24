# Safe public experimentation

Navigator is public so people can read it, run it, fork it, prototype quickly, and build portal experiences without
turning a code repository into a matter system. Fast iteration is welcome because the boundary is clear.

> **Prototype freely. Publish only source.**

## What may be public

Commit source code, documentation, tests, design experiments, and fixtures that are either firm-owned or synthetic. For
any non-firm email address, use `example.com` or a reserved `.example`, `.invalid`, or `.test` domain. Do not include
phone numbers.

## What may never be public

Never put any of the following in Git, pull requests, commit messages, issues, planning tools, agent transcripts, or
other external planning surfaces:

- client or matter data, including party names, matter codes, addresses, contact details, answers, or work product;
- legal files, document bodies, uploads, generated documents, or screenshots containing their contents;
- production identifiers, credentials, hosts, project names, buckets, service accounts, or operational coordinates; or
- the product roadmap — Linear issue titles, project, initiative, milestone, or cycle names, and `linear.app` URLs,
  whose path carries the issue title as a slug. The roadmap lives in Linear; a published branch, PR, or commit
  references it by bare issue identifier (`ENG-1234`) and nothing more. See [Linking a PR to its Linear
  issue](agent-workflows.md#linking-a-pr-to-its-linear-issue).

Do not work around this rule by redacting a copy, using a realistic placeholder, or moving the material to another
third-party service. Client data and legal files belong in Navigator-managed systems and the firm's approved file
stores, never source control or external planning surfaces.

## A safe fast loop

1. Start from a synthetic fixture or a blank design.
2. Build and iterate locally; use the repository's local-development and test guidance.
3. Keep examples abstract or synthetic when describing a scenario to another contributor.
4. Validate the changed files and run the relevant tests before sharing the source.

For the Project-repository contract, including Navigator-managed reads and writes, see
[`project-repositories.md`](project-repositories.md). For the repository workflow and its no-client-data gate, see
[`agent-workflows.md`](agent-workflows.md#no-client-data-in-the-repo). The gate is proof for its scanned paths, not
permission to place sensitive material somewhere it does not scan.

## Check before sharing

Run this check on a lawyer machine, where client data can be present. A [Software Factory](glossary/software-factory.md)
— Cursor, Obvious, or Devin — is exempt because a lawyer gives it no client data. Its commits, pushes, and PR text
remain subject to every rule in [What may never be public](#what-may-never-be-public) and to the always-required public
snapshot audit and PII scan. A factory that receives client data loses the exemption until the material is removed.

The authenticated check applies when your Git `user.email` is on `neonlaw.com` or `guiebshook.com`, the identities that
hold matter data. Use Guieb & Shook as the single Project screening host for this repository. Sign in as a Clerk,
Lawyer, Admin, or Owner with `navigator site login --host https://www.guiebshook.com`. The check sends blinded
candidates and keeps the draft local. For any other Git identity, `feedback-check` skips Project screening and runs the
local checks.

Check all Projects visible to that session. Add known private terms outside those Projects with `--term`. A finding or
incomplete scan stops publication. Fix the material or restore coverage and rerun the check.

- **Linear and PR text.** Check the exact title, body, and any comment or review reply before creating or editing it.
  Keep drafts outside the worktree. Run
  `navigator project feedback-check --host https://www.guiebshook.com --all-projects --file "$draft_file"`. Use the same
  draft text in the destination. Review linked material and attachments before sharing.
- **Before a commit.** Review staged file names and the staged diff, including tests, fixtures, generated files, and
  documentation. Review author and co-author identities, including attribution trailers. Run `navigator validate` and
  use the staged check below with the commit subject and body before adding verified attribution trailers.
- **Before every push or PR update.** Check the branch name in a draft file and run the command below on every outgoing
  commit and the exact PR title and body. The Git range uses resolved private terms for commit messages, paths, and
  added text. Keep the snapshot, PII, and credential checks for generic patterns. After amending or rebasing, rescan.
  For a PR title or body edit without a push, check the edited text before saving it.
- **Non-text material.** Open each screenshot, recording, PDF, archive, or other binary before sharing. Inspect visible
  content, metadata, and the files inside archives. Create captures with synthetic fixtures. Also review branch names,
  public links, and commit identities, which the Git range does not inspect.

```bash
navigator project feedback-check --host https://www.guiebshook.com --all-projects --staged \
  --git-private-terms-only --file "$message_file"
```

```bash
navigator project feedback-check --host https://www.guiebshook.com --all-projects --range origin/main..HEAD \
  --git-private-terms-only --pr-title "$pr_title" --pr-body-file "$pr_body_file"
```

In the Navigator source checkout, add `--public-brand-assets` to the authenticated Git check for the Guieb & Shook
square logos. It scans the current branch and recognizes the public Brand key in the square-logo branch name, registered
logo paths, and entries in the website asset registry. Matter content, general draft text, and explicit `--term` checks
still protect the Brand key.

Review the exact draft and outgoing patch for private facts that automated checks may miss. Look for matter narratives
and combinations of details that could identify a client. Review binary files by hand. If a finding could identify a
client, resolve it before sharing the material.

The required GitHub CI check runs after publication to GitHub and before merging. Run the authenticated check and review
the material before the first push, draft PR creation, comment, or attachment upload.

## Seed layers and public firm facts

Every file under `store/seeds/` ships in the binary, so each row is either a public firm fact, nonidentifying reference
data, or conspicuously synthetic. Most files also seed a database; the court-form registry is not among them — it is
Rust data (`store/src/court_seeds.rs`), served by the public catalog and reconciled by guard tests rather than a table,
so filing-fee figures are not part of every environment's seed state. Nothing else belongs there; private firm and
client configuration is runtime data supplied to a deployment, never a committed seed.

| Layer | Path | Applied | Holds |
| --- | --- | --- | --- |
| Canonical | `store/seeds/*.yaml` | every boot, every profile | reference catalogs and the public firm facts below |
| Brand | `store/seeds/neon/` | every boot of that brand | the published postal box, public handles, Posts |
| Sample | `store/seeds/sample/` | a `dev` profile only | synthetic matters' mail, answers, repository and roles |

The profile controls the sample layer. An unset or empty `NAVIGATOR_ENVIRONMENT` resolves to `production`. A
production-profile boot seeds no sample Project, Letter, Answer, Person, or repository row. The canonical seed registers
the Neon Law Firm, separate from the Firm anchor. The staging host activates that Firm and seats the `neon` Brand there
with its known synthetic litigation Project. A conflicting Project that still wears the Brand under another Firm blocks
that move. Production boot keeps the Neon Law Firm suspended and leaves existing Project ownership intact. Keep binary
test fixtures beside the tests that use them.

### Public firm facts

Re-verify a fact against its source before changing a row; a fact with no public source is removed or supplied
privately.

- Guieb & Shook P.C., a California Professional Corporation (`Entity.yaml`): the firm website footer and `LICENSE`.
- Nick Shook, name (`Person.yaml`): the California, Nevada, and Washington bar directories.
- Nevada Bar No. 13400 (`Credential.yaml`): [nvbar.org](https://nvbar.org/find-a-lawyer/?usearch=13400), verified
  active 2026-10-14.
- California Bar No. 337252 (`Credential.yaml`):
  [calbar.ca.gov](https://apps.calbar.ca.gov/attorney/Licensee/Detail/337252), verified 2026-10-14.
- Washington Bar No. 63446 (`Credential.yaml`): the WSBA legal directory, verified active 2026-10-14.
- Reno box `5150 Mae Anne Ave Ste 405-9002`, 89523 (`neon/Address.yaml`): the firm website footer.
- `nick@neonlaw.com` with the admin role (`Person.yaml`, `User.yaml`): the firm-domain login that keys the
  administrator role; it carries no client data.
- Waleed Amer, a founding partner ([firm profile](https://www.guiebshook.com/attorneys/waleed-amer)), uses
  `waleed@neonlaw.com` as his approved Navigator Admin login (`Person.yaml` and `User.yaml`). He is the initial Admin
  DRI of the seeded Firm.
- `jev-e2e-bot@neonlaw.com` with the lawyer role (`Person.yaml`, `User.yaml`): a nonidentifying machine identity the CI
  token-minting door binds short-lived staging-test sessions to. It never signs in through the IdP, admits no human, and
  carries no client data.
- `NeonLawUSA` and the Vesta handles (`neon/SocialHandle.yaml`): the profiles themselves.
- Posts (`neon/Post.yaml`): published on the firm website.

The seed contains the public firm facts listed above.

### The gate

`cli/tests/no_client_data.rs` scans `store/seeds`, `templates`, and `server/content` for client contact data
(`NCD-EMAIL`, `NCD-PHONE`), operational coordinates and credentials (`NCD-OPS`), and, under `store/seeds` only, any file
it cannot read as text (`NCD-UNSCANNED`). Its negative tests plant invented markers in every shipped seed path and
require a finding. `store/tests/seed_boundary.rs` pins the layer layout and the public-fact inventory above, and shows
that a production profile seeds nothing synthetic.

The gate does not scan source or test code, generated artifacts, or the rest of the tree, and an allowlist cannot prove
that a fact is public; the table above is that proof, kept by review.

### The public snapshot audit

Rule `P001` in `navigator validate` reads every tracked file, source and binaries included. It refuses credentials,
non-reserved email addresses, phone numbers, Google Cloud coordinates, secret-bearing files, build output, and embedded
image or PDF metadata unless `.github/public-snapshot/allowlist.toml` lists the finding with a reason. See
[`public-snapshot-audit.md`](public-snapshot-audit.md).

### The PII scan

The always-required `checks` job in `.github/workflows/ci.yml` runs `hudson pii` against a digest-pinned
[Presidio](https://github.com/data-privacy-stack/presidio) analyzer on loopback. Rust scans tracked prose and source
strings and comments. Presidio supplies name recognition through spaCy, plus email, phone, Social Security, ITIN,
credit-card and IBAN recognizers. Its Python runtime stays inside the upstream container; this repository needs no
Python scanner or pip installation.

A finding fails CI and reports only its file, line and category, never the detected value. Analyzer failures, missing
recognizers and a failed name-recognition canary also fail CI. Analyzer container logs are disabled. Replace findings
with synthetic data, or review an exception with a reason in `.github/pii/allowlist.toml`. Never allowlist private
client or contact information.

To run locally, start the pinned analyzer image from the CI workflow with its port bound to `127.0.0.1:3000`, then run:

```bash
cargo run -p hudson -- pii --analyzer-url http://127.0.0.1:3000
```

This checks the tracked working tree, not Git history, deployed databases, CI artifacts, or text inside images and PDFs.
