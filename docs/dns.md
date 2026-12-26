# DNS — pointing your instance at a real domain

DNS is **not required** to run Neon Law Navigator. `web` boots, serves the portal, and self-tests against nothing but
the store and storage — the KIND loop and every worked example use `your-domain.example`, and `hudson ops gcp setup`
provisions compute, data, and a static IP but **never touches DNS**. DNS is the last-mile of a public deploy: it makes
the instance reachable at a real hostname and wires mail. This page is the recipe, and the tools you use to apply it.

DNS is also **provider-agnostic**. The record model lives behind the `DnsProvider` trait in `deploy/src/devx/dns.rs`;
DNSimple is the shipped implementation and the provider Neon Law runs, but the app never dials it at runtime, and a fork
can point the same records at Cloud DNS or Route 53 without changing a line of application code. DNS sits *above* the
env-var interface — see [`third-party-integrations.md`](third-party-integrations.md).

## The three jobs DNS does for a deploy

1. **Reach the instance.** A `www` `A` record → the static gateway IP you reserved during provisioning.
2. **Redirect the apex to `www`.** A DNSimple `URL` record 301s a bare `neonlaw.com` to `https://www.neonlaw.com`, so
   the instance only ever serves `www` (and `workflows`) — the apex never reaches your cluster.
3. **Wire mail — two independent lanes.** Human mailboxes (Google Workspace) and application mail (SendGrid) coexist on
   one domain by living on different records: human mail on the apex `MX`, application inbound on a `parse.` subdomain.

## Provision it with one command

`hudson ops dns setup` reconciles the whole record set through DNSimple. Every group is opt-in via a flag, so the same
command serves a greenfield fork and Neon Law's live topology. By default it prints a read-only preview of the exact
record and apex-certificate changes. It applies nothing without `--apply`; `--dry-run` remains an explicit preview alias
and cannot be combined with `--apply`. It reads four environment variables — three deployment/provider coordinates and
the DNSimple-specific token:

```bash
export DNS_ZONE=your-domain.example        # the domain to configure (or pass --domain)
export DNS_ACCT=<your-account-id>          # DNSimple account id — see `dnsimple accounts list`
export DNS_SIMPLE=<token>                  # secret; `DNSIMPLE_API_TOKEN` is a legacy alias
export NAVIGATOR_GATEWAY_IP=<gateway-ip>   # resolved address, not the GCP resource name

hudson ops dns setup \
  --redirect-apex-to-www \
  --google-workspace \
  --google-site-verification <token> \
  --sendgrid \
  --dkim-target <s1-target> \
  --dkim-target <s2-target> \
  --sendgrid-link-brand <label>=<target> \
  --spf-include amazonses.com \
  --dmarc none
```

Review the listed `CREATE`, `UPDATE`, and `UNCHANGED` entries. The exact plan is printed before any mutation. Then add
`--apply` to run that plan. Previews read records and certificate state, but make no record or certificate changes.

The staging deployment serves `www.navigator.law` and `www.neonlaw.com` on its gateway address. Point both names there
before a release that lists them: the release readiness check proves each host. It holds only sample matters and shows
the sample-matters banner on every page. The production deployment serves `www.guiebshook.com` — the Firm — as its
public host, every other Brand's `www` host on its own gateway address. No Brand has a `staging.` host. The separate
`neonlaw.org` zone is served by the redirect service, which sends both its apex and `www` host to the corresponding path
on `https://www.neonlaw.com` with a 301.

| Hostnames | Deployment | DNS target |
| --- | --- | --- |
| `www.navigator.law` and `www.neonlaw.com` | the staging deployment | its `<prefix>-gateway-ip` |
| `www.guiebshook.com` | the production deployment | its `<prefix>-gateway-ip` |
| every other Brand's `www` host | the production deployment | its `<prefix>-gateway-ip` |
| `neonlaw.org` / `www.neonlaw.org` | the redirect service | `https://www.neonlaw.com` (path-preserving 301) |

The `neonlaw.com` apex is not a deployment entry: it carries a `URL` record that 301s to `https://www.neonlaw.com`,
which is a record inside the zone. It is the Apex→www row of the record table below. It must not appear on a GKE
`ManagedCertificate`: the name does not resolve to the load balancer, and a Google-managed certificate stays in
`Provisioning` until every listed name validates. The `neonlaw.org` zone has its own host-dispatched redirect service so
deep links survive the domain migration.

`DNS_ACCT` is the DNSimple account that holds the zone. Read it from `dnsimple accounts list` — a user token can span
several accounts, and a command run against the wrong one fails with `Zone not found` rather than a permission error,
which reads like a typo in the domain. Confirm it before a run with that command, or with the API directly:

```bash
curl -s -H "Authorization: Bearer $DNS_SIMPLE" -H "Accept: application/json" \
    https://api.dnsimple.com/v2/accounts
```

DNS remains outside the deployment tree and outside GCP provisioning: keep `DNS_SIMPLE` as an operator-local credential,
use the DNSimple CLI for the reviewed zone transaction, and never copy an account-wide token into a deployment config.
The exact commands and gateway address are in the Operating the Navigator workshop.

The default invocation is a preview. Add `--apply` to perform the printed plan; `--dry-run` is retained as a preview
alias for older commands, and combining it with `--apply` is an error. Each flag maps to one record group:

| Group | Records | Flag |
| --- | --- | --- |
| Reachability | `www` / `workflows` `A` → gateway IP | `--gateway-ip` / `--host` |
| Apex→www redirect | apex `URL` record → `https://www.<zone>` | `--redirect-apex-to-www` |
| Human mail | apex `MX` `smtp.google.com` + SPF `_spf.google.com` | `--google-workspace` |
| Domain verification | apex `google-site-verification` `TXT` | `--google-site-verification` |
| Application inbound | `parse.` `MX` `mx.sendgrid.net` + SPF `sendgrid.net` | `--sendgrid` |
| Application outbound | `s{1,2}._domainkey` DKIM + link-branding `CNAME`s | `--dkim-target` / `--sendgrid-link-brand` |
| DMARC | `_dmarc` `TXT` | `--dmarc` / `--dmarc-rua` |

Two properties make it safe to re-run. It is **idempotent**: against a domain that already has the records, every line
reports `UNCHANGED` and no mutations are made; a single-valued record whose content drifted is shown as `UPDATE` and
patched in place with `--apply`, and a missing member of a multi-valued set (the apex `A`/`AAAA` groups) is shown as
`CREATE`. And it is **additive** — it never deletes a record it does not manage, so a `_twilio` verification or a CAA
record you added by hand is left untouched.

The same fail-closed rule applies when a managed host is migrating from a DNSimple `URL` redirect or `CNAME` to the
gateway `A` record. The command names the conflicting record type and stops. List that exact name, verify the returned
record id, delete only the obsolete redirect, and rerun the dry-run:

```bash
DNSIMPLE_TOKEN="$DNS_SIMPLE" dnsimple records list "$DNS_ZONE" \
  --account "$DNS_ACCT" --name www
RECORD_ID="replace-with-verified-record-id"
DNSIMPLE_TOKEN="$DNS_SIMPLE" dnsimple records delete "$DNS_ZONE" \
  "$RECORD_ID" --account "$DNS_ACCT"
```

### Bringing a registered brand host online — `hudson ops host setup`

Once a host is registered in `views::brand::BrandKey::hosts` and that release has shipped, one command does the rest:

```bash
hudson ops host setup --host iep.neonlaw.com --deployment <name>
hudson ops host setup --host iep.neonlaw.com --deployment <name> --apply
```

1. **DNS:** an `A` record for the host's label in its zone, pointed at the gateway the deployment's own public host
   resolves to (or `--gateway-ip`). Preview unless `--apply`.
2. **Certificate:** a real TLS handshake and the brand's own page. Every registered host is already on the Firm
   `ManagedCertificate` and Ingress `ops ship` renders, so a failure here means the release has not shipped or issuance
   is still pending, about 15 minutes after DNS resolves.
3. **Sign-in:** `/auth/login/oidc` on the host must detour to the deployment's callback origin and name the host as
   `return_host`. `/auth/login` itself renders the brand's own sign-in page. A client's sign-in is handed back to the
   host for its own portal session ([per-host sign-in](oidc.md)), so no identity provider needs a new redirect URI. The
   host serves no `/app`; lawyers work on the firm's host.

It exits nonzero until all three are ready and is safe to rerun.

### Moving a live hostname onto a deployment

Repointing a zone that already serves a site is a cutover with a TLS gap, because the Google-managed certificate covers
exactly `NAVIGATOR_PUBLIC_HOST` and cannot be issued until DNS already resolves to the load balancer. Order matters:

1. Set `NAVIGATOR_PUBLIC_HOST` and `NAVIGATOR_WORKFLOWS_HOST` in that deployment's `config.toml`, then
   `ops ship --deployment <name>`, so the `ManagedCertificate` resources request the new hostnames.
2. Delete any conflicting record at `www`. `ops dns setup` refuses to add an `A` record where a `CNAME` exists and will
   not delete one for you—that deletion is a reviewed operator action, and it takes the current site off the air.
3. Point `www` and `workflows` at the gateway IP with `ops dns setup --apply`.
4. Wait for first issuance—roughly 15 minutes from the moment DNS resolves. The HTTP-01 challenge is served over plain
   HTTP, so do not enable the FrontendConfig's `redirectToHttps` until the certificate first reports `Active`.
5. If `NAVIGATOR_PUBLIC_HOST` itself moved, register the new origin's `/auth/callback` as an authorized OAuth redirect
   URI before expecting sign-in to work. A brand host needs no registration: its sign-in goes through the existing
   callback.

Between steps 2 and 4 the hostname serves a certificate error. Schedule it deliberately rather than as a side effect of
a release.

The per-domain SendGrid and Google secrets — the DKIM/link-branding `CNAME` targets and the site-verification token —
come from SendGrid's Domain Authentication wizard and Google's Admin console. The command takes them as flags and
**never invents them**. (`cargo run -p hudson -- ops dns setup …` is the same command from a source checkout.)

## By hand, or on another DNS provider

If you manage DNS yourself or run a different provider, the same records are standard. The DNSimple-native tool is the
`dnsimple` CLI — `brew install dnsimple/dnsimple/dnsimple`, then authenticate:

```bash
dnsimple auth login                            # browser flow; stores a named context
echo "$DNSIMPLE_TOKEN" | dnsimple auth login --with-token   # headless / CI: token on stdin
```

Set the coordinates as shell variables first — don't paste literals into the commands. `ZONE` is the domain you are
configuring; `ACCT` is your DNSimple account id, which you read from `dnsimple accounts list` (a user token can span
several accounts, so pick the one that holds the domain); `NAVIGATOR_GATEWAY_IP` is the resolved address of the static
IP you reserved during provisioning, the same variable `ops dns setup` reads:

```bash
ZONE=your-domain.example              # the domain you are configuring
ACCT=<your-account-id>                # from `dnsimple accounts list`
NAVIGATOR_GATEWAY_IP=<gateway-ip>     # gcloud compute addresses describe <name> --global --format='value(address)'
```

Every address, token, and vendor target below is a deployment coordinate rather than a fact about Navigator, so each one
reads from the environment. That is what lets this page be published: a fork substitutes its own values, and no live
instance's addresses ship in the documentation.

### Reach the instance — `www` (and `workflows`) → the gateway static IP

```bash
dnsimple records create "$ZONE" -a "$ACCT" --type A --name www       --content "$NAVIGATOR_GATEWAY_IP" --ttl 300
dnsimple records create "$ZONE" -a "$ACCT" --type A --name workflows --content "$NAVIGATOR_GATEWAY_IP" --ttl 300
```

### Redirect the apex to `www` — a DNSimple `URL` record

DNSimple's redirector answers the bare domain with a `301` to `https://www.<zone>`, so the redirect lives entirely in
the DNS provider and your cluster only ever serves `www`:

```bash
dnsimple records create "$ZONE" -a "$ACCT" --type URL --name "" --content "https://www.$ZONE" --ttl 300
```

The redirector serves plain HTTP out of the box, but **HTTPS needs two things: a certificate for the apex, and a
DNSimple Teams plan or higher.** HTTPS redirects are a Teams-tier feature — on the Solo plan the redirector answers port
80 only, and `https://<zone>` fails the TLS handshake no matter what. On Teams, DNSimple still does not auto-issue a
certificate for a `URL` record, so `--redirect-apex-to-www --apply` also reconciles a free, auto-renewing Let's Encrypt
certificate for the bare apex (`name: ""`, never `www` — GKE's own `ManagedCertificate` already covers that host; see
[Grounding TLS in the release inventory](#grounding-tls-in-the-release-inventory) below):

- No certificate exists yet → order one and report the new certificate's id.
- A certificate is pending → request issuance, in case domain-control validation already completed.
- A certificate is already active → report it and do nothing.
- A certificate cannot be advanced automatically (still pending after an issue attempt, or in some other non-active
  state) → report the exact remediation, never a bare exit code.

Without `--apply`, the command prints the certificate operation in its plan and makes no changes. This is
`cli::devx::dns::plan_apex_certificate` then `apply_apex_certificate`, and it is idempotent and safe to rerun exactly
like the record reconciliation above — use `ops dns setup --redirect-apex-to-www --apply` to request issuance for a
pending certificate. It never issues an ECDSA/RSA choice or an alternate name on your behalf: it orders and checks a
certificate, it does not invent settings you did not ask for. Issuance is asynchronous — Let's Encrypt validates through
the DNSimple-delegated zone, and a certificate's own state moves from `new` through `requesting` to `issued`. If the
automated order/issue exhausts what it can do from your account's own state (a plan without Teams, or a certificate
parked in an unexpected state), the command names the manual fallback:

```bash
# order → note the returned certificate id → issue it
dnsimple certificates order-letsencrypt "$ZONE" -a "$ACCT" --auto-renew
dnsimple certificates issue-letsencrypt   "$ZONE" -a "$ACCT" <certificate-id>
```

### Reconciling a family of domains in one run

`--domain` is repeatable, so a set of sibling domains that share a record shape is one reviewable run rather than four
near-identical ones:

```bash
hudson ops dns setup \
  --domain first-domain.example --domain second-domain.example \
  --gateway-ip "$NAVIGATOR_GATEWAY_IP" --host www --host staging \
  --redirect-apex-to-www
```

This previews both zones. Add `--apply` only after reviewing the complete plan for each zone.

Each zone is reconciled independently, in the order given, under one heading so a `(root)` line can be traced to the
apex it belongs to. They are separate zones rather than one transaction: a failure on the third names that zone and
leaves the first two applied, so the fix is to correct that zone and re-run — which is safe, because the command is
idempotent. A domain repeated on one command line is rejected rather than applied twice, since reconciling a zone twice
in one run would double every create.

The apex `URL` record always targets **its own** `www`, derived per zone. That is the copy-paste failure this form
exists to remove: four hand-edited invocations differing only in the domain are exactly where one brand's apex ends up
redirecting to another brand's site.

### The apex redirect is not done when the `URL` record lands

A `URL` record with no certificate behind it is the failure this trips over most, because it **passes a casual check**.
The redirector answers port 80 immediately, so `curl -I http://<zone>` returns the 301 you were looking for and the
record looks finished. Browsers and pasted links default to HTTPS, where the same host fails the TLS handshake outright
— so the first person to find it is a visitor, not the operator.

Two things must both be true before the apex is actually reachable, and neither implies the other:

1. The account is on **Teams or higher**. HTTPS redirects are a Teams-tier feature; below it the redirector serves port
   80 only, and no certificate changes that.
2. A **certificate exists for that domain and is active**. Teams does not issue one for a `URL` record on its own;
   `--redirect-apex-to-www` orders and requests issuance for you, but issuance is asynchronous and can still be pending
   the first time you check — read its printed report (or rerun `hudson ops brand-readiness`, below) rather than
   assuming the flag alone finished the job.

Check the tier once per account and the certificate once per domain, since a single account holding several domains will
have certificates for some and not others:

```bash
curl -s -H "Authorization: Bearer $DNS_SIMPLE" -H "Accept: application/json" \
  https://api.dnsimple.com/v2/accounts                                  # → plan_identifier
curl -s -H "Authorization: Bearer $DNS_SIMPLE" -H "Accept: application/json" \
  "https://api.dnsimple.com/v2/$DNS_ACCT/domains/$DNS_ZONE/certificates"  # → [] means HTTP only
```

Verify **both** schemes, never just one — checking only `http://` is what lets the broken state ship:

```bash
curl -sI "http://$DNS_ZONE"  | head -1   # → 301
curl -sI "https://$DNS_ZONE" | head -1   # → 301, not a TLS error
```

**Migrating an existing domain** whose apex still points at another redirect (e.g. a set of apex `A`/`AAAA` forwarding
records) requires deleting those apex records first. `ops dns setup` is additive and never deletes, and a `URL` record
cannot coexist with address records on the same name, so the command **refuses to run** — `conflicting records at the
apex` — until you remove them by hand:

```bash
dnsimple records list "$ZONE" -a "$ACCT" | awk '$2=="A" || $2=="AAAA"'   # find the apex forwarding record ids
dnsimple records delete "$ZONE" -a "$ACCT" <record-id>                    # remove each, then create the URL record above
```

### Human mail — Google Workspace (the apex `MX`)

```bash
dnsimple records create "$ZONE" -a "$ACCT" --type MX --name "" --content smtp.google.com --priority 1 --ttl 3600
dnsimple records create "$ZONE" -a "$ACCT" --type TXT --name "" --ttl 3600 \
  --content 'v=spf1 include:_spf.google.com include:amazonses.com include:sendgrid.net -all'
dnsimple records create "$ZONE" -a "$ACCT" --type CNAME --name chat --content ghs.googlehosted.com --ttl 300
```

The single SPF record authorizes all three senders for the domain at once — Google Workspace (`_spf.google.com`), Amazon
SES, and SendGrid — so mail from any of them passes SPF.

### Application mail — SendGrid (outbound authentication + inbound parse)

The two DKIM targets are issued per SendGrid account by the Domain Authentication wizard — they encode your account id,
so they are yours and are not guessable from this page. Read them out of the wizard and export them:

```bash
SENDGRID_DKIM_S1=<s1-target>   # e.g. s1.domainkey.uNNNNNNNN.wlNNN.sendgrid.net
SENDGRID_DKIM_S2=<s2-target>   # the matching s2 target from the same wizard screen
```

```bash
dnsimple records create "$ZONE" -a "$ACCT" --type CNAME --name s1._domainkey --ttl 3600 \
  --content "$SENDGRID_DKIM_S1"
dnsimple records create "$ZONE" -a "$ACCT" --type CNAME --name s2._domainkey --ttl 3600 \
  --content "$SENDGRID_DKIM_S2"
dnsimple records create "$ZONE" -a "$ACCT" --type MX --name parse --content mx.sendgrid.net --priority 10 --ttl 3600
```

Every Brand's naked domain needs this Domain Authentication, because Navigator sends each email as `support@` the naked
domain of the host the request came in on (`views::brand::sender_email_for_host`): a password reset asked for on
`www.vestaestateplanning.com` sends from `support@vestaestateplanning.com`, and one on `www.guiebshook.com` sends from
`support@guiebshook.com`. A staging host sends from `staging@` its naked domain, so `www.neonlaw.com` sends from
`staging@neonlaw.com`. DKIM on the naked domain aligns a `www.` host under relaxed DMARC alignment. Mail with no Brand
host behind it — a workflow, an unknown host — sends from `SENDGRID_FROM_EMAIL`.

Then, in SendGrid → **Inbound Parse**, register the host `parse.your-domain.example` and point it at Navigator's inbound
webhook. The application side — the webhook route and the event pipeline — is
[`email-events-pipeline.md`](email-events-pipeline.md).

With `NAVIGATOR_SUMMARY_ENABLED=true`, Navigator requires a signature on every Inbound Parse request and answers `401`
without one. SendGrid signs a request only when its parse entry has a security policy, and the console neither shows nor
sets that policy. A host added in the console, including one that is removed and added again, therefore starts unsigned.
Attach the policy through SendGrid's API with a temporary key, then delete the key:

1. List the policies with `GET /v3/user/webhooks/security/policies`. When none belongs to this deployment, create one
   with `POST` to the same path and the body `{"name": "<deployment>", "signature": {"enabled": true}}`.
2. Set the policy's `signature.public_key` as `SENDGRID_INBOUND_PUBLIC_KEY` in the deployment's
   [secrets](deployment-secrets.md) and roll it before attaching the policy. Skip this when the deployment already holds
   that key.
3. Attach the policy with `PATCH /v3/user/webhooks/parse/settings/<parse-host>`. Send the policy ID as `security_policy`
   with the entry's current `url`, `spam_check`, and `send_raw`. That `url` holds the webhook secret, so keep it out of
   logs.
4. Send a test message and confirm that the webhook answers `202`. A `200` means that the message is archived but its
   envelope recipient is not in `NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS`.

SendGrid's optional `spam_check` is a spam score, not an attachment-malware verdict. Navigator independently streams
every attachment to the cluster-private `clamd` address in `NAVIGATOR_CLAMD_ADDR` before any raw-email, conversation,
notification, or matter-document side effect. Clean bytes may be forwarded and filed; a malware finding is quarantined
inside the archived raw message, and scanner errors return `503` so SendGrid retries.

## Why the app `MX` lives on a subdomain

Human mail and application mail share one domain without ever colliding, because they live on different records: the
command writes **Google Workspace's `MX` at the apex** (`smtp.google.com`) and **SendGrid Inbound Parse's `MX` on the
`parse.` subdomain** (`mx.sendgrid.net`). That is why `--google-workspace` and `--sendgrid` can both be set on the same
run — one touches the apex, the other a subdomain, so neither overwrites the other's mail exchanger.

## Routing `support@` into Navigator — the Google Workspace step

Client mail sent to `support@your-domain.example` is a Google Workspace address, but we want it to flow into Navigator's
inbound pipeline. Workspace forwards it to SendGrid Inbound Parse with **one Gmail routing rule** — no DNS change:

1. Google Admin → **Apps → Google Workspace → Gmail → Routing** (<https://admin.google.com/ac/apps/gmail/routing>).
2. **Add another rule.** Name it descriptively — Neon Law's is `support => sendgrid inbound parse` — and apply it to
   **inbound** messages for your organization.
3. **Match:** envelope recipient is `support@your-domain.example`.
4. **Action:** check **Change envelope recipient → Replace recipient** and enter `intake@parse.your-domain.example`.
5. **Save** and confirm the rule shows **Enabled**. Configure the deployment's
   `NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS` with this final replacement address, because that is the envelope recipient
   SendGrid reports to Navigator.

The result: a sender emails `support@your-domain.example` → Workspace rewrites the envelope recipient to
`intake@parse.your-domain.example` → the `parse.` subdomain's `MX` (`mx.sendgrid.net`) delivers it to SendGrid → Inbound
Parse POSTs it to Navigator's webhook. Lawyer mail to every other address on the domain is untouched and lands in
Workspace as usual.

## Grounding TLS in the release inventory

`views::brand::release_brand_hosts()` defines the production and staging hostname inventory for certificates, Ingress
rules, and readiness checks. Local preview hosts are outside this inventory. The separate `BrandKey::LIVE` list controls
public route admission, crawler bases, redirects, and footer links. A release-managed host can have TLS ahead of launch
and return an unbranded 404 until admitted.

### Changing shared certificate domains

Every brand host of an environment shares one Firm `ManagedCertificate`. Its name is `navigator-firm-` followed by a
hash of its domain set: the environment's public host and every other brand host this build registers on it. GKE
re-issues a managed certificate whose domains change, and issuance takes 20 to 40 minutes, so the certificate is never
edited. A brand host added, moved or retired is a new certificate under a new name, and `ops ship` rolls it in one
release:

1. Before the ordered release, request the certificate for this build's set unless it already serves. Every Firm
   certificate `Active` on `navigator-web-gke` today stays in the rendered `networking.gke.io/managed-certificates`
   annotation beside the new one, so the apply never detaches a serving certificate. The step first counts the
   certificates the load balancer holds plus the ones this build adds, and refuses past the target proxy's limit of 15.
2. Roll the release while Google issues the new certificate.
3. After the rollouts and the asset check, wait until the new certificate reports `Active` for
   exactly its set and every host answers a trusted TLS handshake (`curl` with the ordinary trust store, never `-k`).
4. Detach the certificates kept in step 1, and delete every other Firm certificate, including a legacy `navigator-firm`
   or `navigator-firm-next`.

The wait is bounded by `--certificate-timeout-minutes` on `ops ship` and `--timeout-minutes` on the pre-roll, 45 minutes
by default. A wait that runs out fails the ship with the old certificate still attached, so every host it covers keeps
serving. A pending host usually lacks DNS pointing at the Ingress; fix that and rerun, and the run resumes the wait for
the certificate already requested. A first deployment with no Ingress provisions everything at once.

#### Pre-roll before the release

`ops certificates pre-roll` runs the same roll outside a release: it requests the new certificate, attaches it beside
the serving one on the live Ingress, waits, then detaches and deletes the old one. The next ship finds the certificate
serving and waits for nothing:

```bash
hudson ops certificates pre-roll --deployment $NAVIGATOR_STAGING_DEPLOYMENT --project-id <staging-project> --dry-run
hudson ops certificates pre-roll --deployment $NAVIGATOR_STAGING_DEPLOYMENT --project-id <staging-project>
hudson ops certificates pre-roll --deployment neon-production --project-id <production-project>
```

The target set is compiled into the CLI, so run the build of the release you are about to ship, such as `cargo run -p
cli --` from that commit. `--dry-run` reads the live certificate and Ingress and prints the plan without writing.
Pre-rolling ahead of the release removes the retired hosts from TLS before the old release stops routing them. That is
the intent for a moved or retired brand. A host being added must resolve to the Ingress before its certificate can
issue.

#### When the load balancer holds too many certificates

The certificates a load balancer really holds are the `mcrt-…` names in the Ingress annotation
`ingress.gcp.kubernetes.io/pre-shared-cert`, including ones no build wants any more. Past 15, every load balancer sync
fails and no certificate or route change takes effect. `ops ship` and `ops certificates pre-roll` refuse before that
point and name each unwanted certificate, with its `ManagedCertificate` in parentheses when one still exists. They never
delete a certificate to make room. An operator frees the slot:

1. Confirm that no host still depends on the certificate, then delete its `ManagedCertificate`:

   ```bash
   kubectl -n navigator get managedcertificate <name> -o jsonpath='{.spec.domains} {.status.certificateName}{"\n"}'
   kubectl -n navigator delete managedcertificate <name>
   ```

2. Read the annotation again. While syncs are failing, deleting the `ManagedCertificate` leaves its `mcrt-…` entry
   behind:

   ```bash
   kubectl -n navigator get ingress navigator-web-gke \
     -o jsonpath='{.metadata.annotations.ingress\.gcp\.kubernetes\.io/pre-shared-cert}{"\n"}'
   ```

3. If the entry is still there, write the annotation back without it and keep every other entry:

   ```bash
   kubectl -n navigator annotate ingress navigator-web-gke --overwrite \
     ingress.gcp.kubernetes.io/pre-shared-cert=<remaining entries, comma-separated>
   ```

4. Check that `kubectl -n navigator describe ingress navigator-web-gke` reports a successful sync, then rerun the ship.

Keep issuance and per-host verification receipts in the deployment's approved private records.

### Verifying it — `hudson ops brand-readiness`

A rendered manifest and a successful `kubectl apply` are a request, not proof: a `ManagedCertificate` can sit in
`Provisioning` indefinitely, and the old primary-host smoke check only ever looked at one of sixteen production/staging
hosts. `hudson ops brand-readiness --deployment <name>` is the receipt:

```bash
cargo run -p hudson -- ops brand-readiness --deployment $NAVIGATOR_STAGING_DEPLOYMENT
cargo run -p hudson -- ops brand-readiness --deployment neon-production
```

For every host the release inventory names on that deployment's environment, it performs a real TLS handshake through
the host's ordinary trust store — **never `-k`/insecure** — and checks the actual response:

- a **live** brand must answer `200` with its own `og:site_name` (the same marker
  [`features/brand_routing.feature`](../features/tests/features/brand_routing.feature) already asserts on every route);
- a **held-out** brand must answer `404` — a `200` there is a host-admission regression, not a pass;
- on the production run only, every **live, unmoved** brand's apex must redirect to its own canonical `www` host (apex
  checks are skipped on staging, which carries no apex at all — see [The apex redirect is not done when the `URL` record
  lands](#the-apex-redirect-is-not-done-when-the-url-record-lands) above).

It is bounded (one `curl` per host, `--max-time`-limited, no retry loop and no polling for a certificate to become
`Active`) and it mutates nothing, so it is safe to run as part of every staging-first handoff and as many times after
that as you like. It exits nonzero and names every failing host — missing, pending, or otherwise invalid — the moment
any one of them is not ready; it never reports success from the certificate manifests alone.

### Staging-first release handoff

1. Render and ship staging (`hudson ops ship --deployment $NAVIGATOR_STAGING_DEPLOYMENT --tag <tag>`), then run
   `hudson ops brand-readiness --deployment $NAVIGATOR_STAGING_DEPLOYMENT` and confirm every host is `Ready`.
2. Only once staging is fully green, ship the same immutable tag to production (`hudson ops ship --deployment
   neon-production --tag <tag>`) and run `hudson ops brand-readiness --deployment neon-production`.
3. **Production apply remains operator-run.** Neither `ops ship` nor `ops brand-readiness` runs unattended against
   production; an operator holding the release tag and cluster credentials runs both commands themselves, in that order,
   and reads the readiness receipt before calling the release done.
4. **Renewal is automatic and needs no rerun of this flow.** GKE reissues each `ManagedCertificate` on its own before
   expiry, and a DNSimple Let's Encrypt certificate ordered with `--auto-renew` (the default this command passes) does
   the same for the apex. `ops brand-readiness` is how you confirm a renewal actually landed, not how you trigger one.
5. **Rollback** is the same command against the previous tag (`ops ship --deployment <name> --tag <previous-tag>`);
   certificates are per-brand-family and untouched by which application tag is running, so a rollback never re-triggers
   issuance.

## Verify

```bash
hudson ops dns setup                    # every line UNCHANGED → the zone matches
dig +short www.your-domain.example          # → the gateway IP
curl -sI https://your-domain.example        # → 301 to https://www.your-domain.example (redirector + cert)
dig +short your-domain.example MX           # → smtp.google.com (Workspace)
dig +short parse.your-domain.example MX     # → mx.sendgrid.net (Inbound Parse)
hudson ops brand-readiness --deployment <name>   # the full per-brand TLS/content receipt, see above
```

## Related

- [`third-party-integrations.md`](third-party-integrations.md) — where DNSimple, SendGrid, and Google sit in the vendor
  model. [`email-events-pipeline.md`](email-events-pipeline.md) — the inbound/outbound email-event pipeline that Inbound
  Parse feeds into. [`gke-prod.md`](gke-prod.md) — the static gateway IP the `www` record points at, and the release
  inventory's `ManagedCertificate`/Ingress render.
