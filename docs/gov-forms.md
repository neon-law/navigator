# Government Forms: Vendor, Map, Fill, File

Neon Law Navigator fills official government PDF forms from questionnaire answers and files them through a lawyer-gated
workflow. The blank PDF bytes live **only** in the public GCS assets bucket — these are public government documents, so
a public bucket is correct — and the repository keeps the diffable text: the markdown catalog card, the field layer's
text mirror (the `.fields` manifest of the re-authored blank — its `/T` names *are* the answer paths), and a `.sha256`
pin of the canonical blank. The repository path is still the storage contract: the pin at
`templates/notations/forms/united_states/nevada/state/nv__llc_formation.sha256` pins the bucket object at
`forms/united_states/nevada/state/nv__llc_formation.pdf`.

## Pipeline

```text
government website (`origin_url`)
   │  human downloads / re-authors the blank
   ▼
templates/notations/forms/<country>/<jurisdiction>/<office>/<code>.pdf   (untracked working copy)
   │
   │  hudson forms sync — uploads, writes the sibling .sha256 pin
   ▼
public assets bucket: forms/<country>/<jurisdiction>/<office>/<code>.pdf
   │
   │  repo keeps: <code>.md  <code>.fields  <code>.sha256   (a source-pinned form keeps its authoring map or layout beside the pins)
   ▼
forms crate registry (metadata + pin) + manifest resolution
   │
   ▼
portal::retainer_walk::acroform_payload
   │  StorageService::get(object_path) → sha256(bytes) == pin, or fail loudly
   ▼
lawyer_review → workflows::dispatch_generate_pdf → pdf::fill_acroform → pdf::flatten
   │
   ▼
signature / filing
```

The server workflow pulls every blank from the bucket and parks the matter if the blank is missing or fails the pin. The
verified bytes are staged into the private documents lane at the same key for the worker's `dispatch_generate_pdf` fill,
so what the worker fills is byte-identical to what was verified.

The `.md` file is the catalog card and workflow. It declares the form identity:

```yaml
jurisdiction: NV
origin_url: https://www.nvsos.gov/businesses/commercial-recordings/forms-fees/all-business-forms
form: nv__llc_formation
```

The filename stem and the `form:` binding match. `origin_url` points at the government page where the blank can be
obtained. The bucket holds the vendored bytes; the `.sha256` pin records exactly which bytes; the URL records
provenance.

## Fill The Nevada LLC Packet Locally

Use [the synthetic answers file](examples/nv__llc_formation.answers.yaml) with the Nevada Secretary of State packet.

```bash
navigator notation pdf \
  templates/notations/forms/united_states/nevada/state/nv__llc_formation.md \
  --answers-file docs/examples/nv__llc_formation.answers.yaml \
  --out /tmp/formation.pdf
```

Use a scalar for a single answer, a map for record properties such as `entity__company.name`, or a list of maps for
`people__managing_members`. Quote ZIP codes with leading zeroes. A repeatable `--answer key=value` overrides the
corresponding field. For example, `--answer 'people__managing_members.0.title=Manager'` overrides the first row's title.
The `.fields` manifest lists the answer paths the PDF accepts.

Navigator verifies the pinned blank before filling it. It uses the checkout's working copy, the local cache, or a
download from the configured assets storage. Set `NAVIGATOR_ASSETS_BUCKET` to use the deployment's assets bucket, or
place a pin-matching blank beside the catalog card for a local render. Use `--ci` to prevent a download.

The local PDF retains the editable form fields for attorney review. Generating it does not file the packet or pay the
state fee. The state charges filing fees separately, and the Firm passes them through at cost. The server workflow
supports Lawyer Review and freezes the approved fields before filing.

## Render a Project-local form

A Project can review an uncatalogued form without waiting for a release. Put a public blank with a named AcroForm in the
ignored `documents/forms/<code>.pdf` directory in the Project checkout. Keep matter Answers and rendered PDFs in the
Project's private storage. In its notation, declare the form code, the government's HTTPS source, and the SHA-256 of the
exact local blank:

```yaml
output: form
form: example__local_form
origin_url: https://example.gov/form.pdf
form_sha256: "<64 lowercase hex characters>"
```

Each fillable field name must start with a declared questionnaire state and may include an answer property such as
`entity__issuer.name`. Fields beginning with `unmapped__` stay blank. Run `navigator notation pdf` with the notation and
its private Answers file. The renderer checks the local pin and field names before filling. The Project-local path
produces an editable review artifact and never publishes the blank or uploads the filled PDF.

## Prepare the California MC-050 signature page

From the Project checkout, run `navigator form fill mc-050 --project <code> --out <private-pdf-path>`. The signed-in
lawyer supplies the active California bar admission and Office. The Project's `matter` declares the case number and
caption parties. Its `court_record` declares the county, branch, street, mailing address, and city with ZIP. Its
`representation` names the caption party, the case name, and the former representation as `self_represented` or
`attorney`. When an attorney represented the party, enter the former attorney's name and confirm their consent before
checking the corresponding box.

The command verifies the pinned blank and prints page one with the review fields flattened. Signature and date anchors
are present for the party and incoming attorney. Former counsel's anchors are present when the Project identifies them.
Complete the form's page-two proof of service after mailing.

## Prepare a Washoe D-4 review copy

Download the official D-4 joint petition blank from the [Washoe Courts forms and packets page][washoe-forms]. From the
Project checkout, pass the blank and the private Answer file to the local form command:

```bash
navigator form fill washoe-d4 --project <code> --source <blank.pdf> \
  --answers-file <private-answers.yaml> --out <review.pdf>
```

The Answer file supplies `nevada_residency` and a `children` list with each child's `name`, `born_on`, optional `sex`,
and `residences`. Each residence has `moved_on`, `address`, `occupant` (the person's name and current address), and
`relationship`. Use `text_fields` and `checked_boxes` for the other reviewed PDF fields, including the income and
child-support worksheets. Enter the exact field names on the pinned blank. The court case comes from the checkout. The
command checks the source checksum. Child continuation pages come before the income worksheets. The petitioners use the
original initials and signature lines. Prepare the separate family information sheet and resident-witness declaration
individually.

[washoe-forms]: <https://www.washoecourts.com/Main/FormsAndPackets/divorce1>

## Vendoring

`hudson forms sync` closes the loop in both directions, per registry form:

- **With a working copy** at `templates/notations/<object_path>` (untracked — `.gitignore` keeps every
  `templates/notations/forms/**/*.pdf` out of the tree): upload it to the bucket and rewrite the sibling `.sha256` pin
  to match. Commit the pin (and any map change) in the same PR; rebuild so the registry bakes the new pin in. For a
  re-authored form the working copy's own `/T` names must first equal the tracked `.fields` manifest — diverging bytes
  (say, a pre-re-author blank re-staged at the path) are refused before anything uploads or re-pins.
- **Without one**: pull the bucket object and verify it against the pin — and, for a re-authored form, against the
  `.fields` manifest (the blank's own `/T` names re-derived from the pulled bytes and diffed). A missing object or a
  mismatch on either check exits non-zero — the same bytes the fill path would refuse, or names it would silently never
  fill.

`hudson forms fields <code>` pulls the blank, verifies its pin, and prints the AcroForm `/T` field names one per line —
the ground truth for authoring a `.fields.toml` or re-authoring the field layer (`/T` name = question code, the
sequenced follow-on below). No guessing: these are the names on the exact bytes the workflows fill.

`hudson forms fields <code> --positions` prints a Markdown table of where each answer lands on that blank: its page and
the lower-left corner of its box, in points from the page's lower-left corner. Paste it into the notation's body, and
refresh it whenever the blank is re-vendored.

`hudson forms sync --sources <dir>` stamps each selected notation's `last_downloaded_at:` frontmatter with when its
`<code>-official.pdf` was downloaded. A notation that records `last_downloaded_at` links "View the form" to the vendored
blank at `/assets/<object_path>`; any other form links to its `origin_url`.

`hudson forms re-author <code>` (#256 item 1) retires a form's `.fields.toml`: it pulls the blank, verifies its pin,
strips any static XFA packet, and transforms the AcroForm layer so the `/T` names *are* questionnaire state paths. The
map's recorded judgment drives every rename (several hostile names collapsing onto one state merge into one multi-widget
field), every checkbox-pair → radio merge (`custom_single_choice__management_structure`, choice values as final exports
while the source on-states keep the original widget appearances), and every pre-printed literal (`NRS 86` becomes static
content); every field the map never covered lands in the reserved `unmapped__` namespace, so "unmapped" is a decision
the guard checks, not a comment. The transform is byte-deterministic — a CI test re-authors the same input twice and
asserts identical sha-256, so the committed pin is reproducible from the original blank — and refuses loudly on anything
it cannot cleanly express: a `value_map`/`present_in` rule (re-express the judgment in the map first), two plan entries
minting the same final `/T` name (a by-name fill would leave one a silent blank box), two radio members claiming the
same final answer, a checkbox rule with only one of `checked_when` / `on_state`, and a numeric dotted segment no
`row`/`part` list rule minted (the fill path would claim it as a people-row slot). It writes the working copy and sorted
`.fields` manifest. Review a sample fill before syncing the verified blank.

All three subcommands target `NAVIGATOR_ASSETS_BUCKET` (or `--bucket`) and honor the `NAVIGATOR_STORAGE_ENDPOINT`
emulator override, so the commands vendor into KIND's SeaweedFS `navigator-assets` bucket. Before its first filing, a
fresh environment downloads each blank from its `origin_url` to the working-copy path and runs the sync.

## Author Washington family-law blanks

The Washington Administrative Office of the Courts publishes flat PDF pattern forms. Each reviewed `layout.toml` places
named fields on the exact printed page. Use the published file the registry's `origin_url` names and keep the original
bytes while authoring:

```bash
hudson forms re-author wa__fl_divorce_200 --source /tmp/wa__fl_divorce_200-official.pdf
hudson forms sync --form wa__fl_divorce_200 --sources /tmp
hudson forms fields wa__fl_divorce_200
```

The source pin records the agency's PDF. The canonical pin records the resulting fillable blank. The command leaves the
original page content in place and adds text fields or printable checkbox widgets. The `--sources` preflight checks
every selected official PDF before the sync writes to storage. Confirm a changed original and review its layout before
updating either pin. `navigator validate` reports N135 when a notation explicitly pins a superseded blank.

When the assets blank is unavailable, the local CLI can fetch the catalogued Washington Courts PDF and reproduce the
blank using its reviewed layout. It checks the published source pin before authoring the fields and checks the resulting
canonical pin before caching or filling the blank. The download uses the registry URL and carries no Project Answers or
Navigator credentials. Use `--ci` for offline renders. A changed official revision requires review before re-vendoring.

Render a private review copy with `navigator notation pdf` and the appropriate Washington notation. Review the remaining
printed items and any county or filing-provider requirements before signing or submitting the forms.

The IRS and Washington family-law workflows declare `public_preview: false`. The public resources directory can link to
the official blank PDFs. Use the Project workflow or local CLI to answer the questionnaires and prepare filled copies.

## Review a Washington dissolution packet

Run `navigator form wa-plan` to list the statewide pattern forms for the selected requests. Options add the parenting
plan, immediate or temporary orders, a hearing notice, or the GR 34 financial attachment. Supply the verified county,
filing provider, and any applicable fee with `--county`, `--filing-provider`, and `--filing-fee-cents`. A fee-waiver
request does not set the fee. The plan identifies FL All Family 001 and, when selected, PO 003 under
`confidential_forms` so the filer can verify the county's restricted channel for them.

Use separate private Answers files for FL All Family 001 and the GR 34 statement. Record the actual residence status,
keep a lawyer-approved office care-of address in the mailing box, and explain unavailable facts about the other party in
the space provided. Enter approved income, expenses, debts, and assets separately. Record who holds each additional
asset and whether the applicant can access it. Leave unconfirmed amounts blank and enter zero only when confirmed.

After rendering, run `navigator form check <code> --answers-file <private-answers> --pdf <review-pdf>`. The command
identifies outstanding Answers or verifies the review copy's page count, official field names, and confirmed Answers.
Pass `--new-case` for an opening packet that has no clerk-assigned case number yet. Review the remaining printed boxes
before signature or filing.

## Field Maps and Manifests

Every fillable form is **re-authored** (`nv__llc_formation`, `nv__profit_corp_formation`,
`nv__business_trust_formation`, and `us__naturalization`): it carries a `.fields` manifest — its blank's actual `/T`
names, one per line — and fills with no map at all. `forms::resolve_reauthored` reads each name as its own data path
(`entity__company.name`, `people__managing_members.0.title`, a bare `custom_single_choice__*` radio state), skipping the
`unmapped__` namespace, and hands the result to `pdf::fill_acroform`.

Re-authoring is a one-time transform. A `<code>.fields.toml` map records how each hostile AcroForm `/T` name — real
government field names can be hostile (`undefined`, `City_5`, misspellings baked into the official file), so the map is
data and tests pin it — becomes a canonical answer source; `hudson forms re-author` (via `forms::parse_field_map` +
`forms::reauthor::plan`) rewrites the field layer so the `/T` names *are* those paths, then the map is deleted. No form
fills through a map at runtime.

Payment-card fields and lawyer-side acceptance pages stay unmapped. If a government PDF reuses the same widget across
sub-forms, the unsafe field stays unmapped until a lawyer review path can handle it deliberately.

## The Field-Name = Question-Code Contract

The fill map is **checked**. A notation's questionnaire states are named `<type>__<role>` — `entity__company`,
`person__registered_agent`, `people__managing_members`, `custom_single_choice__management_structure` — where `<type>` is
one of the canonical seeded question codes in `store/seeds/Question.yaml`. A field map's answer sources are those same
states (directly or by `__role` suffix, exactly as `forms::resolve_reauthored` resolves an answer). So a map that fills
a real filing must reference only questions the questionnaire actually asks, of types the workspace actually seeds.

`forms/tests/question_code_contract.rs` is the guard, run offline in `cargo test` with no PDF or network:

- **`every_notation_state_is_a_canonical_question_type`** — every questionnaire state in each vendored form's `.md` has
  a `<type>` that is a canonical question code (`rules::canonical_question_codes()`, the same source of truth the
  notation-template linter uses).
- **`every_reauthored_field_name_is_a_declared_state_path_or_unmapped`** — the assertion filed onto the names of the
  bytes we ship: every `.fields` manifest entry either carries a declared questionnaire state or sits in the
  `unmapped__` namespace.

A field name that carries no declared state — a re-authoring against the wrong notation, or a notation that drifted —
fails CI here, before a mis-named field can mis-fill a filing.

## XFA Packets

Navigator fills AcroForms. A blank that sets `/AcroForm /NeedAppearances true`, or that also carries a static XFA
packet, is still an AcroForm-backed blank: the XFA XML is stripped during re-authoring and the AcroForm fields remain
the filing surface. A blank that requires dynamic XFA rendering is rejected before filling. The guard recognizes both
the AcroForm `/NeedsRendering true` flag and an XFA config packet that asks for dynamic rendering, because filling those
bytes with a Rust AcroForm writer would otherwise produce a visually blank filing.

The current USCIS N-400 blank is a hybrid static-XFA / AcroForm PDF. The vendored proof uses the USCIS download for the
January 20, 2025 edition and pins the source bytes at
`2615c6425e0b8e79d8958921ce1567bdae8a531e32caf5d006a1e30f167db8a0`. Stripping the static XFA packet preserves 440
AcroForm fields and 440 widgets; the re-authored `us__naturalization` blank carries 432 final field names, including 11
mapped questionnaire states and the remaining fields in `unmapped__` for later adjudication. The mapped set is the
first-pass eight (identity, eligibility, residence, marital, contact) plus the applicant's **structured legal name**:
Part 2 Line 1 splits the current legal name into `Family` / `Given` / `Middle`, which one display string can't fill
faithfully, so the three boxes map to `person__client.family/given/middle` — the structured parts the `persons` record
now owns (a matter sets them; an unset part leaves that box for lawyer). The same name is reprinted in the Part 11
certification block, and both occurrences merge onto one multi-widget field per part.

Two intake states stay `unmapped__` on purpose, each because the N-400 wants a *shape* the current intake does not
carry: the total travel-days answer maps to Part 8's six-row trip table (date-left / date-returned per trip), and the
single moral-character prompt maps to Part 9's ~50 itemized yes/no questions. Both are completed by lawyers on the form
until a finer typed slice lands.

## The Guard / Verify Split

CI stays offline; the network truth is checked at vendor time:

- **`cargo test` (offline)** — the question-code contract above, the pin-shape guard (`forms/tests/vendored_forms.rs`),
  and the fill round-trip (`forms/tests/fill_round_trip.rs`), which stages a synthetic blank built from each form's
  `.fields` manifest names (plus the notation's `choices:` for radio groups) in a provider-neutral store and runs the
  full production pipeline against the `cloud::StorageService` seam: pull → verify pin → resolve → fill → flatten. The
  web, CLI, and journey e2e suites stage the same synthetic blanks (`portal::test_support::stage_blank_forms`) under
  their own pins, so the formation flows exercise the pull-and-verify gate end to end.
- **`hudson forms sync` (network)** — asserts the bucket's actual bytes match the repo pins; `hudson
  forms fields` reads the field names off those exact bytes. A re-vendor that changes the bytes without updating the pin
  fails here, and the fill path refuses the same bytes in production.
- **`hudson forms verify-source` (network, opt-in)** — the source-pin half (ENG-1513): for every form with a
  `<code>.source.sha256` pin beside its template, fetch the official blank at the recorded `origin_url`, verify the pin
  (`{code}: official revision changed; review before re-vendoring` on mismatch), and assert every `.fields.toml` rule
  name is a real `/T` field on those bytes. Forms without a pin are reported `no source pin` and skipped — never
  guessed. Run it from the Actions tab (`forms verify-source`, `workflow_dispatch` only: nothing here runs on a clock).

Two pins, two truths: `CourtForm.sha256` pins the vendored re-authored asset the workflows fill; the `.source.sha256`
pin records the official blank the map was authored against. A court blank's bytes are never checked in — pins only.

### Source pins for the court forms (provenance)

Recorded 2026-12-12. **live** — fetched from the court's own `origin_url` when it serves the blank without a bot
challenge; **archive** — the live host refuses automated fetches, so the pin was taken from the Internet Archive capture
of that same URL (the NY survey precedent); **none** — no honest source found, so the form ships without a pin and
`verify-source` reports it. The WA family, IRS, and MC-050 pins predate this table and carry their survey-time
provenance.

| Form | Mode | Official source |
| --- | --- | --- |
| `ca__civil_case_cover_sheet` | live | `www.courts.ca.gov/documents/CM010.pdf` |
| `ca__gender_identity_name_change_decree` | live | `www.courts.ca.gov/documents/NC230.pdf` |
| `ca__gender_identity_name_change_order_to_show_cause` | live | `www.courts.ca.gov/documents/NC225.pdf` |
| `ca__gender_identity_name_change_petition` | live | `www.courts.ca.gov/documents/NC200.pdf` |
| `ca__gender_recognition_order` | live | `www.courts.ca.gov/documents/NC330.pdf` |
| `ca__gender_recognition_petition` | live | `www.courts.ca.gov/documents/NC300.pdf` |
| `ca__name_change_attachment` | live | `www.courts.ca.gov/documents/NC110.pdf` |
| `ca__name_change_decree` | live | `www.courts.ca.gov/documents/NC130.pdf` |
| `ca__name_change_order_to_show_cause` | live | `www.courts.ca.gov/documents/NC120.pdf` |
| `ca__name_change_petition` | live | `www.courts.ca.gov/documents/NC100.pdf` |
| `nv__adult_name_change_petition` | archive | `web.archive.org/web/20250305031837id_/selfhelp.nvcourts...` |
| `nv__clark_family_court_cover_sheet` | live | `www.clarkcountycourts.us/res/clerk/civil-criminal-libra...` |
| `nv__dv_protection_order_application` | archive | `web.archive.org/web/20250305031837id_/selfhelp.nvcourts...` |
| `nv__las_vegas_small_claims_complaint` | live | `www.civillawselfhelpcenter.org/images/small-claims/comp...` |
| `nv__las_vegas_small_claims_counterclaim` | live | `www.civillawselfhelpcenter.org/images/small-claims/coun...` |
| `nv__washoe_adult_name_change_petition` | none | `www.washoecourts.com/Forms/Family/10.%20Name%20Changes/...` |
| `nv__washoe_fee_waiver_application` | none | `www.washoecourts.com/Forms/Family/1.%20All%20Other%20Fa...` |
| `ny__civ_sc50_statement_of_claim` | archive | `web.archive.org/web/20261207024729id_/www.nycourts.gov/...` |
| `ny__nc1_adult_name_change_petition` | archive | `web.archive.org/web/20251225234345id_/www.nycourts.gov/...` |
| `ny__nc2_minor_name_change_petition` | archive | `web.archive.org/web/20260422021529id_/www.nycourts.gov/...` |
| `ny__nc3_lip_name_change_petition` | archive | `web.archive.org/web/20251225234345id_/www.nycourts.gov/...` |
| `ny__nc4_family_name_change_petition` | archive | `web.archive.org/web/20260422021529id_/www.nycourts.gov/...` |
| `ny__nc5_family_name_change_supplement` | archive | `web.archive.org/web/20261207024729id_/www.nycourts.gov/...` |
| `ny__probate_petition` | archive | `web.archive.org/web/20251228004043id_/www.nycourts.gov/...` |
| `wa__adult_name_change_petition` | live | `cdn.kingcounty.gov/-/media/king-county/courts/district-...` |
| `wa__minor_name_change_petition` | live | `cdn.kingcounty.gov/-/media/king-county/courts/district-...` |
| `wa__small_claims_notice` | live | `cdn.kingcounty.gov/-/media/king-county/courts/district-...` |
| `wa__small_claims_plaintiff_packet` | live | `cdn.kingcounty.gov/-/media/king-county/courts/district-...` |

## Sequenced Follow-Ons

The Nevada formation blanks' AcroForm `/T` names **are** the question-code paths. `nv__llc_formation`,
`nv__profit_corp_formation`, and `nv__business_trust_formation` are re-authored by `hudson forms re-author`, with their
`.fields.toml` maps retired for `.fields` manifests. Profit-corp officer titles are each officer row's own `title` part,
entered at intake; business-trust trustee rows print `Trustee` when an older answer row has no explicit title.
Re-authoring happens on the working copy of each blank; `hudson forms sync` then vendors it up and records the new pin.

The filled packet is **flattened** before it is persisted. Because a form's fill state (`generate_pdf__*_pdf`) sits past
`lawyer_review` in every packet's workflow spec, `dispatch_generate_pdf` runs `pdf::flatten` right after
`pdf::fill_acroform`: it paints every value onto the page (text as page content, a checked box as its own appearance
stream), drops the widget annotations (dereferencing the indirect `/Annots` arrays the NV packets use), and empties the
AcroForm `/Fields`. The result freezes exactly what an attorney approved — no downstream viewer can re-edit a value on
the way to a government office, and a viewer that ignores `/NeedAppearances` shows the filled values rather than a blank
form. Overlay text is written in `WinAnsiEncoding` (declared on the overlay font), so accented names render correctly
everywhere; a character outside that encoding fails the flatten loudly instead of filing a garbled glyph.

## Runtime Storage

Blank forms are public assets. `hudson forms sync` vendors each registry entry to its `object_path` in the public assets
bucket:

```text
forms/united_states/nevada/state/nv__llc_formation.pdf
```

At fill time `web` pulls the blank from that bucket (`cloud::assets_from_env` — `NAVIGATOR_ASSETS_BUCKET`, falling back
to `NAVIGATOR_STORAGE_BUCKET` in the single-bucket KIND/dev topology), verifies the pin, and stages the verified bytes
at the same key in the private documents lane for the worker.

Filled forms are client documents. They are rendered into the private documents bucket at:

```text
notations/<notation-id>/document.pdf
```

Signed copies and certificates use the same per-notation namespace:

```text
notations/<notation-id>/signed-document.pdf
notations/<notation-id>/certificate-of-completion.pdf
```

## Adding A Form

1. Download the blank from the government `origin_url` to the bucket-shaped repo path under
   `templates/notations/forms/` (it stays untracked).
2. Run `hudson forms sync` — it uploads the blank and writes the sibling `.sha256` pin (tracked).
3. Add a sibling markdown template with matching `code`, `jurisdiction`, `origin_url`, and `form`.
4. Add a sibling field map if the PDF is fillable — `hudson forms fields <code>` prints the real `/T` names.
5. Add the form's metadata (with its `include_str!` pin) and field map to the `forms` crate registry —
   and, for a court form, a matching entry in the court seeds (`store/src/court_seeds.rs`, below).
6. Run `cargo test -p forms` and `cargo run -p cli -- project gate`.

## The Court-Form Registry

Court self-help forms carry their own reference data: which court accepts which form, what the filing office calls it,
where the blank is published, what filing costs, and which fee-waiver form the office accepts. That data lives in
`COURT_SEEDS` (`store/src/court_seeds.rs`) — the court-form registry, typed and validated by `store::courts`.

Unlike the other canonical seeds it is not written to a database: the registry is compile-time reference data (served by
the public catalog, reconciled by guard tests), so filing-fee figures never become part of every environment's seed
state. There is no seed file for it at all — it is Rust data, checked in beside its type.

The registry keeps three surfaces in lockstep, enforced by `cli/tests/court_registry.rs`:

| Surface | Join key | The guard requires |
| --- | --- | --- |
| `COURT_SEEDS` (`store/src/court_seeds.rs`) | per-form entry `code` | template and fee-waiver code resolve |
| forms-shelf template | its court-key directory | frontmatter `jurisdiction:` matches the court's; no orphans |
| vendored `FormMeta` | `FormMeta.code` | `origin_url`, pin, fee, and fee-waiver code match the registry row |

Templates sit at `templates/notations/forms/<country>/<jurisdiction>/<office>/<code>.md`. The office directory decides
what a template is: an agency form (`irs`, `uscis`, `state`, `state_bar`) or a court form, whose directory is the
registry court's key. A court template with no registry entry is an orphan and fails CI; an agency form can never become
a registry entry.

Fee entries are only as strong as their source: amounts are decimal strings with ISO 4217 currency codes; when a
published schedule is tiered or varies by county, `fee_note` carries the prose instead of a false flat amount; and rows
cite the project's verified court-form inventories. Court blanks obey the repository-wide rule — never checked in; the
registry pins each blank's sha-256 where the court publishes it.
