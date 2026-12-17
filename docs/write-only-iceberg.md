---
title: Write-only Iceberg archives
---

# Write-only Iceberg archives

DBOS Archives seals one generation in Google Cloud Storage and creates independent offsite attempts. Its source-store
reader explicitly selects GKE metadata or a credential file. Offsite handles use Application Default Credentials (ADC)
and send conditional object creates only. The verifier runs separately with read/control-plane access.

The cloud deployment needs no persistent filesystem, Filestore, PVC, or additional always-on service. Extraction and
encoding use bounded memory. Object storage holds the sealed rows, immutable metadata, attempt fences and transport
receipts; DBOS checkpoints their exact identities. A receipt is never permission to re-extract changed rows.

## Configure the object-backed source

Use an existing operator-approved bucket and a dedicated prefix. Its reader needs exact-object reads and immutable
creates in that prefix, without destination read access. Keep the source bucket distinct from every offsite bucket.
Review the prefix's retention and referenced-generation policy before activation; a telemetry or expiring PITR prefix is
not an interchangeable archive source. These operations apply no lifecycle, deletion or retention changes.

The source project number identifies the original PostgreSQL project, not the working-store bucket's project. The
working bucket can share an archive project with an offsite destination when their buckets are distinct and the source
and destination permissions are independently reviewed.

Prepare a private source-store JSON file. The identifiers below are synthetic:

```json
{
  "bucket": "example-sealed-archive-source",
  "prefix": "sealed-generations",
  "authentication": "gke_metadata",
  "max_generation_bytes": 67108864,
  "max_object_bytes": 16777216,
  "max_objects": 4096,
  "max_rows_per_table": 100000
}
```

GKE metadata mode obtains a short-lived token directly from the pod's metadata server. It ignores ADC credential files
and never invokes `gcloud`; it requires no service-account key, projected-token file or source credential Secret. Grant
the configured KSA/GSA source-prefix read/create permission. The same principal may have offsite create-only permission
without destination reads; separate clients enforce their operation capabilities.

For an operator's explicit credential file, use `"authentication": "credentials_file"` and an absolute
`"credentials_file"` path. Supported federation JSON exchanges a separately provisioned subject token through STS;
configure its audience/provider and token source explicitly. Enabling federation support does not provision a GKE
projected token or prove that its audience is accepted. File mode never changes process ADC or falls back to `gcloud`,
and its file must differ from explicit writer ADC. Keep actual identifiers, tokens and receipts private.

Cloud rendering defaults to `gke_metadata`. Set deployment coordinate `NAVIGATOR_ARCHIVE_SOURCE_AUTHENTICATION` to
`credentials_file` only for the reviewed file mode; its separate patch mounts the required
`navigator-archive-source-credentials` Secret at `/var/run/navigator-archive-source/credentials.json`. Ship refuses a
private source configuration whose mode differs from the rendered selection. Metadata mode mounts configuration only.

Prepare a destinations JSON array with independently owned projects and distinct buckets:

```json
[
  {
    "project_number": 100000000001,
    "bucket": "example-independent-archive-a",
    "location": "us-west4",
    "minimum_retention_seconds": 788940000
  }
]
```

Bind admitted Navigator and Forgejo identities and the reviewed paired coverage file:

```bash
hudson ops archives config --object-store source-store.json \
  --source-project-number "$SOURCE_PROJECT_NUMBER" --destinations destinations.json \
  --coverage coverage.json --out archive-config.json
```

Version 2 identifies object-backed configuration and carries no local root. Version 1 retains explicit local backups;
versions and receipt backing are checked rather than interpreting a filesystem path as a GCS location. Each paired
capture records individual database snapshots, coverage and non-MVCC repair obligations. It is not cross-database
atomic.

## Capture and recover an exact generation

Give a CLI capture an explicit stable identity. The archive worker derives each capture ID from its stable request. GKE
metadata capture runs in the deployed executor or an approved GKE operator runtime. An operator machine uses
explicit-file source authentication and separate writer ADC; setting writer ADC does not provide a GKE metadata
endpoint:

```bash
GOOGLE_APPLICATION_CREDENTIALS="$WRITER_ADC" hudson ops archives capture \
  --config archive-config.json --capture-id "$CAPTURE_ID" --out capture-report.json
hudson ops archives verify-sealed --config archive-config.json \
  --receipt capture-report.json --out source-verification.json
```

Use a new private report path for each invocation; Hudson refuses to overwrite reports. A source generation is committed
only after all objects and its versioned seal are stored. Source readback can resolve the source's lost create
acknowledgement. The stable capture identity locates that seal after a process or checkpoint loss, with exact object
versions, hashes, cutoffs and source fingerprints. A capture fence without a complete seal refuses extraction; a fresh
cutoff requires a new explicit capture identity.

Prepared destination metadata references that destination's own Parquet paths. Its source-store receipt references the
original frozen Parquet versions, so preparation does not store another full source data copy. Offsite metadata never
references source-bucket data. Source reads validate the complete closure before destination work.

Each destination attempt has a durable source-store fence. An acknowledged outcome survives a lost DBOS checkpoint. An
upload without a durable outcome stays unconfirmed and is not automatically repeated. The writer never probes the
destination to resolve uncertainty; the separate reader does that. For an explicit retry, reuse the sealed report and
select a new delivery attempt, from 1 through 3:

```bash
GOOGLE_APPLICATION_CREDENTIALS="$WRITER_ADC" hudson ops archives capture \
  --config archive-config.json --capture-id "$CAPTURE_ID" --reuse-sealed capture-report.json \
  --delivery-attempt 1 --out retry-report.json
```

The retry preserves the original rows and cutoff. It does not open PostgreSQL or recapture an unavailable generation.
Upload acknowledgement proves transport, not remote verification, catalog publication or restore acceptance.

## Keep storage and retry costs bounded

The configured byte, row and object limits fail closed. Raw source sizes are checked inside the extraction snapshot
before decoding; encoded buffers and the total generation are bounded too. One extraction gate per source prevents
concurrent replica extraction. Destination preparation and upload are sequential, and each delivery attempt is fenced.
No background loop creates more copies after a lost acknowledgement.

Account for object count and API operations as well as bytes. Independent Iceberg tables need metadata and Avro objects;
source verification uses metadata and generation-pinned reads. The source stores frozen Parquet once and destination
metadata separately; each offsite attempt writes a complete independent copy. Explicit retries and partial attempts can
therefore increase retained objects even when their source rows are shared.

Review storage class, minimum storage duration, early-deletion charges, retrieval and verification reads, and regional
network transfer together. Small frequently verified archives can cost more in operations than stored bytes. This
transport does not select Coldline/Archive, alter lifecycle rules or delete referenced source generations. Retention
cleanup remains an independently authorized operation after all required references and recovery evidence are safe.

## Keep explicit local backups

For a raw local Iceberg copy, use a private persistent directory and version 1:

```bash
hudson ops archives config --local-root /private/archive-data \
  --registered-navigator-only --destinations destinations.json --out local-config.json
hudson ops archives capture --config local-config.json --out local-report.json
hudson ops archives verify-local --config local-config.json \
  --receipt local-report.json --out local-verification.json
```

`--registered-navigator-only` is deliberately narrower than paired coverage and does not capture the DBOS system
journal. Local reuse requires the original sealed files; a missing or changed file refuses recovery. `--reuse-local`
remains a spelling for `--reuse-sealed`, and `verify-local` remains a spelling for `verify-sealed`.

## Archive Receipts for fleet rollouts

An [Archive Receipt](glossary/archive-receipt.md) gates each production fleet rollout. The operator works through their
own Navigator session; neither the operator nor the release command needs `gcloud`:

```bash
navigator release archive-receipt request --host "$HOST" --tag 26.12.9 --rollout-id navigator-fleet-26.12.9 --phase pre
navigator release archive-receipt status --host "$HOST" --tag 26.12.9 --rollout-id navigator-fleet-26.12.9 --phase pre
```

`navigator sync --bump <tag>` makes the same requests. It defaults the rollout ID to `navigator-fleet-<tag>`; pass
`--rollout-id` to name another. The bump holds every production Project until the pre-rollout receipt is verified. After
every Project is delivered, it requests the post-rollout capture. It reports `"complete": true` only when that receipt
is verified for a different generation. Rerun the same bump to continue; requests are idempotent.

The release ships the `navigator-archive-receipts` CronJob and the `navigator-archive-coverage` ConfigMap with the
admission overlay, after its migrations. The CronJob runs every five minutes and handles at most one request per run.
The run uses the release's `hudson ops archives receipts-worker`, the same paired capture and `verify-sealed` code as
the commands above. The coverage holds the release's reviewed paired coverage as `coverage.json`; the worker refuses a
capture when the live schema holds a relation the coverage does not name. Each deployment supplies the
`navigator-archive-receipts` ConfigMap, whose `settings.json` names either `"object_store": {...}` or `"local_root":
"/archive"`, plus `"destinations"` and `"source_project_number"`.

The worker binds the live Navigator and Forgejo source identities at each run. A local root uses the CronJob's
persistent `navigator-archive-receipts` claim. It covers tables larger than the object-backed per-object bound. Without
the settings ConfigMap, requests stay pending and block their step. A capture or verification failure records a stable
code; details that could name private storage stay in the worker.

To check a saved `verify-sealed` or `verify-cloud` output against the receipt format without contacting anything:

```bash
hudson ops archives receipt --verification verification.json
```

## Schedule and check delivery

Deploy the Archive Receipts worker and its database migration and supply the reviewed worker settings and paired
coverage before enabling scheduled captures. Set `NAVIGATOR_DBOS_ICEBERG_ARCHIVE_ENABLED=true` and
`SLACK_OPS_CHANNEL_ID` in the deployment record. `hudson ops ship` renders these settings into the web deployment and
rejects an enabled flag with a missing ops channel. The deployment Firm bot needs access to read the channel history and
post to the channel. DBOS submits one request per environment at 05:55 and 17:55 UTC, including the most recent slot if
startup missed it. The Archive Receipts worker claims the same durable queue for scheduled and rollout captures.

Recording a verified receipt queues one operations notice per generation. DBOS records delivery independently of
capture, checks for its correlation in Slack history before posting, and retries transient or ambiguous outcomes without
recapturing. The message names the verification scope. An exhausted delivery is recorded and logged with the generation
ID so an operator can reconcile it in the configured channel.

The `IcebergArchiveFreshness` DBOS workflow checks every hour, apart from the capture and the worker. It posts to the
operations channel when no scheduled verified capture exists or either database cutoff is more than 13 hours old, and
when it cannot read the receipts. It posts once per capture slot while the archive stays stale. A verified receipt
records the sealed objects' metadata, so the check never reads archive data. Rollout captures do not satisfy it.
`hudson ops archives freshness` runs the same check by hand and returns nonzero when the archive is stale.

For the staging release, confirm the receipt worker's settings and coverage ConfigMaps, provision the reviewed source
read/create and destination create-only grants, and use the staging Firm's configured operations channel. Use a fresh
synthetic rollout ID and a read-only Slack channel-history credential to exercise both rollout phases:

```bash
ruby scripts/staging-iceberg-e2e.rb --tag "$RELEASE_TAG" --rollout-id "$ROLLOUT_ID" --channel "$OPS_CHANNEL_ID"
```

The script uses the signed-in Navigator CLI and reads the Slack credential from `SLACK_ARCHIVE_E2E_READ_TOKEN`. It
repeats the pre-phase request, checks distinct verified generations across both phases, and matches each to exactly one
channel message. Set up the staging login before running it. Check the next scheduled receipt separately and run an
independent offsite verifier and isolated restore before accepting offsite recovery.

## Test, approve, then lock

Use separate private configurations and destinations for each environment. During testing keep destinations unlocked.
Run capture, verify the sealed source, restart/reuse it, and prove denied writer destination reads, listing, deletion,
updates, administration and cross-environment writes. Review inherited IAM and the live Workload Identity mapping. IAM
diagnostics alone do not prove an upload or restore succeeded.

The separate cloud verifier requires locked retention and refuses an unlocked test bucket. Source verification and
transport acknowledgement are separate evidence; do not weaken cloud verification to pass a test. Render the proposal:

```bash
hudson ops archives provisioning-plan --config archive-config.json \
  --writer "serviceAccount:$ARCHIVE_WRITER_EMAIL" \
  --verifier "serviceAccount:$ARCHIVE_VERIFIER_EMAIL" --out proposed-policy.json
```

The plan applies nothing. After capture and restart tests pass, obtain explicit approval of the bucket, owning project
and retention duration. The current minimum is 788940000 seconds, or 25 years. With separately authorized control-plane
credentials, set and read back the reviewed policy:

```bash
gcloud storage buckets update "gs://$ARCHIVE_BUCKET" --retention-period="$RETENTION_PERIOD"
gcloud storage buckets describe "gs://$ARCHIVE_BUCKET" --format=json
```

`RETENTION_PERIOD` uses seconds with an `s` suffix. Verify project, location, public access prevention, uniform access
and the exact period before the independently approved irreversible lock:

```bash
gcloud storage buckets update "gs://$ARCHIVE_BUCKET" --lock-retention-period
```

Read the locked policy back, then use the separate verifier ADC and the exact report:

```bash
GOOGLE_APPLICATION_CREDENTIALS="$VERIFIER_ADC" hudson ops archives verify-cloud \
  --config archive-config.json --destination 0 --report capture-report.json \
  --out offsite-verification.json
```

The verifier checks bucket policy, exact inventory, object hashes and the complete metadata/Avro/Parquet URI closure
before executing Iceberg scans. Reports keep `writer_authorization_review_required: true` and `catalog_promoted: false`.
Repeat independent reading and isolated restore acceptance in staging before production.

## Recovery scope

Structured tables do not copy Asset, document, attachment, Notation or Git bytes. Keep matching Git/LFS/object backups,
encryption keys and configuration. A logical origin row does not attest a newly created restore target. Restore
admission, physical PostgreSQL base/WAL restoration, DBOS recovery and provider-effect replay remain separate gates. No
archive report authorizes target writes, activation, deletion or provider-effect replay.
