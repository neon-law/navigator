# Connect Claude to Navigator

Add a remote MCP server in a client that supports Streamable HTTP. For Claude Code, run:

```sh
claude mcp add --transport http navigator https://www.guiebshook.com/app/mcp
```

Configure a client that can send the deployment’s bearer credential in the HTTPS Authorization header. Refresh it when
it expires. The server checks the Person’s MCP access and returns the tools available to the connection. [ChatGPT
setup](connect-navigator-to-chatgpt.md) uses Navigator sign-in and OAuth consent.

## Hosted Claude connectors

Use a hosted connector with an approved path to the Firm tailnet. In Claude, open **Customize → Connectors** and add a
custom connector. Enter your Brand's HTTPS URL ending in `/app/mcp`. Select the installation's Rauthy authorization
server and **Use your own OAuth client**. Enter the client ID and, for a confidential registration, its secret in
Claude's OAuth settings. Sign in as the Navigator Person authorized for the Firm. Enable the connector in the mobile
conversation.
[Setup](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp)

The connector lists the signed-in lawyer's participating Projects in the selected Firm. It can create a contact, open a
matter against an existing client and Entity in that Firm, and add an internal note to a participating Project. Opening
a matter requires a conflict attestation and, when the Firm has multiple Brands, a Brand key.

### Configure the authorization grant

Register a dedicated client in Rauthy with the exact callback `https://claude.ai/api/mcp/auth_callback`, the
authorization-code and refresh-token grants, S256 PKCE, short-lived RS256 access tokens, and the installation's
`https://<host>/app/mcp` resource in `allowed_resources`. Configure the resource as the client’s default audience when
the client omits the resource parameter. Set `NAVIGATOR_MCP_CLAUDE_CLIENT_ID` to the registered client ID. Navigator
verifies the signature against its configured `OIDC_JWKS_URL` and checks the issuer against `OIDC_ISSUER`.

Configure the `navigator:lawyer` scope to include the administrator-managed `firm_id` user attribute under
`custom.firm_id` in access tokens. Only identity administrators may assign or edit this attribute. An administrator
grant additionally requires the `navigator:admin` scope and current Admin membership in the signed Firm. On every
request Navigator checks the current Person, MCP admission, revocation time and Firm membership. Rauthy handles
refreshes. Keep client secrets and individual Firm assignments in the deployment's approved stores.

For a fresh Rauthy installation, mount these entries under the configured bootstrap directory. The Firm attribute has no
default. Assign a reviewed Firm UUID to each enrolled Person. Apply the client resource settings through the Rauthy
client administration API after bootstrap.

`user_attributes.json`

```json
[{"name":"firm_id","desc":"Owning Firm for the Navigator connector","user_editable":false}]
```

`scopes.json`

```json
[
  {"name":"navigator:lawyer","attr_include_access":["firm_id"]},
  {"name":"navigator:admin","attr_include_access":["firm_id"]}
]
```

## Find a Template in chat

Ask Claude to list Navigator Templates or describe the document you want. The read-only `list_templates` tool returns
the codes and titles of public Templates in the bundled shared catalog, with descriptions where supplied. Claude can use
that metadata to suggest a Template.

When the request is “create a work in progress,” pass the wording as `intent`. The tool returns a clarification asking
whether the user wants a Work In Progress summary for a matter or wants to record time or a cost. Ask the question
before suggesting a Template or taking action.

## Signed-in tools

Ask for your Projects, deadlines, or other tools available to your account. The server verifies the caller and applies
the tool's role and Project rules. Clients use [Client MCP](connect-navigator-to-chatgpt.md) for their formation drafts.
Firm administration requires a lawyer-tier Person. Navigator records the actor's ID, role, tool, and tier decision.
Actions that require explicit lawyer approval take place in Navigator.

Which lens depends on the tier, and the two answer different questions, so they return different shapes. The `lens`
field on the response says which one came back.

| Tier | Lens | What comes back | Predicate |
| --- | --- | --- | --- |
| `lawyer`, `clerk`, `client` | `membership` | the matters the caller is on, with `id` | `access::visible_projects` |
| `owner`, `admin` | `directory` | `code`, `name`, `status`, `lawyer_dris` | `projects::matter_directory` |

The membership lens is the same predicate `/app/projects` renders from, and it carries the `id` the write tools take.

Owner and Admin are not invited to matters, so they hold no participation row and the membership lens would correctly
show them nothing. The directory lens is oversight instead: it answers which matters exist and who is accountable for
each, and carries nothing a matter *contains*. There is no `id` on it deliberately — `code` is the stable handle, and
anything a matter holds is membership's to disclose. A `lawyer` does not get this lens.

The server refuses a bearer credential without a matching admitted Person and MCP access. An account with no eligible
Project participation receives an empty membership list.

`show_person` searches the firm's own people directory, so it is firm-side: `owner`, `admin`, and `lawyer` read it,
while `clerk` and `client` are refused. A refusal rather than an empty list, because nothing the model could type would
make the read succeed, and "no matches" would teach it the directory is empty.

## Opening a matter end to end

Everything the onboarding chain needs is in the offered set, so this is one conversation:

1. **The organization and its people.** Hand Claude the contact list and ask it to load them. It calls
   `bulk_import` with one document; find-or-create means a re-run changes nothing. The payload contract is
   [`bulk-contact-import.md`](bulk-contact-import.md).
2. **The matter.** `create_project` against the entity that import created. It needs a `code`, stored exactly as
   given — later the base of its repository name. A code is unique within the Firm; give Claude the exact code rather
   than a stem for it to slug, since a code already in use by another matter is refused, not disambiguated. It also
   requires the opening attorney's conflict `attestation`, and refuses without it.
3. **Who is on it.** `link_person_project` per participant.

`create_project` provisions the matter's repository itself, best-effort: `store::project_surfaces::reconcile_after_open`
runs right after the matter opens and, when forge credentials are configured, creates or adopts the GitHub repository
named for the code and records its URL on `projects.repository_url`. Missing forge configuration skips that step rather
than failing the open, so an unconfigured deployment still records the coordinate with no repository behind it yet. An
operator reconciles later:

```bash
navigator project setup <code>
```
