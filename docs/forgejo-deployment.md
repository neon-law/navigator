# Forgejo beside Navigator

The opt-in `k8s/forgejo/` StatefulSet runs Forgejo 17.0.2, rootless, pinned to the published multi-platform image
digest. It connects to the existing `navigator-postgres` service: the PostgreSQL 18.7 / AGE 1.8.0 / pgvector 1.0.0 image
documented in [PostgreSQL Kubernetes](postgres-kubernetes.md). Forgejo owns a separate `forgejo` database and login. It
never uses Navigator's database or bootstrap superuser. Limit its connection pool to ten. Forgejo manages its own schema
migrations; Navigator's future Rails-style migrations must not own those tables.

The local KIND tier runs the same manifests, plus an Actions runner, through `hudson dev forgejo up`; see [Forgejo on
KIND](forgejo-kind.md). GKE release workflows deploy PostgreSQL, converge its client roles and Navigator migrations,
prepare Forgejo's separate database, and wait for Forgejo readiness before applying Navigator workloads.

## Prerequisites and application

For each installation, the Deployment Operator must:

1. Provision PostgreSQL's encrypted service credentials and the deployment coordinates listed below. The release
   workflow checks these prerequisites and the required Kubernetes objects before applying any service manifests.
2. Provision the retained PostgreSQL StorageClass, backup target, and required service Secrets/ConfigMaps. The ordered
   release applies the PostgreSQL overlay and waits for its StatefulSet before continuing.
3. Provision `navigator-forgejo-postgres-ca` with `ca.crt`, the root CA that signs PostgreSQL's server certificate.
   Its certificate must cover the database host used by Forgejo. `verify-full` and `PGSSLROOTCERT` verify that identity.
4. Set `NAVIGATOR_FORGEJO_ROOT_URL` in the deployment's `config.toml`, then use the service-only
   `hudson ops secrets apply --deployment <name> --service forgejo --deployments-dir .` path documented in
   [`deployment-secrets.md`](deployment-secrets.md). It renders `app.ini` from `k8s/forgejo/app.ini.example` and applies
   only Forgejo's mounted-file Secrets; it does not expose these values through web/workflow env vars or deploy Forgejo.
   Do not commit the rendered configuration. The OAuth2 JWT signing secret is included because Forgejo cannot generate
   it into the read-only config mount.
5. Register Forgejo's own client at the installation's identity provider (see
   [Federated identity](#federated-identity)), then add its secret and client id to the same service path.
6. When a release is shipped, it applies PostgreSQL, runs the client-role and Navigator-migration jobs, then runs the
   `forgejo/database/<env>` overlay. That job converges Forgejo's dedicated login and database; it is the only Forgejo
   job that uses the bootstrap superuser. The full Forgejo overlay is applied only after the database job completes,
   followed by Navigator workloads. The Forgejo claim is separate from PostgreSQL's claim and retained on scale-down or
   deletion.
7. Point the host of `NAVIGATOR_FORGEJO_ROOT_URL` at the deployment's `NAVIGATOR_GATEWAY_IP` in DNS. The base exposes a
   cluster-local HTTP Service, with SSH disabled. On GKE, `ops ship` derives that host from the root URL, which must be
   a bare `https://<host>/`, and adds it to the shared `navigator-web-gke` Ingress. The host routes to
   `navigator-forgejo:3000` behind its own `navigator-forgejo` ManagedCertificate. The Forgejo overlay marks the Service
   as a NEG backend. The `navigator-forgejo` BackendConfig health-checks `/api/healthz` and allows ten-minute responses
   for large clones and pushes. The load balancer terminates TLS and forwards the external scheme, and Forgejo builds
   its links from `ROOT_URL`.

### Tailnet access on GKE

The [Forge access workflow](../.github/workflows/forge-access.yml) checks production from both the public network and an
enrolled runner. It also checks staging from the public network. The probes cover the sign-in page, a synthetic
repository's HTTPS Git endpoint, and the SSH handshake. Configure the origin and synthetic repository for each
environment in the workflow's repository secrets. Set the approved `FORGE_TAILNET_RUNNER_LABEL` and each SSH port if it
differs from 22. Dispatch the workflow from `main` before enabling its daily run with `FORGE_ACCESS_CHECK_ENABLED`. Use
an actual runner checkout and a synthetic push to verify credentials and CI during a cutover.

To restrict the Forgejo host, configure `NAVIGATOR_FORGEJO_ARMOR_POLICY` with a global backend Cloud Armor policy and
`NAVIGATOR_FORGEJO_EGRESS_IPS` with its exact allowed source addresses. Use the tailnet's verified fixed egress and any
verified fixed egress used by Navigator and Forgejo Actions runners. Navigator, the runners, and the backup jobs reach
the Forgejo host through the cluster's Cloud NAT: reserve a regional address, set `NAVIGATOR_NAT_IP_NAME` so `hudson ops
gcp setup` pins the NAT to it, and list that address. Ship validates the policy against this inventory and requires a
default HTTP 403. The policy covers the entire Forgejo host, including Git over HTTPS, the API, OIDC metadata, and
packages. The Forgejo URL and OIDC client registration stay the same.

Check staging from both an enrolled device and an off-tailnet connection. Exercise sign-in, clone and push to a
synthetic Project, and an actual Actions run that checks out the repository, downloads its pinned package, and exchanges
its OIDC token. Check Slack delivery and any configured Slack callback on the Navigator host. Verify the machine sources
before enforcing the policy, including when a fresh runner starts. Use reserved egress addresses for these sources,
since auto-allocated addresses can change. If a staging rollback is needed, remove the policy coordinate and reconcile
the same release to clear the Forgejo backend binding.

Move a running row in this order, so that no step cuts off a source the next one needs:

1. **Pin the NAT.** On a row whose NAT already runs with auto-allocated addresses, reserve the regional address, then
   point the existing NAT at it with `gcloud compute routers nats update <nat> --router <router> --region <region>
   --nat-external-ip-pool=<address-name>`. Store `NAVIGATOR_NAT_IP_NAME` with `hudson ops deployments set` so a later
   `hudson ops gcp setup` keeps the same address. The switch resets open outbound connections once, so expect one failed
   runner controller tick. Confirm from a pod that outbound requests leave from the reserved address.
2. **Route the gateway address over the tailnet.** The Forgejo host shares the deployment's gateway address with the
   public site. On each egress node, add that address as a `/32` to the routes it already advertises, with `tailscale
   set --advertise-routes=<existing>,<gateway-ip>/32` and every other setting kept, including `--advertise-exit-node`
   where the node offers one. A tailnet admin approves the new route on each node, or the tailnet policy approves it
   through `autoApprovers` for the egress tag. Tailnet requests to the public site then leave through the egress nodes
   too; the site itself stays public.
3. **Create the policy unattached.** Allow the tailnet egress addresses and the reserved NAT address, and end with the
   default HTTP 403.
4. **Read who would be cut off.** Group the Forgejo backend's load balancer request log for the last few days by source
   address and user agent. Every source outside the allowed list loses access. Make sure each person working from
   outside the tailnet has enrolled a device before enforcing.
5. **Enforce.** Store `NAVIGATOR_FORGEJO_ARMOR_POLICY` and `NAVIGATOR_FORGEJO_EGRESS_IPS` with `hudson ops deployments
   set`, then reconcile the release. Cloud Armor takes about a minute to apply at the edge. A browser that opened its
   connection before Tailscale came up keeps receiving 403 until that connection closes; quitting the browser clears it.

### Commit signing and Actions opt-in

Use the deployment's published cloud record; no private deployment checkout is required. Store
`NAVIGATOR_FORGEJO_SIGNING_NAME` and `NAVIGATOR_FORGEJO_SIGNING_EMAIL` as deployment coordinates with `hudson ops
deployments set <row> --project-id <project>`. Supply the SSH signing key pair through `hudson ops secrets set <row>
--project-id <project> --service forgejo`, using the key names `NAVIGATOR_FORGEJO_SIGNING_PRIVATE_KEY` and
`NAVIGATOR_FORGEJO_SIGNING_PUBLIC_KEY` and reading their values from stdin. Both keys are required together. Keep
earlier keys recoverable when rotating the pair.

`hudson ops secrets apply --deployment <row> --project-id <project> --service forgejo` projects the pair into
`navigator-forgejo-signing`. The server and identity initializer mount it read-only at `/etc/forgejo-signing`. The
generated configuration names the public key file; private key bytes never enter `app.ini` or the application
environment. A normal release applies the mount, and a Forgejo rollout loads the projected configuration.

Actions defaults to disabled. Set the deployment coordinate `NAVIGATOR_FORGEJO_ACTIONS_ENABLED=true` only after isolated
runner execution is verified for that installation. Other values than literal `true` and `false` are refused, and
enabling Actions requires the complete signing pair and identity. This flag enables the server feature; it does not
create a runner, grant repository access, configure Navigator's OIDC trust, or authorize source writes.

Check the `forgejo` login's grants whenever Navigator adds tables: sharing a server is not permission to read
application data.

The containers run as UID/GID 1000, drop capabilities, mount secrets read-only, and have no Kubernetes API token. Two
init containers run before Forgejo starts: `admission` renders the effective `app.ini` from the base config and the
allowlist, and `identity` migrates the schema, reserves the first administrator seat, and converges the OIDC source. Git
repositories, indexes, queues, and other local Forgejo state live on the retained `/var/lib/gitea` claim. Its PostgreSQL
metadata lives on PostgreSQL's separate retained claim. Backups must capture both consistently; keeping one PVC is not a
complete Forgejo recovery plan. Do not delete either claim or its namespace during a rollout.

## Federated identity

Forgejo signs in through the installation's existing OIDC issuer with its own client and callback,
`https://<forge-host>/user/oauth2/<provider>/callback`. Each deployment supplies its provider name and discovery URL
through the coordinates used to render the `navigator-forgejo-oidc` ConfigMap. The client id and secret are
environment-owned. Sharing the issuer does not permit reusing Navigator's client secret or its callback registration.

People sign in through Google OAuth without separate Forgejo two-factor enrollment. Password sign-in, local signup, and
account linking stay off. The email-domain allowlist is the `email_domain_allowlist` key of the
`navigator-forgejo-admission` ConfigMap; the overlays do not commit it, so registration stays closed until a sync from
the database's Brand domains writes it. The full rules are in [OIDC](oidc.md#forgejo). Forgejo accounts and repository
rights do not grant Navigator Project participation, and the reverse is also true.

### Navigator document-check tokens

Forgejo Actions can exchange a signed ID token for a short-lived, read-only Navigator session at `POST
/auth/ci/forgejo/document-token`. Enable this path only in the Navigator deployment with all three settings:

- `NAVIGATOR_FORGEJO_ACTIONS_OIDC_ISSUER`: the exact Forgejo installation
  issuer, including an installation path prefix and `/api/actions`.
- `NAVIGATOR_FORGEJO_ACTIONS_OIDC_AUDIENCE`: the deployment’s canonical Navigator URL, without a trailing slash.
  `navigator project gate --ci` requests the exact URL in `navigator.yaml`’s `project.host`, the firm's host. A
  deployment configured with its canonical audience also accepts the exact audience for each admitted Brand host it
  serves. The requested Brand must match the live Project, and the token must be signed for that request host. Before
  publishing a staging review, Navigator checks that same audience through `/auth/ci/forgejo/audience`. Changing the
  deployment's public host requires changing this value too. `hudson ops ship` asks the live site after each roll and
  warns when they differ.
- `NAVIGATOR_FORGEJO_ACTIONS_OIDC_WORKFLOW`: the trusted gate path. Set it to `.forgejo/workflows/gate.yml`, the
  gate `navigator project scaffold` writes for every Project.
- `NAVIGATOR_FORGEJO_ACTIONS_OIDC_CD_WORKFLOW` (optional, ConfigMap key `cd_workflow`): the trusted CD path. Set it to
  `.forgejo/workflows/cd.yml`. Without it, no Forgejo run can write seeds.

`POST /auth/ci/forgejo/seed-token` mints the seed session. Only the CD workflow on `refs/heads/main`, through a `push`
or `workflow_dispatch`, gets a writing session. The gate on a pull request gets a dry-run-only one, and the gate on
`main` is refused. Each session is bound to the Project row whose `repository_url` is the signing repository, and is
attributed to that Project's lawyer DRI. `POST /auth/ci/forgejo/drive-export-token` mints a session that can start and
follow one [Drive Export](glossary/drive-export.md). Only the CD workflow on `main` gets it, and the session names the
commit and run from Forgejo's signed claims. The Forgejo Actions exchange is the only way a Project repository's CI run
obtains a Navigator session.

### CD on Forgejo

Every Project repository carries `.forgejo/workflows/cd.yml` beside `gate.yml`. Both files are generated byte-exact, and
`sync-skills` restores them. A push to `main` runs one `cd` job, so a merge waits for one runner. After checkout and
install, each step is one `navigator` line:

1. `documents` runs `navigator project gate --check --ci` against the merged tree.
2. `seeds` runs `navigator site import --ci`, which reads the host from `navigator.yaml`. It runs even when `documents`
   failed, and it never passes `--overwrite`.
3. `drive` runs `navigator project drive-export --ci` when `documents` passed. It starts the Project's
   [Drive Export](glossary/drive-export.md) and waits for the result. A Firm with no export drive passes.
4. The notice runs `navigator project notify-main-push --ci`, which posts the main-push notice to the Project's private
   channel. It runs last, reports their combined outcome, and never fails the run: `continue-on-error` sits on its step,
   because Forgejo reports a job marked `continue-on-error` as failed all the same. The notice links the commit and the
   pull request that Forgejo records for the exact merged commit.

`navigator jj push` follows the `cd.yml` push run and its jobs for the exact merge commit, then rests the working copy
on that merged `main`.

A pull request's `gate.yml` also dry-runs `seeds/`. A Project repository's workflows live in `.forgejo/workflows/` only,
and `navigator project gate` refuses a tracked `.github/workflows/` directory. In an older checkout,
`navigator project repository sync-skills` removes the scaffold-owned `.github/workflows/ci.yml`,
`.github/workflows/cd.yml` and `.github/CODEOWNERS`.

### The Project gate on Forgejo

`navigator project scaffold` writes `.forgejo/workflows/gate.yml` and `.forgejo/workflows/cd.yml`, and nothing under
`.github/`. `navigator project repository sync-skills` restores both files in any checkout. The gate workflow posts
`gate / gate (pull_request)`, the context `main`'s protection requires. The separate `cd.yml` workflow checks pushes to
`main` and publishes the result. The gate job enables OpenID Connect and checks out the pull request ref. It verifies
the pinned package's SHA-256, installs it from Forgejo, and runs `navigator project gate --ci`.

The CLI recognizes a Forgejo runner by `FORGEJO_ACTIONS=true`; Forgejo's runner also sets the `GITHUB_*` compatibility
variables. On Forgejo the CLI requests the ID token from `ACTIONS_ID_TOKEN_REQUEST_URL` and uses the document or seed
exchange for the command. Parallel jobs can receive the same token when Forgejo signs their run claims in the same
second. If Navigator reports that the token was already exchanged, the CLI waits one second and requests a fresh token
once. Each token remains single-use. Forgejo 15.0.9 runs a pull request on `refs/pull/<n>/head`, which the CLI and
verifier accept. A fork's pull request gets no ID token from Forgejo, so its live check is inconclusive.

Forgejo 17.0.2 signs Actions ID tokens with RS256 by default (`[actions] ID_TOKEN_SIGNING_ALGORITHM`). It uses its own
key at `<APP_DATA_PATH>/actions_id_token/private.pem`, which it creates on first use, separate from the `[oauth2]` JWT
secret. forgejo-runner 13.3.0 exports the request URL and token to every step, empty when the job did not opt in. The
KIND server and runner therefore need no extra setting. The runner must reach the Forgejo `ROOT_URL` and the Navigator
host, and it needs `git`, `curl` or `wget`, `sha256sum` or `shasum`, and `tar`. Navigator advertises a scoped CI API
path in the token response so the current runner CLI can keep using the same TLS host when the [firm access
boundary](app-access-boundary.md) is enforced.

The endpoint is disabled when these settings are absent or incomplete; invalid or partial opt-in fails closed and logs a
deployment configuration error. Production issuers use HTTPS. Navigator fetches discovery metadata from
`<issuer>/.well-known/openid-configuration` and accepts a same-origin JWKS endpoint only. Keep the Forgejo issuer,
audience, and workflow path in trusted deployment configuration; a Project manifest or caller-supplied repository cannot
select them.

The base/KIND and provider-neutral staging web manifests, plus the GKE web environment replacement patch, read these
optional keys from a deployment-created `navigator-forgejo-actions-oidc` ConfigMap in the `navigator` namespace. The
repository commits the references, not the ConfigMap or trust values. Its `issuer`, `audience`, and `workflow` keys map
to the corresponding `NAVIGATOR_FORGEJO_ACTIONS_OIDC_*` settings above. Create or update that ConfigMap through the
deployment's approved configuration process, then roll out `navigator-web`; the process reads trust once during router
construction. The GKE Forgejo staging/production overlays do not create or enable this Navigator trust ConfigMap. Verify
the rendered web Deployment before provisioning it. Removing the ConfigMap leaves the optional references unset and the
route disabled.

Forgejo signs the event, workflow, repository, reference, commit, and run identity. Navigator checks the gate on pull
requests targeting main and the configured workflows on main. New repositories have numeric owner and repository IDs in
their signed subject. Navigator checks both against the signed ID claims. Upgraded repositories can retain their earlier
subject format. The Project binding uses its registered repository URL. An operator must review a repository that is
deleted and recreated at that URL. Each Navigator process rejects reuse of a signed token until expiry. [Forgejo Actions
OIDC](https://forgejo.org/docs/v17.0/user/actions/security-openid-connect/)

## SSH public keys

Forgejo disables SSH authentication. Navigator retains the [SSH Public Key](glossary/ssh-public-key.md) registry to
identify and revoke previously provisioned keys. Removing a key or a Firm membership triggers reconciliation. The
operator can preview outstanding revocations with `hudson ops forgejo ssh-keys sync --dry-run`. Reconciliation removes
obsolete keys bearing the managed `navigator:` prefix, reports unmanaged keys by fingerprint, and leaves newly
registered keys unpublished.

The revocation worker reads `NAVIGATOR_FORGEJO_ROOT_URL`, `NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN` and a dedicated projection
at `NAVIGATOR_FORGEJO_IDENTITY_DIR/key-revocation/`. Bind the grant to its service account and the Forgejo integration
audience. Grant only the admin key-management and user-read permissions. Before deleting a managed key, the worker
verifies its own Forgejo login and finds the target account by exact email.

Human Git access uses HTTPS and Forgejo’s authorization-code flow. Configure the Git credential helper for the specific
Forgejo origin and sign in with the Person’s own account. The server registers the public `git-credential-oauth`
application, issues access tokens for one hour, and rotates a refresh token on use. Verify repository access with a
synthetic user before withdrawing an existing credential. Verify that the same credential fails after revocation. Git
commit signing and SSH server host identity have separate keys.

An operator who works across several Forgejo origins signs in once instead of once per origin. `navigator forgejo login`
signs in to Navigator, then asks `POST /app/api/forgejo/git-credential` for the Forgejo origin the checkout's `origin`
remote names (plus any `--forge` arguments). The door finds the session Person's Forgejo account by exact email,
replaces that account's single managed `navigator:git` access token (`read:repository`, `write:repository`), and returns
the fresh credential, which the CLI stores with a ten-minute `password_expiry_utc` through `git credential approve`.
Hosts whose cached credential is still push-ready are reused without a mint. The deployment stores nothing; the managed
token on the account is replaced at every mint, so an account never accumulates Navigator-minted tokens. Provision a
dedicated Forgejo account for the minting identity with user-token administration, bind a Generic JWT integration to it,
add its generated audience under `operator-git` in `NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES`, set
`NAVIGATOR_FORGEJO_OPERATOR_LOGIN` to that account's login, and roll the web deployment. The renderer sets
`NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR` to the mount containing `operator-git/binding.json` and its rotating token.
Existing manual configuration can use `NAVIGATOR_FORGEJO_IDENTITY_DIR` when the operator-specific setting is absent. The
reserved `navigator-admin` seat never mints. The deployment enforces the Forgejo-side token lifetime. The CLI's
ten-minute reserve bounds the locally stored copy. A fleet release does not mint: `navigator sync --bump` reuses the
lawyer's standing [`navigator-release` token](project-repositories.md#the-navigator-release-token) for each Forgejo
host. Navigator allows up to 30 seconds for each unattended Git credential lookup, including any configured helper
refresh. A timed-out lookup stops the helper and reports the Forgejo host and token recovery instructions.

Forgejo 17 accepts short-lived Kubernetes credentials through [Authorized
Integrations](https://forgejo.org/docs/v17.0/user/api/authorized-integrations/). Create one Generic JWT integration for
the observer, another for the controller, and a third for the release publisher. Each integration trusts the exact
Kubernetes issuer and uses an equality rule on the full service-account subject, including its namespace. The issuer
must publish discovery and HTTPS signing keys on the same host. Copy each integration's generated audience into its
matching deployment. Grant the observer Actions read access to the intended repository. Grant the controller only the
runner operations in its selected scope. Before rollout, verify a successful read, a rejected write by the observer,
rejection outside each grant's scope, and denial after expiration and revocation.

## Repository policy

Project repositories live on Forgejo, and the Forgejo commands below govern them. Where Forgejo cannot express a rule
directly, fail closed with an explicit tested equivalent rather than silently weakening policy. Keep private Project
defaults separate from the open-source governance of Navigator's own repository.

Protect each Project repository's `main` with the context the generated gate posts:

```bash
hudson ops forgejo setup <owner/repository> --url <origin> --check-context 'gate / gate (pull_request)' --dry-run
```

The dry run reads the repository and its `main` protection and lists drift without writing. Governance reads require the
repository's `private` field to be `true`; a public repository or missing privacy metadata stops setup, verification,
and merge scheduling for human inspection. These commands never change repository visibility. Remove `--dry-run` to
protect `main`, apply squash-only settings, and verify the readable controls. A second run reports that those controls
already match. Additional branch-protection rules require review before reconciliation or scheduling, so a wildcard rule
cannot silently override the checked `main` rule. The Git OAuth helper supplies the operator credential. Confirm the
context against a real gate run on that installation. The reconciler requires checks, signed commits and pull requests,
applies protection to repository administrators (not to an instance administrator's forced merge), requires zero
approving reviews, and blocks merges while a review requests changes. Forgejo enforces that review state at merge time,
including after auto-merge has been scheduled.

`hudson ops forgejo auto-merge <owner/repository> --url <origin> --check-context <context> --pull-request <number>`
re-reads the protection and refuses drafts, closed pull requests, a base other than `main`, or policy drift. It requests
a squash merge when checks succeed, supplies the pull request's title and body, and requests head-branch deletion. When
the required context has already succeeded on the pinned head, it requests that merge immediately instead: Forgejo
15.0.9 re-evaluates a scheduled merge only on a later status, review, or base push, so a schedule placed after the gate
passed would wait indefinitely. Forgejo still enforces protection on the immediate merge. A successful response confirms
request acceptance; the public API has no scheduled-merge read-back field. Forgejo must have its signing key provisioned
before it can merge into a branch requiring signed commits.

Before scheduling, the command pages through the pull request's reviews and checks every reported code-review comment.
It proceeds only when Forgejo returns each comment's resolution state and every comment is resolved; missing counts,
truncated responses, or unknown response shapes keep auto-merge off. This is a point-in-time check when the request is
scheduled. Forgejo 15 does not expose a native protected-branch rule that rechecks conversation resolution as new
comments arrive, so this guard alone does not provide race-free unresolved-thread enforcement. Keep that limitation in
the migration gate until the installation has a tested mechanism that enforces the condition through merge time. The
separate rejected-review rule does not resolve this gap: it blocks a review that requests changes, but does not require
inline conversations to be resolved.

`hudson ops forgejo schedule-open <owner/repository> --url <origin> --check-context <context>` is a run-once operator
command for one explicitly selected repository. It discovers every open pull request before writing, rejects incomplete
pagination, changed reported totals, duplicate numbers, and malformed entries, then re-reads each eligible pull request.
It schedules only when the head is unchanged, the PR is open and targets `main`, the review conversations pass, and the
required-check and repository-policy guards pass. Forgejo receives the same merge request as `auto-merge`: scheduled
while checks are pending, immediate once the required check has passed. Drafts and non-`main` bases are reported as
skips; conflicts and per-pull-request failures are reported as structured JSON outcomes and return a nonzero exit
status. Run these operator commands on the trusted host.

These commands cover the merge policy. A trusted PR-open event trigger, merge-time resolved-thread enforcement, and
automatic branch cleanup on closure each need their own tested control. Forgejo 15.0.9 accepts `allow_manual_merge` and
`autodetect_manual_merge` writes but omits them from repository reads; every explicit non-dry apply writes both off,
including when readable settings already match, and read-back convergence covers only the fields the API exposes. These
unverified controls require behavioral proof before cutover.

The KIND smoke proves the merge path against synthetic workflows, not the Project gate. A synthetic gate's own `gate /
gate (pull_request)` context becomes the required check. Then a ready, signed, green pull request scheduled by
`schedule-open` squash-merges itself. The squash commit is Forgejo-signed and carries the PR's title and body, and the
head branch is deleted. A `push` workflow then runs on the merge commit. A red pull request stays open through an
immediate merge and the owner's forced merge; a draft is refused until it is marked ready. Signed direct pushes by the
owner and an administrator, and an Actions job-token push, are rejected. See [Forgejo on
KIND](forgejo-kind.md#the-smoke). The run depends on an instance signing key and signed history. Forgejo signs permitted
initial commits, source edits and merges without separate human key or authenticator enrollment. A deployment cannot
merge into signed-commit `main` until its instance signing key is provisioned through the service secret path above.
Forgejo 17.0.2 lets an instance administrator's forced merge skip branch protection regardless of `apply_to_admins`
([`services/pull/check.go`](https://codeberg.org/forgejo/forgejo/src/tag/v17.0.2/services/pull/check.go)), and the KIND
run observed a site administrator force-merging a red pull request. Keep site administration out of operator and bot
identities until a tested control closes that path. The smoke does not run the Project gate itself: the KIND runner
cannot reach the port-forwarded `ROOT_URL` or a seeded Navigator, and the release binaries are built for x86-64 Linux. A
unit test checks that the generated gate posts the required context. The smoke also does not prove a trusted PR-open
trigger, a dedicated scheduling bot account, or branch deletion on closure without merge.

Each Firm is one Forgejo organization, named by its `firm.slug`, and each Project it owns is one repository beneath it,
named by its immutable `code`: `<firm-slug>/<project-code>` (`store::firms::forgejo::repository_path`). See
[Firm](glossary/firm.md) for how the slug is derived, reserved, and kept unique. Brands are storefronts, not namespaces.
`hudson dev forgejo smoke` creates a seeded synthetic Firm's organization and Project repository and checks the API
returns exactly that path. Concurrent creation, moves, and tenant isolation still need tests. Forgejo is one parallel
service per installation, not a single central organization shared between installations.

### Firm organizations

The installation sets `DISABLE_REGULAR_ORG_CREATION`, so a Firm user's `POST /api/v1/orgs` is refused with `403`. An
existing Firm's organization is provisioned through Navigator instead:

```bash
hudson site firm provision-forgejo <firm-slug> --host <deployment host>
```

The verb resolves the Firm from the Firm directory, which lists each visible Firm's `slug`, and posts to
`/app/api/firms/{id}/forgejo-organization`. Owner, or an Admin whose Firm membership admits `manage_membership`, may
call it. The web process then works through `store::firms::forgejo_organization::provision`:

1. Reads the Firm's own projected Forgejo identity and asks Forgejo which account it authenticates.
2. With the provisioning identity, creates the private organization named by `firm.slug`, or adopts it when it exists,
   and makes it private if it is not.
3. Adds the Firm's account to the organization's owners team, unless it is already there.
4. Records the result in the PostgreSQL `firm_forgejo_organization` row: one row per Firm, `provisioned_at` from the
   first run, `reconciled_at` from the latest.

A re-run creates nothing and adds nobody twice. A name held by a user account is refused with `409`, and nothing is
renamed or suffixed. The Firm's account can then create or copy the Firm's Project repositories into the organization
with the Firm's own token.

The organization provisioner has a separate Generic JWT grant on a dedicated account with site administration and
`write:organization` and `read:user` scopes. Each Firm's repository identity belongs to its own organization. Pin each
grant to the exact Kubernetes issuer, subject and generated audience. Keep the organization and repository duties in
separate grants. Mount the kubelet's rotating ten-minute token as `token` beside an operator-owned `binding.json`
containing `origin`, `issuer`, `subject`, and `audience`. Under the absolute path configured by
`NAVIGATOR_FORGEJO_IDENTITY_DIR`, use `provisioner/` for organization administration and the immutable Firm UUID as the
directory name for each Firm's credential. Mount only the identities a workload needs. Verify scopes with a synthetic
organization before enabling a grant in the deployment repository. A missing grant stops the operation.

For release-managed web deployments, set `NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES` to a JSON object with the trusted
`issuer` and an `audiences` map keyed by `provisioner` and the Firm UUIDs. Set `NAVIGATOR_FORGEJO_ROOT_URL` to the
Forgejo HTTPS origin. The release renderer mounts the separate bindings and ten-minute tokens on `navigator-web`. Each
generated audience must belong to its intended integration and exact web service account.

A repository-provisioning account can use a Forgejo team with repository creation enabled and access to selected
repositories. Firm organization reconciliation grants the configured Firm account organization ownership. Use it when
you intend to grant that membership.

Set `NAVIGATOR_FORGEJO_PROJECT_TEAM_IDS` in the deployment record to a JSON map from immutable Firm UUIDs to their
dedicated Forgejo team IDs. Each team must grant read access to selected repositories in its Firm organization. The
organization provisioner grant needs permission to read the organization's repositories and change the team's repository
list. Project setup and fleet delivery reconcile the team's repository access from open and pitch Project records. The
fleet preview reports missing membership and points to Project setup.

The daily Git backup reports every repository that matches no Project of its Firm. Set
`NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES` in the deployment record to a JSON map from Firm UUIDs to the names of
repositories that hold no Project, such as a Firm Rules Repository. The backup counts those names separately and raises
no alert for them. It does not bundle them. The Firm Library needs no entry. A listed name that matches a Project is
backed up as that Project.

Deployment Actions defaults off. The KIND tier runs one runner (Forgejo Runner 13.3.0, pinned by digest in
`k8s/forgejo/runner/`) on the `host` executor to prove registration and a workflow run; it is not an isolation boundary.
Before enabling Actions in a deployment, establish isolated, ephemeral execution for Project workflows, restrict
repository write credentials to the owning Project, deny untrusted pull-request secret access, and test that another
Brand/Project cannot read its source or publish its artifacts. Do not mount the host Docker socket or use privileged
shared runners in the Navigator/PostgreSQL trust boundary. Preserve artifact provenance, workflow references, retries,
and existing Project publisher behavior during migration.

### Firm rules repository reader

Use a dedicated non-administrator Forgejo service account with read access to the one private rules repository. On that
account create a Generic JWT Authorized Integration with `read:repository` limited to the exact repository. Set the
issuer to the cluster's Kubernetes issuer and use `eq` on the full `sub` claim. Add nested `nest` rules for
`kubernetes.io` and `serviceaccount`, with an `eq` rule on `uid` using the immutable UID of the `navigator-web`
Kubernetes ServiceAccount.

Set `NAVIGATOR_FORGEJO_RULES_IDENTITIES` in the reviewed deployment configuration to a JSON object keyed by Firm UUID.
Each value has `repository` (`owner/name`), `issuer`, the integration's generated `audience` and `service_account_uid`.
Hudson renders the binding and a read-only ten-minute projection into `navigator-web`. The binding uses the deployment's
Forgejo origin and the web ServiceAccount's subject. Verify a private read and the denial of another private repository,
writes, a different issuer, audience or UID, and an expired credential. Repeat after a staging rollout and compare the
synced Firm skills to Forgejo's exact `main` revision. Apply the production configuration after that proof, then revoke
the transitional grant once the replacement passes there.

## Disposable repository runners

`hudson ops forgejo runner-once <owner/repository>` registers a repository-scoped ephemeral runner through the Forgejo
API, then starts the pinned runner image in a fresh Kubernetes Job. The operator uses the Git OAuth helper and supplies
`--url <https-origin>`, `--context <context>`, `--runner-namespace <namespace>`, and the job's egress: repeated
`--egress-host <name>` (resolved to its current public IPv4 addresses at launch) or `--egress-ip <public-ipv4>`. Pass
the Forgejo and Navigator hosts; nothing else is needed. The operator credential stays on that host; the pod receives
only its own single-job runner credential. Organization and global runner scopes are refused.

Use a dedicated namespace with restricted Pod Security admission and a NetworkPolicy-enforcing cluster. Verify actual
denial of metadata, Kubernetes API, database, object-store and other internal endpoints before declaring the namespace
with `navigator.neonlaw.org/runner-network-policy=enforced` and `pod-security.kubernetes.io/enforce=restricted`. The
label records the operator's verified configuration; it does not enable network enforcement. The command refuses
preexisting broad policies because Kubernetes adds their permissions together.

Only the resolved or supplied public IPv4 destinations on TCP 443, the cluster's `kube-dns` pods on TCP/UDP 53 and one
`NodeLocal` DNS address on TCP/UDP 53 are allowed. Private addresses, metadata addresses and CIDRs are refused; a host
that resolves to any of them is refused outright. Each address is a `/32`, so egress never widens to a range.

The DNS address defaults to `169.254.20.10`, GKE's NodeLocal DNSCache listener, which GKE writes into every pod's
resolver configuration. The `kube-dns` pod selector never matches that link-local address, so without it the runner
cannot resolve anything on GKE. For another NodeLocal DNS topology, pass `--dns-ip <cluster-dns-ipv4>` from the runner
pod's resolver configuration. Either way the policy adds only that exact `/32` address on TCP/UDP 53; it grants no
metadata HTTP access. Metadata endpoints, CIDRs and non-unicast DNS addresses are refused.

Each Job gets its own unannotated service account without an API token, read-only root filesystem, bounded ephemeral
work and temporary volumes, and no host, persistent or Docker-socket mounts. Registration read-back must confirm the
same repository-scoped ephemeral runner before the suspended Job starts. The Job has no retries, a thirty-minute
deadline and a five-minute completed-Job TTL. The Secret, service account and policy belong to the Job for garbage
collection. The runner executes `one-job --wait`; after it exits successfully, the API must show that Forgejo removed
its registration. Runner completion does not mean the workflow passed: inspect that exact workflow result separately.

The runner retries a failed Job status read twice, within the original deadline.

Normal success and failure remove both the registration and Job. An interrupted operator process prints the Job name and
numeric registration ID needed for recovery. Repeat the same command with `--cleanup-registration <id>` and
`--cleanup-job <exact-job-name>`, omitting egress arguments, to remove only that invocation's resources. A Job deadline
or TTL does not remove an idle server registration; run recovery cleanup after an interrupted invocation.

`runner-once` is the operator's hand tool. The runner controller below starts the same Job automatically. The KIND smoke
keeps its separate shared runner for synthetic fixtures. Server-enforced ephemeral registration and one-job execution
are documented in the [Forgejo 15 security
guide](https://forgejo.org/docs/v15.0/admin/actions/security/#ephemeral-runners) and [registration
guide](https://forgejo.org/docs/v15.0/admin/actions/registration/#runner-modes).

### Releases come from Forgejo's own package registry

Generated workflows install the release `navigator.yaml` pins from Forgejo's generic package
`<forgejo>/api/packages/navigator/generic/navigator/<version>/navigator-<version>-linux.tar.gz`, and verify it against
the `.sha256` beside it. A runner therefore never reaches GitHub, whose front-end and release-asset addresses rotate.
`navigator forgejo release mirror --url <forgejo> --version <tag> --host <site>` asks the site to publish under an
unscoped Navigator Owner session. The site matches the Forgejo origin to its deployment, downloads the published archive
and checksum, verifies the archive and uploads both with its dedicated publisher identity. An invocation without
`--host` can use Git OAuth directly and uses the site session when Git OAuth cannot read the release organization. The
current Project host or the sole stored site login identifies that site. Publication is idempotent.

For each site that publishes releases, create a Forgejo Generic JWT integration on a dedicated account with package
write access in the public `navigator` organization. Bind it to the deployment issuer and the exact
`system:serviceaccount:<namespace>:navigator-web` subject. Add its generated audience under `release-publisher` in the
`audiences` map of `NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES`, set `NAVIGATOR_FORGEJO_ROOT_URL` to the forge origin, and
roll the web deployment. The renderer mounts `release-publisher/binding.json` and its rotating ten-minute `token` under
`NAVIGATOR_FORGEJO_IDENTITY_DIR`. Use a distinct audience for the standing runner publisher.

The deployed controller mirrors its own release as soon as it starts, including when the queue is empty. It also mirrors
any missing release pinned by a waiting job before starting its runner.

### Runner controller

`hudson ops forgejo runner-controller` starts a disposable runner for every queued job, so no Forgejo pull request waits
for a person. It runs as one Deployment in the application namespace
([`runner-controller.yaml`](../examples/deploy/k8s/gke/forgejo/runner-controller/runner-controller.yaml)), with a
dedicated service account. Kubernetes projects a ten-minute token into the controller. The controller opens the token
file on each request. The controller also receives a separate ten-minute release publisher grant. A missing or expired
credential stops the corresponding authenticated operation. Every 5 seconds the controller:

1. **Prepares the deployed release.** The publisher mirrors the archive and checksum pinned by the deployment. It
   verifies an existing mirror against the published checksum and retries a failed publication on its next tick.
2. **Recovers leftovers.** A finished runner Job that no live launch owns is removed with its registration two minutes
   after it finished. Each Job carries its registration ID and repository as annotations for exactly this. A
   `forgejo-job-*` registration with no Job on two ticks in a row is deleted. After the controller is killed mid-job,
   the next process removes everything once that job finishes.
3. **Reads the queue.** The controller lists waiting jobs in its selected scope.
4. **Mirrors releases.** It mirrors the release each waiting run's `navigator.yaml` pins into the package registry, if
   it is not there yet. A mirror failure defers new launches for that repository until the next tick.
5. **Launches.** For each repository it starts one runner per waiting job, minus its own runners that have not picked
   a job up yet. So two ticks never start two runners for one job. `--max-runners` (default 4) caps the total.

Each launch is the `runner-once` Job, unchanged: a repository-scoped ephemeral registration, a per-Job service account
without an API token, a read-only root filesystem, no host or Docker socket, `/32` egress to the `--egress-host`
addresses resolved at launch, a thirty-minute deadline and a five-minute TTL. The controller talks to the Kubernetes API
with its own service account. Its Role reaches only `navigator-forgejo-runners`: Jobs, and creating Secrets, service
accounts and NetworkPolicies. Its ClusterRole reads that one namespace object. The token stays in the controller and
never enters a job pod. `--once` runs one tick, waits for its runners and exits. `--context` drives a cluster through
`kubectl` from an operator host instead.

Set `--owner <organization>` to serve every private repository of a Firm's organization. The controller reads that
organization's queue, discovers its repositories every ten minutes, and launches, observes and recovers only inside it,
so a new Project repository is served with no allowlist edit. Every waiting job counts. A repository that predates the
Forgejo workflows gets them, and loses its scaffold-owned `.github/` files, through
`navigator project repository sync-skills`. The credential needs runner administration on the organization's
repositories.

To enable the standing controller, set `NAVIGATOR_FORGEJO_RUNNER_OWNER`, `NAVIGATOR_FORGEJO_RUNNER_AUDIENCE` and
`NAVIGATOR_FORGEJO_RELEASE_PUBLISHER_AUDIENCE` in the deployment configuration. Limit the dedicated publisher account to
package-write access in the public release organization. Provision the public release organization before enabling the
controller. Hudson reconciles the controller and the runner namespace with the reviewed release manifests. The fleet
release command reports an exact-head review held for a waiting runner and whether the pinned package is readable.
Controller events report publication failures, including an unavailable or refused publisher.

`--repository <owner/repository>` instead narrows the controller to one private repository, such as the synthetic
canary. The controller verifies the exact private repository and retains its numeric identity. It uses that repository’s
queue and runner registration endpoints. It launches and observes only that repository and recovers only Jobs and
registrations attributed to it. Registrations without repository metadata require explicit operator cleanup.

Forgejo 17.0.2 re-runs a run or one job through `POST /api/v1/repos/<owner>/<repository>/actions/runs/<run>/rerun` and
`.../actions/jobs/<job>/rerun`; the controller picks the re-queued job up within one tick. Pushing a new commit also
starts a fresh run.

### Queue alerts on staging

Deploy the [queue observer](../examples/deploy/k8s/gke/forgejo/queue-observer) beside the runner controller. It polls
one private synthetic repository using its own projected service-account token every 20 seconds. The Pod has no
Kubernetes API token. It emits run numbers and queue ages for waiting runs and run numbers for recent failed CD runs on
`main`. The Project gate runs only on pull requests, so its failures stay on the pull request. Each poll replaces the
sample. The observer keeps collecting if the controller stops.

Set the `repository` key of the `navigator-forgejo-queue-observer` ConfigMap in the application namespace to the exact
synthetic `owner/repository` before deploying the observer.

Set the same staging Forgejo origin without a trailing slash in the observer and the [Dash0
rules](../examples/deploy/k8s/observability/dash0-forgejo-check-rules.yaml). The waiting and failure alerts link to the
exact run. Use the staging dataset and the existing Slack route for the `forgejo_actions` workflow label.

### Reading a run's log

`hudson ops forgejo logs <owner>/<repository> --run <n> --url <forgejo>` prints every job log of run `<n>`, the number
on the run's page. The verb resolves the number to the run's API id and reads each job's log at
`/api/v1/repos/<owner>/<repository>/actions/jobs/<job>/logs` with the operator's Git credential, so it needs no cluster
access. With `--context <context>`, a log the API does not serve is read through `kubectl exec` into
`navigator-forgejo-0`; a job that is still running has no file there yet. From a Project checkout, `navigator jj runs`
lists, reads and re-runs the same runs. Shared telemetry records the run number and outcome so an authorized operator
can find the job in Forgejo. See [observability](observability.md#forgejo-actions).

## Git bundle archive and restore

`hudson ops forgejo archive <local-mirror> <object-key> <receipt-path>` creates a bundle from a stable bare mirror,
uploads it with GCS's create-only generation precondition, downloads that exact generation, checks its byte count and
SHA-256, and restores every ref and the default branch into a fresh mirror before writing the receipt. Set
`NAVIGATOR_FORGEJO_ARCHIVES_BUCKET` to the locked bundle bucket `hudson ops gcp setup` provisions from
`--forgejo-archives-project-id` and `--forgejo-archives-bucket` ([archive buckets](environments.md#archive-buckets)) and
use a unique capture UUID in the object key. Name the create-only writer's credential file with
`NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS` and the read-only verifier's with
`NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS` ([archive buckets](environments.md#archive-buckets)). The pod's own
Workload Identity is never the uploader. Only the verifier reads back the exact generation. The receipt describes an
object generation and the refs it restores. Keep it with the archive under the same access controls.

`hudson ops forgejo restore <receipt-path> <new-mirror-path>` downloads the receipt's exact generation, verifies the
digest and bundle integrity, and publishes a fresh bare mirror only after all ref hashes and the default branch match.
The object key and receipt data may disclose repository information; command status prints only whether verification The
verifier reads the locked retention policy and checks both identities’ effective permissions. Changing an existing
deployment requires approval for inherited grants, verifier impersonation, credential projections, and removal of old
bindings. Restore publishes the mirror with an atomic no-replace rename on Linux and macOS.

### Firm backup coverage

Publish the verification receipt with `hudson ops forgejo archive <mirror> <key> <local-receipt> --publish-receipt`. Use
the object key `forgejo/<firm-id>/<project-id>/<capture-id>.bundle` with a new UUID for each capture. The command writes
the immutable companion `<key>.receipt.json` after restore verification. If publication fails after the local receipt is
saved, retry with the same arguments and receipt to resume publication.

Run `hudson ops forgejo verify-backups --host <host> --firm <firm-id>` with a Firm administrator's Navigator session and
GCS reader credentials. The command uses the Firm's authorized Project inventory, including closed Projects, and checks
the latest receipt for each nonempty Forgejo repository. It reads the exact bundle and receipt generations from the
locked bucket, checks the size and digest, and restores all captured refs and the default branch in a disposable local
mirror. GCS bundle creation time determines the 26-hour freshness limit.

The output contains counts. Missing, stale, invalid, and failed verification results exit nonzero, as do recent receipts
outside the Project inventory. Empty repositories, Projects without a provisioned repository, and Projects whose
recorded source is GitHub and have no visible Forgejo repository each get an explicit disposition. The DBOS recovery
schedule owns recurring capture. This command is the read-only coverage check.

## Evidence

[`forgejo-postgres.yml`](../.github/workflows/forgejo-postgres.yml) renders both GKE overlays and runs `hudson dev
forgejo up` and `smoke` on a task-owned KIND cluster: TLS and database isolation, closed registration, email-domain
admission, OIDC-only sign-in, git clone and push, an Actions run, and retention across pod deletion and scale-to-zero.
[Forgejo on KIND](forgejo-kind.md) lists every check. GKE storage provisioning, a deployment's identity-provider
registration, and Actions isolation require separate evidence.

Sources:

- [Article](https://nickcunningh.am/blog/how-to-setup-and-configure-forgejo-with-support-for-forgejo-actions-and-more)
- [Forgejo configuration](https://forgejo.org/docs/latest/admin/config-cheat-sheet/)
- [Database preparation](https://forgejo.org/docs/latest/admin/installation/database-preparation/)
- [Actions deployment security](https://forgejo.org/docs/latest/admin/actions/security/)

## Move a Firm organization

During a maintenance window, pause provisioning, Project repository edits and pushes for the Firm. Drain its Actions
jobs and update any deployment-specific runner filters, mirrors and trust policies that pin the owner. Keep the previous
values in the private change record. Confirm the installation, Firm UUID, Forgejo origin and numeric organization ID.
The command uses the installation's PostgreSQL migration role, `NAVIGATOR_FORGEJO_ROOT_URL`, and the organization
owner's Git OAuth credential. It requires organization write, user read and access to the bound repositories.

```bash
hudson ops forgejo rename-organization --firm "$firm_id" --from "$old_slug" --to "$new_slug" --organization-id "$org_id"
```

If the existing organization has a different name from the recorded Firm slug, add `--forgejo-from
"$current_organization"` to the preview, application and recovery commands. Confirm its provider ID and an existing
Project URL or provisioning record binds it to the same Firm. The receipt retains both original names. A second account
or conflicting Project under either source requires reconciliation before the move.

Use `--adopt-existing` when the destination already serves the Firm's recorded numeric organization ID. The preview
shows the metadata and Project URLs that will change. An old repository URL must still resolve to the verified
destination repository. With `--apply`, adoption records the move and changes Navigator's bindings without renaming
anything in Forgejo.

Append `--apply` to record the intent and rename. If the connection drops, repeat the same command. It checks each
repository's numeric ID at the new path before committing the Firm slug, recorded organization and Project URLs. An
unprovisioned Firm keeps its provisioning status. Run the preview again to verify completion, update checkout remotes
and prove a signed push and its deployment before reopening writes. For a move that began with one shared name, preview
and apply the reverse move in a maintenance window. A move that began with two names records both for recovery. Resume
an interrupted move to the approved destination.
