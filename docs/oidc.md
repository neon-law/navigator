# OIDC + DB-role authorization

Neon Law Navigator separates **identity** (who you are) from **authorization** (what you can do). The OIDC providers
(Rauthy in local and staging dependency tiers, Google in production, and optionally Microsoft Entra ID and Sign in with
Apple alongside it — see [A second provider](#a-second-provider-sign-in-with-microsoft) and [A third
provider](#a-third-provider-sign-in-with-apple)) own identity only — a stable `sub` and an address. The `persons` table
in our database owns everything else: profile, project memberships, billing relationships, and the **single role**
column (`owner` / `admin` / `lawyer` / `clerk` / `client`; anonymous is the absence of a row) that gates the
back-office. The separate `is_admitted` flag decides whether a resolved row may mint a session. Embedded Rego evaluates
the policy against that DB-sourced role, never against the IdP token. See [`docs/access-model.md`](access-model.md) for
the role/participation split.

This document is the canonical narrative for the system. The Rust modules link back to it from their rustdoc:

- [`portal::oauth`](../portal/src/oauth.rs) — `/auth/login`, `/auth/callback`, `/auth/logout`, and
  `upsert_person_from_claims`. [`portal::session`](../portal/src/session.rs) — signed cookie shape (`SessionData`).
  [`portal::policy`](../portal/src/policy.rs) — `PolicyClient` and `require_policy` middleware.
  [`store::persons`](../store/src/persons.rs) — the `person` row, including the `role` field. `role` is a single string,
  constrained by the [PostgreSQL schema](../store/postgres/schema.sql).

## Login sequence

### Per-host sign-in on one registered callback

Every identity provider knows one callback, the origin of `OAUTH_REDIRECT_URI`. Each brand host still keeps its own
sign-in page, session, and `/app`, so a person signed in on `iep.neonlaw.com` has a session there and nowhere else. No
provider needs one redirect URI per host.

`/auth/login` on a live brand host renders that brand's own sign-in page, so a Vesta client never sees a Neon Law page.
With one provider and no password door, it answers 303 to its own `/auth/login/oidc` instead. Password sign-in completes
on the brand host. Only the provider leg crosses to the callback origin, and only in redirects:

1. `/auth/login/{provider}` on a live brand host sets a host-only `navigator_handoff_nonce` cookie and answers 303 to
   the same path and query on the callback origin, adding `return_host` and `handoff_nonce`.
2. The callback origin keeps both in a signed `navigator_return_host` cookie, only when `return_host` is a live brand
   host on its default port or a loopback brand listener in development. Any other host is ignored.
3. After the provider verifies the person, the callback origin redirects to `https://<return_host>/auth/handoff` with a
   signed payload that expires in 60 seconds and is bound to that host and nonce.
4. The brand host checks the signature, the expiry, its own `Host:`, and its nonce cookie, then clears the cookie. It
   re-reads the role and admission from the Person row and sets its own `navigator_session`.

A captured handoff URL fails in any other browser, because the nonce lives in an `HttpOnly` cookie on the brand host.
The handoff answers with `Referrer-Policy: no-referrer`.

`/app` on a host that is neither the callback origin nor a live brand host still answers 303 to the callback origin. A
303 starts a new GET; it does not replay a submitted request body across hosts. The `/app/health` and `/app/readyz`
probes remain exempt.

The callback origin comes from configuration, never a forwarded host header. Host matching ignores letter case and
normalizes the scheme's default port; local listener ports remain distinct. The configured callback host is admitted
even when `CANONICAL_HOST` names a different public host, preventing a redirect loop. Without browser OAuth configured,
ordinary brand-host routing applies.

A safe local `return_to` path keeps its query string through the chooser, the callback and the handoff. External URLs,
network-path URLs, backslashes, and control characters fall back to the person's role landing. State, nonce, PKCE, and
token validation remain mandatory. A callback missing its pre-auth cookie is refused with a message pointing to the
configured primary sign-in URL.

`hudson ops host setup --host <host> --deployment <name>` checks a new host's sign-in detour along with its DNS and
certificate.

[`server/tests/oauth_host.rs`](../server/tests/oauth_host.rs) exercises these boundaries through the composed router,
including the full handoff round trip and a refused handoff without the nonce cookie. Its live browser case uses the
worktree's secondary listener at `127.0.0.1` and the primary callback at `localhost`, so the browser enforces host-only
cookie isolation.

### Brand sign-in and Firm employee access

The sign-in host identifies the Brand. The Brand's owning Firm determines which employee access policy applies. The
Brand's configured support email identifies its contact mailbox. Employee admission uses each person's verified sign-in
identity and their membership in the owning Firm. Project participation continues to determine matter access.

For a hosted employee access pilot, verify these cases in staging before enabling enforcement:

- An invited employee can sign in through the Firm's identity provider and use Navigator from an approved device.
- An employee from another Firm cannot use their session or network access to enter the first Firm's employee surfaces.
- Employee web and API requests respect removal from the Firm and revocation of device access.
- Clients can sign in and reach their participating Projects through the normal public ingress.
- An administrator can restore access during a tailnet or connector outage from an independent recovery path.

Run the checks separately for Google Workspace and Microsoft Entra. Outlook and Gmail mailbox consent are separate from
browser sign-in. The first VPN pilot covers Navigator employee access. Provider-side access policies for Microsoft 365
and Google Workspace have their own rollout and verification.

### Authorization Code flow

The full Authorization Code + PKCE flow, end to end, with the upsert step that links the IdP to a local `persons` row
and the embedded Rego decision that gates the requested route.

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant Browser
    participant Web as navigator-web
    participant IdP as Rauthy / Google
    participant DB as SurrealDB
    participant Policy as embedded Rego

    User->>Browser: click "Sign in"
    Browser->>Web: GET /auth/login
    Web->>Web: generate PKCE verifier + state
    Web-->>Browser: 302 Location: <IdP>/authorize?...&code_challenge=...
    Note over Web,Browser: Set-Cookie: navigator_pre_auth=...<br/>(HMAC-signed, HttpOnly, SameSite=Lax)
    Browser->>IdP: GET /authorize?...
    IdP-->>Browser: login page
    User->>IdP: credentials
    IdP-->>Browser: 302 Location: /auth/callback?code=...&state=...
    Browser->>Web: GET /auth/callback?code=...&state=...
    Web->>Web: verify pre-auth cookie + state
    Web->>IdP: POST /token (grant_type=authorization_code, code_verifier=...)
    IdP-->>Web: { id_token: { sub, email, name } }
    Note over Web: token carries identity only —<br/>no role, no profile
    Note over Web,DB: provider_subject below is the presenting provider's own column:<br/>oidc_subject, microsoft_subject, or apple_subject

    Web->>DB: SELECT * FROM persons WHERE provider_subject = sub
    alt subject already linked
        DB-->>Web: existing row
    else no email claim on the token
        Web->>DB: SELECT * FROM persons WHERE oidc_subject = sub
        alt a pre-split row still holds it
            Web->>DB: UPDATE persons SET provider_subject = sub, oidc_subject = NONE
            DB-->>Web: row converged, keeps prior role
        else no match
            DB-->>Web: refused (403)
        end
    else not linked
        Web->>DB: SELECT * FROM persons WHERE email = ?
        alt email matches an admitted seeded row
            Web->>DB: UPDATE persons SET provider_subject = sub WHERE id = ?
            DB-->>Web: row promoted, keeps prior role
        else no match
            Web->>DB: INSERT INTO persons (provider_subject, email, name, role='client')
            DB-->>Web: new row, role=client
        end
    end

    Web->>Web: session.role = row.role  (NOT token.role)
    Web-->>Browser: 302 Location: /app/portal (firm tier) or /app/projects (client)
    Note over Web,Browser: Set-Cookie: navigator_session=<HMAC>(<br/>  sub, email, person_id, role, exp, csrf_token<br/>)<br/>+ navigator_pre_auth cleared

    Browser->>Web: GET /app/portal
    Web->>Web: decode signed session cookie
    Web->>Policy: evaluate { path, method, session }
    Policy-->>Web: true | false
    alt allow
        Web-->>Browser: 200 requested page
    else deny
        Web-->>Browser: 403 Forbidden
    end
```

## Logout sequence

`GET|POST /auth/logout` clears the app's own session — that is the whole story for the Navigator session. But clearing
our cookie leaves the *provider's* SSO session live, so the very next `/auth/login` would silently re-authenticate with
no credential prompt. To close that gap, logout performs **RP-initiated OIDC logout** (OIDC RP-Initiated Logout 1.0):
after expiring the session and pre-auth cookies, it redirects the browser to the provider's `end_session_endpoint` from
the discovery document, carrying `post_logout_redirect_uri` (the app's own origin, derived from `OAUTH_REDIRECT_URI` so
it is the same origin the login flow already round-trips through and is therefore on the provider's allowlisted
`post_logout_redirect_uris`) and `client_id` (so the provider can validate the redirect without an `id_token_hint` — the
Navigator session never retains the id_token, so there is no hint to send). The provider clears its SSO session and
bounces back to the app.

When the provider publishes no `end_session_endpoint`, logout falls back to clearing the app session and redirecting to
the app home; it never hard-fails. Rauthy's `navigator-web` client fixture allowlists `http://localhost:*` for
`post_logout_redirect_uris`, matching the host `web` origin. See
[`portal::oauth::end_session_url`](../portal/src/oauth.rs).

## Identity vs authorization split

```mermaid
flowchart LR
    subgraph IdP[OIDC Provider]
        sub[sub<br/>provider-specific string]
        email[email<br/>lawyer@neonlaw.com]
        name[name<br/>Lawyer]
    end
    subgraph DB[persons row]
        oidc_subject["oidc_subject / microsoft_subject / apple_subject<br/>one column per provider,<br/>provider-specific string"]
        local_email[email<br/>lawyer@neonlaw.com]
        local_name[name<br/>Lawyer]
        role["role<br/>lawyer"]
        profile[other profile<br/>columns...]
    end
    subgraph Session[signed session cookie]
        s_sub[sub]
        s_email[email]
        s_person_id[person_id]
        s_role[role &lt;-- from DB]
    end
    sub -->|id_token claim,<br/>into the presenting provider's column| oidc_subject
    email -->|id_token claim| local_email
    name -->|id_token claim| local_name
    oidc_subject --> s_sub
    local_email --> s_email
    role --> s_role
    profile -.->|never leaves the DB| profile
```

Two consequences fall out of this split:

1. **Granting/revoking access is one SQL statement**: `UPDATE persons SET role = 'lawyer' WHERE id = ?`. No IdP
   configuration change, no provider-side role or claim mapper.
2. **Replacing the IdP is an env-var swap**. The `sub` shape is provider-specific, but every column accepting `sub` is
   just `String`. See [`README.md → Swap to Google's OIDC`](../README.md). Production already runs this swap —
   `examples/deploy/k8s/gke/patches/web-env.yaml` sets `OAUTH_ISSUER_URL=https://accounts.google.com`. Rauthy is
   KIND-only and never reaches GKE.

### KIND-only: one public issuer

Rauthy publishes one canonical URL for discovery, token validation, and browser redirects. Each local tier derives it
from its Rauthy port: `http://localhost:<rauthy-port>/auth/v1/`. Chrome and host-run `web` reach that URL through KIND's
NodePort mapping. A full in-cluster `navigator-web` pod reaches the identical localhost URL through its
`rauthy-loopback-proxy` sidecar, which forwards to the `rauthy` Service while preserving the public Host header.

The CLI owns the alignment. `dev up` and `worktree-env up` patch Rauthy's `PUB_URL` and `RP_ORIGIN`; `dev deploy` also
patches the sidecar listen port and the in-cluster web issuer. Re-running either command with an unchanged port is a
no-op. This avoids advertising a browser-only authorization endpoint alongside pod-only token or JWKS endpoints, and
keeps `portal/src/oauth.rs` provider-agnostic. Production uses Google Identity Services and does not load this tier.

## How the role enters the session

```mermaid
stateDiagram-v2
    [*] --> AwaitingLogin
    AwaitingLogin --> Authorizing: GET /auth/login
    Authorizing --> Callback: IdP redirect with code
    Callback --> TokenExchange: POST /token
    TokenExchange --> ClaimsDecoded: id_token parsed (sub, email, name)
    ClaimsDecoded --> UpsertPerson: find_or_create persons row
    UpsertPerson --> RoleLoaded: row.role read back
    RoleLoaded --> SessionWritten: session.role = row.role
    SessionWritten --> AdminRequest: subsequent GET /app/lawyer/*
    AdminRequest --> PolicyEval: POST embedded Rego /v1/data/navigator/authz/allow
    PolicyEval --> Allow: result == true
    PolicyEval --> Deny: result == false
    Allow --> [*]: handler renders
    Deny --> [*]: 403 Forbidden
```

Critically, the arrow into `SessionWritten` reads from the `persons` row, not from the id_token. A token-side role, if
present, is silently ignored — the `IdTokenClaims` struct in `portal::oauth` doesn't even include a `role` field.

## Local fixture, client, and environment

[`k8s/base/rauthy/rauthy.yaml`](../k8s/base/rauthy/rauthy.yaml) is the reusable deployment layer. It contains no
bootstrap credentials or client registration: an environment must supply `rauthy-secrets`, `rauthy-client`, and
`rauthy-bootstrap`, so a staging deployment without environment-owned values fails closed.

The KIND-only fixture at [`k8s/overlays/kind/rauthy/local-fixture.yaml`](../k8s/overlays/kind/rauthy/local-fixture.yaml)
supplies:

- **Client:** `navigator-web` — confidential Authorization Code flow, `S256` PKCE, RS256 id/access tokens, and loopback
  wildcard redirect, logout, and origin URLs for isolated worktree ports.
- **Role accounts:** `owner@neonlaw.com`, `admin@neonlaw.com`, `lawyer@neonlaw.com`, `clerk@neonlaw.com`, and
  `client@neonlaw.com`, each with password `password` and each carrying the matching app role. Four of the five are
  seeded onto all three demo matters; `admin@neonlaw.com` deliberately holds no participation on any of them, so the
  fixture Admin is an unassigned administrator and sees them in neither the list nor the detail view.
- **Forgejo client and users:** `navigator-forgejo`, the KIND Forgejo's own client, and four synthetic
  `forge-*@example.test`/`example.org` users the [Forgejo smoke](forgejo-kind.md#the-smoke) signs in with, one of them
  unverified. They hold no `persons` row.
- **Rauthy administrator:** `nick@neonlaw.com` / `admin`, with the admin surface at
  `http://localhost:<rauthy-port>/auth/v1/admin`.

Rauthy has one full administrator rather than a realm-scoped `manage-users` administrator. The known password is
acceptable only in the loopback-bound KIND fixture; never promote that Secret into a shared environment.

`web` reads its OIDC wiring from the environment. The in-cluster KIND values, written to `.devx/env`, are:

```text
OAUTH_ISSUER_URL=http://localhost:30080/auth/v1/
OAUTH_CLIENT_ID=navigator-web
OAUTH_CLIENT_SECRET=<64-byte KIND fixture secret>
OAUTH_REDIRECT_URI=http://localhost:3001/auth/callback   # host-runs-web mode
SESSION_SECRET=<32+ bytes, HMAC>
```

Do not hand-roll worktree values. `.devx/env` uses that worktree's selected Rauthy and web ports. The full in-cluster
deployment uses the same issuer through the pod-local loopback bridge described above.

The Rust seam is three crates: `oauth2` drives the Authorization Code + PKCE state machine, `jsonwebtoken` verifies the
id_token signature against JWKS (RS256 in prod; HS256 accepted in tests only), and `reqwest` fetches the discovery doc
and JWKS with a bounded startup retry.

## A second provider: Sign in with Microsoft

Navigator holds one config **per provider**, not one config. The original slot — `OAUTH_ISSUER_URL` and its three
siblings — is the primary provider, unchanged: Google in production, Rauthy in the local lanes, any compliant OIDC
provider in principle. Setting `OAUTH_MICROSOFT_CLIENT_ID` adds Microsoft Entra ID **alongside** it. Leaving it unset
changes nothing: one button, one immediate redirect from `/auth/login`, one session cookie shape.

Adding rather than replacing is the whole point. A person carries one subject column **per provider** —
`persons.oidc_subject` for the primary slot, `persons.microsoft_subject`, `persons.apple_subject` — each holding the
identifier that provider issued, each under its own unique index. `resolve_person_from_claims` matches on the presenting
provider's column, and on an email match links only that provider's column, leaving the others alone
([`portal::oauth`](../portal/src/oauth.rs)). Moving Google behind a broker would therefore change every existing subject
and leave every existing person resolving by email alone, permanently — including the highest-privilege rows. Adding a
provider next to Google leaves Google issuing exactly the subjects it always did.

### Legacy convergence

Before the columns were split, every provider wrote to the single `oidc_subject` slot, so a row created by a first
sign-in through Microsoft or Apple holds *that* provider's identifier there, with nothing recording which provider
issued it. Apple omits the `email` claim on a repeat authorization, so such a row would have neither a matching
`apple_subject` nor an email to fall back on, and would be refused on every later sign-in.

The resolver therefore keeps one bounded fallback: when the presenting provider is **not** the primary one, the token
carries **no** email claim, and the row found in `oidc_subject` holds no subject for that provider yet, the identifier
is **moved** into the provider's own column and `oidc_subject` is cleared in the same write. Each affected row converges
exactly once and is then resolved by the ordinary per-provider lookup. A convergence emits
`auth.legacy_subject_relinked` with the provider and nothing else.

The email condition is what keeps this from being a second way into a row: when a token does carry an email, an
unmatched address stays a refusal. A row whose stored identifier really was primary-issued and is consumed here still
signs in, because the primary provider supplies an email on every authorization and the email path re-links its column.

The branch is a migration seam with an end. ENG-783 removes it once `auth.legacy_subject_relinked` has been quiet for
four consecutive weeks across every deployment.

### Why multi-tenant Entra needs code and not just config

Every other provider publishes a fixed `issuer` and the check is a byte compare, which is what `Validation::set_issuer`
does. Microsoft's multi-tenant authorities publish a **template**:

```console
$ curl -s https://login.microsoftonline.com/organizations/v2.0/.well-known/openid-configuration | jq .issuer
"https://login.microsoftonline.com/{tenantid}/v2.0"
```

The token then carries the signing directory's id in its own `tid` claim. Pinning the published string verbatim rejects
every real token, so `IdTokenVerifier` carries an `IssuerPolicy`:

- `Exact` — one fixed issuer, enforced inside `jsonwebtoken`. Google, Rauthy, and a **single-tenant** Entra
  registration (that authority publishes a concrete id, so it takes this path with no extra configuration).
- `EntraTenants` — `tid` must appear in the allowlist, and `iss` must then equal the template with `{tenantid}`
  replaced by that same `tid`. The allowlist is consulted first, so the string compared against `iss` can only ever be
  one an operator wrote into the environment.

Microsoft states the requirement itself: a multi-tenant application "must validate that the `issuer` property in the
published metadata matches the `iss` claim in the token, in addition to the usual check that the `iss` claim in the
token contains the tenant ID (`tid`) claim."

### The tenant allowlist is the domain gate, and it is mandatory

`GOOGLE_OAUTH_REQUIRED_HD` does **not** gate browser login — it is read only by
[`portal::google_oauth`](../portal/src/google_oauth.rs), the Bearer-token validator in front of `/app/mcp`. The browser
path uses the verified email claim to resolve an existing Person or create a client on first sign-in, whichever provider
issued it. That keeps client admission per person rather than per domain.

But it is a gate on the **address**, so the claim that carries the address has to be trustworthy, and for Entra one of
the two candidates is not:

| Claim | What it is | Trustworthy across tenants? |
| --- | --- | --- |
| `preferred_username` | normally the user principal name | **Yes** |
| `email` | copied from the directory's `mail` attribute | **No** |

Entra can only issue a UPN on a domain the signing tenant has verified with Microsoft, so a UPN is evidence about who
controls that domain. The `email` claim is copied out of the directory and nobody verifies it — Microsoft's own claims
reference says of it that "this value isn't guaranteed to be correct".

Anyone can create an Entra tenant for free. So on the Microsoft door Navigator matches on `preferred_username` first and
falls back to `email` only when the UPN is absent — and `OAUTH_MICROSOFT_ALLOWED_TENANTS` is **required**, with boot
failing rather than defaulting open. Together they mean a sign-in must come from a directory an operator named,
asserting a domain that directory proved it owns. Google is untouched: its `email_verified: true` is issued only after
Google has proved the user controls that mailbox, so there the address is evidence.

Onboarding a client organisation is therefore one more tenant id in that list, plus the `persons` rows and Project
participation that every client has always needed.

### Optional: any organization may sign in (`OAUTH_MICROSOFT_ALLOW_ANY_TENANT`)

The allowlist above exists because Entra's `email` claim is unverified and anyone can create a free tenant, so an open
app would let a stranger assert a seeded person's address. Open sign-up (ENG-764) already creates a Client for any
verified unknown identity, which narrows the question: the allowlist only has to decide **which existing Person a
stranger's tenant may claim to be**. Setting `OAUTH_MICROSOFT_ALLOW_ANY_TENANT=true` (default off; this is a policy
decision for the deployment's owner) keeps the allowlist as the set of *trusted* tenants and admits every other tenant
on these terms:

- The issuer is still validated per token. A `tid` is interpolated into the issuer only if it is on the allowlist or is
  a canonical GUID, so a crafted `tid` cannot reshape the string compared against `iss`.
- Trusted tenants behave exactly as before, including linking an existing Person by UPN.
- Any other tenant is **foreign**. Its identity is stored as `<tid>:<sub>` in `microsoft_subject`, so two tenants can
  never collide, and a returning sign-in is found by that immutable subject, never by address.
- A foreign tenant's address is its UPN only (never the unverified `email` claim; guest `#EXT#` and non-address UPNs
  yield none). A first sign-in whose address already belongs to any Person, or is the bootstrap Owner's, is refused
  (`address_in_use`) and links nothing. Otherwise it creates a Client with no Project participation.
- A foreign sign-in never marks the address confirmed: a UPN proves control of a domain, not a reachable mailbox.

The personal-account tenant (`9188040d-6c67-4c5b-b112-36a304b66dad`) is refused in code whatever the configuration. With
the flag on and an empty allowlist the deployment boots and every tenant is foreign, so nobody can link to an existing
Person by address; that is a valid but strict mode. `/auth/callback`, like every `/auth/*` route, sits behind the per-IP
rate limiter (`NAVIGATOR_RATE_LIMIT_PER_MIN`, default 60), which is what bounds foreign sign-ups.

Personal Microsoft accounts remain excluded because the registration is `organizations`; admitting them is a separate
Azure change (supported account types) and a separate decision. Linking a foreign tenant to an existing Person on a
verified-domain signal (the `xms_edov` optional claim) is possible later but needs an Azure optional-claim change and is
not part of this switch.

### One callback, two providers

Every provider shares `OAUTH_REDIRECT_URI`, so there is exactly one public callback to register and defend, however many
brand hosts sign in through it. The provider is carried in `PreAuth`, inside the existing HMAC-signed, `HttpOnly`,
one-shot pre-auth cookie, next to `state` and the PKCE verifier. The browser cannot forge it, and binding all three
together means an authorization code can only be redeemed at the token endpoint of the provider the login actually
started against — the mitigation shape RFC 9207 describes for IdP mix-up. The field is `serde(default)`, so a login
already in flight when a new build rolls out completes against the primary provider instead of failing on an
unrecognised cookie.

`/auth/login/{provider}` takes the slug (`oidc` for the primary slot, which is why the historical `/auth/login/oidc` URL
still resolves; `microsoft` for Entra). An unknown or unconfigured slug is a 404 — substituting the primary provider
would send somebody who clicked "Sign in with Microsoft" to a Google consent screen.

`/auth/login` renders the chooser when there is something to choose: a password door, or more than one provider. One
provider and no password door keeps the immediate redirect, byte-identical.

`SessionData.provider` records the slug so sign-out reaches the provider that actually holds the SSO session. Without it
a Microsoft-authenticated person was bounced through the primary provider's `end_session_endpoint` with a `client_id`
that provider does not own, and their Entra session survived. Sessions minted before the field existed decode with
`None` and fall back to the primary provider.

### Registering the Entra application — a checklist for a human

**This cannot be done from the repository.** It is an administrative action inside an Azure tenant, and someone with
tenant access has to do it once per deployment. The firm's directory already exists under its `*.onmicrosoft.com` name,
so steps 1 and 2 apply only when standing up a new one. `getuserrealm.srf` still reports `NameSpaceType: "Unknown"` for
`neonlaw.com` — that directory was never given the custom domain, and a registration does not need one.

1. **Create or identify a tenant.** A free Azure account creates a Default Directory with Entra ID Free attached, at no
   cost. Microsoft requires a non-prepaid card for identity verification and states it is not charged. Do **not** use
   the Microsoft 365 Developer Program: that sandbox is development-only and revocable if used otherwise.
2. **Check the domain first.** Visit
   `https://login.microsoftonline.com/getuserrealm.srf?login=admin@<domain>&json=1` for each domain the firm owns.
   `"NameSpaceType": "Unknown"` means no directory holds it. `Managed` or `Federated` means one does — possibly an
   unmanaged "viral" directory created by someone signing up for a free Microsoft service — and it must be taken over
   before that domain can be verified anywhere else. The app registration itself does not need a custom domain; an
   `*.onmicrosoft.com` tenant is sufficient.
3. **Register the application.** Entra admin center → **App registrations** → **New registration**.
   - **Supported account types:** *Accounts in any organizational directory* (`organizations`). Work or school accounts
     from any tenant, personal Microsoft accounts excluded — a client signing in with `@outlook.com` on Tuesday and
     `@theirfirm.com` on Thursday would otherwise become two unrelated identities. Choose *Accounts in this
     organizational directory only* instead if the app should admit only the firm's own directory, and set
     `OAUTH_MICROSOFT_ISSUER_URL` to that tenant's authority.
   - **Platform:** *Web*.
4. **Redirect URIs — register all of these, on the Web platform.** This is the single easiest step to get wrong.
   - `https://<host>/auth/callback` — the login callback, the value of `OAUTH_REDIRECT_URI`.
   - `https://<host>` **and** `https://<host>/` — the post-logout redirect. Microsoft requires the
     `post_logout_redirect_uri` to "match one of the redirect URIs registered for your application", and
     `portal::oauth::end_session_url` sends the app's own origin with **no** trailing slash. Microsoft separately
     documents that a redirect URI with no path segment "[is] returned with a trailing slash", so whether the path-less
     form is normalised on the way in is not something the documentation settles. Registering both spellings costs
     nothing and removes the question. If sign-out lands on a Microsoft error page, this is why.
   - For local development, `http://localhost:3001/auth/callback` and `http://localhost:3001`. Entra permits plain
     HTTP only for `localhost`, and for localhost it ignores the port when matching — so do not register two localhost
     URIs that differ only by port, and differentiate development URIs by path instead.
   - Redirect URIs are **case-sensitive** and must match the case the application actually serves.
5. **Do not enable implicit ID tokens.** The "ID tokens (used for implicit and hybrid flows)" checkbox governs
   issuance from `/authorize`. Navigator uses `response_type=code` with PKCE and reads the `id_token` out of the token
   response, which needs no such flag. (Older guidance says this checkbox is mandatory; that applies to
   `response_type=id_token`, which Navigator never sends.)
6. **Permissions.** `openid`, `profile`, `email` only — the delegated Microsoft Graph defaults. Nothing more. Staying
   inside "basic sign-in and read user profile" is what keeps the app outside the policy that blocks consent to
   unverified multi-tenant applications, so **publisher verification is not a launch gate**. It removes the "Unverified"
   wording from the consent prompt and can follow later. Expect the portal to contradict this: every new multitenant
   registration carries a banner saying end users cannot consent without a verified publisher, and it does not
   distinguish an app confined to this permission set. Nothing here settles which wins, so treat the first external
   organisation's consent as the test.
7. **Credential.** Create a client secret and record its expiry — Entra caps secret lifetime at 24 months and recommends
   under 12. Microsoft's own advice is that secrets "should not be used in production environments" and that
   certificates are the recommended credential type; Navigator posts `client_secret_post` today, so a secret with a
   calendar reminder is the current shape.
8. **Record the values.** Application (client) ID → `OAUTH_MICROSOFT_CLIENT_ID`. The secret →
   `OAUTH_MICROSOFT_CLIENT_SECRET`, in the deployment's Kubernetes Secret alongside `OAUTH_CLIENT_SECRET`; client IDs
   are public identifiers and appear in browser-visible authorize URLs, secrets never are. Directory (tenant) ID of
   **every** organisation whose people should be able to sign in → `OAUTH_MICROSOFT_ALLOWED_TENANTS`.
9. **Warn the client's IT, once.** A tenant administrator can disable end-user consent, in which case an admin has to
   approve the application before anyone in that organisation can sign in — common in security-conscious firms, and
   invisible from outside until the first person tries. Sending an admin through the flow with `prompt=consent` resolves
   it in one click. Budget for this being on somebody else's calendar.

## A third provider: Sign in with Apple

Navigator adds Sign in with Apple alongside the primary provider and Microsoft Entra ID. The route is
`/auth/login/apple`; the shared `OAUTH_REDIRECT_URI`, signed pre-auth cookie, callback, `SessionData.provider`, and
database-role admission rules stay the same. Apple is a real-deployment-only provider: Rauthy remains the KIND fixture,
and no Apple credential belongs in a repository or local fixture.

### Apple answers with a form POST, not a redirect

Apple documents exactly two scope values beside `openid` — `name` and `email` — so the `profile` the other two providers
ask for is not a value it accepts. Navigator only ever reads the address out of the id_token, so the Apple authorization
request asks for `openid email` and nothing more.

Asking for that address changes the shape of the reply. Apple will not put user data in a redirect URL, so a request
carrying the `name` or `email` scope **must** also carry `response_mode=form_post`, and Apple refuses the request
outright when it is missing. The authorization code then arrives as a cross-site `POST` of an
`application/x-www-form-urlencoded` body to the shared `/auth/callback`, rather than as the query-string redirect the
other providers send. Three things follow, and all three are provider-scoped so no existing provider's flow changes:

- `ProviderId::response_mode` adds the parameter for Apple and returns `None` for the primary and Microsoft slots, whose
  authorization URLs stay byte-identical.
- `/auth/callback` answers `POST` as well as `GET`. Both methods read the same `code` and `state` fields and run the
  same three phases; only the extractor differs. Apple's first-login `user` field is ignored — the address comes from
  the verified id_token, never from an unsigned form field.
- The pre-auth cookie is written `SameSite=None` for a form-post provider, because a browser withholds a `SameSite=Lax`
  cookie on a cross-site POST and the callback would otherwise reject its own valid `state`. `None` is only honoured
  alongside `Secure`, which holds for Apple: it is a real-deployment-only provider and those are always HTTPS. The
  signed cookie is still the only thing that decides which provider a code belongs to, so an unsolicited POST fails the
  state check exactly as an unsolicited GET always has.

### The client-secret difference

Apple does not issue a static OAuth client secret for this flow. Navigator mints the `client_secret` form field as a JWT
immediately before each authorization-code token exchange:

- Header: `alg=ES256` and `kid=<Key ID>`.
- Claims: `iss=<Team ID>`, `sub=<Services ID>`, `aud=https://appleid.apple.com`, `iat`, and `exp`.
- Signature: ES256 over the deployment-delivered PKCS#8 `.p8` private key.

The JWT expires one day after it is minted. Apple allows up to six months, but a one-day token is enough for a single
exchange and stays well inside that maximum. Minting per exchange is deliberately simple: there is no cached secret, no
refresh threshold to miss, and no manual rotation step. The trade-off is one ES256 signature per login rather than
reusing a cached token. The private key is parsed at boot and remains in memory; it is never logged.

The environment surface is:

- `OAUTH_APPLE_CLIENT_ID` — the Apple Services ID.
- `OAUTH_APPLE_TEAM_ID` — the Apple Developer Team ID.
- `OAUTH_APPLE_KEY_ID` — the key identifier.
- `OAUTH_APPLE_PRIVATE_KEY` — the downloaded `.p8` PEM, supplied only through the deployment secret rail.

When the client id is unset, the provider is off. Once it is set, all four values and the shared redirect URI are
required at boot. The discovery document supplies Apple's authorization, token, JWKS, and optional logout endpoints; the
implementation does not hard-code provider URLs other than Apple's issuer.

### Registering Sign in with Apple — a checklist for a human

Apple enrollment is an administrative prerequisite. An owner must accept the Apple Developer team invitation before the
identifiers and key can be created.

1. **Accept the team invitation.** Sign in to the Apple Developer account using the invitation and confirm that the
   account can administer the team's Certificates, Identifiers & Profiles area.
2. **Create or identify the App ID.** In Certificates, Identifiers & Profiles → Identifiers, create an App ID for the
   Navigator application or select the existing application identifier. Enable the **Sign in with Apple** capability.
3. **Create the Services ID.** Add a Services ID and associate it with the App ID. Record that Services ID as
   `OAUTH_APPLE_CLIENT_ID`. Configure the web domain and the shared `/auth/callback` return URL for the deployment.
4. **Create the Sign in with Apple key.** In Keys, create a key with **Sign in with Apple** enabled and associate it
    with the App ID. Record the Key ID as `OAUTH_APPLE_KEY_ID` and the team's Team ID as `OAUTH_APPLE_TEAM_ID`.
5. **Download the `.p8` exactly once.** Download the private key at creation time, store it in the deployment secret
    manager as `OAUTH_APPLE_PRIVATE_KEY`, and do not put it in a repository, a KIND fixture, a test, a log, or a second
    ad-hoc copy. If the download is lost, revoke that key and create a replacement.
6. **Configure the deployment.** Place the Services ID in the public deployment environment and the Team ID, Key ID, and
    `.p8` in the deployment secret rail. Roll staging, then test the real callback with an enrolled Apple identity.

Apple's discovery document does not publish an `end_session_endpoint` for this integration. Navigator therefore clears
its own session and redirects home after Apple logout; it does not invent an Apple logout URL. If a future Apple
discovery document publishes an end-session endpoint, the existing provider-aware RP-initiated logout seam will use it
automatically, with the Apple client id and the app origin.

## Email and password (Identity Platform)

People without a Google, Microsoft, or Apple identity sign in with an email and password that Google Identity Platform
holds. Navigator never stores or hashes the password: `POST /auth/password` forwards it once to
`accounts:signInWithPassword` and decodes the ID token that comes back into the same session cookie the OIDC callback
mints.

| Environment | Door |
| --- | --- |
| KIND | Off |
| Staging | On |
| Production | On |

### What a password grants

Nothing beyond the `persons` row. The door matches a Person by address, so it trusts the address only once Identity
Platform reports it verified:

- **Verified address, existing Person.** Signs in with that row's role and Project participation, nothing more.
- **Verified address, no Person.** Creates a Client with no Project participation, exactly as a first OIDC sign-in does.
- **Unverified or unstated address.** No session. Navigator emails a single-use confirmation link, and confirming it
  marks the address verified in Identity Platform. While unverified, it never takes over an existing row's subject.
  Without the Identity Platform admin door (`NAVIGATOR_GCP_PROJECT_ID`), the sign-in is refused outright.

### Account creation

Anonymous visitors can create a password account at `/auth/signup` when the password and admin doors are configured. The
email address is the username. The native form uses a signed, single-use CSRF cookie and requires at least eight
password characters. Navigator creates an unverified account through the authenticated Identity Platform admin API, then
uses the password sign-in flow to send email confirmation. It grants no session before verification and never updates an
existing account during signup. Existing users can sign in or reset their password.

Direct self-service sign-up through the browser API key stays disabled (`client.permissions.disabledUserSignup`).
Account creation is mediated by Navigator's rate-limited, CSRF-protected route. Deployments without password/admin
configuration send `/auth/signup` visitors to the configured sign-in door.

House-brand homepages offer account creation after ten seconds, once per browser session per host. Signed-in visitors
see no prompt. The dialog waits while the tab is hidden or another dialog is open, supports Escape and dismissal, and
restores focus. Creating an account does not establish an engagement.

### Turning the door on for a deployment

Do this one deployment at a time, staging first. `CLOUDSDK_CORE_PROJECT` pins the project for the shell.

1. **Initialize Identity Platform** in the project (`v2/projects/<project>/identityPlatform:initializeAuth`).
2. **Enable the email provider and close sign-up:** `PATCH admin/v2/projects/<project>/config` setting
   `signIn.email.enabled`, `signIn.email.passwordRequired`, `client.permissions.disabledUserSignup`, and
   `client.permissions.disabledUserDeletion` to `true`.
3. **Create the API key**, restricted to the Identity Toolkit API with
   `--api-target=service=identitytoolkit.googleapis.com`. Do not add an HTTP-referrer restriction. Navigator calls
   Identity Toolkit from the server, which sends no `Referer`, and the key never reaches a browser.
4. **Encrypt it** into the row. Pipe `gcloud services api-keys get-key-string` through the JSON quoting shown in
   [deployment secrets](deployment-secrets.md) into `sops set --value-stdin` for the key
   `NAVIGATOR_IDENTITY_PLATFORM_API_KEY`. It is an `independent` key in `deployments/sops-inventory.yaml`: each row
   holds its own project's key, or none.
5. **Grant the web identity** `roles/identitytoolkit.admin`, which the confirmation and reset flows need to mark an
   address verified and set a new password.
6. **Apply and restart:** `hudson ops secrets apply --deployment <name> --deployments-dir .`, then restart
   `navigator-web`.
7. **Verify** with a synthetic account: direct browser-key signup is refused, Navigator signup creates an unverified
   account, a wrong password is refused, an unverified address gets the confirmation page, the confirmed address signs
   in and out, and a reset replaces the password. Delete the account afterwards.

## Forgejo

Each installation's Forgejo signs in through the same issuer as `web`: Rauthy in KIND and staging, Google in production.
It is a separate OIDC client with its own callback, `<forge-root>/user/oauth2/<provider>/callback`, and its own secret;
it never reuses `navigator-web`'s. Forgejo accounts are separate from `persons` rows: signing in to Forgejo grants no
Navigator role or Project participation, and the reverse is also true.

| Environment | Provider (`name`) | Discovery | Client id and secret |
| --- | --- | --- | --- |
| KIND | `rauthy` | `http://localhost:<rauthy-port>/auth/v1/` discovery | `navigator-forgejo` fixture |
| Staging | `rauthy` | The environment's Rauthy issuer; empty until set | `ops secrets apply --service forgejo` |
| Production | `google` | `https://accounts.google.com` discovery | `ops secrets apply --service forgejo` |

The `navigator-forgejo-oidc` ConfigMap carries `name` and `discovery_url`; the Secret of the same name carries
`client_id` and `client_secret` ([deployment secrets](deployment-secrets.md)). At each start,
[`k8s/forgejo/identity.sh`](../k8s/forgejo/identity.sh) converges one `openidConnect` source from them, using discovery.
Missing values leave external sign-in off. In KIND the Forgejo pod reaches Rauthy's one public issuer through the same
loopback bridge as `navigator-web`, and `hudson dev forgejo up` aligns its port.

### Identity is issuer plus subject

An account that registers through OIDC is bound to its source and the provider's `sub`. A later sign-in finds it by that
pair, never by address. `ACCOUNT_LINKING = disabled` keeps an external login from attaching to an existing account by
email, and the link-account page cannot register one. Forgejo makes the first account it creates a site administrator,
so `identity.sh` reserves that seat with a local `navigator-admin` nobody can sign in as; a self-registered account is
never promoted.

### Admission: verified address, exact allowed domain

Registration is closed unless all of these hold:

1. **A verified address.** The source requires the `email_verified` claim to be `true`. Forgejo compares claim values
   through Go's `fmt.Sprintf("%s", value)`, so the boolean Rauthy and Google issue is matched as `%!s(bool=true)`; a
   `false`, a string, or a missing claim is refused.
2. **An allowed domain.** The `email_domain_allowlist` key of the `navigator-forgejo-admission` ConfigMap lists
   comma-separated DNS names, matched exactly by Forgejo's `EMAIL_DOMAIN_ALLOWLIST`: `example.test` does not admit the
   suffix lookalike `notexample.test`.
3. **A valid, non-empty list.** Forgejo reads an empty `EMAIL_DOMAIN_ALLOWLIST` as "any domain", so
   [`k8s/forgejo/admission.sh`](../k8s/forgejo/admission.sh) opens OAuth auto-registration only for a non-empty list of
   valid DNS names. A missing, empty, wildcard, or malformed list keeps `DISABLE_REGISTRATION = true` and
   `ENABLE_AUTO_REGISTRATION = false`, so nobody gets an account.

Every other path is off in the base configuration: local signup (`ALLOW_ONLY_EXTERNAL_REGISTRATION`), password and
basic-auth sign-in, OpenID 2.0 signup, and reverse-proxy authentication. Creating users through the API needs an
administrator.

The allowlist is the seam a later sync fills from the database's Brand domains. The deployment overlays do not commit
it, so a re-applied overlay never overwrites the sync. A change takes effect at the next pod start. Removing a domain
stops new accounts on it; accounts that already exist keep signing in until an administrator suspends them.

### Google sign-in without a second enrollment

People sign in to deployed Forgejo through Google OAuth. The base `app.ini` sets `GLOBAL_TWO_FACTOR_REQUIREMENT = none`,
and the OIDC source sets `--skip-local-2fa`, so Forgejo does not require its own authenticator enrollment or a second
code after Google sign-in. Google's account and Workspace authentication policy remains at Google. KIND uses Rauthy as
the synthetic OIDC issuer for the same callback contract.

Verified-email and exact-domain admission remain required. Local password sign-in, basic authentication and local signup
stay disabled. Repository access remains a separate authorization decision; signing in grants no Project membership or
repository administration.

`hudson dev forgejo smoke` proves each rule above against the KIND Rauthy with synthetic users only ([Forgejo on
KIND](forgejo-kind.md#the-smoke)).

## Authorization is decided elsewhere

OIDC supplies *identity* — who the caller is, stamped into the session at callback time. It does not decide
*authorization*. Navigator compiles and evaluates its Rego policy in process from `portal/policy/navigator.rego`. For
decision semantics (admin bypass, lawyer-tier writes, project-scoped reads), see
[`docs/access-model.md`](access-model.md#how-embedded-rego-decides); for runtime and Rego authoring, see
[`docs/rego-policy.md`](rego-policy.md). Browser and CLI requests check the signed session against the current Person
before route admission or renewal. A role or admission change invalidates existing sessions, including after the earlier
role is restored. The browser signs in again to establish a new session. A configured OIDC bearer verifier requires
`OIDC_ISSUER` and `OIDC_AUDIENCE`. Its verified subject must match an admitted Person whose stored role supplies the
policy input.

## Read-only client-DRI view

Navigator's client-DRI view is modeled after OAuth 2.0 Token Exchange's actor/subject split, not after IdP-side role
mapping. While viewing, the browser's signed `SessionData` changes its effective top-level identity to the matter's
client DRI (`sub`, `email`, `person_id`, `role = client`) and carries a `viewing_as_dri` actor block with the firm
member who started the view. That mirrors the RFC 8693 shape where the token's top-level subject is the represented user
and the `act` claim identifies the current actor.

The practical rules are:

1. Only a firm member who already belongs to the matter (Clerk, Lawyer, or a matter's lawyer DRI) may start the view,
   from that matter's own workbench page — there is no admin console control that lets one person view as an arbitrary
   client. The target is always the matter's client DRI, resolved server-side; the browser never supplies a target.
2. Embedded Rego and route-layer project visibility evaluate the effective client session, so portal reads use the same
   client ACLs as a real client login.
3. Every mutating request — every method but `GET`/`HEAD`/`OPTIONS` — is refused outright while `viewing_as_dri` is set,
   ahead of the ordinary Rego decision, with the single exception of the exit action. The view is read-only regardless
   of what the underlying client role would otherwise be allowed to write.
4. Every shared-layout page renders a persistent banner naming the DRI being viewed and a POST-only exit control.
5. Exiting the view reloads the firm member's `persons` row before restoring the session, so a demotion during the view
   is honored immediately.

This is still application-session state, not a Rauthy-specific feature. Rauthy remains a KIND-only identity provider and
production may use Google OIDC; both only need to provide the login identity. The DB-owned `persons.role` and signed
Navigator session own the view state.

## Verified end-to-end

`server/tests/oidc_e2e.rs` exercises the entire pipeline against a mocked OIDC provider and the compiled production
policy. Ten tests:

1. `full_oidc_flow_upserts_person_and_allows_lawyer` — happy path; person row created with email + name from the
   id_token.
2. `embedded_policy_denies_client_admin_route_with_403` — the compiled policy denies a Client-tier caller with 403.
3. `second_login_with_same_subject_does_not_create_duplicate_person` — re-running the login doesn't insert a second row.
4. `a_client_reaches_the_matter_surface_the_admin_routes_deny_them` — a Client-tier login reaches `/app/projects` with
   200; scoping happens in the handler, not at the route gate.
5. `user_with_db_lawyer_role_can_hit_every_admin_route` — pre-seeds `role = lawyer` in the DB, logs in (promoting the
   row), hits six app routes (`/app/lawyer`, `/app/admin/entities`, `/app/admin/jurisdictions`,
   `/app/admin/entity-types`, `/app/admin/templates`, `/app/admin/questions`) using the production policy. The people
   index is absent because it answers at `/app/admin/people`, Owner/Admin only.
6. `user_with_client_role_is_denied_from_admin_routes` — a pre-seeded Client-tier login still reads `role = client`
   after callback, and every admin route returns 403.
7. `db_role_revocation_takes_effect_on_next_login` — a lawyer user starts with lawyer, succeeds; row is updated to `role
   = 'client'`; next login produces a session that fails the embedded Rego check.
8. `callback_creates_a_client_and_reaches_the_empty_portfolio` — an id_token for an email with no `persons` row creates
   the client row and redirects to the empty portfolio, with no Project participation.
9. `callback_jit_creates_bootstrap_owner_with_owner_role_when_absent` — the configured bootstrap-Owner email JIT-creates
   its `persons` row with `role = owner` on first login to a fresh deployment.
10. `bootstrap_owner_role_heals_back_after_being_cleared` — the bootstrap-Owner row is pre-seeded as `client`, and the
    next sign-in restores `role = owner`.

Run them with:

```bash
cargo test -p server --test oidc_e2e
```

## Troubleshooting

- **`/auth/callback` returns 400 "invalid state".** Pre-auth cookie path / SameSite mismatch — the cookie set at
  `/auth/login` must be readable at `/auth/callback`. Over plain HTTP in dev that means `SameSite=Lax` + `Secure=false`.
- **JWKS fetch fails with a TLS error.** `OAUTH_ISSUER_URL` is `https` but in-cluster Rauthy is plain HTTP — set it to
  `http://…`; the spec permits it.
- **Token exchange returns `invalid_client`.** `OAUTH_CLIENT_SECRET` does not match the bootstrapped `navigator-web`
  client. Reconcile the environment-owned `rauthy-client` Secret and client registration.
- **id_token verifies but a role claim is empty.** Expected — the session role never comes from the token; it is read
  from the `persons` row at callback time (see above). Don't add a Rauthy role mapper to work around it.

## Canonical sources

- OIDC Core 1.0: <https://openid.net/specs/openid-connect-core-1_0.html>
- OIDC Discovery 1.0: <https://openid.net/specs/openid-connect-discovery-1_0.html>
- OIDC RP-Initiated Logout 1.0: <https://openid.net/specs/openid-connect-rpinitiated-1_0.html>
- OAuth 2.0 PKCE (RFC 7636): <https://datatracker.ietf.org/doc/html/rfc7636>
- Rauthy: <https://sebadob.github.io/rauthy/>
- Google Identity (OIDC): <https://developers.google.com/identity/openid-connect/openid-connect>
- OAuth 2.0 Authorization Server Issuer Identification (RFC 9207): <https://datatracker.ietf.org/doc/html/rfc9207>
- Microsoft identity platform, OIDC: <https://learn.microsoft.com/en-us/entra/identity-platform/v2-protocols-oidc>
- Entra ID token claims: <https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference>
- Multi-tenant apps: <https://learn.microsoft.com/en-us/entra/identity-platform/howto-convert-app-to-be-multi-tenant>
- Publisher verification: <https://learn.microsoft.com/en-us/entra/identity-platform/publisher-verification-overview>
- Redirect URI restrictions: <https://learn.microsoft.com/en-us/entra/identity-platform/reply-url>
- `oauth2` crate: <https://docs.rs/oauth2> · `jsonwebtoken` crate: <https://docs.rs/jsonwebtoken>
