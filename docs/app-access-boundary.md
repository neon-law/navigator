# Navigator access boundary

Clients sign in at `/portal` and open their Projects under `/portal/projects` on the Project's Brand host. Navigator
checks the session, Brand, Project participation, document visibility, and action permission. The firm workspace and its
APIs use `/app`. The Firm's tailnet policy controls who can use the fixed egress. Navigator still authenticates and
authorizes each request after Cloud Armor admits its source. The same edge applies to Clerk, Lawyer, Admin and Owner.
Client MCP at `/portal/mcp` uses the public backend and requires a client credential valid on that Brand. Firm MCP at
`/app/mcp` uses the protected MCP backend. The legacy Firm MCP path `/mcp` uses that same protected backend.

## Network access and deployment configuration

| Surface | Network route | Application checks |
| --- | --- | --- |
| `/portal` and descendants | Public web backend | Client sign-in or client MCP credential |
| `/app` and descendants, and `/mcp` | Firm backends when configured | Role and Project permissions |
| OAuth, provider callbacks and machine integrations | Public outside `/app` | Endpoint-specific credentials |

Client MCP checks the Brand and Project scope of tool calls. Firm MCP and A2A travel under `/app`. Provider callbacks
and CI integrations validate their own signatures or scoped credentials. Verify Client MCP OAuth discovery at
`/.well-known/oauth-protected-resource/portal/mcp` on each Brand host before announcing availability.

Operators set `NAVIGATOR_APP_ARMOR_POLICY` and `NAVIGATOR_APP_EGRESS_IPS` in the deployment record. These are
per-deployment coordinates. The renderer uses fixed route groups, and the Portal’s network access needs no exemption
variable. Treat an unset policy as application-only access and record that posture before shipping. A configured policy
requires the exact source inventory and a default HTTP 403 rule. `ops ship` reads the policy before it applies the
Ingress. A successful render proves the configuration, and inspection of the deployed backend proves attachment.

Keep [credentials in Secret Manager](deployment-secrets.md#the-published-record) and inject them through the
deployment’s documented bindings. Keep the public backend on origin-controlled caching. Portal responses carry
`Cache-Control: private, no-store`. The Firm application and MCP backends disable CDN. HTTPS protects the connection,
and the application still enforces each endpoint’s authorization after the network admits it.

See [GKE Ingress configuration](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/ingress-configuration) and
[The Twelve-Factor App’s configuration guidance](https://12factor.net/config).

## Reissue client links

Deploy the portal before attaching the edge policy. Reissue outstanding client links while existing `/app` links can
still reach Navigator. Once the edge is enforced, an off-tailnet caller cannot reach an application redirect at an old
address.

- **Matter invitations, welcome and onboarding correspondence, matter page links and client bookmarks**. Generate the
  portal invitation for the same Project. Keep its Brand origin and use the new matter address.
- **Intake invitations and resumption links**. Regenerate the outstanding Notation link from its current state. Keep the
  original Project and Notation.
- **Review links, conversation links, document links and ZIP exports**. Open the client's matter and copy the
  corresponding current portal link. Regenerate signed download links from the document page.
- **Invoice PDF links and Workspace Credit checkout returns**. Reissue the PDF from the existing invoice. Reconcile
  outstanding checkout sessions that still return to the firm namespace.
- **DocuSign captive signing links, return URLs and document links**. Reissue the portal signing link. Verify
  outstanding provider-side return settings and the existing envelope state before sending an update.
- **Retired matter portal subtree and sign-in URLs carrying a client `return_to`**. Give the recipient the current
  portal matter address, including the supported destination if they have a pending action.

Use the Firm's authorized correspondence history, Navigator's sent-mail and invitation records, and outstanding provider
sessions to find recipients and current actions. Search for `/app/projects`, `/app/notations` and `/app/profile` on each
Brand origin, including URL-encoded sign-in returns. Keep recipient-level records in the authorized Firm workspace.
Prepare corrected drafts for lawyer review and record completion privately. Check the client journey in staging before
reissuing links. Require completion of the live inventory and reissues before attaching the policy.

## Machine access

- **Forgejo runners**. The existing TLS host and Forgejo OIDC exchange remain. Upgrade the runner's Navigator CLI to a
  release that consumes the mint's CI API base path. Run a synthetic gate and dry-run reconciliation from an actual
  runner. Confirm another Project and writes outside the minted scope receive a refusal.
- **GitHub project workflows**. Upgrade the reusable workflow and the CLI it installs. Check the document gate, seeds,
  and both notification events. The endpoints under `/integrations/ci` accept only signed, scoped CI bearers and reuse
  the firm API handlers and policy.
- **External staging CI**. Use an approved private runner network that reaches the firm backend. Preserve TLS, the OIDC
  audience, and staging identity checks. Set `STAGING_E2E_RUNNER_LABEL` to the approved runner label. In the published
  staging record, set `NAVIGATOR_E2E_EXPECTED_REPOSITORY` to the exact Actions repository and identify the synthetic
  Lawyer bot with `NAVIGATOR_E2E_BOT_PERSON_ID` or `NAVIGATOR_E2E_BOT_EMAIL`. Reconcile staging on the same tag with
  Armor unset, then dispatch `staging-jev-e2e.yml` on `main` with `require-trusted-runner=true` to exercise the E2E OIDC
  exchange and staging API. Trusted runs record raw evidence in the private staging ship log sink under
  `ship/staging-e2e/` and show the upload outcome in the Actions summary.
- **MCP**. Move client registrations to `/portal/mcp` and reconnect for the new OAuth resource. Use `navigator sync`
  to update project-local Firm registrations to `/app/mcp`. Update the Firm OAuth resource for each Brand and verify an
  approved private path for each Firm connector. Test sign-in from the connector’s runtime.
- **Callbacks and webhooks**. Keep provider callbacks on their existing public endpoints. Verify OIDC login and host
  handoff, DocuSign return and Connect delivery, Stripe, mail, SMS, Calendar, Forgejo and social callbacks used on the
  row. Update Slack's Interactivity Request URL to `/integrations/slack/interactivity` during reconciliation. Exercise
  provider signature and replay checks with synthetic events.

## Staging and production

1. Provision the reserved egress addresses in the separate network project with `hudson ops gcp egress --check`, then
   without `--check`. It reads `NAVIGATOR_EGRESS_PROJECT_ID`, `NAVIGATOR_EGRESS_SITES`
   (`name=zone:machine-type:cidr[:exit]`, comma-separated) and `NAVIGATOR_EGRESS_ARMOR` (`project=policy` pairs) from
   the operator's environment. Each site gets a reserved IPv4 and IPv6 address. An `exit` site is a tailnet exit node
   only and stays out of the Cloud Armor allowlist. Then run `hudson ops gcp egress-tailscale --check`, then without
   `--check`. It reads each VM's Tailscale settings over IAP and converges its tags, exit node, Tailscale SSH, app
   connector and the routes in `NAVIGATOR_EGRESS_APP_ROUTES`. A signed-out VM prints a sign-in URL for a Firm admin.
   Confirm enrolled employee routing uses the addresses, including when another exit node is selected. For regional
   redundancy, assign both connectors to the same apps or advertise the same approved routes from both. Allow both
   reserved addresses in each environment before testing failover.
2. Deploy the portal and CI routes with the access policy unset. Complete the link reissues and machine checks.
3. `ops gcp egress` creates each application project's global Cloud Armor policy, allowing the reserved IPv4 addresses
   of every site that is not exit-only and denying every other source with HTTP 403, and keeps its allow rule on those
   addresses. Set `NAVIGATOR_APP_ARMOR_POLICY` to that policy name and `NAVIGATOR_APP_EGRESS_IPS` to the comma-separated
   addresses in the row's published record with `hudson ops deployments set`. `ops ship` checks the policy rules against
   those addresses before applying the Ingress.
4. Reconcile staging. Inspect the load-balancer URL map, backend services, and NEGs. Confirm each rendered Brand
   host routes `/app` and `/app/*` to the firm backend and `/app/mcp` and `/mcp` with their descendants to the dedicated
   MCP backend. Check CDN is disabled and the policy is attached to both. Confirm the public backend serves `/portal`,
   `/portal/mcp`, and the public site.
5. Record each Brand host's off-tailnet HTTPS result for the exact path, trailing slash, child, and MCP paths. Exercise
   raw requests for encoded characters, repeated slashes and dot segments. Any normalization redirect must land on a
   protected route. Probe the load balancer by IP with the correct Host and TLS name, an unmatched Host, and every
   separately exposed origin. Confirm the pod and service ports lack an external path. Verify spoofed forwarding headers
   leave the decision unchanged.
6. Repeat from an enrolled employee device. Check that an anonymous firm request still requires sign-in and that a
   valid session opens the workspace. Exercise Clerk, Lawyer, Admin and Owner sessions on and off the tailnet. Compare
   the observed source on the load balancer to the reserved egress in the private inventory. Use synthetic clients
   off-tailnet to follow login, matter, conversation, review, intake, document and invoice flows. Inspect browser
   requests for `/app` calls. On Client MCP, check the tool list, a permitted Project read, a different Brand, and a
   Firm tool refusal. Verify client and Firm OAuth credentials fail on the other MCP resource.
7. Repeat the machine and callback checks with the policy attached. Isolate the outage to the staging test path and
   drill recovery using the Firm's independent operator access. Verify public and client service during the outage and
   that employee access returns through a verified egress address. With two connectors, take the primary offline and
   confirm a new employee request reaches `/app` from the standby address in the load balancer log. Drill manual
   exit-node switching separately for workflows that use a selected exit node. Record recovery time and the Cloud Armor
   decision privately.
8. Review the staging evidence and obtain explicit production approval. Keep the portal and CI release in place during
   production attachment. Verify the same route, source and session checks before closing the change window.

For a recovery that preserves enforcement, restore the egress node through independent operator access or switch to
another verified reserved egress. When an incident operator explicitly authorizes returning to application-only access,
remove the policy coordinate from the affected deployment and reconcile the same release. The render restores the public
routing for firm paths and clears the MCP policy binding. Verify the load balancer has converged before closing the
incident. The portal remains on its published URLs throughout rollback.

Google documents the per-Service policy binding and empty-name removal in its [GKE Ingress configuration
reference](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/ingress-configuration).

## Control-plane access

A database session on a deployed row runs through `kubectl`, so the GKE control plane is the door to it. Set
`NAVIGATOR_EGRESS_CONTROL_PLANES` to comma-separated `project/location/cluster` entries and `hudson ops gcp egress`
limits each control plane to the reserved IPv4 addresses of every site that is not exit-only. It also refuses Google
Cloud's own public addresses, and it stops when the cluster's DNS endpoint admits external traffic, because that
endpoint has no source allowlist.

The gate decides where a session starts. IAM and Kubernetes RBAC still decide who may open one, and an enrolled device
with a deployer's credentials can still edit a database. A project Owner can remove the gate.

Turn it on for staging, prove it, then repeat for production:

1. Add each control plane's public endpoint as a `/32` to `NAVIGATOR_EGRESS_APP_ROUTES` and run `hudson ops gcp
   egress-tailscale`. Approve the routes and confirm `kubectl get nodes` works from an enrolled device.
2. In the tailnet policy, define `tag:deploy` and let it reach only those endpoints on TCP 443. Create a federated
   identity for GitHub Actions with the `auth_keys` scope and that tag, and limit its subject to this repository's
   `staging-deploy` and `production-deploy` environments.
3. Store its client ID and audience as `TAILNET_DEPLOY_CLIENT_ID` and `TAILNET_DEPLOY_AUDIENCE` in both environments,
   and set the repository variable `TAILNET_DEPLOY_ENABLED` to `true`. Run a staging deployment and confirm it joins.
4. Run `hudson ops gcp egress --check`, read the control-plane line, then run it without `--check`.
5. Confirm `kubectl get nodes` works on the tailnet and times out off it, then run another staging deployment.

If every egress site is down, a project Owner restores access with `gcloud container clusters update <cluster>
--location <location> --project <project> --no-enable-master-authorized-networks`. Run `hudson ops gcp egress` again
once a site is back.
