---
kind: workshop
title: Operating Neon Law Navigator
description: Stand up and operate your own Neon Law Navigator instance on Google Cloud.
---

# Operating Neon Law Navigator

Our firm runs Neon Law Navigator on Google Cloud. This workshop is for **admin** users with a clone of the public source
repository, [neon-law/navigator](https://github.com/neon-law/navigator): the people who own billing, secrets, OIDC,
runtime configuration, and release verification. Its deployment contract is **PostgreSQL with AGE and DBOS**. It stands
up your **own** instance — the same Rust stack our attorneys use, on your own Google Cloud project, for your own
community. GitHub hosts Navigator's own source and release workflow. Every Project repository your instance governs
lives on its Forgejo, which reviews, gates and merges each change.

One command does most of the work: `hudson ops gcp setup`, a provisioner written in Rust that talks to Google's REST
APIs directly and ships with a dry-run so you can read the whole plan before a single packet leaves your laptop.

Two things to hold up front. This provisions **billable** Google Cloud resources — a GKE Autopilot cluster and six core
storage buckets, with optional archive and telemetry lanes — so it is not free, and you should set a budget alert before
you begin. This is a deployment guide for admin users standing up infrastructure. With that said: you can run the same
stack we run. Let's stand it up.

> **Bring your own typeface license.** First-party source uses MIT OR Apache-2.0; contributors retain their copyright.
> [GORP Serif](https://trashtype.com/fonts/gorp) is proprietary font software licensed separately from TrashType and is
> not covered by the repository's code licenses.
> If your deployment serves GORP, obtain and maintain the appropriate TrashType license, keep its license notice with
> your font files, and follow the [TrashType terms](https://trashtype.com/legal).
> Otherwise, replace GORP with a typeface you are licensed to serve before launch.
>
> **Start locally with an authorized checkout.** Prepare the PostgreSQL-with-AGE fixture described in
> `docs/test-database.md`, then configure separate application and DBOS logins using the Environment Matrix below.
> Run the application from the selected checkout with its task-owned configuration. Verify the release's combined-host
> prerequisites before using this topology for a live deployment; the DBOS runbook describes the cutover checks.

**Set a budget alert before you provision.** The alert notifies you at the configured thresholds. Charges continue while
resources run.

```bash
gcloud billing budgets create --billing-account "$BILLING_ACCOUNT_ID" \
  --display-name "Neon Law Navigator" --budget-amount 200USD \
  --threshold-rule percent=0.5 --threshold-rule percent=0.9
```

Idle, the stack runs on the order of an Autopilot cluster's baseline plus six mostly empty buckets — budget for it,
watch the first invoice, and size the cluster down if it is more than you need.

## Intro

### Deploy your own

Follow this workshop to stand up your own Neon Law Navigator. `hudson ops gcp setup` stands the same Rust stack our
attorneys run up on your Google Cloud project. Free, open, and yours to keep.

---

The rest of this workshop is the self-serve install, end to end. Everything from here down stands up a working instance
you own outright.

### Two CLIs: `navigator` and `hudson`

Navigator ships two command-line tools. They split by who runs them and how often.

| | `navigator` | `hudson` |
| --- | --- | --- |
| Who runs it | Lawyers and Firm admins | The installation's operator |
| How often | Every day | When standing up or shipping |
| Signs in with | Your Navigator site session | Your `gcloud` and ADC credentials |
| Installs from | Homebrew or a Release archive | Homebrew, a Release archive, or a checkout |

---

`navigator` carries every authorized application operation: Projects, People, Firm and Brand administration, mail
drafts, Inbox, Notation previews, and `validate`. `hudson` operates the installation: cloud access, deployments,
infrastructure, migrations, backups, recovery, secrets, and the local `dev` cluster.

`navigator` is the lean binary: it opens no database connection and links none of the server, so it downloads in seconds
and every Project repository names it. `hudson` links the web application, the cloud SDKs, and the KIND tooling. It is
large, it compiles slowly, and an operator reaches for it when standing an instance up or shipping a release.

### Install `hudson`

Each Release carries prebuilt `hudson` archives for Apple silicon macOS and x86_64 Linux, and the Homebrew tap installs
them:

```bash
brew trust neon-law/navigator
brew install neon-law/navigator/hudson
```

---

`brew upgrade` moves `hudson` to the newest Release with `navigator`. To build it instead, check out the release you
deploy and install `hudson` from that checkout. `rust-toolchain.toml` pins the compiler, so [rustup](https://rustup.rs)
fetches the right one on the first build:

```bash
git clone https://github.com/neon-law/navigator.git
cd navigator
git checkout YY.M.D
cargo install --locked --path deploy --bin hudson
```

---

The first build compiles the whole server and takes a while. To move to a new release, check out its tag and run the
same `cargo install` again. To skip the install, run any command in this workshop as `cargo run -p hudson -- <args>`
from the checkout.

### Agenda

Six steps, each tagged with its Bloom verb. You are the admin operator; the `hudson` CLI is the instrument:

- **Create** — stand up a billed project and authenticate.
- **Predict** — run `--dry-run` and read every API call before sending one.
- **Identify** — name the twenty-six Google Cloud APIs the provisioner enables.
- **Explain** — describe the VPC, six core buckets, optional archive/telemetry lanes, private image registry, and
  configured service deployments.
- **Execute** — bring up the cluster, the static IP, and Fleet membership.
- **Verify** — ship the service images and confirm `/readyz` answers 200.

---

Each step is tagged with the Bloom verb it exercises (the [Anderson & Krathwohl 2001
revision](https://en.wikipedia.org/wiki/Bloom%27s_taxonomy)). You are the admin operator; the `hudson` CLI is the
instrument. **Create** — stand up a billed Google Cloud project and authenticate so `hudson` can act on your behalf.
**Predict** — run `hudson ops gcp setup --dry-run` and read every API call the provisioner _would_ make before sending
one. **Identify** — name the twenty-six Google Cloud APIs the provisioner enables, and why each is needed. **Explain** —
describe the VPC, the six core storage buckets and optional archive/telemetry lanes, the private image registry, the
configured service deployments, and why re-running setup is always safe. **Execute** — bring up the GKE Autopilot
cluster, the static IP, and Fleet membership with one command. **Verify** — ship the images and confirm the running
service answers `/readyz` with a 200.

## Prepare Google Cloud

### Bring your own project

`hudson ops gcp setup` provisions _into_ a project; it does not create one. Start by creating a project and attaching a
billing account, then authenticate so the CLI can act as you:

```bash
gcloud projects create your-project-id --name "Neon Law Navigator"
gcloud billing projects link your-project-id --billing-account "$BILLING_ACCOUNT_ID"
gcloud auth login --force --update-adc
gcloud auth print-access-token >/dev/null
gcloud auth application-default print-access-token >/dev/null
```

Before provisioning, confirm billing is enabled for every selected project. Load each row from the operator-managed
root; check a separate registry project too when your installation uses one:

```bash
for CONFIG in "$NAVIGATOR_DEPLOYMENTS_DIR"/deployments/*/config.toml; do
  set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
  gcloud billing projects describe "$NAVIGATOR_GCP_PROJECT_ID" \
    --format='value(projectId,billingEnabled)'
done
```

Each selected runtime project must show `True`. If a row is `False`, attach billing before running setup. Check a
registry project by supplying its operator-managed ID:

```bash
gcloud billing projects describe "$NAVIGATOR_IMAGE_REGISTRY_PROJECT" \
  --format='value(projectId,billingEnabled)'
```

---

The [project creation guide](https://cloud.google.com/resource-manager/docs/creating-managing-projects) walks both the
create and the billing link. The provisioner uses both the active `gcloud` credential for shell-outs and [Application
Default Credentials](https://cloud.google.com/docs/authentication/provide-credentials-adc) for its REST client.
`--update-adc` refreshes both in one browser flow. Google Workspace session controls can expire both credentials; rerun
the three authentication lines before resuming when either token probe fails.

You also need `gcloud`, `kubectl`, and `docker` on your `PATH`: the cluster steps shell out to `gcloud`, the image ships
with `docker`, and you reconcile manifests with `kubectl`. Nothing in this workshop hard-codes our project name, region,
or cluster — every value flows through a flag or an environment variable, because this guide documents the deploy path
for you to point at your own cloud.

### Dry-run first

Before you change anything, read the plan. The `--dry-run` flag records every REST call and `gcloud` shell-out and
prints them without sending traffic:

```bash
cargo run -p hudson -- ops gcp setup --project-id your-project-id --dry-run
```

---

`gcloud` has no universal dry-run equivalent, so we built one — it prints the plan without sending traffic or touching
your `gcloud` session. You will see the plan in order: REST calls that enable APIs, create the VPC and subnet, create a
regional Cloud Router and Cloud NAT, and create six buckets. It then creates a deployment-specific Google service
account and its direct Secret Manager, bucket, and signed-URL permissions. A single-project install can also provision
its private Artifact Registry; an installation with a shared registry supplies that registry's project in its operator
configuration. The last stages grant registry access, reserve the gateway IP and create the cluster, then attach
Kubernetes Workload Identity and the cluster integrations. Read the project, region, and every resource prefix, then
drop `--dry-run` to execute. Every step is idempotent, so a re-run after a partial failure never produces duplicates.

The CLI waits for each control-plane write at that API's own operation endpoint before starting its dependent step.
Compute VPC operations are global; subnet, Router, and NAT operations are regional. Their REST resources report
completion with a `DONE` status. Service Usage and Artifact Registry use Google long-running operations and report a
true `done` flag. A newly enabled Compute API can still return `SERVICE_DISABLED` for a short propagation window after
its Service Usage operation completes. The VPC step recognizes only that exact `compute.googleapis.com` response, prints
the bounded retry count, and retries the idempotent insert for up to two minutes. Other `403` responses fail immediately
because they may be real IAM or organization-policy problems. If a terminal or network interruption stops setup after
GCP accepted a write, run the exact same deployment command again. Existing resources return idempotent conflicts. The
pipeline generates no credential of its own, so a run — first or tenth — prints no secret for you to record. The store
is PostgreSQL with AGE. Application and DBOS connections use separate database roles from the private deployment
configuration.

Live setup prints nineteen secret-free stages, including the project and exact resource name:

```text
gcp setup [ROW] 01/19 enable required APIs
gcp setup [ROW] 04/19 Cloud Router and NAT setup
gcp setup [ROW] 05/19 create private assets bucket
gcp setup [ROW] 09/19 create private applications bucket
gcp setup [ROW] 12/19 configure runtime identities and IAM bindings
gcp setup [ROW] 13/19 configure container registry access
gcp setup [ROW] 14/19 create GKE Autopilot cluster
gcp setup [ROW] 15/19 configure workload identity and cluster integrations
gcp setup [example-project] 16/19 KMS key provisioned from the selected row
gcp setup [ROW] 17/19 log retention on the logs bucket and Cloud Logging _Default
gcp setup [ROW] 18/19 release ship identity (not configured; skipped)
gcp setup [ROW] 19/19 navigator-postgres-backup-target ConfigMap in navigator
gcp setup [ROW] COMPLETE
```

Stage 18 runs only when `--ship-deployment`, `--ship-repository`, and `--ship-environment` name the row, repository, and
GitHub Environment Navigator's own release workflow ships from; see `docs/release-automation.md`. Project repositories
have no GitHub Environment.

Long-running REST writes print the service, operation ID, scoped polling path, and `DONE`. Output never includes the
store URL, access token, service-account key, or any other secret value, and the pipeline generates no credential that
would need printing.

On a newly activated project, one of these additional lines can appear between stages 1 and 2, depending on whether the
activation window meets the VPC insert or its operation poll:

```text
gcp api [compute.googleapis.com] activation is still propagating; retrying network setup (1/25)
gcp operation [Compute] operation-123: compute.googleapis.com activation is still propagating; retrying poll
```

### Private assets and domain restricted sharing

Every deployment bucket remains private. `hudson ops gcp setup` grants the deployment Google service account
`roles/storage.objectAdmin` on its assets, documents, exports, logs, and applications buckets, then maps both Kubernetes
service accounts (`navigator-web` and `workflows-service`) to that Google identity through Workload Identity. The
PostgreSQL backups bucket is the exception: only the `navigator-postgres-backup` Kubernetes service account gets object
admin on it, and the web identity gets nothing. It never adds `allUsers` and never changes
`constraints/iam.allowedPolicyMemberDomains`. The applications bucket is still provisioned, but nothing reads it: the
Portal is retired, and `/app/projects/{code}/portal` redirects to the matter show page.

The public website receives only marketing bytes through `GET /assets/*`. `web` reads that object from
`NAVIGATOR_ASSETS_BUCKET` with the deployment identity and returns it with its stored content type,
`X-Content-Type-Options: nosniff`, and a one-hour public cache. Unsafe keys and missing objects return `404`; storage
failures return `502`. There is no parallel anonymous route for documents, exports, or logs. This is an application
delivery boundary, not a Navigator `persons.role` or Project-participation grant.

Set `NAVIGATOR_ASSET_BASE_URL=$NAV_BASE_URL/assets` in each deployment's `config.toml` — it is a plaintext coordinate
the `ops ship` preflight requires. Setup also gives the active `gcloud` identity the same bucket-scoped object CRUD role
so the operator and the Kubernetes runtime can inspect and repair objects without a public or project-wide grant.

Publish the public asset inventory before `ops ship`. A full or image-only roll reads `NAVIGATOR_ASSETS_BUCKET` and
stops before any rollout when a required object is missing or the bucket cannot be read. The preflight and the post-roll
check use one inventory. On a source checkout that inventory is every markdown image under `server/content`, every
responsive gallery variant, the brand media keys, and every licensed webfont face. On a deploy-only checkout
(`--deployments-dir` with no `server/content` directory) blog references are absent, and the inventory is the workshop
images embedded in the CLI plus those same gallery variants, brand media keys, and fonts. Restart-only skips both
checks.

```bash
hudson ops assets build --src /path/to/source-jpegs
hudson ops assets upload
hudson ops assets fonts upload --family eb-garamond --dir /path/to/woff2
navigator site asset upload --host "$NAVIGATOR_PUBLIC_HOST" "$ASSET_PATH"
```

`assets build` then `assets upload` publishes the gallery variants. `assets fonts upload` publishes one licensed family.
`site asset upload` publishes one finished image, including brand media and a workshop slide. Run the publish that
covers the inventory, then `ops ship`.

After setup, verify both identities and reject an anonymous principal:

```bash
runtime_gsa="$NAVIGATOR_GCP_SERVICE_ACCOUNT_ID@$NAVIGATOR_GCP_PROJECT_ID.iam.gserviceaccount.com"
operator_account="$(gcloud config get-value account)"
case "$operator_account" in
  *.gserviceaccount.com) operator_member="serviceAccount:$operator_account" ;;
  *) operator_member="user:$operator_account" ;;
esac

for bucket_name in \
  "$NAVIGATOR_ASSETS_BUCKET" \
  "$NAVIGATOR_DOCUMENTS_BUCKET" \
  "$NAVIGATOR_EXPORTS_BUCKET" \
  "$NAVIGATOR_LOGS_BUCKET"
do
  iam_rows="$(
    gcloud storage buckets get-iam-policy "gs://$bucket_name" \
      --flatten='bindings[].members[]' \
      --format='value(bindings.role,bindings.members)'
  )"
  printf '%s\n' "$iam_rows" |
    awk -v runtime="serviceAccount:$runtime_gsa" -v operator="$operator_member" '
      $1 == "roles/storage.objectAdmin" && $2 == runtime { runtime_ok = 1 }
      $1 == "roles/storage.objectAdmin" && $2 == operator { operator_ok = 1 }
      $2 == "allUsers" { public = 1 }
      END { if (!runtime_ok || !operator_ok || public) exit 1 }
    '
done
```

---

No output and a zero exit status prove that both principals have `roles/storage.objectAdmin` and `allUsers` is absent.
The dogfood driver adds the active operator binding when it is absent; the Rust provisioner owns the runtime binding.

---

Pause on the trust boundary: the organization policy correctly rejects `allUsers`, so Navigator never solves asset
delivery by making a bucket public. Walk the verification output for both named principals, then contrast the one public
`/assets/*` application route with the absence of anonymous document, export, or log routes. The important result is
private object CRUD for the operator and workload identity, not a project-wide storage role.

---

The certificates are the part worth dwelling on. A classic Google-managed certificate is validated by a CA *calling the
load balancer*, so DNS has to point there first — moving a live hostname takes it down for the length of issuance, and
Cloud CDN and the HTTP-to-HTTPS redirect both sit in the validation path. Certificate Manager with a **DNS
authorization** avoids that: Google returns a `CNAME`, the CA reads that record, and the certificate reaches `ACTIVE`
while the hostname still serves its current site. Publish the `CNAME` first, wait for `ACTIVE`, then move the `A` record
— a cutover done that way carries no TLS gap. The GKE ingress here owns its own certificates, so it is the classic path
above rather than this one.

---

Name a hostname collision before a cutover. A hostname, certificate, and authorized OAuth redirect URI must belong to
one deployment at a time. When moving a hostname, stage its new certificate and routing configuration before changing
DNS, and retire the prior route only after the new endpoint is verified.

### Neon Law Navigator deployment matrix

Each deployment has one `config.toml` and one encrypted `secrets.enc.yaml` under the operator-managed deployment root:
`$NAVIGATOR_DEPLOYMENTS_DIR/deployments/<row>/`. The config supplies that row's project, region, cluster, namespace,
host, and image settings. Keep each row's database, buckets, Kubernetes namespace, runtime identity, and Secret isolated
from other rows. The private root is supplied by the operator and is not part of this source repository.

---

The runtime topology is defined by the operator's rows. A staging row can exercise sample matters through the same
shared application, data-access, authorization, API, and agent-protocol code used by production brands. An image
registry project is a separate publishing resource, not an application environment.

---

Read the deployment matrix from the private operator configuration. A row's hostname is configuration, not code —
`NAVIGATOR_PUBLIC_HOST` in its `config.toml` — so the public URL can change without renaming a crate, image, or
deployment. Keep each production brand's resource prefix, database, cluster, namespace, runtime identity, Secret, and
DBOS schema and executor identities isolated. Staging proves the common application; brand route tests prove the public
face shipped by each immutable image.

### The `/app` mount and HTTP route ownership

`/app` is the container filesystem mount, not a public URL prefix. The images install their executable and common
runtime material there:

| Image | Entrypoint | Shared mounted material |
| --- | --- | --- |
| `neon-server` | `/app/neon` | `/app/public`, `/app/content`, `/app/templates` |

Each executable supplies only its public brand routes to `portal::bootstrap`. The mounted application crate always owns
these HTTP paths and every descendant:

- operational and public ingress: `/version`, `/assets/*`, `/webhook/*`, `/docusign/*`, `/public/*`, and
  `/dioxus-demo`;
- application and control surfaces: `/app/*`, `/app/api/*`, `/app/health`, `/app/readyz`, `/app/mcp/*`, `/auth/*`,
  and `/docs/*`;
- API documentation: `/app/api` and `/app/api/openapi.json`.

The brand-owned public routes are:

- Neon Law: `/`, `/contact`, `/blog`, `/blog/{slug}`, `/notations`, `/workshops/*`,
  `/presentations/*`, `/privacy`, `/terms`, `/robots.txt`, `/sitemap.xml`, and `/llms.txt`.
- Guieb & Shook: `/team`, `/team/nick`, and `/team/waleed`. Other hosts link that directory.

This precedence is fail-closed, not merge order. Each brand declares every route it mounts; startup returns an error if
an exact path or descendant overlaps a Navigator-owned prefix. A brand therefore cannot shadow data access,
authorization, control, API, health, or protocol routes.

---

Keep the two mount concepts separate while presenting: `/app` is the shared container filesystem root, while the HTTP
router mounts a brand's bounded public face around the Navigator-owned application and control surfaces. The declared
path inventory makes that boundary executable at startup.

### `neon` — the whole brand seam

A brand crate is exactly one value: the `portal::hosting::Brand` each compiles — its key, its telemetry service name,
and the bounded public routes listed on the previous slide. Everything else is the shared application they mount, and
the portal renders under the mounting brand's chrome, so branding the binary brands the portal too: one brand seam
carries the public site, the signed-in portal, and the telemetry identity together.

That thinness is the customization story. A custom Navigator changes minimal surface area: write your own brand crate in
the `neon` shape — a `Brand` value and a call to the shared run loop, nothing more — build it into your own
`<brand>-server` image, and interact with the remaining published images (`navigator-workflows-service`, the trigger
images) unchanged. The two brand Containerfiles are deliberately identical modulo the brand name, so the image recipe
for a new brand is the existing one with your crate's name.

---

Two tests keep this slide honest: the thin-crate rule fails any brand crate that reaches past `portal`, `views`, and
`telemetry` into the domain crates, and the brand-image parity test fails a Containerfile edit applied to one brand
recipe and not the other. To rebrand a _deployment_ without writing a crate at all, use the white-label brand bundle
covered later in this workshop.

### Live rollout checkpoint

The rollout checkpoint is the repository's deployment contract:

Six unconditional private buckets — assets, documents, exports, logs, PostgreSQL backups, and applications — plus
optional archive and telemetry lanes when named. Project growth adds rows and logical key space; it never creates a
cloud bucket per Project. The retired Portal's objects remain under a `{project-code}/portal/` prefix in the
applications bucket until an operator deletes them by hand. The documents bucket stores Project-scoped content-addressed
`projects/<code>/documents/<sha>` objects, while PostgreSQL Asset records carry the Project association, visibility, and
provenance used for authorization. Marketing bytes remain available through the same-origin `/assets/*` application
route while the bucket itself stays private and does not grant `allUsers`.

New clusters are created with `--enable-fleet`; the subsequent idempotent reconciliation can therefore report `Changing
existing fleet membership is not supported`. Navigator treats only that exact response as already reconciled and
continues; unrelated Fleet errors still stop setup.

Infrastructure is not deployment. A completed setup provisions infrastructure but not a running application. Ship an
immutable release and prove `/readyz`, `/version`, certificate readiness, DBOS readiness and recovery, and the browser
surface before recording the release handoff.

For a prefix `<name>`, set `NAVIGATOR_GKE_CLUSTER_NAME=<name>`, `NAVIGATOR_GKE_CONTEXT=gke_<project>_<region>_<name>`,
`NAVIGATOR_K8S_NAMESPACE=<name>`, `NAVIGATOR_VPC_NAME=<name>-vpc`, `NAVIGATOR_SUBNETWORK_NAME=<name>-subnet`,
`NAVIGATOR_GATEWAY_IP_NAME=<name>-gateway-ip`, `NAVIGATOR_ASSETS_BUCKET=<name>-assets`,
`NAVIGATOR_DOCUMENTS_BUCKET=<name>-documents`, `NAVIGATOR_EXPORTS_BUCKET=<name>-exports`,
`NAVIGATOR_LOGS_BUCKET=<name>-logs`, `NAVIGATOR_APPLICATIONS_BUCKET=<name>-applications`,
`NAVIGATOR_GCP_SERVICE_ACCOUNT_ID=<name>-web`, `NAVIGATOR_DRIVE_GCP_SERVICE_ACCOUNT_ID=<name>-drive`, and
`NAVIGATOR_WEB_SECRET_NAME=<name>-web-secrets`. Bucket names are global; choose an available name under your
organization's naming convention.

Also set `NAVIGATOR_GCP_PROJECT_ID`, `NAVIGATOR_GCP_LOCATION`, `NAVIGATOR_PUBLIC_HOST`,
`NAV_BASE_URL=https://$NAVIGATOR_PUBLIC_HOST`, `NAVIGATOR_WEB_IMAGE`, and
`NAVIGATOR_ASSET_BASE_URL=$NAV_BASE_URL/assets` in that row's
`$NAVIGATOR_DEPLOYMENTS_DIR/deployments/<row>/config.toml`. Set that row's own `NAVIGATOR_POSTGRES_*` and
`NAVIGATOR_DBOS_*` coordinates and credentials in its encrypted `secrets.enc.yaml`.

Keep the mail rail complete in every deployment's encrypted `secrets.enc.yaml`: `SENDGRID_API_KEY`,
`SENDGRID_FROM_EMAIL`, `SENDGRID_INBOUND_SECRET`, `SENDGRID_INBOUND_PUBLIC_KEY`, `SENDGRID_EVENTS_SECRET`, and
`SENDGRID_EVENTS_PUBLIC_KEY`. Use credentials appropriate to that row's environment and host.

Provision each row with the same region-agnostic command — one run per private deployment row, with its coordinates
exported from that row's `config.toml`. Set the variables below from the operator-managed root; the example does not
create, decrypt, or provision private rows. Each run creates six core buckets and one Autopilot cluster; configured
archive and telemetry lanes are additional:

```bash
: "${NAVIGATOR_DEPLOYMENTS_DIR:?set this to the operator-managed private deployment root}"
ROW="${ROW:?set this to the selected row name}"
CONFIG="$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml"
set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
hudson ops gcp setup --dry-run
```

Check every printed project, region, resource prefix, and the two API batches. Provision the registry hub once before
the runtime stacks; it runs no workloads:

```bash
hudson ops gcp hub setup \
  --project-id "$NAVIGATOR_IMAGE_REGISTRY_PROJECT" --region "$NAVIGATOR_GCP_LOCATION" --dry-run
hudson ops gcp hub setup \
  --project-id "$NAVIGATOR_IMAGE_REGISTRY_PROJECT" --region "$NAVIGATOR_GCP_LOCATION"
```

Then apply the already-reviewed plans one deployment at a time. Keep staging first, and do not begin production until
its command finishes:

```bash
set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
hudson ops gcp setup
```

That is the live resource boundary, per deployment: six core buckets, plus any named archive/telemetry lanes, one
VPC/subnet pair, one reserved gateway address, one Autopilot cluster, one KMS key, and two deployment service accounts.
The command also enables the twenty-six required APIs in that runtime project. A completed command is not yet a deployed
website; `ops ship`, DNS, and the browser checks later in this workshop remain required.

Setup provisions no database and generates no credential, so there is nothing printed to record. The store's own
credentials go into `$NAVIGATOR_DEPLOYMENTS_DIR/deployments/<row>/secrets.enc.yaml` (`sops set` — the plaintext never
touches disk), then `hudson ops secrets apply --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"`;
rotation happens at the provider first, per [`docs/deployment-secrets.md`](/docs/deployment-secrets).

Resolve every reserved address and record the public value as `NAVIGATOR_GATEWAY_IP` in the matching private
`config.toml`. Keep this public infrastructure coordinate in the operator-managed deployment root:

```bash
for CONFIG in "$NAVIGATOR_DEPLOYMENTS_DIR"/deployments/*/config.toml; do
  set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
  echo "${CONFIG%/config.toml}:"
  gcloud compute addresses describe "$NAVIGATOR_GATEWAY_IP_NAME" \
    --global --project "$NAVIGATOR_GCP_PROJECT_ID" --format 'value(address)'
done
```

Populate the matching local Kubernetes context before shipping a row:

```bash
: "${ROW:?set this to the selected row name}"
CONFIG="$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml"
set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
gcloud container clusters get-credentials \
  "$NAVIGATOR_GKE_CLUSTER_NAME" --region "$NAVIGATOR_GCP_LOCATION" \
  --project "$NAVIGATOR_GCP_PROJECT_ID"
```

The resulting context name must equal that config's `NAVIGATOR_GKE_CONTEXT`. Repeat once for each deployment you are
operating.

The [canonical matrix](/docs/environments) is the compact reference for every row.

---

Pause on the isolation boundary: staging proves the shared mounted application, while the production data planes stay
isolated. Point to the resource prefix column and verify that every database, bucket set, cluster, namespace, service
account, Secret, and gateway address carries the row's prefix. Then demonstrate the dry run before discussing any
billable live command.

### Set one site to one version

The version is a release tag, never `latest`. To preview one site's local plan, name its deployment with the required
`--deployment` flag and replace `YY.M.D` with the published tag. This offline preview renders local manifests and does
not check cloud authentication, IAM, image availability, or live state. A real roll requires the signed image-digest map
and live preflight described in [`docs/manual-roll.md`](/docs/manual-roll).

```bash
: "${NAVIGATOR_DEPLOYMENTS_DIR:?set this to the operator-managed private deployment root}"
: "${ROW:?set this to the selected row name}"
: "${TAG:?set this to the published release tag}"
CONFIG="$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml"
set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
host="$NAVIGATOR_PUBLIC_HOST"
hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag "$TAG" --dry-run
# For a real roll, first prepare the signed map as described in docs/manual-roll.md.
hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag "$TAG" \
  --image-digests "$IMAGE_DIGESTS"
curl --fail --show-error "https://${host}/version"
```

For each configured row, load its private config and repeat the single-row command after the staging verification
passes. The release workflow obtains the rows from the configured external root and gates production on staging.

```bash
: "${NAVIGATOR_DEPLOYMENTS_DIR:?set this to the operator-managed private deployment root}"
: "${ROW:?set this to the selected row name}"
hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag "$TAG" \
  --image-digests "$IMAGE_DIGESTS"
```

Staging goes first. Do not start a configured production row until staging `/readyz` and `/version` checks pass. To
preview without changing one site, append `--dry-run`; to refresh its pods after a secret rotation without changing the
version, use `--restart-only`. A deployment can be named here only after its private configuration is provisioned under
`$NAVIGATOR_DEPLOYMENTS_DIR/deployments/<row>/`.

---

Demonstrate the single-deployment control surface with a configured staging row: `--deployment` selects the entire stack
and the release tag selects the version. An operator verifies `/readyz` and `/version` before moving to the next row; by
hand the command block is a sequence, not a request to roll every cluster concurrently. The release workflow rolls
configured production rows after a green staging roll.

Everything from here on provisions a real deployment.

## Provision the Infrastructure

### The APIs that light up

A real run first enables twenty-six Google Cloud APIs in bounded [Service
Usage](https://cloud.google.com/service-usage/docs/enable-disable) `batchEnable` calls: `compute`, `servicenetworking`,
`storage`, `iam`, `iamcredentials`, `sts`, `cloudresourcemanager`, `artifactregistry`, `container`, `gkehub`,
`gkebackup`, `anthosconfigmanagement`, `logging`, `monitoring`, `cloudtrace`, `secretmanager`, `certificatemanager`,
`identitytoolkit`, `speech`, `drive`, `calendar-json`, `people`, `admin`, `cloudkms`, `aiplatform`, and `gmail`.

---

`batchEnable` completes as a long-running operation. Enabling an already-enabled API is a no-op, so this step — like
every step — is safe to repeat. Service Usage accepts twenty services per request, so Navigator sends two bounded
batches. Nothing else in the run works until these are on, which is why it goes first. Google can briefly report the
Compute API as disabled at its own endpoint after the enable operation is done; the following VPC step waits through
that narrowly identified propagation case instead of making the operator restart the whole provisioning run.

### Network and storage buckets

With the APIs on, the CLI provisions the data plane and runtime identity:

- A **custom-mode VPC** with one explicitly named regional subnet and private Google access. The deployment's GKE
  cluster is pinned to both names.
- **Six private Cloud Storage buckets**, all uniform bucket-level access: `-assets` (marketing objects served through
  the same-origin `/assets/*` application route), `-documents` (client documents), `-exports` (Parquet/Iceberg
  archives), `-logs` (the Nearline log-sink destination), `-postgres-backups` (the PostgreSQL WAL archive and base
  backups, expired at 30 days), and `-applications` (still provisioned; the retired Portal's bundles are no longer read
  or written). A deployment may also name separate archive and telemetry buckets for long-term snapshots and telemetry
  landing data.
- A **deployment-specific Google service account** with the Secret Manager accessor role, object access on only that
  deployment's core buckets other than PostgreSQL backups and any named archive/telemetry lanes, Workload Identity
  bindings for the namespace's `navigator-web` and `workflows-service` Kubernetes service accounts, and permission to
  sign its own GCS URLs.
- A separate **Workspace Drive service account** with no runtime GCP roles. An operator creates one JSON key, records it
  in that deployment's `secrets.enc.yaml`, and grants its OAuth client domain-wide delegation in the selected Workspace.

---

No stage generates a credential, so a run prints no secret and there is nothing to record. The six core private
[buckets](https://cloud.google.com/storage/docs/creating-buckets) are: `your-project-id-assets` — marketing photography
read by `web` and delivered through `/assets/*`; `your-project-id-documents` — client documents, where `web` writes
content-addressed blobs, kept separate from assets; `your-project-id-exports` — nightly Parquet/Iceberg snapshots
written by `workflows-service`; `your-project-id-logs` — the Nearline destination for the deployment's Cloud Logging
sink; `your-project-id-postgres-backups` — the PostgreSQL WAL archive and daily base backups, read and written only by
the `navigator-postgres-backup` Kubernetes service account; and `your-project-id-applications` — still provisioned,
though the retired Portal no longer reads or writes it. Setup creates the logs bucket but not the operator-managed sink;
complete the per-deployment sink recipe in [`docs/gke-prod.md`](/docs/gke-prod). Clients do not get GCS IAM roles or
bucket URLs: they see documents through Navigator after it checks their session and Project participation row. Every
create call treats an HTTP **409 Conflict** as success — that is Google's "already exists" response — which is exactly
what makes re-running setup safe rather than destructive.

### How a matter's pages reach a client

Each Project has its own source repository — for example, `example-organization/sample-project` — holding
`navigator.yaml`, Markdown Drafts, and YAML. A matter's client-facing pages are its Matter Pages, declared under
`pages:` in `navigator.yaml` and rendered by `web` on the matter show page, `/app/projects/{code}`, after the session
and Project participation row are checked. No bundle is built, published, or streamed. `/app/projects/{code}/portal` and
every path beneath it answer `301` to the matter show page.

```mermaid
flowchart LR
  subgraph repo["Project repo — example-organization/sample-project"]
    src["navigator.yaml pages: + drafts/"]
  end
  subgraph nav["Navigator — neon-server"]
    web["web renders the matter show page<br/>/app/projects/acme"]
  end
  client(["Client browser"])

  src -- "staged source" --> web
  client -- "GET /portal/projects/example" --> web
  web -- "check session + participation" --> web
```

---

The **repository name is the Project code**, so the matter show page's path (`/app/projects/acme`) derives from it. The
per-Project `nav-pub-<code>` publisher service accounts and the `application-publish` action are retired with the
Portal; a Project's `cd.yml` still calls `project-publish.yml`, which is kept as a no-op so existing callers stay green.

### A document's bytes and authorization are separate

Inside the documents bucket, the storage key is content-addressed: `store::documents::ingest_bytes` writes bytes at
`blobs/<sha256>`. The PostgreSQL Asset record is the Project-scoped record: it carries the Project association,
provenance, visibility, and the reference to that object. The portal checks that row before streaming a document, so
clients never receive bucket credentials or direct object URLs.

The ingest deduplication decision is scoped to the Project, even though the key shape is not: an existing matching asset
on the same Project avoids a second write, while a matching asset on another Project does not authorize reuse of its
row. Because two rows can name the same content-addressed key, a governed expunge checks whether another asset row still
references the object before deleting its bytes. That reference check keeps a deletion in one Project from removing
bytes still needed by another.

This is why Project growth does not require a documents bucket per Project. The bucket is a private deployment lane; the
PostgreSQL record supplies the Project boundary, and the application supplies the authorization boundary.

---

When multiple deployments share a project, pass their explicit bucket, SQL, VPC, subnet, cluster, namespace, gateway-IP,
and service-account variables. The single-project `<project>-suffix` defaults remain convenient for an independent OSS
install; the private row configuration supplies the values for each deployment.

### A private image registry

With storage in place, the provisioner creates the one private [Artifact
Registry](https://cloud.google.com/artifact-registry/docs) repository that every navigator container image lives in, and
the identities that push to and pull from it:

- A **Docker-format repository** (default `navigator`) at `your-region-docker.pkg.dev/your-project-id/navigator`.
- A **keep-the-last-10-versions cleanup policy** — a `KEEP` rule retaining the last 10 versions of each image plus a
  `DELETE` rule for everything else. Retention is a count rather than an age on purpose: an age-based rule is only safe
  while releases outrun it, and releases are tag-driven, so a quiet fortnight under the old 7-day rule would have let
  the registry delete the versions production was running. A count cannot expire. Keep policies take precedence over
  delete policies, which is what makes the pair mean "keep ten, delete the rest" — the delete half matches every
  version, so it is never applied alone.
- A **CI push identity** (`navigator-ci-pusher` service account) with a repo-scoped `roles/artifactregistry.writer`
  binding, plus a **GitHub Workload Identity federation** pool and provider so CI authenticates keyless — no downloaded
  service-account key — pinned to this one repository and to the refs allowed to publish.
- A repo-scoped `roles/artifactregistry.reader` binding for the GKE Autopilot node identity, so the cluster can pull.

Two values decide whether that federation works at all, and both are easy to get wrong in a way nothing reports:

```text
issuerUri           https://token.actions.githubusercontent.com
                    (on your own GHE tenant: "https://token.actions.${GITHUB_OIDC_TENANT}.ghe.com)
attributeCondition  assertion.repository == '<owner>/<repo>'
                        && (assertion.ref == 'refs/heads/main' || assertion.ref.startsWith('refs/tags/'))
```

Navigator itself runs on github.com, so the public issuer is the one this workshop's own deployment uses. The tenant
issuer above is for readers who do not. This GitHub federation applies only to publishing Navigator's own images.
Project repositories run CI on Forgejo and authenticate through its Actions OIDC exchange (see [Trust Forgejo Actions
OIDC](#trust-forgejo-actions-oidc)).

---

The registry is **private**: only principals inside this project may pull, which is why the cluster's node service
account gets an explicit reader binding rather than relying on a public image. The repository create is a long-running
operation that treats a **409 Conflict** as already-exists, and the cleanup policy is a PATCH; both are safe to
re-apply, keeping this step as idempotent as the rest.

Image push access is keyless, and the two values above are where a day disappears. **A GitHub Enterprise data-residency
tenant issues its own OIDC tokens.** If your repository lives on `<tenant>.ghe.com`, the pool must trust that tenant's
issuer; every public federation tutorial assumes github.com, and a pool pinned to `token.actions.githubusercontent.com`
is accepted at create time, reports `ACTIVE`, and then fails every single token exchange. Nothing warns you, because
nothing is wrong until a workflow asks for a token. Read the issuer off the tenant instead of copying one:

```bash
curl "https://token.actions.${GITHUB_OIDC_TENANT}.ghe.com/.well-known/openid-configuration"
```

The condition pins the **full `owner/repo`**, not the owner alone. Owner-scoping sounds equivalent and is not: it admits
every repository in the org, so any one of them can mint a token that pushes your production images. Pinning the whole
slug also refuses a fork for free, because a fork carries its own `repository` claim. The ref clause is the second half
— only `main` and release tags may publish, so an arbitrary branch is refused too.

Both refusals happen at the token exchange, which is the property worth internalising: a run that should not publish
fails at the **authenticate** step and never reaches the push. When you verify this, check _which step_ failed. A run
that fails at `docker push` instead means the condition let the token through and the IAM binding caught it — the right
outcome by luck rather than by design, and a condition still to fix.

One last trap, and the reason the provisioner is worth re-running rather than hand-fixing: an `ensure` that only ever
_creates_ cannot repair any of this. A provider built against the wrong issuer answers the create with 409, so a
create-only provisioner reports "already exists" over a resource that can never authenticate. `ops gcp hub setup`
converges instead — it PATCHes the existing provider onto the current issuer and condition, and it replaces the
impersonation binding rather than appending to it, so a principal left behind by an org rename actually loses access. An
additive binding can never revoke, and a rename is exactly when you need it to.

### The cluster comes up

The cluster is the one part driven through `gcloud` rather than REST. In order, the provisioner reserves a static IP,
creates the [GKE Autopilot](https://cloud.google.com/kubernetes-engine/docs/concepts/autopilot-overview) cluster, and
registers it as a Fleet member:

```bash
cargo run -p hudson -- ops gcp setup --project-id your-project-id --region "$NAVIGATOR_GCP_LOCATION"
```

---

The Container API spec is roughly two hundred lines of JSON, while the Autopilot one-liner does the same job with sound
defaults. The provisioner reserves a global static IP for the Gateway (so your DNS A record survives a cluster
re-create), creates the Autopilot cluster on the `rapid` release channel with the Secret Manager add-on, then registers
the cluster as a Fleet member. If you point `--config-sync-repo` at your fork, it also applies a [Config
Sync](https://cloud.google.com/kubernetes-engine/enterprise/config-sync/docs/overview) `RootSync` so the cluster pulls
its manifests from Git. Hosted rows omit that flag: deployment-rendered `hudson ops ship` is the sole manifest owner, so
a `RootSync` cannot revert one site's environment-specific render.

### What setup owns — and what follows it

`ops gcp setup` provisions the hostable cloud substrate: APIs, VPC and subnet, Cloud Router/NAT, private buckets,
identities, registry access, GKE, Gateway IP, workload identity, Fleet integration, and KMS. It deliberately stops at
the cloud/cluster boundary. Finish the deployment through these adjacent owners:

| Need | Adjacent operation |
| --- | --- |
| DNS | Run `hudson ops dns setup`; DNS may be outside GCP, while setup owns only the stable Gateway IP. |
| TLS and Gateway manifests | `hudson ops ship` renders and applies Gateway, certificate, and routes. |
| DBOS | Apply database roles, configure the executor, and verify workflow registration and recovery. |
| Secret values | `hudson ops secrets apply` decrypts and writes Secret Manager and the Kubernetes Secret. |

---

Setup completes when the cloud substrate exists, not when all adjacent operator actions have run. Emphasize that DNS is
external to the cloud substrate, `ops ship` owns rendered Gateway and TLS manifests, DBOS needs its database roles and
workflow registration before the executor starts accepting work, and `ops secrets apply` is the one command that handles
decrypted values. This division keeps setup idempotent and keeps credential payloads out of `ops ship`.

## Operate Forgejo beside Navigator

### Deploy the forge

Forgejo hosts every Project repository, its pull requests, its CI, and its merges. It runs beside Navigator in each
installation, owns a separate `forgejo` database on the retained PostgreSQL server, and keeps repositories and other
files on its own retained volume. The release order prepares PostgreSQL, client logins, and migrations, then Forgejo's
database and server, before the Navigator workloads. When a deployment sets `NAVIGATOR_FORGEJO_ROOT_URL`, provisioning
creates a private `<firm-slug>/<code>` repository for each new Project, governed and seeded with the scaffold; without
it, the repository surface is skipped.

Configure the installation's HTTPS root URL, DNS and TLS, its own OIDC client and callback, the verified-email domain
allowlist, and PostgreSQL certificate trust. Keep Forgejo credentials in its encrypted service file:

```bash
hudson ops secrets apply --deployment "$DEPLOYMENT" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" \
  --service forgejo --dry-run
```

Set `DEPLOYMENT` to the selected row in `$NAVIGATOR_DEPLOYMENTS_DIR/deployments/`. The service selector renders
mounted-file Secrets; it does not deploy or restart Forgejo. Use
[`docs/forgejo-deployment.md`](/docs/forgejo-deployment) and [`docs/deployment-secrets.md`](/docs/deployment-secrets)
for the prerequisites and ordered application.

---

Review one synthetic deployment's dry-run without exposing decrypted values. Deploying the forge and changing a
Project's repository URL are separate operations.

### Make Forgejo the Project forge

`NAVIGATOR_FORGEJO_ROOT_URL` in the deployment's published record makes Forgejo the Project forge. No other switch
selects it. The value is the bare `https://<host>/` origin; its host becomes Forgejo's Ingress rule and certificate.
Store it with the other public coordinates:

```bash
hudson ops deployments set "$DEPLOYMENT" --project-id "$PROJECT" \
  NAVIGATOR_FORGEJO_ROOT_URL=https://forge.example.test/
```

With it set, Navigator provisions each new Project's repository on Forgejo, `navigator jj push` lands changes there, and
a signed pull request runs `.forgejo/workflows/gate.yml`. Forgejo signs the squash merge with the instance key, and
`.forgejo/workflows/cd.yml` runs `documents`, `seeds` and `notify` on the merge commit. Disposable, network-isolated
runner Jobs started by the runner controller run every job. The `NAVIGATOR_GITHUB_*` settings in the [Environment
Matrix](#deployed-runtime-repositories-content-inference-and-scheduled-work) are a fallback. They only read Projects
whose recorded repository is still on GitHub before cutover. They also drive engineering automation for Navigator's own
repository.

---

Show the coordinate in the published record, then show a synthetic Project page whose **Source repository** link names
the Forgejo host. Point out that no second switch exists to drift from it.

### Every Forgejo coordinate and secret key

A deployment reads the names below. The private deployment record holds their values per environment; this list holds
names and example placeholders only. Run each check from an enrolled tailnet device with the deployment's Kubernetes
context, unless it says otherwise. Each check proves its setting took effect.

- `NAVIGATOR_FORGEJO_ROOT_URL` (record coordinate): `curl -s https://<forge-host>/api/healthz` prints `"status":
  "pass"`.
- `NAVIGATOR_FORGEJO_OIDC_NAME` and `NAVIGATOR_FORGEJO_OIDC_DISCOVERY_URL` (record coordinates): `kubectl --context
  <context> -n navigator get configmap navigator-forgejo-oidc -o yaml` prints them as `name` and `discovery_url`.
- `NAVIGATOR_FORGEJO_OIDC_CLIENT_ID` and `NAVIGATOR_FORGEJO_OIDC_CLIENT_SECRET` (record coordinate and Forgejo service
  secret): `hudson ops secrets apply --deployment "$DEPLOYMENT" --project-id "$PROJECT" --service forgejo --dry-run`
  names `navigator-forgejo-oidc` under `Kubernetes Secret target(s):`.
- `NAVIGATOR_FORGEJO_ADMISSION_DOMAINS` (record coordinate): `kubectl --context <context> -n navigator logs
  navigator-forgejo-0 -c admission` prints `external registration open to <domains>`.
- `NAVIGATOR_FORGEJO_DATABASE_PASSWORD`, `NAVIGATOR_FORGEJO_SECRET_KEY`, `NAVIGATOR_FORGEJO_INTERNAL_TOKEN`,
  `NAVIGATOR_FORGEJO_OAUTH2_JWT_SECRET` and `NAVIGATOR_FORGEJO_POSTGRES_CA_CERT` (Forgejo service secrets): the same
  `--service forgejo --dry-run` names `navigator-forgejo-config`, `navigator-forgejo-postgres-ca` and
  `navigator-forgejo-database` under `Kubernetes Secret target(s):`.
- `NAVIGATOR_FORGEJO_SIGNING_NAME` and `NAVIGATOR_FORGEJO_SIGNING_EMAIL` (record coordinates): a synthetic squash merge
  on `main` shows the instance signature in the web UI.
- `NAVIGATOR_FORGEJO_SIGNING_PRIVATE_KEY` and `NAVIGATOR_FORGEJO_SIGNING_PUBLIC_KEY` (Forgejo service secrets): `kubectl
  --context <context> -n navigator get secret navigator-forgejo-signing` lists the Secret.
- `NAVIGATOR_FORGEJO_ACTIONS_ENABLED` (record coordinate): a synthetic repository shows its **Actions** tab.
- `NAVIGATOR_FORGEJO_ACTIONS_OIDC_ISSUER`, `NAVIGATOR_FORGEJO_ACTIONS_OIDC_AUDIENCE`,
  `NAVIGATOR_FORGEJO_ACTIONS_OIDC_WORKFLOW` and `NAVIGATOR_FORGEJO_ACTIONS_OIDC_CD_WORKFLOW` (record coordinates):
  `kubectl --context <context> -n navigator get configmap navigator-forgejo-actions-oidc -o yaml` prints them as
  `issuer`, `audience`, `workflow` and `cd_workflow`.
- `NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES` (record coordinate): `hudson site firm provision-forgejo <firm-slug> --host
  <host>` reports the Firm organization created or adopted.
- `NAVIGATOR_FORGEJO_OPERATOR_LOGIN` (record coordinate): `navigator forgejo login` in a synthetic checkout stores a
  credential for its Forgejo origin.
- `NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN` and `NAVIGATOR_FORGEJO_IDENTITY_DIR` (record coordinates): `hudson ops forgejo
  ssh-keys sync --dry-run` lists outstanding revocations and writes nothing.
- `NAVIGATOR_FORGEJO_PROJECT_TEAM_IDS` (record coordinate): after `navigator project setup <code>` for a synthetic
  Project, the Firm's team lists its repository.
- `NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES` (record coordinate): the next daily Forgejo backup check reports no
  unexpected repository for a listed name.
- `NAVIGATOR_FORGEJO_RULES_IDENTITIES` (record coordinate): after `navigator sync`, the synced Firm skills match the
  rules repository's `main`.
- `NAVIGATOR_FORGEJO_RUNNER_OWNER` and `NAVIGATOR_FORGEJO_RUNNER_AUDIENCE` (record coordinates): `kubectl --context
  <context> -n navigator get deployment navigator-forgejo-runner-controller` shows `1/1` ready.
- `NAVIGATOR_FORGEJO_RELEASE_PUBLISHER_AUDIENCE` (record coordinate): `curl -sI` on
  `<forge>/api/packages/navigator/generic/navigator/<version>/navigator-<version>-linux.tar.gz` answers HTTP 200.
- `NAVIGATOR_FORGEJO_ARMOR_POLICY`, `NAVIGATOR_FORGEJO_EGRESS_IPS` and `NAVIGATOR_NAT_IP_NAME` (record coordinates):
  from off the tailnet, `curl -s -o /dev/null -w '%{http_code}' https://<forge-host>/` prints `403`.
- `FORGEJO_WEBHOOK_HMAC_KEY` and `FORGEJO_WEBHOOK_SECRET` (web secrets): `hudson ops secrets apply --deployment
  "$DEPLOYMENT" --project-id "$PROJECT" --dry-run` lists the configured keys after `from Secret Manager:`.
- `NAVIGATOR_FORGEJO_ARCHIVES_BUCKET` (record coordinate): `hudson ops forgejo verify-backups --host <host> --firm
  <firm-uuid>` reports each Project's backup fresh and restore-tested.

The runner controller and queue observer have no static token. A Forgejo service file carrying
`NAVIGATOR_FORGEJO_RUNNER_CONTROLLER_TOKEN` or `NAVIGATOR_FORGEJO_QUEUE_OBSERVER_TOKEN` is refused.

---

Review one synthetic deployment's dry-run without exposing decrypted values. Walk the table row by row: each name has
one check that proves it took effect. Deploying the forge and changing a Project's repository URL are separate
operations.

### Reach Forgejo through the Firm tailnet

People reach Forgejo from devices enrolled in the Firm tailnet. Set `NAVIGATOR_FORGEJO_ARMOR_POLICY` to a backend Cloud
Armor policy with a default HTTP 403 and `NAVIGATOR_FORGEJO_EGRESS_IPS` to the exact allowed sources. The policy covers
the whole Forgejo host: web UI, API, Git over HTTPS, OIDC metadata, and packages.

Machines reach Forgejo by one of two paths. Either their traffic leaves through a reserved fixed egress address that the
policy allows, or they use the in-cluster Forgejo service. The machine callers are the runner Jobs, Navigator's web pods
(which fetch the Actions OIDC discovery and keys and hold the provisioner, operator Git credential and release publisher
identities), and the nightly backups. Auto-allocated egress addresses change, so reserve them: set
`NAVIGATOR_NAT_IP_NAME` to a reserved regional address so `hudson ops gcp setup` pins the cluster's Cloud NAT to it, and
list that address in `NAVIGATOR_FORGEJO_EGRESS_IPS`.

---

From an enrolled device, sign in, clone and push to a synthetic Project. From an off-tailnet connection, read the 403
for the web UI, the API and Git over HTTPS. Then prove the machine path with a real Actions run that checks out the
repository, downloads its pinned package and exchanges its OIDC token. To roll back, remove the policy coordinate and
reconcile the same release.

### Sign merges with the instance key pair

Forgejo signs initial commits, web edits and squash merges with the instance's SSH signing key. A deployment cannot
merge into a signed-commit `main` until that key exists. Store the signing identity as coordinates and the key pair as
service secrets, read from stdin:

```bash
hudson ops deployments set "$DEPLOYMENT" --project-id "$PROJECT" \
  NAVIGATOR_FORGEJO_SIGNING_NAME="$SIGNING_NAME" NAVIGATOR_FORGEJO_SIGNING_EMAIL="$SIGNING_EMAIL"
cat signing_key | hudson ops secrets set "$DEPLOYMENT" NAVIGATOR_FORGEJO_SIGNING_PRIVATE_KEY \
  --project-id "$PROJECT" --service forgejo
cat signing_key.pub | hudson ops secrets set "$DEPLOYMENT" NAVIGATOR_FORGEJO_SIGNING_PUBLIC_KEY \
  --project-id "$PROJECT" --service forgejo
hudson ops secrets apply --deployment "$DEPLOYMENT" --project-id "$PROJECT" --service forgejo
```

Both keys are required together. The apply projects the pair into `navigator-forgejo-signing`, mounted read-only;
private key bytes never enter `app.ini`.

---

Keep earlier keys recoverable when rotating the pair. Land a synthetic pull request and confirm the squash commit on
`main` shows the instance signature.

### Run Actions on disposable, isolated runners

Actions stays off until isolated execution is proved. The runner controller starts one disposable runner Job for every
queued job in a Firm's organization:

```bash
hudson ops forgejo runner-controller --url https://forge.example.test/ --owner example-firm \
  --runner-namespace navigator-forgejo-runners --egress-host forge.example.test \
  --egress-host www.example.test --once
```

Each Job is a repository-scoped ephemeral registration with its own service account and no API token, a read-only root
filesystem, no host or Docker socket, and `/32` egress on TCP 443 to the addresses its `--egress-host` names resolve to.
The standing controller is a Deployment in the application namespace; set `NAVIGATOR_FORGEJO_RUNNER_OWNER`,
`NAVIGATOR_FORGEJO_RUNNER_AUDIENCE` and `NAVIGATOR_FORGEJO_RELEASE_PUBLISHER_AUDIENCE` to enable it. Then set
`NAVIGATOR_FORGEJO_ACTIONS_ENABLED=true`.

---

Prove isolation with a probe job in a synthetic repository before enabling Actions: the Forgejo and Navigator hosts
connect, while the metadata server, the Kubernetes API, internal services, and every other internet host are denied.
Record the probe's run number and read its log with `hudson ops forgejo logs`.

### Trust Forgejo Actions OIDC

A Project repository's CI obtains a Navigator session only through the Forgejo Actions OIDC exchange at
`/auth/ci/forgejo/document-token` and `/auth/ci/forgejo/seed-token`. Navigator trusts it from the
`navigator-forgejo-actions-oidc` ConfigMap:

| Key | Setting | Value |
| --- | --- | --- |
| `issuer` | `NAVIGATOR_FORGEJO_ACTIONS_OIDC_ISSUER` | the Forgejo origin plus `/api/actions` |
| `audience` | `NAVIGATOR_FORGEJO_ACTIONS_OIDC_AUDIENCE` | the canonical Navigator URL, no trailing slash |
| `workflow` | `NAVIGATOR_FORGEJO_ACTIONS_OIDC_WORKFLOW` | `.forgejo/workflows/gate.yml` |
| `cd_workflow` | `NAVIGATOR_FORGEJO_ACTIONS_OIDC_CD_WORKFLOW` | `.forgejo/workflows/cd.yml` |

Roll out `navigator-web` after changing it; trust is read once at startup. Navigator fetches discovery from
`<issuer>/.well-known/openid-configuration` and accepts a same-origin JWKS only.

---

A pull request's gate gets a read-only document session and a dry-run seed session. Only `cd.yml` on `main` gets a
writing seed session, attributed to the Project's lawyer DRI. Show a refused exchange for the gate on `main`.

### Protect main on every Project repository

Read the required context from a real gate run, then reconcile each repository's `main`:

```bash
hudson ops forgejo setup example-firm/sample-litigation \
  --url https://forge.example.test/ --check-context 'gate / gate (pull_request)' --dry-run
```

Remove `--dry-run` to apply. The reconciler requires the check, signed commits and pull requests, applies protection to
repository administrators, and sets squash-only merging. A second run reports that the controls already match.
`hudson ops forgejo schedule-open` schedules the governed merge for open pull requests that pass.

---

Use a synthetic repository to attempt a denied direct push and inspect a required-check failure. Keep site
administration out of operator and bot identities: an instance administrator's forced merge skips branch protection.

### Cut each Project over

A Project's repository is the URL it records. At cutover, confirm the Forgejo repository is private, in the Firm's
organization, named for the code, and carries the same `main`. Then record it:

```bash
navigator project set sample-litigation --repository-url https://forge.example.test/example-firm/sample-litigation
```

The command writes the URL and reads it back. Set each checkout's `origin` fetch and push URLs to the same exact string,
and land one change with `navigator jj push` so the gate, merge and `cd` run are proved on Forgejo. Then archive the
Project's GitHub copy so it can no longer move.

---

Walk one synthetic Project through the cutover. Show the Project page's **Source repository** link change to the Forgejo
address, then archive the old copy. Repositories, refs and history stay on Forgejo.

### Where Project jobs run

Follow one Project change through the runners. The private deployment record names, per environment, the cluster and its
Kubernetes context, the runner namespace, the controller's scope, its runner limit and egress allow-list, its workload
identity, and the pinned runner image digest. Read them from there; the commands below use placeholders. To set the
controller up, see [Run Actions on disposable, isolated runners](#run-actions-on-disposable-isolated-runners).

1. **`navigator jj push` opens the pull request.** From the Project checkout, `navigator jj push` prints the review
   request's URL and head commit, then follows the gate.
2. **The job queues on Forgejo.** The repository's **Actions** tab lists the `gate` run for the pull request as waiting
   until a runner takes it. The run's page shows its number.
3. **The controller starts a `runner-once` Job.** Within one 20-second tick the controller's log records the queued run
   and a launch:

   ```bash
   kubectl --context <context> -n <application-namespace> logs deployment/navigator-forgejo-runner-controller
   ```

   Expect a `forgejo.job.queued` line naming `<owner>/<repository>` and the run number, then a `forgejo.controller.tick`
   line whose `launched` count is 1. The new Job appears in the runner namespace:

   ```bash
   kubectl --context <context> -n <runner-namespace> get jobs
   ```

   Expect one `forgejo-job-<id>` Job, running.
4. **The runner runs the gate and exits, and Forgejo removes its registration.** The controller logs
   `forgejo.runner.finished` for the Job and `forgejo.job.finished` with the run's outcome. The Job completes, and its
   five-minute TTL then removes it from `kubectl get jobs`. The repository's runner settings on Forgejo no longer list
   the `forgejo-job-<id>` registration. Read the gate's log, here for the synthetic Project's run 12:

   ```bash
   hudson ops forgejo logs example-firm/sample-litigation --run 12 --url https://forge.example.test/ \
     --context <context>
   ```

   The runner's success does not mean the gate passed. Read that result from the run itself.
5. **`cd` runs on the merge commit through the same steps.** After Forgejo's signed squash merge, a `cd` run for the
   merge commit queues and passes through steps 2 to 4 as one job with `documents`, `seeds` and notify steps.
   `navigator jj push` returns when that run concludes.

When a push waits on the gate and no runner picks it up, check in this order:

1. `kubectl --context <context> -n <application-namespace> get deployment navigator-forgejo-runner-controller` shows the
   controller `READY 1/1`. A missing controller means the record lacks `NAVIGATOR_FORGEJO_RUNNER_OWNER` or
   `NAVIGATOR_FORGEJO_RUNNER_AUDIENCE`.
2. The controller's log shows a `forgejo.controller.tick` line with outcome `ok` every 20 seconds. A tick with outcome
   `error` names the failure, such as an expired workload credential or an unavailable queue endpoint.
3. The controller's `--owner` is the repository's organization. A repository outside that scope is never served.
4. `forgejo.release.mirror_failed` defers launches for that repository until the release the run's `navigator.yaml`
   pins is in the package registry.
5. `forgejo.runner.launch_failed` names the Job and the error. A runner namespace without its isolation labels, or an
   egress host that resolves to a private address, is refused at launch.
6. `kubectl --context <context> -n <runner-namespace> get jobs` shows no more Jobs than the record's runner limit
   (`--max-runners`, default 4). A full set of running Jobs queues the next job until one finishes.

---

Push a synthetic change and keep three panes open: the repository's **Actions** tab, `kubectl get jobs -w` in the runner
namespace, and the controller's log. Watch the gate's Job appear, finish and leave, then the `cd` Job do the same on the
merge commit.

### Scope a Firm's Forgejo token

In Forgejo **Settings → Applications → New access token**, choose **Specific repositories** and select the Firm's
verified private Project repositories. Grant **repository → Read and write**. Leave the other permissions at **No
access**. Keep the inventory of selected repositories in the Firm's operator record.

In Navigator **Owner → Firms**, select the owning Firm. Under **Integration secrets**, select **Forgejo access token**,
enter the one-time value and save. Confirm the active credential metadata. Keep the token out of shell arguments,
repository URLs, screenshots, workshop examples and agent prompts.

Use the Project status command to check a repository. A verified result identifies the expected destination. When
rotating, verify the replacement and revoke the previous token in Forgejo. Removing a Navigator secret alone leaves the
provider token valid.

---

Use a dedicated service identity for unattended work. Exercise the denied path against a private synthetic repository
outside the allowlist. A failed Project lookup is a reason to inspect its binding and scope before changing any
permissions.

### Separate people, Git transport, and machine access

| Access | Contract |
| --- | --- |
| People | Enrolled tailnet device, verified allowed-domain OIDC sign-in, explicit repository grants |
| Git transport | HTTPS through the Git OAuth helper or `navigator forgejo login`; SSH disabled |
| Workflow identity | Forgejo Actions OIDC, exchanged at `/auth/ci/forgejo/...` |
| Runners | Disposable repository-scoped Jobs with `/32` egress |
| Repository automation | Workload identities scoped to their repositories and operations |
| Policy administration | Separate from the credentials available to pull request jobs |

Forgejo's reserved bootstrap administrator holds the first administrator seat; its random password is discarded and
password sign-in is disabled. Operators use Forgejo's administrator CLI rather than sharing that password.

---

A service identity's repository scope and its credential lifetime are separate controls. Test both. Keep private signing
keys and decrypted service configuration out of repositories, slides and logs.

### Move an existing Firm namespace

Record the Firm UUID and slug, the Forgejo origin and numeric organization ID, and the destination's availability.
Inventory all repositories by provider ID and main revision, including archived repositories. Count active jobs, capture
checkout fetch and push URLs, and check runners, webhooks, workflow references and OIDC trust conditions. Keep the
inventory in the private operator record. Arrange a maintenance window and drain work before changing names.

---

Preview the [coordinated organization move](../../../../docs/forgejo-deployment.md). Supply `--forgejo-from` when the
current organization and Firm slug differ. Use a separate operator identity for the move and retain the
repository-scoped token for daily maintenance. Reuse the same coordinates to resume an interrupted move. Verify the Firm
and organization IDs, private visibility, archived state, refs, Project URLs and integration access. Update each
affected checkout remote, verify its fetch and push destinations, and test a synthetic signed review and deployment
before reopening writes.

### Restore the repository before cutting over

PostgreSQL physical backups cover its databases. They do not contain Forgejo's separate Git, LFS and attachment files. A
complete recovery also needs consistent database and file snapshots, encrypted recovery configuration, and a tested
restore procedure. Retained volumes alone are not backups.

For Git history, prepare a stable local mirror and verify a portable bundle:

```bash
git clone --mirror https://forge.example.test/example-firm/sample-litigation.git /path/to/mirror.git
hudson ops forgejo bundle /path/to/mirror.git /path/to/repository.bundle
```

The command restores into a scratch mirror and checks object integrity, ref hashes and the default branch before
publishing a new file without overwrite. It covers refs present in that mirror, including explicitly fetched PR refs. It
excludes forge metadata, LFS and document objects. It does not schedule or upload archives.

---

Upload a verified generation to the installation's private archive store, download it, and restore from the downloaded
copy. Check its checksum, refs and default branch before marking the generation complete. Prove retention protection,
separate archive writer and reader identities, scheduled coverage, and recovery of the full forge as separate checks.
Only then cut the Project over and prove its gate, merge, `cd` run and notice.

## Keep Project repositories current

### Refresh the workspace

From the workspace root, use the hostname you signed into:

```bash
NAVIGATOR_HOST=www.your-domain.example
cd "$(navigator project root --host "$NAVIGATOR_HOST")"
navigator sync --host "$NAVIGATOR_HOST" --dry-run --verbose
navigator sync --host "$NAVIGATOR_HOST" --verbose
```

Sync clones missing checkouts, fetches verified remotes, and advances clean checkouts still based on the previous
`main`. Local work is preserved.

---

Set `NAVIGATOR_HOST` to your deployment hostname and run once per host. The dry run reports checkout and skill drift
without contacting a forge. The signed-in lawyer's participation determines which open and pitch Projects are synced.
Use `--dir` to select a different workspace. Check a checkout's lag with `navigator project status <code>`.

`navigator project watch --host "$NAVIGATOR_HOST" --checkouts-only` keeps local checkouts current without downloading
documents. See the [workspace sync guide](/docs/project-repositories#local-checkouts).

### Update the Navigator release pinned by Projects

1. Choose an exact published tag and check the installed CLI with `navigator --version`.
2. Use the `navigator-version-bump` skill from the workspace root to prepare one release PR per Project.
3. Update `navigator.yaml` and any workflow or dependency pins. Run `navigator project repository sync-skills` and the
   Project gate before review.

---

Navigator's `main` and `origin/main` describe product source. The installed CLI gets its bundled skills from its build,
and each Project pins a published release in its own `navigator.yaml`.

Run `navigator sync` after the release PRs merge to bring the merged changes into local checkouts.

### Refresh Agent Skills

- **Global Skill.** Install the release that ships the change, then run `navigator sync`.
- **Firm Skill.** Merge the change into the Firm's bound private Forgejo rules repository, then run `navigator sync`.
- **Project Agent Skill.** Merge the change into the matter's repository, then refresh its checkout.

---

Sync installs the selected Global Skills at the workspace root and links each Firm's supplemental skills into its own
Project checkouts. Per-repository `sync-skills` refreshes the tracked Navigator-supplied skills and `AGENTS.md`.

The versioned Project Skill catalog is managed through `navigator project skill`.

## Iceberg archives

### Configure the source and the independent destination

Keep one private archive configuration per environment. Use the reviewed Navigator and Forgejo coverage inventory and a
sealed-generation prefix in object storage. Destination projects must differ from the original PostgreSQL source
project; the working-store bucket must differ from each destination bucket. Set the source project number and the writer
and verifier service account emails from private operator configuration.

```bash
hudson ops archives config --object-store source-store.json \
  --source-project-number "$SOURCE_PROJECT_NUMBER" --destinations destinations.json \
  --coverage coverage.json --out archive-config.json
hudson ops archives provisioning-plan --config archive-config.json \
  --writer "serviceAccount:$ARCHIVE_WRITER_EMAIL" \
  --verifier "serviceAccount:$ARCHIVE_VERIFIER_EMAIL" --out proposed-policy.json
```

The plan applies nothing. Give the writer only `roles/storage.objectCreator` on its destination. Keep the verifier's
read/control-plane identity separate, and prove denied reads, object listing, deletion, updates and cross-environment
writes. Review inherited IAM and the live Workload Identity mapping.

---

Use private operator configuration for actual project numbers, buckets, identities and receipts. A role binding alone
does not establish effective permission. The [archive runbook](/docs/write-only-iceberg) owns destination JSON,
source-reader requirements and the GCS-backed recovery contract. Cloud deployment needs no PVC or Filestore.

### Seal the source and test the write-only copies

Use GKE metadata for the deployed source reader; no source key or projected-token Secret is required. The source
principal needs prefix read/create permission, while the offsite writer remains create-only. The deployed Archives **Run
now** control starts the registered DBOS workflow; a queued notice is admission only. Operator CLI capture uses an
explicit-file source configuration and separate writer ADC. Source verification uses a reader configuration with the
same source and receipt bindings. Object storage retains the sealed generation:

```bash
GOOGLE_APPLICATION_CREDENTIALS="$WRITER_ADC" hudson ops archives capture \
  --config operator-capture-config.json --capture-id "$CAPTURE_ID" --out capture-report.json
hudson ops archives verify-sealed --config source-reader-config.json \
  --receipt capture-report.json --out local-verification.json
```

Use a new private report directory for each run; outputs are not overwritten. Exercise restart and `--reuse-sealed` with
the original report. Explicit delivery attempts 1 through 3 reuse the frozen Parquet and create independent destination
metadata. A lost upload acknowledgement stays unconfirmed. Do not re-extract under an old receipt. Source verification
checks hashes and Iceberg scans; offsite acknowledgement proves transport. Keep local backups as a separate CLI mode.

---

Keep test buckets unlocked. The cloud verifier requires locked retention, so an unlocked destination does not pass cloud
acceptance. Keep PostgreSQL base backups, WAL and file backups active during these tests.

### Approve the lock and prove recovery

After staging capture and restart tests pass, review the provisioning plan and approve the exact bucket, project and
retention duration. The current minimum is 25 years. The operator applies and reads back the policy, then performs the
separate irreversible lock described in the [runbook](/docs/write-only-iceberg). The writer and DBOS schedule never lock
buckets.

With the separate verifier ADC, read the uploaded copy and query its Iceberg tables:

```bash
GOOGLE_APPLICATION_CREDENTIALS="$VERIFIER_ADC" hudson ops archives verify-cloud \
  --config archive-config.json --destination 0 --report capture-report.json \
  --out offsite-verification.json
```

---

Preserve the independent verification results and rehearse an isolated restore before production acceptance. Structured
rows do not copy Git/LFS, attachments or document bytes; retain their backups and recovery keys. A successful Iceberg
scan alone does not prove PostgreSQL point-in-time recovery or DBOS/provider-effect replay. Complete the same acceptance
with production's own configuration before retiring another recovery path.

### Planned: an in-cluster working store

Planned, not shipped. Today the working store is a GCS bucket, and SeaweedFS runs only in the local KIND tier. In the
planned flow, the DBOS Archives schedule writes each sealed generation to SeaweedFS inside the cluster over the S3 API.
A backup step then copies it to any S3-compatible object storage: GCS, AWS S3, Cloudflare R2, or MinIO.

```mermaid
sequenceDiagram
  participant DBOS as DBOS Archives schedule (web)
  participant PG as PostgreSQL
  participant SW as SeaweedFS (in cluster)
  participant OBJ as Object storage (GCS, S3, R2, MinIO)
  DBOS->>PG: Read Navigator and Forgejo coverage
  DBOS->>SW: Write sealed Parquet and Iceberg metadata (S3 API)
  SW-->>DBOS: Acknowledge the sealed generation
  DBOS->>OBJ: Back up the sealed generation (create-only writer)
  OBJ-->>DBOS: Acknowledge transport
  DBOS->>OBJ: Verify the uploaded copy (separate verifier)
```

---

Only the working store moves into the cluster. The offsite copy keeps the same rules: a create-only writer, a separate
verifier, and locked retention. The cloud changes only the endpoint, bucket, and credentials, so the installation stops
depending on one provider's storage API.

## Environment Matrix

### Three operating modes, two deployment profiles

| Operating mode | Selector | Runtime and data posture |
| --- | --- | --- |
| **Test** | `dev` + `NAVIGATOR_CI_HARNESS=1` | Schemas/KIND; sample matters; canonical seed + test fixtures |
| **Dev** | `dev`; harness normally unset | KIND/cloud namespace; sandbox vendors; canonical seed + sample matters |
| **Production** | `production`, empty, or unset | Hosted services; production vendors; canonical seed + live data |

---

Navigator uses three operating modes and two parsed deployment profiles. “Dev” is the local KIND lane, including its
disposable `hudson dev staging` integration surface; the wire value is `dev`. All persistent hosted rows use
`production`, even when a config, namespace, or hostname ends in `-staging`. “Test” is the `dev` profile with
`NAVIGATOR_CI_HARNESS=1`, not a third parsed value. Exact means exact: `staging`, `test`, `Dev`, `Production`, or any
value with surrounding whitespace is an error. Production is selected by exact `production`, empty, or unset, so an
absent selector is production-safe.

The staging identity remains a deployment release ring in the operator's private config, Kubernetes namespaces, data
planes, and public hosts. It never becomes a weaker runtime profile. Set both `NAVIGATOR_ENVIRONMENT` and
`NAVIGATOR_CREDENTIAL_ENVIRONMENT` to `production` in the selected row's private `config.toml`; the runtime also fences
provider endpoints, so the proving ring keeps production boot checks while its isolated data plane holds sample matters.

Every boot applies the canonical reference seed and the selected Brand's baseline. Only a `dev` profile inserts the
compiled sample-matter fixture. Tests may add records inside their isolated schemas.

### The deployment that says its matters are sample

`NAVIGATOR_SIMULATED_MATTERS` is the second selector, and it answers a different question from the first. The profile
above decides which runtime wiring a boot gets; this decides whether the matters in front of a visitor are invented.

Left unset or empty, the simulated-matters announcement follows the profile. Exactly `true` or `false` overrides that
announcement; other values are rejected. This setting does not insert, replace, or remove matter records. The boot
profile alone controls sample-fixture insertion.

The override that matters is `true` under a `production` profile. A hosted demonstration row may use a `production`
runtime profile, so it must explicitly enable simulated matters in its own
`$NAVIGATOR_DEPLOYMENTS_DIR/deployments/${ROW}/config.toml`:

```toml
NAVIGATOR_SIMULATED_MATTERS = "true"
```

The value enables the site-wide sample-matters announcement. It does not populate `sample-litigation`,
`sample-transactional`, or `sample-estate` on a production-profile boot. Verify the demonstration portfolio separately
before sharing a hosted row; a banner is not proof that its data is synthetic.

It is a **coordinate, not a credential**, so it lives in `config.toml` beside the buckets and hostnames rather than in
that deployment's `secrets.enc.yaml`. Adding it needs no SOPS re-encryption on either row.

Other hosted rows may state `"false"` explicitly for documentation. The code already reads a missing value as `false`
under a `production` profile, and `ops ship` renders `false` into the web env when a deployment's config omits the key,
so the substitution is deliberately optional: a config that never mentions it still renders and still ships. A key that
could halt a production rollout by being deleted would be a worse failure than the one it guards against.

---

Two selectors, two questions. Ask the room which one decides whether a visitor sees invented clients — the answer is not
the one whose name contains "environment". Then point out that staging's runtime profile is `production` , and let the
operator identify the release ring by checking `NAVIGATOR_STAGING` in the selected deployment row. That is why there is
a second selector at all rather than a third value on the first one.

The banner is the part worth dwelling on. It distinguishes a demo environment from one that may hold real files.

### Deployment and release switches

| Switch | What the operator controls |
| --- | --- |
| `NAVIGATOR_ENVIRONMENT` | Runtime profile. Exact `dev` or `production`. Empty or unset selects production. |
| `NAVIGATOR_CREDENTIAL_ENVIRONMENT` | Credential profile. Persistent hosted rows use `production`. |
| `NAVIGATOR_STAGING` | Exact `true` marks staging and blocks social writes. Unset or `false` leaves it off. |
| `NAVIGATOR_SIMULATED_MATTERS` | Exact `true` announces simulated matters; it does not insert fixture rows. |
| `NAVIGATOR_CI_HARNESS` | `1` selects the dev test harness. Production rejects it. |
| `NAVIGATOR_DEV_RELOAD` | `1` serves the reload script under exact `dev`. |
| `NAVIGATOR_FORGEJO_ACTIONS_ENABLED` | `true` opts the deployment into managed Forgejo Actions. |

The Neon Law homepage search preview requires explicit `NAVIGATOR_ENVIRONMENT=production` and `NAVIGATOR_STAGING=true` .
The preview exercises sign-in and question restoration. Identity verification and search execution need the provider
integration. The same binary can serve the regular homepage on other rows.

---

Before shipping, read the selected row's config and inspect the rendered environment for the web and worker services.
Check the staging hostname with a synthetic account, then confirm the regular homepage on the other row. Keep sample
data, credentials, and release automation separate when reasoning about a deployment.

### Optional DBOS workflows

The web application hosts DBOS and its authenticated ingress. These switches enable optional capabilities.

| Switch | What the operator controls |
| --- | --- |
| `NAVIGATOR_DBOS_DEADLINE_MIRROR_ENABLED` | Registers the DBOS deadline mirror in web. |
| `NAVIGATOR_DBOS_FORGEJO_BACKUP_ENABLED` | Enables daily Forgejo Git backups and hourly coverage checks in staging. |
| `NAVIGATOR_DBOS_FORGEJO_MEMBERSHIP_ENABLED` | Nightly, syncs each Firm's Forgejo owners and Project teams. |
| `NAVIGATOR_DBOS_ICEBERG_ARCHIVE_ENABLED` | Registers Iceberg captures and Slack notices. |
| `NAVIGATOR_DBOS_PROJECT_RECOVERY_ENABLED` | Registers project recovery in web. |
| `NAVIGATOR_DBOS_PURCHASE_ACTIVATION_ENABLED` | Registers purchase activation in web. |
| `NAVIGATOR_DBOS_RELATIONSHIP_GRAPH_ENABLED` | On by default. `false` stops deriving the lawyer and Firm graphs. |
| `NAVIGATOR_DBOS_RETENTION_PURGE_ENABLED` | Registers the retention purge in web. Requires Firm authority config. |
| `NAVIGATOR_DBOS_SENT_EMAIL_EXPORT_ENABLED` | Registers the sent email export in web. |
| `NAVIGATOR_DBOS_SOURCE_IMPORT_ENABLED` | Registers source import in web. |
| `NAVIGATOR_DBOS_WORKSPACE_CREDIT_RECONCILIATION_ENABLED` | Registers the monthly Workspace Credit reconciliation. |

Project Calendar membership runs for Firms with a Google Workspace calendar owner in Firm Settings. See the [DBOS
runbook](../../../../docs/dbos-durability.md) for schedule ownership and recovery.

---

Verify each enabled capability's credentials and schedule before rollout. For example, Sent Email Export needs a
writable export bucket, and Project Calendar membership needs a configured calendar owner.

### Capability and storage switches

| Switch | What the operator controls |
| --- | --- |
| `OIDC_DISABLED` | `true` or `1` bypasses bearer verification. Deployment validation rejects both values. |
| `NAVIGATOR_SUMMARY_ENABLED` | Enables durable email summaries. |
| `NAVIGATOR_TRIAGE_ENABLED` | Enables configured inbound triage providers. Unset leaves rules-only triage. |
| `NAVIGATOR_GITHUB_AUTOMATION_HOME` | GitHub automation for Navigator's own repository; not a Project forge. |

Plausible follows the explicit production profile and the real-matter setting. Each supported Brand has its own compiled
analytics site. Provider capabilities can also depend on the presence of credentials and endpoint coordinates. The
runtime tables below identify those inputs.

---

When a capability stays off, check the switch, the process that consumes it, and its prerequisites in that order.
Inspect startup and schedule metadata. Keep secret values out of rendered examples and logs.

### Configuration precedence: the first source wins

| Priority | Source | Who owns it | Typical contents |
| --- | --- | --- | --- |
| 1 | **process environment** | shell, Kubernetes, CI | Explicit one-run or deployed values |
| 2 | **`.env`** | developer/operator; gitignored | Optional sandbox credentials and local overrides |
| 3 | **`.devx/env`** | generated by the dev CLI | Local endpoints, ports, harness, session key |
| 4 | code defaults | each typed config loader | Ports, content directories, optional feature fallbacks |

---

Both `web` and `workflows-service` load `.env` before `.devx/env`, and dotenv never overwrites an existing process
value. That makes the precedence `process environment` → `.env` → `.devx/env` → defaults. It is useful for deliberate
sandbox overrides, but it is also why copying `.env.example` wholesale is not the local setup: a blank
`NAVIGATOR_ENVIRONMENT=` in `.env` wins over the generated `dev` value and selects production checks. Start local
development with no `.env`; add only the sandbox values you actually intend to override.

### Local dev controls: inputs read by `hudson dev`

| Concern | Environment variables | Defaults / effect |
| --- | --- | --- |
| Topology | `NAVIGATOR_KIND_CLUSTER`, `NAVIGATOR_K8S_NAMESPACE` | `navigator`, `navigator` |
| Dependency overlay | `NAVIGATOR_KIND_DEPS_OVERLAY` | deps-only KIND |
| Full KIND overlay | `NAVIGATOR_KIND_OVERLAY` | full KIND |
| GKE overlay | `NAVIGATOR_GKE_OVERLAY` | example GKE manifests |
| Identity port | `NAVIGATOR_KIND_RAUTHY_PORT` | `30080` |
| Storage port | `NAVIGATOR_KIND_SEAWEEDFS_S3_PORT` | `30900` |
| Web port | `NAVIGATOR_KIND_WEB_PORT` | `3001` |
| PostgreSQL host port | `NAVIGATOR_KIND_POSTGRES_PORT` | `15432` |
| `delete-your-data` web port | `NAVIGATOR_LOCAL_DELETE_YOUR_DATA_PORT` | `3011`; bound alongside `PORT` |
| Observability | `NAVIGATOR_KIND_OPENOBSERVE_PORT`, `NAVIGATOR_KIND_OPENOBSERVE_OTLP_PORT` | `5080`, `5081` |
| Documents key | `NAVIGATOR_SEAWEEDFS_ACCESS_KEY` | runtime-generated lane key |
| Documents secret | `NAVIGATOR_SEAWEEDFS_SECRET_KEY` | runtime-generated lane key |
| Assets key | `NAVIGATOR_SEAWEEDFS_ASSETS_ACCESS_KEY` | runtime-generated lane key |
| Assets secret | `NAVIGATOR_SEAWEEDFS_ASSETS_SECRET_KEY` | runtime-generated lane key |
| Applications key | `NAVIGATOR_SEAWEEDFS_APPLICATIONS_ACCESS_KEY` | runtime-generated lane key |
| Applications secret | `NAVIGATOR_SEAWEEDFS_APPLICATIONS_SECRET_KEY` | runtime-generated lane key |
| LFS key | `NAVIGATOR_SEAWEEDFS_LFS_ACCESS_KEY` | runtime-generated lane key |
| LFS secret | `NAVIGATOR_SEAWEEDFS_LFS_SECRET_KEY` | runtime-generated lane key |
| Exports key | `NAVIGATOR_SEAWEEDFS_EXPORTS_ACCESS_KEY` | runtime-generated lane key |
| Exports secret | `NAVIGATOR_SEAWEEDFS_EXPORTS_SECRET_KEY` | runtime-generated lane key |
| Archives key | `NAVIGATOR_SEAWEEDFS_ARCHIVES_ACCESS_KEY` | runtime-generated lane key |
| Archives secret | `NAVIGATOR_SEAWEEDFS_ARCHIVES_SECRET_KEY` | runtime-generated lane key |
| Telemetry key | `NAVIGATOR_SEAWEEDFS_TELEMETRY_ACCESS_KEY` | runtime-generated lane key |
| Telemetry secret | `NAVIGATOR_SEAWEEDFS_TELEMETRY_SECRET_KEY` | runtime-generated lane key |
| Archived Projects key | `NAVIGATOR_SEAWEEDFS_ARCHIVED_PROJECTS_ACCESS_KEY` | runtime-generated lane key |
| Archived Projects secret | `NAVIGATOR_SEAWEEDFS_ARCHIVED_PROJECTS_SECRET_KEY` | runtime-generated lane key |
| Published demo image | `NAVIGATOR_IMAGE_TAG` | latest dated `YY.M.D` tag when `dev deploy` pulls images |

---

The port and image variables configure the CLI that creates or reconnects the local KIND fixture. They are optional;
unset, empty, or invalid local ports use the defaults shown. The `NAVIGATOR_SEAWEEDFS_*` values are internal handoffs:
the CLI reads generated bucket-scoped credentials and writes them into `.devx/env`. They are not user-supplied
overrides. Keep generated credentials out of source control.

### Local runtime: application and workflow connections

| Concern | Generated environment variables |
| --- | --- |
| Profile and listener | `PORT`, `NAVIGATOR_ENVIRONMENT`, `NAVIGATOR_CI_HARNESS` |
| Repository writer | `NAVIGATOR_GIT_REPO_ROOT` |
| PostgreSQL connection | `NAVIGATOR_POSTGRES_HOST`, `NAVIGATOR_POSTGRES_PORT`, `NAVIGATOR_POSTGRES_DATABASE` |
| PostgreSQL login | `NAVIGATOR_POSTGRES_USER`, `NAVIGATOR_POSTGRES_PASSWORD` |
| PostgreSQL TLS | `NAVIGATOR_POSTGRES_SSLMODE`, `NAVIGATOR_POSTGRES_ROOT_CERT` |
| DBOS connection | `NAVIGATOR_DBOS_HOST`, `NAVIGATOR_DBOS_PORT`, `NAVIGATOR_DBOS_DATABASE` |
| DBOS login | `NAVIGATOR_DBOS_USER`, `NAVIGATOR_DBOS_PASSWORD` |
| DBOS TLS | `NAVIGATOR_DBOS_SSLMODE`, `NAVIGATOR_DBOS_ROOT_CERT` |
| DBOS identity | `NAVIGATOR_DBOS_EXECUTOR_ID` |
| Storage driver | `NAVIGATOR_STORAGE_BACKEND`, `NAVIGATOR_STORAGE_ENDPOINT` |
| Storage buckets | `NAVIGATOR_STORAGE_BUCKET`, `NAVIGATOR_ASSETS_BUCKET`, `NAVIGATOR_LFS_BUCKET` |
| Applications bucket | `NAVIGATOR_APPLICATIONS_BUCKET` |
| Iceberg-archive bucket | `NAVIGATOR_ARCHIVES_BUCKET` |
| Cloud-only archive buckets (`ops gcp setup`, not locally generated) | `NAVIGATOR_TELEMETRY_BUCKET` |
| Storage region | `NAVIGATOR_STORAGE_REGION` |
| Documents credentials | `NAVIGATOR_STORAGE_ACCESS_KEY`, `NAVIGATOR_STORAGE_SECRET_KEY` |
| Assets credentials | `NAVIGATOR_ASSETS_ACCESS_KEY`, `NAVIGATOR_ASSETS_SECRET_KEY` |
| Applications credentials | `NAVIGATOR_APPLICATIONS_ACCESS_KEY`, `NAVIGATOR_APPLICATIONS_SECRET_KEY` |
| LFS credentials | `NAVIGATOR_LFS_ACCESS_KEY`, `NAVIGATOR_LFS_SECRET_KEY` |
| Iceberg-archive credentials | `NAVIGATOR_ARCHIVES_ACCESS_KEY`, `NAVIGATOR_ARCHIVES_SECRET_KEY` |
| Browser OIDC | `OAUTH_ISSUER_URL`, `OAUTH_CLIENT_ID`, `OAUTH_CLIENT_SECRET`, `OAUTH_REDIRECT_URI`, `SESSION_SECRET` |
| Sign in with Microsoft | `OAUTH_MICROSOFT_CLIENT_ID`, `OAUTH_MICROSOFT_CLIENT_SECRET` |
| Microsoft tenant gate | `OAUTH_MICROSOFT_ALLOWED_TENANTS`, `OAUTH_MICROSOFT_ISSUER_URL` |
| Sign in with Apple | `OAUTH_APPLE_CLIENT_ID`, `OAUTH_APPLE_TEAM_ID`, `OAUTH_APPLE_KEY_ID`, `OAUTH_APPLE_PRIVATE_KEY` |
| Lead form hCaptcha | `HCAPTCHA_SITEKEY`, `HCAPTCHA_SECRET` |
| Attachment scanner | `NAVIGATOR_CLAMD_ADDR` |
| Harness-only integration placeholders | `SENDGRID_API_KEY`, `SENDGRID_INBOUND_SECRET` |
| Harness sink URL | `SENDGRID_BASE_URL`, `NAVIGATOR_SENDGRID_HARNESS_SECRET` |
| Telemetry endpoint and UI | `OTEL_EXPORTER_OTLP_ENDPOINT`, `NAVIGATOR_OPENOBSERVE_URL` |
| Telemetry credentials | `NAVIGATOR_OPENOBSERVE_USERNAME`, `NAVIGATOR_OPENOBSERVE_PASSWORD` |
| Telemetry routing | `NAVIGATOR_OPENOBSERVE_ORGANIZATION`, `NAVIGATOR_OPENOBSERVE_STREAM` |

---

Use the task-owned environment for local connections. Keep generated descriptors separate from the operator secret
store, and verify their selected topology before starting the application. In the default loop the host `web` and
in-cluster worker share the `navigator` database. A worktree environment uses isolated database and listener
coordinates; verify the application and DBOS connections before starting workflows; `hudson dev worktree-env status`
reports a mismatch.

### PostgreSQL with AGE and DBOS

| Responsibility | PostgreSQL boundary |
| --- | --- |
| Application records | Application schema and scoped accessors |
| Graph | AGE within PostgreSQL |
| Durable workflow checkpoints | SDK-managed `dbos` schema |
| Application login | No write access to the DBOS schema |
| DBOS login | Owns DBOS state; no access to application tables |
| Migrations | Explicit operator step before application traffic |

---

Apply the versioned application migrations with the selected release's migration binary. Let the DBOS SDK manage its own
schema. Operators may inspect workflow state but must not repair SDK rows by hand. Use the PostgreSQL fixture in
`docs/test-database.md`, and verify AGE extension availability before graph-dependent routes are enabled.

### Application authorization above PostgreSQL

- `persons.role` supplies the application role.
- Project participation supplies matter scope.
- Embedded Rego evaluates admission and protected operations.
- Database credentials identify services, not end users.

---

A successful database connection does not grant a person access to every matter. The application checks identity, role,
and participation before reading or changing a record. Keep application, migration, backup and DBOS roles separate. Do
not hand database credentials to a browser, an agent tool, or an untrusted workflow runner. Preserve firm-wide conflict
checks through their authorized accessor without widening the caller's ordinary matter access.

### Deployed runtime: core web and worker wiring

| Concern | Environment variables |
| --- | --- |
| Profile fence | `NAVIGATOR_ENVIRONMENT`, `NAVIGATOR_CI_HARNESS`, `NAVIGATOR_CREDENTIAL_ENVIRONMENT` |
| Sample matters | `NAVIGATOR_SIMULATED_MATTERS` |
| PostgreSQL | `NAVIGATOR_POSTGRES_HOST`, `NAVIGATOR_POSTGRES_PORT`, `NAVIGATOR_POSTGRES_DATABASE` |
| Application login | `NAVIGATOR_POSTGRES_USER`, `NAVIGATOR_POSTGRES_PASSWORD` |
| Application TLS | `NAVIGATOR_POSTGRES_SSLMODE`, `NAVIGATOR_POSTGRES_ROOT_CERT` |
| DBOS connection | `NAVIGATOR_DBOS_HOST`, `NAVIGATOR_DBOS_PORT`, `NAVIGATOR_DBOS_DATABASE` |
| DBOS login | `NAVIGATOR_DBOS_USER`, `NAVIGATOR_DBOS_PASSWORD` |
| DBOS TLS | `NAVIGATOR_DBOS_SSLMODE`, `NAVIGATOR_DBOS_ROOT_CERT` |
| DBOS executor | `NAVIGATOR_DBOS_EXECUTOR_ID` |
| Workflow ingress | `NAVIGATOR_DBOS_INGRESS_URL`, `NAVIGATOR_DBOS_INGRESS_TOKEN` |
| Workflow health listener | `WORKFLOWS_SERVICE_HEALTH_LISTEN` |
| HTTP identity | `PORT`, `NAV_BASE_URL`, `CANONICAL_HOST`, `NAVIGATOR_RATE_LIMIT_PER_MIN` |
| Public page rate limit | `NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN` |
| CI session rate limit, per Project | `NAVIGATOR_CI_RATE_LIMIT_PER_MIN` |
| Branding and public assets | `NAVIGATOR_CUSTOM_BRANDING`, `NAVIGATOR_ASSET_BASE_URL` |
| Storage driver | `NAVIGATOR_STORAGE_BACKEND`, `NAVIGATOR_STORAGE_ENDPOINT`, `NAVIGATOR_STORAGE_REGION` |
| Documents/exports | `NAVIGATOR_DOCUMENTS_BUCKET`, `NAVIGATOR_STORAGE_BUCKET`, `NAVIGATOR_EXPORTS_BUCKET` |
| Other buckets | `NAVIGATOR_ASSETS_BUCKET`, `NAVIGATOR_LFS_BUCKET` |
| Filesystem storage | `NAVIGATOR_STORAGE_FS_ROOT` |
| Entity Workspace Drive | Per-Workspace Drive coordinates listed below |
| Generic S3 key | `NAVIGATOR_STORAGE_ACCESS_KEY`, `NAVIGATOR_STORAGE_SECRET_KEY` |
| Temporary S3 token | `NAVIGATOR_STORAGE_SESSION_TOKEN` |
| Assets S3 key | `NAVIGATOR_ASSETS_ACCESS_KEY`, `NAVIGATOR_ASSETS_SECRET_KEY` |
| LFS S3 key | `NAVIGATOR_LFS_ACCESS_KEY`, `NAVIGATOR_LFS_SECRET_KEY` |
| Exports S3 key | `NAVIGATOR_EXPORTS_ACCESS_KEY`, `NAVIGATOR_EXPORTS_SECRET_KEY` |
| Iceberg-archive bucket | `NAVIGATOR_ARCHIVES_BUCKET` |
| Iceberg-archive S3 key | `NAVIGATOR_ARCHIVES_ACCESS_KEY`, `NAVIGATOR_ARCHIVES_SECRET_KEY` |
| Sessions | `SESSION_SECRET` |
| Telemetry and log filtering | `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, `RUST_LOG` |
| Image-baked release identity | `NAVIGATOR_RELEASE_TAG`, `NAVIGATOR_GIT_SHA`, `NAVIGATOR_BUILD_TIME` |

---

These are the process-level coordinates shared by Kubernetes manifests and non-Kubernetes installs. Production requires
GCS and rejects `NAVIGATOR_STORAGE_ENDPOINT`; the dev profile may use disposable storage, while every hosted
deployment's GCS also rejects an emulator endpoint. `SESSION_SECRET` must contain at least 32 bytes. The worker reads
the same database, document bucket, email backend, branding bundle, and deployment profile as web so a journaled step
never crosses environments. Published images bake the release identity in; local source builds leave it `unknown`.

The Neon Law-controlled Workspace service account has domain-wide delegation and no key: the organization policy forbids
service-account keys, so the web pod's runtime identity signs each delegation as that account. Drive ingest reads
`NAVIGATOR_DRIVE_NEON_LAW_PROJECTS_DRIVE_ID`, `NAVIGATOR_DRIVE_NEON_LAW_DELEGATED_USER`, and
`NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT`, the account's email, which `ops ship` derives from
`NAVIGATOR_DRIVE_GCP_SERVICE_ACCOUNT_ID`. Each deployment names its own Projects folder in
`NAVIGATOR_DRIVE_PROJECTS_ROOT_FOLDER_ID`, and that folder's name in `NAVIGATOR_DRIVE_PROJECTS_ROOT_NAME` when it is not
`Projects`.

`hudson ops gcp setup` reads two installation-wide settings. `NAVIGATOR_ENVIRONMENT_PROJECT_IDS` lists the runtime
projects, comma-separated, so the setup guard refuses to provision the image hub into one.
`NAVIGATOR_ARCHIVES_BUCKET_PREFIX` is the prefix of the long-term archive buckets, `<prefix><deployment>`, and defaults
to `navigator-archives-`.

`NAVIGATOR_CALENDAR_NEON_LAW_OWNER` supplies the bootstrap Google Workspace mailbox. An Owner can save a separate
mailbox for the Firm in Firm Settings.

The typed workspace map selects a distinct Projects root for each configured deployment. An unknown deployment fails
closed rather than borrowing another root. Drive ingest is optional: configure the shared Drive ID and delegated user
together with the matching Projects-root ID, or omit the shared Drive ID and root. The regional GCP command enables the
Drive and Admin SDK APIs, but a Workspace administrator must still grant domain-wide delegation and create the selected
Drive root.

For each deployment, setup creates the identity named by `NAVIGATOR_DRIVE_GCP_SERVICE_ACCOUNT_ID` with no runtime GCP
roles, and grants the runtime identity `roles/iam.serviceAccountTokenCreator` on it. Complete the global Workspace
attachment once:

1. Read that service account's OAuth client ID:

   ```bash
   gcloud iam service-accounts describe \
     "$NAVIGATOR_DRIVE_GCP_SERVICE_ACCOUNT_ID@$NAVIGATOR_GCP_PROJECT_ID.iam.gserviceaccount.com" \
     --project "$NAVIGATOR_GCP_PROJECT_ID" --format 'value(oauth2ClientId)'
   ```

2. In the selected Workspace Admin console, authorize that client ID for each scope the deployment uses —
   `https://www.googleapis.com/auth/drive`, `https://www.googleapis.com/auth/calendar`,
   `https://www.googleapis.com/auth/contacts`. Do not grant a broader Admin SDK scope merely because the API is enabled.
3. Create that deployment's otherwise-empty Projects shared drive and record its ID. Staging creates its own drive,
   separate from production's.
4. Set the row's `*_DELEGATED_USER` with `hudson ops deployments set`, and its `*_PROJECTS_DRIVE_ID` when
   Drive ingest is wanted, then roll with `hudson ops ship`. Create no key for the account.

### Deployed runtime: identity and access

| Concern | Environment variables | Behavior when absent |
| --- | --- | --- |
| Browser OIDC issuer | `OAUTH_ISSUER_URL` | Browser login is not configured |
| Browser OIDC client | `OAUTH_CLIENT_ID`, `OAUTH_CLIENT_SECRET` | Browser login is not configured |
| Browser redirect | `OAUTH_REDIRECT_URI` | Browser login is not configured |
| Microsoft door | `OAUTH_MICROSOFT_CLIENT_ID`, `OAUTH_MICROSOFT_CLIENT_SECRET` | Off; one provider, one button |
| Microsoft tenants | `OAUTH_MICROSOFT_ALLOWED_TENANTS` | **Boot fails** when the client id is set |
| Microsoft authority | `OAUTH_MICROSOFT_ISSUER_URL` | The `organizations` authority: work or school, any tenant |
| Apple door | `OAUTH_APPLE_CLIENT_ID` + three secret values | Off without client ID; boot fails if sibling missing |
| hCaptcha | `HCAPTCHA_SITEKEY` + `HCAPTCHA_SECRET` | Off without sitekey; boot fails if secret missing |
| Bearer JWKS | `OIDC_JWKS_URL`, `OIDC_AUDIENCE`, `OIDC_ISSUER` | Deployed JWT verification |
| Bearer HMAC | `OIDC_HS256_SECRET` | Local/test verifier path |
| Dev bypass | `OIDC_DISABLED` | Off; the dev profile and production reject `true` / `1` |

`web-env.yaml` uses `# NAVIGATOR_OPTIONAL_ENV <KEY>` to mark an optional coordinate (`OAUTH_APPLE_CLIENT_ID`,
`OAUTH_MICROSOFT_ALLOW_ANY_TENANT`); `ops ship` emits its entry, quoted, only for a nonblank value.
| Bootstrap Owner | `NAVIGATOR_BOOTSTRAP_OWNER_EMAIL` (`config.toml`) | Missing: ship refused; unset: no JIT identity |
| Protected firm Entity | `NAVIGATOR_BOOTSTRAP_COMPANY` | `Guieb & Shook P.C.` is protected either way |
| Google token policy | `GOOGLE_OAUTH_CLIENT_IDS`, `GOOGLE_OAUTH_REQUIRED_HD` | No client/domain pin |
| Google token endpoint | `GOOGLE_TOKENINFO_URL` | Google default |
| Password door | `NAVIGATOR_IDENTITY_PLATFORM_API_KEY` | OIDC-only login |
| Password endpoint | `NAVIGATOR_IDENTITY_PLATFORM_ENDPOINT` | Google default |
| Plausible analytics | `PLAUSIBLE_ENABLED` | Off; only `true` on a production profile with real matters counts visits |
| Leads by platform | `PLAUSIBLE_STATS_API_KEY` | Social dashboard explains how to connect it |
| Identity Platform admin calls | `NAVIGATOR_GCP_METADATA_ENDPOINT` | GCE metadata server default |

---

Authentication and application authorization stay separate. OIDC proves identity; `persons.role` and Project
participation decide access. `OIDC_DISABLED` exists for host-side diagnosis but the deployment invariant rejects it in
both parsed profiles. `NAVIGATOR_GCP_METADATA_ENDPOINT`, `GOOGLE_TOKENINFO_URL`, and
`NAVIGATOR_IDENTITY_PLATFORM_ENDPOINT` are controlled test seams; a normal deploy leaves them on their secure defaults.
`NAVIGATOR_BOOTSTRAP_COMPANY` names a firm Entity that lawyer and admin may re-type or re-domicile but never rename or
delete. It adds to rather than replaces the protected set: the canonical seed re-creates `Guieb & Shook P.C.` by exact
name on every boot, so that row is protected in every deployment and a white-label operator's own firm Entity is
protected alongside it.

### Deployed runtime: email, signatures, and billing

| Capability | Environment variables | Dev / production rule |
| --- | --- | --- |
| Email backend | `NAVIGATOR_EMAIL_BACKEND` | Must be `sendgrid` outside the harness |
| Outbound SendGrid | `SENDGRID_API_KEY`, `SENDGRID_FROM_EMAIL` | Required outside the harness |
| SendGrid base URL | `SENDGRID_BASE_URL` | Official hosts only outside the harness |
| Inbound URL gate | `SENDGRID_INBOUND_SECRET` | Required outside the harness |
| Inbound signature | `SENDGRID_INBOUND_PUBLIC_KEY` | Required when summary review is enabled |
| Attachment scanner | `NAVIGATOR_CLAMD_ADDR` | Required in every deployed profile; private `clamd` only |
| Event webhook | `SENDGRID_EVENTS_SECRET`, `SENDGRID_EVENTS_PUBLIC_KEY` | Required outside the harness |
| Threaded mail | `NAVIGATOR_PARSE_HOST`, `NAVIGATOR_LAWYER_NOTIFY_EMAIL` | Both values enable it |
| Summary opt-in | `NAVIGATOR_SUMMARY_ENABLED` | Enables durable review |
| Summary identity | `NAVIGATOR_DEPLOYMENT_ID`, `NAVIGATOR_SUMMARY_CHANNEL_ID` | Durable review coordinates |
| Summary Firm | `NAVIGATOR_SUMMARY_FIRM_ID` | Optional; unset uses the Firm wearing the `neon` brand |
| Summary account | `NAVIGATOR_SUMMARY_PROVIDER_ACCOUNT` | Optional; defaults to `sendgrid` |
| Summary envelope | `NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS` | Unset/off by default; blank values fail |
| SMS | `NAVIGATOR_SMS_NUMBER`, `TWILIO_AUTH_TOKEN`, `TWILIO_ACCOUNT_SID` | Off by default; a number needs both |
| Voice lines | `NAVIGATOR_VOICE_NUMBERS` | Optional `brand_key=+E164` pairs; omitted Brands keep their own |
| SMS test numbers | `NAVIGATOR_SMS_TEST_RECIPIENTS` | Staging secret: the only numbers simulated matters may text |
| SMS reply account | `TWILIO_ACCOUNT_SID` | Replies need live production egress and sender registration |
| Summary Gemini model | `NAVIGATOR_SUMMARY_GEMINI_MODEL` | Optional Vertex model override |
| Summary Gemini location | `NAVIGATOR_SUMMARY_GEMINI_LOCATION` | Optional Vertex location override |
| Summary input limit | `NAVIGATOR_SUMMARY_MAX_INPUT_CHARS` | Optional input limit |
| Summary output limit | `NAVIGATOR_SUMMARY_MAX_OUTPUT_TOKENS` | Optional output limit |
| DKIM fence | `NAVIGATOR_DKIM_REQUIRE_DOMAIN` | Optional domain pin |
| Lawyer-sender DKIM check | none (always on) | Must pass for sender's own domain on every lawyer command/relay |
| Internal ops notices | `SLACK_OPS_CHANNEL_ID` | Optional; otherwise captured in memory |
| Deployment Slack Firm | `SLACK_FIRM_ID` | Optional; unset uses the Firm wearing Neon; its bot posts notices |
| Dash0 endpoint | `DASH0_ENDPOINT` | Optional staging-only integration declaration |
| Dash0 dataset | `DASH0_DATASET` | Required with `DASH0_ENDPOINT` |
| Dash0 token | `DASH0_TOKEN` | Encrypted Secret Manager input; required with `DASH0_ENDPOINT` |
| Signature provider | `NAVIGATOR_SIGNATURE_PROVIDER` | `fake`/`docusign`; unset fails boot; fake refuses production |
| DocuSign endpoint | `DOCUSIGN_BASE_URL` | Declares DocuSign; demo in dev, live in production |
| DocuSign account | `DOCUSIGN_ACCOUNT_ID` | Environment-specific account |
| DocuSign JWT IDs | `DOCUSIGN_INTEGRATION_KEY`, `DOCUSIGN_USER_ID` | Preferred auth path |
| DocuSign JWT proof | `DOCUSIGN_PRIVATE_KEY`, `DOCUSIGN_OAUTH_BASE` | Preferred auth path |
| DocuSign static auth | `DOCUSIGN_ACCESS_TOKEN` | Short-lived fallback |
| DocuSign signer | `DOCUSIGN_SIGNER_EMAIL`, `DOCUSIGN_SIGNER_NAME` | Required signer identity |
| DocuSign webhook | `DOCUSIGN_HMAC_KEY`, `DOCUSIGN_WEBHOOK_SECRET` | Required once `DOCUSIGN_BASE_URL` is set |

The signature provider is a closed enum, `SignatureProviderKind`: `fake` (the local signature loop — envelopes on disk,
local sign pages, DocuSign-Connect-shaped HMAC-signed completion webhooks; dev and CI only, refuses production) or
`docusign` (the real eSignature REST API). There is no implicit default: unset refuses to boot. An envelope on the fake
provider carries one of two statuses, `EnvelopeStatus`: `sent` (anchors validated against the prepared PDF, PDF stored)
or `completed` (every recipient signed, documents and certificate filed). There is no third state. Tests fail the loop
on purpose with the third enum, `Fault` — `send`, `view`, or `webhook` — and the durable envelope keeps its last true
state across every injected failure. Before anything is sent, on either provider, `prepare_envelope` groups the
manifest's fields into per-signer, per-role tabs (`SignatureFieldKind::tabs_key` picks the tab type, the recipient's
role picks the sign page) and refuses the send with a typed `SignatureError::TabValidation` when a field names no
recipient, or `SignatureError::AnchorValidation` when the prepared PDF's text lacks the field's `nlsig-` anchor. Off the
loop, a matter's execution reading is another closed enum, `OnboardingStatus` (`store/src/projects.rs`): `pitch` — no
completed, Navigator-sent onboarding envelope on the matter's onboarding notation — or `official` — that envelope has
completed a loop Navigator itself sent. It is additive to `MatterLifecycle` (`pitch`/`active`/`closed`), which it does
not change, and surfaces on the matter page, through `navigator project lifecycle`, and in the Portal. The funnel the
prospective client walks is itself a closed enum, `FunnelEvent` (`telemetry/src/lib.rs`), whose steps are enumerated
with their fields in `docs/observability.md` — `lead_captured`, `offer_accepted` (a start-door acceptance: the offer's
matter, notation, and proposed terms exist), `intake_complete`, `review_entered`, and `sent` — every field an
identifier, never client content.

---

`NAVIGATOR_CREDENTIAL_ENVIRONMENT` must exactly match `dev` or `production` outside the harness. A normal dev deployment
therefore sends real email from a non-production SendGrid account and creates non-binding envelopes in DocuSign demo.
Dash0 is staging-only and optional: omit `DASH0_ENDPOINT` to omit the dataset and token as well. Once the endpoint is
declared, all three Dash0 values are required; the deployment, Secret Manager, and ship checks refuse a missing value
instead of allowing the renderer to drop Dash0 silently.

### Deployed runtime: repositories, content, inference, and scheduled work

| Capability | Environment variables |
| --- | --- |
| Mounted Git writer | `NAVIGATOR_GIT_REPO_ROOT` |
| Project forge | `NAVIGATOR_FORGEJO_ROOT_URL`; without it the repository surface is skipped |
| GitHub fallback coordinate | `NAVIGATOR_GIT_HOST` (default `github.com`), `NAVIGATOR_GITHUB_ORG` (no default) |
| GitHub fallback App identity | `NAVIGATOR_GITHUB_APP_ID` |
| GitHub fallback App installation | `NAVIGATOR_GITHUB_INSTALLATION_ID` |
| GitHub fallback App proof | `NAVIGATOR_GITHUB_APP_PRIVATE_KEY` |
| GitHub fallback token | `NAVIGATOR_GITHUB_TOKEN` (or `GITHUB_TOKEN`) |
| GitHub fallback endpoint | `NAVIGATOR_GITHUB_API_BASE` |
| GitHub webhook receiver | `NAVIGATOR_GITHUB_WEBHOOK_SECRET`, `NAVIGATOR_GITHUB_CANONICAL_REPOSITORY` |
| Receiver identity | `NAVIGATOR_GITHUB_APP_LOGIN` |
| GitHub concurrency cap | `NAVIGATOR_GITHUB_MAX_CONCURRENT` |
| GitHub revision cap | `NAVIGATOR_GITHUB_MAX_REVISE_ROUNDS` |
| GitHub daily token cap | `NAVIGATOR_GITHUB_MAX_DAILY_TOKENS` |
| Content roots | `NAVIGATOR_PUBLIC_DIR`, `NAVIGATOR_WORKSHOPS_DIR` |
| CLI login file | `NAVIGATOR_CREDENTIALS_FILE`, `NAVIGATOR_CONFIG_DIR` |
| Harness worktree/cache | `NAVIGATOR_WORKTREE_PATH`, `NAVIGATOR_CHROME_CACHE_DIR` |
| Vertex coordinates | `NAVIGATOR_GCP_PROJECT_ID`, `NAVIGATOR_GCP_LOCATION`, `GOOGLE_METADATA_URL` |
| Contract reviewer | `NAVIGATOR_CONTRACT_REVIEW_MODEL` plus the same GCP project, location, and metadata variables |
| On-chain attestation | `NAVIGATOR_ONCHAIN_BACKEND` |
| Billing export | `BILLING_EXPORT_TABLE`, `BIGQUERY_PROJECT` |
| Billing notices | `BILLING_CANARY_NOTIFY_EMAIL` |
| Billing digest | `BILLING_DIGEST_NOTIFY_EMAIL`, `BILLING_DIGEST_WINDOW_DAYS` |
| Meta (Facebook, Instagram) app | `NAVIGATOR_META_APP_ID`, `NAVIGATOR_META_APP_SECRET` |
| Threads app | `NAVIGATOR_THREADS_APP_ID`, `NAVIGATOR_THREADS_APP_SECRET` |
| TikTok business app | `NAVIGATOR_TIKTOK_BUSINESS_APP_ID`, `NAVIGATOR_TIKTOK_BUSINESS_APP_SECRET` |
| YouTube client | `NAVIGATOR_YOUTUBE_CLIENT_ID`, `NAVIGATOR_YOUTUBE_CLIENT_SECRET` |
| LinkedIn client | `NAVIGATOR_LINKEDIN_CLIENT_ID`, `NAVIGATOR_LINKEDIN_CLIENT_SECRET` |
| X client | `NAVIGATOR_X_CLIENT_ID`, `NAVIGATOR_X_CLIENT_SECRET` |

---

Matter creation must have a real Git writer even if the higher-level forge is local. The content variables only relocate
the read-only files baked into the image. Navigator MCP uses `NullRouter` without the GCP project; contract review uses
`StubContractReviewer` without the same Vertex coordinates. The on-chain backend defaults to `null`, recording no
transaction. Scheduled cost and billing diagnostics stay disabled when their table or recipient variables are absent.

Enable optional webhook automation only after its DBOS adapter and authenticated ingress are verified for the selected
release. Verify the provider signature over the raw delivery bytes, bind the authorized repository, and use a stable
workflow identity to suppress duplicate effects. An untrusted event cannot select another Firm or Project. Keep
concurrency and token budgets bounded, and keep credentials and matter content out of notices.

### Provision and ship: variables read by the operator CLI

| Concern | Environment variables |
| --- | --- |
| GCP target | `NAVIGATOR_GCP_PROJECT_ID`, `NAVIGATOR_GCP_LOCATION` |
| GKE target | `NAVIGATOR_GKE_CLUSTER_NAME`, `NAVIGATOR_GKE_CONTEXT`, `NAVIGATOR_K8S_NAMESPACE` |
| VPC, subnet | `NAVIGATOR_VPC_NAME`, `NAVIGATOR_SUBNETWORK_NAME` |
| Gateway IP | `NAVIGATOR_GATEWAY_IP_NAME` |
| Runtime identities | `NAVIGATOR_GCP_SERVICE_ACCOUNT_ID`, `NAVIGATOR_DRIVE_GCP_SERVICE_ACCOUNT_ID` |
| Assets/documents | `NAVIGATOR_ASSETS_BUCKET`, `NAVIGATOR_DOCUMENTS_BUCKET` |
| Exports/logs | `NAVIGATOR_EXPORTS_BUCKET`, `NAVIGATOR_LOGS_BUCKET` |
| Optional fork Config Sync | `NAVIGATOR_CONFIG_SYNC_REPO`, `NAVIGATOR_CONFIG_SYNC_DIR` (unset for Navigator's three) |
| Image registry | `NAVIGATOR_IMAGE_REGISTRY`, `NAVIGATOR_WEB_IMAGE` |
| Manifest source | `NAVIGATOR_GKE_OVERLAY` |
| Public OAuth clients | `NAVIGATOR_OAUTH_CLIENT_ID_BROWSER` (required) |
| Brand and base URL | `NAVIGATOR_CUSTOM_BRANDING`, `NAVIGATOR_PRIMARY_DOMAIN`, `NAV_BASE_URL` |
| Public hosts | `NAVIGATOR_PUBLIC_HOST`, `GOOGLE_OAUTH_REQUIRED_HD` |
| Runtime Secret | `NAVIGATOR_WEB_SECRET_NAME` |

---

These values belong to the deployment operator, not an application admin. Provisioning consumes the cloud and cluster
coordinates; shipping consumes the already-provisioned target plus image, public identity, Secret, and DBOS wiring. Keep
the distinction visible when debugging: changing an admin role cannot repair a missing GKE context or Secret.

### Ancillary operations and opt-in test controls

| Capability | Environment variables |
| --- | --- |
| Operator-local DNSimple CLI | See the operator-shell list below; never store it in a deployment config |
| Navigator's own GitHub release authentication | `GITHUB_TOKEN` |
| Hourly Stripe invoice reconciliation (on unless `false`) | `NAVIGATOR_DBOS_STRIPE_INVOICE_RECONCILIATION_ENABLED` |
| Stripe sandbox invoices | `STRIPE_SANDBOX_NEVADA_SECRET_KEY`, `STRIPE_SANDBOX_OPERATING_SECRET_KEY` |
| Engineering Slack routing | `SLACK_OPS_MENTION` |
| Browser-driver override | `WEBDRIVER_URL`, `WEBDRIVER_HEADED` |
| Deterministic GCP test token | `DEVX_GCP_FAKE_TOKEN`, `ARCHIVES_FAKE_TOKEN` |
| Browser gate | `NAV_REQUIRE_HARNESS`, `NAV_REASK_SHOTS` |

The DNSimple CLI transaction uses operator-shell variables `DNS_SIMPLE` (or legacy `DNSIMPLE_API_TOKEN`),
`DNSIMPLE_TOKEN`, `DNS_ACCT`, and `DNS_ZONE`. None belongs in a deployment config.

---

`hudson ops gcp setup` consumes the target and resource names; `hudson ops ship` consumes the target, public identity,
immutable brand image, OAuth client IDs, Secret name, and DBOS coordinates. `ops gcp setup` flags override their
clap-bound environment variables; `ops ship` reads nothing from the environment — its required `--deployment` flag
selects one site's private config before it renders, diffs, and applies the GKE manifests. `ops ship` accepts exact
`production` (or empty/unset) for every persistent hosted deployment. Exact `dev` belongs to the disposable `navigator
dev staging` lane, not a persistent hosted row.

### When sample data appears

| Surface | Local dev | Disposable `dev staging` | Persistent hosted rows |
| --- | --- | --- | --- |
| **Canonical database seed** | Always runs | Always runs | Always runs |
| **Sample-matter fixture** | Always runs (`dev`) | Always runs (`dev`) | Never inserted by production boot |
| **Test-local database fixtures** | Browser/E2E harness only | Integration harness only | Never |
| Email | `CapturingEmail` by default | Non-production SendGrid | Production SendGrid |
| E-signature | Stub IDs and documents | Non-binding DocuSign demo | Live DocuSign |
| Contract review | Stub without Vertex | Same fallback | Reference uses Vertex |
| Navigator MCP free-form routing | `NullRouter` without Vertex | Same fallback | Reference uses Vertex |

---

`store::seed::seed_environment` applies the canonical catalog and the selected Brand's baseline in every profile. It
inserts sample Projects, participants, and walkthrough records only on `dev`. Production-profile boot never inserts that
fixture, even when `NAVIGATOR_SIMULATED_MATTERS=true` announces a separately prepared demonstration portfolio. Provider
simulation is independent. The test harness uses `StubBillingProvider` for simulated billing workflows and
`StubContractReviewer` without Vertex. Dev outside the harness uses sandbox integrations. Test suites add further
records inside isolated test schemas.

## Configure the Trust Boundaries

### Secrets: the invariants that gate the boot

`web` fails **loudly** rather than degrading silently: a missing required value crashes startup with a structured
`enforce_deployment_invariants` error naming exactly what is absent. So a `CrashLoopBackOff` is almost always a missing
secret:

```bash
kubectl logs deploy/navigator-web -n navigator
```

---

For this topology, verify application and DBOS database connections, authenticated workflow ingress, storage
configuration, `SESSION_SECRET`, the `SENDGRID_*` keys, and `DOCUSIGN_HMAC_KEY`. The Environment Matrix above lists
every startup key by owning process and lifecycle; `.env.example` remains the per-variable contract with defaults,
secret classification, and provider-specific notes. See [`docs/oss-install.md`](/docs/oss-install) §4 and
`.env.example`.

Two rules keep client data safe, and the deploy will not let you skip them. First, **plaintext secrets never live in the
manifest tree** — key material is SOPS-encrypted per value in the private row's `secrets.enc.yaml`, decrypted only by
`hudson ops secrets apply` into that deployment's own Secret Manager, so no readable credential enters Git. Second,
**one interface, your choice of source** — the Secret Manager CSI driver projects each deployment's Secret into the pod.
See [`docs/deployment-secrets.md`](/docs/deployment-secrets). Local KIND uses its generated `.devx/env`, and optional
sandbox integrations use a gitignored `.env`. The env-var interface is identical across them.

### Secret access, encryption, and audit

Who may read a deployment's secrets, which key encrypts them, and what gets logged is declared in the project's own
`navigator-deployment-access` secret and converged by one command. Run it with `--check` first; it reads only and exits
nonzero on drift. `--publish <access.toml>` converges onto a new declaration and then publishes it.

```bash
hudson ops gcp access --project-id "$PROJECT" --check
```

---

The file turns on Data Access logs for Secret Manager and Cloud KMS, so every secret read and every key use names its
principal. It encrypts every secret with the project's own rotating Cloud KMS key, which Secret Manager's service agent
alone may use; disabling that key cuts every secret off at once. It declares each Deployment Reader — an outside agent
that diagnoses the deployment — with read-only project roles and access granted one secret at a time. A reader cannot
read the Data Access logs, so the record of its own reads stays with the operators. Hold back from any reader the
secrets that act beyond the deployment: a Git App key, release or writer tokens, OAuth signing keys, and paid-message
credentials.

Name a provider credential the same in every project and give each environment its own key at the provider, so revoking
one never breaks another. A model provider key, such as `TYPESAFE_API_KEY`, waits on that provider's zero data retention
confirmation before any client mail is sent to it.

### Sign-in: bring an OIDC provider; passwords live there, not here

Passwords matter — Neon Law Navigator's own database never stores a password. There is no password column and no hashing
crate; the credential lives with an **OIDC provider you bring**, never in our database. Identity is delegated via the
standard Authorization Code + PKCE flow. Four env vars wire it:

```bash
OAUTH_ISSUER_URL=...        # the provider's issuer; discovery hangs off /.well-known/openid-configuration
OAUTH_CLIENT_ID=...
OAUTH_CLIENT_SECRET=...
OAUTH_REDIRECT_URI=https://www.your-domain.example/auth/callback
```

Navigator speaks that flow against the provider (`/auth/login` → `/auth/callback`) and discovers every endpoint from
`<issuer>/.well-known/openid-configuration`, so no provider URL is hard-coded. Worked examples for Rauthy, Google,
Auth0, and Okta live in `.env.example`. The provider asserts only _who you are_ (a stable `sub` and an `email`); your
`persons` row owns _what you can do_ (the single `role`), so granting or revoking access is one SQL statement — see
[`docs/oidc.md`](/docs/oidc) for the full model.

For this workshop, that row should make you the `owner`. Navigator has five stored authorization roles, plus the
anonymous public visitor:

- `owner` — the system owner, highest in authority, inheriting every Admin and Lawyer capability. Only Owner may govern
  another Owner identity.
- `admin` — a licensed lawyer with installation-wide administration authority. Admin cannot manage an Owner.
- `lawyer` — a **licensed lawyer** working assigned matters and supervising any Clerk capability the application grants.
- `clerk` — a supervised **non-lawyer** worker. Clerk's `/clerk` surface is a read-only list of firm-assigned Projects
  whose disclosed `is_lawyer_dri` row is a lawyer. Clerk has no legal-advice, approval, Git, MCP, or `/app/lawyer`
  authority by inheritance; upload and preparation work still need their own narrow, supervised routes.
- `client` — represented people using the portal for their own matters.

Owner is the deployer's role because this class touches billing, secrets, OIDC, release state, and every Project. The
role still lives in the database, not the IdP token; your OIDC provider proves identity, then Navigator reads the
`persons.role` value to decide the tier.

One environment variable answers which person is the protected bootstrap Owner:

```bash
NAVIGATOR_BOOTSTRAP_OWNER_EMAIL=owner@example.com
```

Set `NAVIGATOR_BOOTSTRAP_OWNER_EMAIL` in the deployment `config.toml`; `ops ship` renders it into the web pod. Do not
copy the deployed value into Git. An unset, empty, or whitespace-only value disables bootstrap-Owner creation and
refuses the ship. On a fresh installation, the first successful OIDC login with the configured email JIT-creates its
`persons` row as `owner`; later sign-ins restore that role if the database has drifted. Its entire Person record is
immutable in Navigator so an administrator cannot rename, demote, or delete the installation's recovery identity by
accident.

After signing in as Owner or Admin, open `/app/admin/people` to manage the directory and change another Person's
system-wide role among `owner`, `admin`, `lawyer`, `clerk`, and `client`. Owner appears first because it owns the
deployed system. Only an Owner can assign or modify Owner. Admin can manage Admin and every lower tier. The
bootstrap-Owner row remains read-only, and the command boundary rejects a hand-written update or delete as well. The
Lawyer workbench does not grant role-management power. These values are `persons.role`; Project assignments such as
attorney, paralegal, client, and co-counsel are Participation records and do not create another authorization tier.

**We recommend Google.** Verifying that a person is who they claim is real work — risk signals, step-up challenges, and
hardware-key (passkey / security-key) verification — and Google invests far more in it than we could. A Google-backed
sign-in is stronger than any password we would host ourselves. That is exactly the path NeonLaw's own prod takes: **Sign
in with Google**, wired by the four env vars above with `OAUTH_ISSUER_URL=https://accounts.google.com` — the same
standard redirect flow, no password anywhere. (Google-hosted _email/password_ is a separate, opt-in door: set
`NAVIGATOR_IDENTITY_PLATFORM_API_KEY` and `/auth/login` also renders a password form whose `POST /auth/password` checks
the credential against **GCP Identity Platform** — Google still owns the password and lockout, never us. Reset and email
confirmation need the admin door too: set `NAVIGATOR_GCP_PROJECT_ID`, run `web` where the GCE metadata server can mint a
service-account bearer token, and grant that service account `roles/identitytoolkit.admin`. Turn off self-service
sign-up in Identity Platform so only administrators create accounts; an unverified address never gets a session. Leave
the key unset and sign-in stays a pure Google redirect. Config lives in `.env.example`, not the redirect swap above.)

**No-Google path.** "Sign in with Google" cannot be the only front door of a public legal-services portal — the person a
clinic serves may have no Google account. Any standards-compliant OIDC provider — discovery, Authorization Code + PKCE,
RS256-signed ID tokens with RSA keys in JWKS — that hosts its own email/password login works with the env-swap above and
**zero Neon Law Navigator code changes**. **Rauthy** — the same open-source IdP the local KIND loop already runs —
serves email/password, self-registration, reset, and verification from its own pages, in your cluster with no per-user
fee. **Auth0 / Okta** are hosted SaaS equivalents: same four env vars, same redirect flow.

---

The point of this slide is the ownership boundary. Navigator still treats passwords as serious, but it refuses to own
them in its own database. The ordinary production recommendation is Google Sign-In through the standard OIDC redirect
flow. If an operator wants email/password, they either bring an OIDC provider with hosted login pages, or they
deliberately enable the separate Identity Platform password door with `NAVIGATOR_IDENTITY_PLATFORM_API_KEY`.

### Role rings: who can do what

<figure class="role-rings" aria-labelledby="role-rings-caption">
  <span id="role-rings-caption" class="visually-hidden">
    Outside to centre: Client; Clerk (supervised non-lawyer); Lawyer (licensed to practice); Admin (licensed lawyer with
    system administration); Owner (system owner). Anonymous is outside every ring and sees public pages only.
  </span>

  <div class="role-ring role-ring-client"><span>Client<br><small>own matter</small></span></div>

  <div class="role-ring role-ring-clerk"><span>Clerk<br><small>supervised non-lawyer</small></span></div>

  <div class="role-ring role-ring-lawyer"><span>Lawyer<br><small>licensed to practice</small></span></div>

  <div class="role-ring role-ring-admin"><span>Admin<br><small>lawyer + system administration</small></span></div>

  <div class="role-ring role-ring-owner"><span>Owner<br><small>owns the system</small></span></div>

</figure>

The rings display the five stored roles in their authority order: `owner > admin > lawyer > clerk > client`. Owner
inherits Admin and Lawyer capability; Admin inherits Lawyer capability but cannot govern Owner. Clerk is deliberately
not a weakened Lawyer account. Anonymous is outside every ring and sees public pages only. Clients use the portal for
their own matters. Clerks reach `/app/projects` like everyone else and get a read-only rendering of their firm-assigned
Projects and the disclosed lawyer DRI; they never give legal advice. Owner, Admin, and Lawyer are lawyers, and MCP, Git,
drafting, approval, and administration surfaces stay lawyer-only.

---

Use this picture when you add a person. Start with the person's real relationship to the firm, not the task you hope to
delegate: Client for a represented person; Clerk for a supervised non-lawyer; Lawyer for a licensed practitioner; Admin
for a licensed lawyer who also runs the installation. Then add Project participation separately. `/clerk` confirms which
Projects a Clerk may coordinate and names the supervising lawyer. A later Clerk task such as uploading mail from the
mailroom or preparing a contract review must name both the Clerk actor and the Project's disclosed lawyer DRI—it never
turns the Clerk into a legal adviser.

### Provider setup and parity across deployment rows

The infrastructure command creates cloud resources; an accountable operator must still authorize provider accounts,
contracts, domains, and organization access. Treat each deployment row as a separate provider attachment. Store row
identities and public coordinates in its external `config.toml`; store credentials in its encrypted `secrets.enc.yaml`.
The approved operator system supplies the row-to-provider mapping. The source repository contains no provider IDs,
callback host map, organization slugs, or per-row operational checklist.

For browser sign-in, configure one OAuth client per row and derive its exact callback from that row's
`NAVIGATOR_PUBLIC_HOST` (`/auth/callback`). Keep each client restricted to its own host and project. Store its client ID
in the external config and its client secret in the encrypted secret file. Provider consoles may require an authorized
human to set consent branding, audience, and test users; the CLI cannot establish those approvals.

For repository access, create an organization-owned application with only the repository permissions the installation
needs. Keep the organization, application ID, and installation identity with the selected private row; keep its private
key encrypted. Do not reuse one row's application credentials or webhook secret in another row. Apply the principle of
least privilege and review the installation scope with the organization's owner.

Rotate credentials at the provider first, then write the replacement directly into the selected row's encrypted file
with `sops`. Synchronize through the CLI using the same external root, then verify the row's provider smoke test. Never
place plaintext credentials in Git, issue text, chat, screenshots, or shell history. A dry-run can check names and local
configuration, but it cannot prove that a provider account, nonempty credential, contract, or callback is valid.

Provider-specific accounts may require human approval, paid plans, domain verification, delegated Workspace authority,
or production eligibility. Keep those decisions and their evidence in the approved operator system. Use synthetic data
for smoke tests and verify that each test remains confined to the selected row's external resources.

---

Pause on the boundary: each provider owns its own approvals and identities. A local dry-run can validate configuration
shape, but only an authorized operator can verify provider-side access and account readiness.

### The external surface — every third party, in one place

Neon Law Navigator's runtime external surface has these services, in two kinds — **platform services** (the cloud the
stack runs on) and **feature vendors** (each lights up one capability and stubs out cleanly when unconfigured):

| Service | What it gives you | Kind | At boot |
| --- | --- | --- | --- |
| Google Cloud | Storage, OIDC, archive | platform | required — provisioned by `hudson ops gcp setup` |
| PostgreSQL with AGE | Application records and graph | platform | required |
| DBOS | Durable workflow execution and checkpoints | platform | required |
| Google Cloud Vertex | Inbound contract review | feature | optional — the stub reviewer until configured |
| Forgejo | Private per-Project repositories, review, CI | platform | required for Project repositories |
| DocuSign | E-signature | feature | CI-harness stub; required in a normal dev deployment and production |
| Stripe | Unsent invoice drafts | feature | Firm credential and route gate required |
| SendGrid | Outbound + inbound email | feature | CI-harness capture; otherwise required |

---

The full catalog, with env prefixes and the per-environment account rule, is
[`docs/third-party-integrations.md`](/docs/third-party-integrations) — the table above is the deployer's-eye view of it.
SeaweedFS is the default open store for local and on-premises installs, while the S3 contract permits any conforming
endpoint. The single-node SeaweedFS shape in KIND is disposable developer infrastructure, not a production HA topology.
Two things worth saying out loud for a copyist:

- **Non-production boots with the canonical catalog; deployed integrations fail closed.** The explicit local CI harness
  needs none of the feature vendors: it captures email and uses in-process stubs, while PostgreSQL with AGE, Rauthy, and
  SeaweedFS provide the local dependencies. Cloud staging and production require configured SendGrid and DocuSign
  accounts at boot. Test-only records stay inside the harness's isolated database schema.
- **One provider attachment per deployment.** Staging attachments point only at sandboxes and production attachments
  point only at live accounts. A provider tenant may hold several attachments when that is its native model, but
  credentials, webhooks, senders, data partitions, and smoke evidence remain per deployment. That convention lives in
  [`docs/provider-environment-parity.md`](/docs/provider-environment-parity),
  [`docs/third-party-integrations.md`](/docs/third-party-integrations), and
  [`docs/docusign-esignature.md`](/docs/docusign-esignature).

Keep invoice issuance, payment collection, and accounting reconciliation distinct. Navigator's Stripe path prepares
invoice drafts for lawyer review. Check the configured route before generating a bill, and verify the provider's actual
result rather than inferring success from configuration.

### One application container with DBOS

The application container serves the portal and the authenticated DBOS listener. PostgreSQL with AGE and private object
storage remain independent services.

---

Use a unique DBOS executor identity per concurrent pod. Verify application-version compatibility and finish or recover
pending runs before changing executor identities. See the [DBOS runbook](../../../../docs/dbos-durability.md).

### Security architecture

```mermaid
flowchart TB
  client["Client browser"]
  lawyer["Lawyer/admin browser"]
  oidc["OIDC provider"]
  edge["HTTPS Gateway"]

  subgraph gke["GKE namespace"]
    web["navigator-web\nportal, Navigator MCP, APIs"]
    worker["DBOS executor\nin the application container"]
  end

  subgraph data["Private data plane"]
    pg["PostgreSQL + AGE\napplication records + graph\nDBOS checkpoints"]
    docs["GCS documents bucket\nprivate blobs"]
    assets["GCS assets bucket\nprivate marketing objects\nserved through /assets"]
  end

  client --> edge
  lawyer --> edge
  edge --> web
  web --> oidc
  web --> pg
  web --> docs
  web --> assets
  web --> worker
  worker --> pg
  worker --> docs

  client -. "portal session only" .-> web
  lawyer -. "portal session + lawyer role" .-> web
```

Clients never receive GCS IAM, bucket URLs, or object paths. A client request enters through `navigator-web`, resolves
identity through OIDC, reads authorization from `persons` and `person_project_roles`, and streams only the
portal-visible matter files back through the app. Lawyer and admin access is not a second door: it enters through the
same service and the same database access model, and differs only in what the role and participation checks allow.

---

This is the security picture to leave in the room. The public edge is not the trust boundary by itself; the app still
checks identity, role, and Project participation before showing matter data. The private documents bucket is a storage
backend, not a client-facing sharing product. A disclosed client sees reviewed matter files because Navigator streams
them through the portal. A disclosed Lawyer/admin user sees more of the matter because their role allows legal editing
and history — through the same portal, not a separate privileged tier.

## Set up lawyer workstations

### Set up Gmail for lawyers

Use a dedicated Google Cloud project in the Firm's Workspace organization for Gmail consent. Enable the Gmail API,
choose **Internal** under **Audience**, and register a **Desktop app** client with `gmail.readonly` and `gmail.compose`.
Grant the Firm's provisioning group access to that secret alone.

```bash
hudson ops gmail-client --project "$GMAIL_PROJECT" --client-id "$GMAIL_CLIENT_ID"
navigator mail setup --host "$NAVIGATOR_HOST" --account "$GMAIL_ACCOUNT" --client-id "$GMAIL_CLIENT_ID"
navigator mail login --host "$NAVIGATOR_HOST"
navigator mail setup --host "$NAVIGATOR_HOST"
```

---

Keep the Internal consent screen separate from the external browser sign-in project. Put the shared Desktop client
secret in Secret Manager and let Hudson provision it into Keychain. Each lawyer authorizes their own mailbox and keeps
their refresh token in their own Keychain. Check that setup reports `ok` for the account, client ID, and refresh token.
Agents use the Gmail connector for mailbox operations. Composed mail stays in an unsent draft until the lawyer sends it.
See the [Gmail setup guide](../../../../docs/mail-cli.md#provision-gmail-for-navigator-mail) and [Google's Desktop app
instructions](https://developers.google.com/identity/protocols/oauth2/native-app).

### Verify Mercury receipt access

Install the official Mercury CLI, then authorize the owning Firm's account in Mercury and sign in to the corresponding
Navigator deployment on the same Mac.

```bash
brew install mercury-cli
mercury login
mercury status
navigator site login --host "$NAVIGATOR_HOST"
navigator journal receipts missing --since 2026-01-01
```

---

Mercury authenticates the card-charge lookup. Navigator authenticates access to the Project where the private receipt
belongs. Review the exact transaction against the original receipt's amount, currency, charge date, and merchant. Use
`navigator journal receipt attach` to preview the match, then add `--confirm` after review. A confirmed attachment files
the private Document in Navigator and reads back the attachment from Mercury. In class, use a synthetic receipt and stop
at preview. See the [receipt workflow](../../../../docs/firm-journal.md#mercury-receipt-evidence) and the [Mercury CLI
documentation](https://github.com/MercuryTechnologies/mercury-cli).

### Verify Forgejo access

Have the lawyer sign in to the Firm's Forgejo site using its configured Google sign-in from an enrolled device when the
site requires tailnet access. Confirm the lawyer's Firm membership, Project participation, and repository grant before
testing a private synthetic Project. Configure the Git OAuth helper for the exact Forgejo HTTPS origin.

```bash
brew install git-credential-oauth
git ls-remote "$FORGEJO_REPOSITORY" HEAD
git clone "$FORGEJO_REPOSITORY" example-project
cd example-project
navigator jj setup
```

After signing a synthetic change in that checkout, open its review and verify that the gate runs.

```bash
navigator jj push
```

---

Browser sign-in identifies the person to Forgejo. The Git credential helper opens the authorization flow for HTTPS
transport and caches the person's short-lived credential. If access fails, verify the account and its approved
repository grant through Navigator's reconciliation flow. Use the Project's **Actions** tab to watch the gate and the
run on the merge commit. See the [Forgejo deployment guide](../../../../docs/forgejo-deployment.md#repository-policy)
and the [Forgejo Git authentication guide][forgejo-git-oauth].

[forgejo-git-oauth]: <https://forgejo.org/docs/v17.0/user/authentication/oauth2-provider/#git-authentication>

## Operate billing

### Choose the payor and submission channel

| Billing work | Payor | Submission channel |
| --- | --- | --- |
| Direct invoice | Client or another agreed payor | Stripe invoice |
| Covered legal-plan service | Legal plan | Provider portal or the plan's required claim form |
| Other billing request | Agreed payor | Its required website, upload, or manual process |

---

Identify who owes the amount and how that payor accepts a bill. A legal-plan claim is a request for payment under the
plan's benefits, rather than a client invoice with a different address. Verify the plan's authorization, covered
service, fee schedule, and required submission channel. Bill uncovered work separately only under the applicable
approval and fee agreement. Keep the same service from appearing in both a plan claim and a direct client invoice.

### Keep plan rates in the Firm Library

Each Firm keeps one private YAML file per Legal Plan in its `<firm-slug>/library` repository: filing rules and a
`fee_schedule` of dated rates per benefit, matter type, and state. An Owner or Firm Admin applies it:

```bash
navigator legal-plans --firm <firm> configure --file <private-yaml> --dry-run
navigator legal-plans --firm <firm> configure --file <private-yaml>
```

---

Negotiated plan rates are Firm data. Keep them out of this public repository, Project repositories, and every public
page. The import is versioned like filing rules: an identical retry is a no-op, a rate change takes a new effective
date, and conflicting amounts on one date are refused. Lawyers see the rates in effect on a plan matter's Finances tab.

### Prepare and review the bill

- Check service dates, Time Entries, Project Costs, and agreed amounts against the matter record.
- For Stripe, review the unsent draft, billed party, due date, lines, and payment destination.
- For a portal or form, check required fields, supporting documents, and the provider's attestation.
- Resolve missing information before submitting.

---

Use a separate Stripe account for each payout destination. Verify the Firm's state mapping and review the draft
destination before sending an invoice.

### Submit once and reconcile payment

- Distinguish a prepared draft from a confirmed submission.
- Record the external invoice or claim reference and submission date on the private matter record.
- Follow denied, corrected, and partially paid submissions through to resolution.
- Match payments to the billed work and confirm settlement to the intended bank account.

---

A prepared bill is not a confirmed submission, and a submitted claim is not a confirmed payment. Check the provider's
history before retrying an uncertain submission. Retain the external reference when correcting a claim, and reconcile
partial payments against the original billed work. The current legal-plan CLI links and reads plan metadata; submit
claims through the provider's verified portal or form workflow. Email submissions remain drafts for the lawyer to send.

### Classify client funds before collection

- Distinguish earned fees from advances held for a client.
- Verify the approved account for the applicable jurisdiction.
- Check the destination before sharing a payment link.

---

Decide who owns the money before configuring the payment link. Issuing an invoice does not by itself earn an advance.
Nevada Rule of Professional Conduct 1.15 governs segregation, placement and withdrawal of client money. Nevada Supreme
Court Rules 78 and 217 govern approved trust depositories and pooled interest-bearing accounts. [Nevada Rule
1.15](https://www.leg.state.nv.us/CourtRules/RPC.html) · [Nevada Supreme Court Rules 78 and
217](https://www.leg.state.nv.us/CourtRules/SCR.html)

### One Stripe account per USD payout destination

| Payment route | Stripe account | Bank destination |
| --- | --- | --- |
| Earned draw | Authorized bank transfer | Firm operating account |
| Nevada trust | Firm Nevada account | Nevada IOLTA |
| Another state's trust | Firm account for that state | Approved IOLTA for that state |

---

A standard Stripe account allows one payout bank per settlement currency. Stripe chooses the payout destination for the
account's USD balance, so a common USD account cannot select a different IOLTA for each invoice. Use a separate Stripe
account for each approved trust destination. Verify the applicable rules and payout bank before enabling a route.

[Stripe payout limits](https://support.stripe.com/questions/can-i-add-more-than-one-bank-account-for-payouts)

### Set the Firm key

- Set each credential in the Firm's Integration Secrets. A stored key makes that account usable.
- Sync `project.jurisdiction: NV` from the Project repository's `navigator.yaml`.

---

Set `NAVIGATOR_STRIPE_TRUST_ROUTES` to the reviewed Firm, state and Stripe account mappings. Use sandbox credentials in
staging and live credentials in production. A dedicated Nevada route verifies its account against the mapped ID. Each
connected route uses the state's account on every Stripe request. A matter without a state route falls back to the
Nevada route only when its state is listed in that route's `fallback_states`; otherwise the draft is refused. A missing
trust route never selects the operating account. The responsible lawyer may send one invoice to the operating account
with `navigator project invoice create --account operating --reason <why>`, which records the approval; an advance or
other unearned funds always go to trust. The operating account also receives authorized draws after the firm verifies
its entitlement and the available funds for that matter.

### Verify before accepting trust payments

- In staging, create an unsent Nevada draft and verify its Stripe account.
- Verify the live payout bank and the account's payments and payouts status.
- Confirm full settlement to trust and operating coverage for fees and disputes.

---

Check the payout and debit terms with the processor and bank. Stripe can debit a linked bank account for a negative
balance, so seeing the correct payout bank does not establish how disputes or processing fees will be recovered. Keep
the Stripe test draft unsent. Any later credit-card surcharge needs an eligible credit card and disclosure before
payment. [Stripe negative-balance debits](https://support.stripe.com/questions/auto-debit-faq) · [Visa surcharge
rules](https://usa.visa.com/dam/VCOM/global/support-legal/documents/merchant-surcharging-qa-for-web.pdf)

## Ship the Instance

### Ship and verify

Provisioning gives you an empty cluster; now pin one deployment to one published release. The `--deployment` flag
selects the private row that supplies its project, cluster context, namespace, image name, hosts, buckets, SQL instance,
required browser OAuth client, and runtime Secret name. First-install order is load-bearing: apply the deployment's
Secret Manager objects, install observability so `navigator-otel-env` exists, render the release, then apply it:

Before shipping from a checkout whose deployment changes have not reached your installed binary, install that checkout's
CLI. A stale global binary may enforce an obsolete ship contract even when the selected deployment's config correctly
carries the current `production` profile:

```bash
cargo install --path cli --force
```

An operator wrapper must make the same guarantee before it changes Kubernetes or GCP: build the selected checkout's
`cli` package, then prove that `hudson ops secrets apply --help` exists. Do not fall back to an arbitrary pre-existing
`target/release/navigator`; a stale binary can lack a subcommand the current runbook requires and stop only after it has
already refreshed cluster credentials. Browser OAuth values belong in the deployment's tree before the wrapper starts,
so preparation is non-interactive. Keep explicit confirmations only for irreversible resource retirement and the live
release roll.

The failed guard runs before manifest rendering or cluster mutation. Install the matching CLI, set both environment and
credential profiles to `production` in the deployment's `config.toml`, then run the complete sequence:

```bash
hudson ops secrets apply --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"

hudson ops observability --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"

hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag YY.M.D --dry-run

hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag YY.M.D \
  --image-digests "$IMAGE_DIGESTS"
```

`ops observability` is safe before the application Deployments exist: it creates the namespace-scoped collector and
`navigator-otel-env` ConfigMap, then skips the optional Deployment patch because `ops ship` renders that wiring into new
Deployments. A cold Autopilot cluster may take several minutes to create its first nodes and start the managed
Prometheus admission webhook. The CLI retries an idempotent IAM binding while a new `navigator-otel` Google service
account propagates. Before it applies `collector-monitoring.yaml`, the Rust CLI uses Google ADC and the Container API to
read the selected GKE cluster endpoint and CA, then queries the managed `gmp-operator` Endpoints object with its
Kubernetes client. It waits only while that object has no ready addresses; a `RUNNING` GKE cluster is not treated as
proof that the admission webhook is ready. The endpoint wait is bounded to three minutes and prints each attempt. If it
expires, inspect the managed operator rather than deleting the collector or patching the Secret:

```bash
kubectl --context "$NAVIGATOR_GKE_CONTEXT" -n gke-gmp-system \
  get deployment,pods,endpoints gmp-operator
```

When the managed operator becomes ready, rerun the exact same `hudson ops observability` or three-deployment operator
command. Namespace creation, Secret reconciliation, Google service-account creation, IAM bindings, and collector
manifests are all idempotent; a partially completed first run is a resume point, not a cleanup instruction.

The staging dogfood run also proved two quota-independent defaults. Autopilot clusters are created with
`--enable-private-nodes`, so a new region does not need one public in-use address per node. The link-out compatibility
writer uses the `standard` persistent-disk class, not an SSD-backed class; it must not consume `SSD_TOTAL_GB` for an
otherwise empty mount.

---

Navigator's own GitHub Actions release publishes `neon-server` and `navigator-workflows-service` to
`$NAVIGATOR_IMAGE_REGISTRY_HOST/navigator`. The repository is private, so a deployment's node identity needs
`roles/artifactregistry.reader`, and images are deleted 7 days after push. `ops ship` refuses `latest`, verifies every
selected image exists, renders the embedded manifests with no unresolved placeholders, diffs before applying, preflights
the runtime Secret, waits for all rollouts, and registers the worker. The `--dry-run` form prints an offline local plan.
It does not verify cloud authentication, image availability, signatures, Secret Manager state, or live cluster drift.
For an actual roll, follow [`docs/manual-roll.md`](/docs/manual-roll) and supply `--image-digests` from the matching
signed release map.

Then confirm the service is live — and you can do it **from the page itself**. The site footer renders the deployed
release as "Neon Law Navigator YY.M.D", so the moment your new image is serving traffic the footer changes: that is your
end-to-end "it worked." For a scripted check:

```bash
curl -fsS https://www.your-domain.example/readyz
curl -fsS https://www.your-domain.example/version   # {"release":"YY.M.D","commit":"…",…}
```

`web` exposes a readiness endpoint that returns `200 OK` only once it has a database connection and its dependencies in
hand, and a `/version` endpoint whose `release` field is the very same `YY.M.D` the footer shows. A `200` on `/readyz`
means the same stack our firm runs is now answering on your own cloud, and the `release` field tells you which dated
image landed without shelling into a pod.

To verify a configured row after a release, load the row's private config and check the public host it provides. Repeat
for every configured row after staging is verified:

```bash
: "${NAVIGATOR_DEPLOYMENTS_DIR:?set this to the operator-managed private deployment root}"
: "${ROW:?set this to the selected row name}"
TAG="${TAG:?set this to the shipped release tag}"
CONFIG="$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml"
host=$(sed -n 's/^NAVIGATOR_PUBLIC_HOST = "\(.*\)"$/\1/p' "$CONFIG")
curl --fail --show-error --silent "https://${host}/readyz" >/dev/null
curl --fail --show-error --silent "https://${host}/version" \
  | jq --exit-status --arg tag "$TAG" '.release == $tag' >/dev/null
echo "OK ${host} ${TAG}"
```

A successful apply alone is not release evidence. Record the selected row, tag, verified endpoints, and outstanding
checks in the approved deployment record. Keep hostnames and other operational coordinates in the private deployment
system.

Set exactly one website to one published version:

Choose `ROW` from the operator-managed deployment root (`host` is that config's `NAVIGATOR_PUBLIC_HOST`), set `TAG`,
then run:

```bash
ROW="${ROW:?set this to the selected row name}" TAG="${TAG:?set this to the release tag}"
CONFIG="$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml"
host=$(sed -n 's/^NAVIGATOR_PUBLIC_HOST = "\(.*\)"$/\1/p' "$CONFIG")
gcloud auth login --force --update-adc

set -a; eval "$(grep ' = "' "$CONFIG" | sed 's/ = /=/')"; set +a
gcloud container clusters get-credentials "$NAVIGATOR_GKE_CLUSTER_NAME" \
  --region "$NAVIGATOR_GCP_LOCATION" \
  --project "$NAVIGATOR_GCP_PROJECT_ID"

hudson ops secrets apply --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"
hudson ops observability --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"
hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag "$TAG" --dry-run
hudson ops ship --deployment "$ROW" --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --tag "$TAG" \
  --image-digests "$IMAGE_DIGESTS"

curl --fail --show-error --silent "https://${host}/readyz" >/dev/null
curl --fail --show-error --silent "https://${host}/version" |
  jq --exit-status --arg tag "$TAG" '.release == $tag'
```

Change only `ROW` and `TAG`; the host follows from the private config. The source tree carries no row-to-host map. After
the selected row's DNS and certificate are ready, its host should answer `/readyz` and `/version` directly.

---

Roll and verify staging before production. A successful Kubernetes apply is not completion: `/readyz` must succeed,
`/version.release` must equal `tag`, and the website must open in a browser.

---

Do not present the Slack message as a deployment command. It is the evidence handoff after every deployment's health,
version, and browser checks pass. Demonstrate the single-site recipe separately: one deployment, one immutable tag, one
cluster context, and one host verification. Keeping those values paired is what prevents an operator from rolling the
wrong site.

### Point your domain at the instance (optional)

`hudson ops gcp setup` reserves a gateway IP but does not change DNS. Keep DNS provider credentials in the operator's
secret store and use the provider's reviewed change workflow. For each selected row, load its private configuration from
`$NAVIGATOR_DEPLOYMENTS_DIR/deployments/$ROW/config.toml`, inspect the planned record changes, and verify the hostname,
gateway address, certificate, and OAuth redirect URI together before applying them. Do not use copied record IDs or
addresses from workshop material; those values belong to the operator's current DNS account and private row
configuration.

After the change, verify provider state and public resolution, then check `/readyz`, `/version`, and the browser surface
for the selected host. See [`docs/dns.md`](/docs/dns) for the supported provider workflow.

---

Keep DNS visibly outside deployment configs. Provider tokens belong in the operator's secret store, and each DNS change
must be reviewed against the selected row before it is applied.

### Drive it from the CLI

Once your instance answers `/readyz`, the `navigator` CLI runs the firm's whole matter flow against it from your
terminal. It authenticates like `gcloud auth login` and lands a short-lived (~8h) token at `~/.navigator.json`:

```bash
cargo install --path cli          # installs `navigator` on your PATH
# …or skip installing — run it straight from the source tree:
cargo run -p cli -- site login --host www.your-domain.example
```

---

The login is a browser-loopback OAuth that reuses your instance's existing OIDC session and stores the token `0600` at
`~/.navigator.json` (a single gcloud-style dotfile; set `NAVIGATOR_CONFIG_DIR` to use the legacy
`<dir>/credentials.json` location instead). **The host is your deployment's** — `www.your-domain.example`, a staging
host, or `http://localhost:8080` for the KIND loop — so the same CLI drives whichever instance you point it at, each
keyed separately in the credential file. That is the whole reason `--host` is a flag and nothing about a domain is baked
in: this CLI is for _your_ install, not ours. The crate is `cli`; the binary it builds is `navigator`.

Create a matter in the lawyer UI first, using the service/product picker, then log in and drive its notation workflow
from the CLI using the matter code:

```bash
navigator site login --host www.your-domain.example    # opens the browser → ~8h token, stored 0600 (~/.navigator.json)
navigator site whoami                                  # "you@example.com (admin) — expires in 7h52m"
navigator site notation create onboarding__letter \
  --project estate-of-doe --client-email jane@example.com
navigator site notation approve 00000000-0000-4000-8000-000000000001  # renders + parks the retainer PDF
navigator site notation status 00000000-0000-4000-8000-000000000001   # state + signature request id + document_ready
navigator site logout
```

Use that same sequence to **verify a fresh install end to end** — it is the smallest real exercise of the durable
pipeline after the lawyer UI has opened the matter. Point the client email at an inbox you control (never a third party
— the notation workflow transmits a binding engagement letter), and walk the three assertions: `notation approve` should
leave the notation parked at `generate_pdf__retainer_pdf`; `notation status` should flip to `document_ready:true` once
the worker has rendered and persisted `document.pdf` (cross-check that the rendered object actually landed in your
private documents bucket):

```text
gcloud storage ls gs://your-project-id-documents/notations/${NOTATION_ID}/
```

Signature dispatch is handled by the site's notation workflow after the document is ready. When you sign or decline, the
inbound webhook should log a HMAC-verified `esignature webhook: signature event` in the `navigator-web` pod. Decline or
void the test envelope afterward so no live engagement lingers against a real inbox.

After a single `login`, `--host` is optional — the one stored host is used — so the later commands stay short. Every
command is a thin client over a route `web` already serves, sent with `Authorization: Bearer <token>`: your instance
resolves that token back into your session and runs the same handler the browser does, so the `lawyer_review` gate, the
role check, and the `authored_by` provenance all hold unchanged. The send is a durable two-step: `notation approve`
renders + parks the PDF on the worker, and the notation workflow dispatches the envelope only after confirming the PDF
landed (`document_ready:true`). Sending a retainer for signature stays a deliberate authenticated human action — it is
never exposed as an agent-routable tool. The full per-subcommand reference is the `cli` crate's `README.md` in the
source tree.

### Make it yours — white-label under your own brand

Neon Law Navigator runs three registered brands from one binary. A deployment operator can ship it under another
identity without forking source by describing the organization once in a private `navigator.yaml` bundle:

```bash
cp deploy/tests/fixtures/navigator.example.yaml navigator.yaml   # then edit: names, emails, domain, logos
cargo run -p hudson -- ops rebrand build --out .devx/brand-bundle   # deprecated compatibility command
cargo run -p hudson -- ops rebrand verify --dir .devx/brand-bundle   # deprecated compatibility command
set -a; source .devx/env; set +a                # object storage and the rest of the runtime env
NAVIGATOR_CUSTOM_BRANDING=.devx/brand-bundle cargo run -p neon
```

---

The bundle sets only **identity** — names, support addresses, postal addresses, the primary domain, the consultation
link, and brand static files. It never machine-generates binding legal text. Kubernetes mounts it read-only at
`/etc/navigator/brand` on the web and workflow-worker pods, and the deployment sets `NAVIGATOR_CUSTOM_BRANDING` to that
path to opt in — without the env var the identity stays Neon Law. An application admin role does not imply authority to
alter that deployment mount.

Most firms already run their own marketing site and have a team for it, so Neon Law Navigator does not need to be your
public website — it can be just the web app and workflow engine. **`portal_only: true`** in the bundle mounts only the
application surface (`/app`, auth, `/api`, `/mcp`, the git transport, webhooks, the health probes, and the legal pages)
and drops the public marketing site; `/` redirects to `/app/projects`, and your own website links to your Neon Law
Navigator portal. **`terms_url` / `privacy_url`** point the footer's Terms and Privacy links at the legal pages your own
attorney publishes on your own site; bundle validation rejects a portal-only bundle with an empty `terms_url` — so you
never ship another organization's bundled legal terms under your own name.

### First-ship lessons

A first ship to a cold cluster can expose ordering assumptions. Secret preflight, namespace creation, CSI projection,
cluster add-ons, and DBOS readiness and recovery each have distinct readiness requirements. Follow the current `hudson
ops` command sequence and stop when a preflight fails; do not seed plaintext Secrets or bypass CLI checks with manual
cluster commands.

Before a live ship, confirm that the selected row's approved external configuration contains the required encrypted
secret objects and capability settings, that its image exists, and that cluster add-ons needed by admission are ready.
The offline example plan does not perform those live checks. After a real ship, verify rollout, DBOS readiness and
recovery, `/readyz`, `/version`, certificate readiness, DNS, and the browser surface before recording completion.

---

Treat each verification as a separate acceptance check. An offline plan describes the local manifests it rendered; it
does not establish that credentials, cloud permissions, cluster state, or published assets are ready.

### Canonical references

This workshop is the narrative; these docs are the source of truth and stay current — prefer them when they disagree:

- [`docs/oss-install.md`](/docs/oss-install) — the full end-to-end install (env, Secret, overlay, image, verify).
  [`docs/deployment-secrets.md`](/docs/deployment-secrets) — production secret rendering.
  [`docs/third-party-integrations.md`](/docs/third-party-integrations) — the per-environment vendor-account convention.
  [`docs/docusign-esignature.md`](/docs/docusign-esignature) — e-signature setup and the one-app, two-environment model.

---

This is the access-to-justice fight made deployable: the cheaper and more repeatable it is to stand up a grounded legal
harness, the more clinics and small firms can run one under MIT OR Apache-2.0. When your instance is live, tell us at
support@neonlaw.org so we can point the next deployer at what you learned. Telling us what you learned is itself a
contribution: the [Contributing to Neon Law Navigator](/workshops/contributing-to-navigator) workshop lays out every way
to give back, and once your instance is live, walk your lawyer through [Using Neon Law
Navigator](/workshops/using-navigator).
