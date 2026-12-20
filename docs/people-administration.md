# People administration

How People, their contact details, their Firm and Project memberships, and Relationship Log observations are created and
maintained. The glossary defines each noun: [Person](glossary/person.md), [Person–Firm
Role](glossary/personfirm-role.md), [Person–Project Role](glossary/personproject-role.md),
[Address](glossary/address.md), [Person Phone](glossary/person-phone.md), and [Relationship
Log](glossary/relationship-log.md).

## People and mailboxes

`site import person` accepts an optional `role:`, allowing `lawyer` or `clerk` only on a Brand's approved email domain.
It reads `previous_email:` and `emails:` on a record: a Person who answers to any of them is updated to the record's
`email` instead of duplicated, and the rest are kept as aliases. Aliases are more `person_mailbox` rows, and
`store::persons::find_by_any_email` finds a Person by any of them.

`navigator site person add-email <person-id> --email <address>` asserts a secondary address on a Person visible in the
Firm directory. `navigator site person show --email <address>` resolves either address to the same Person.

When a duplicate already exists, `navigator site person merge <keep> <drop>` (`store::person_merge`) moves the dropped
client Person's Conflict-Check Graph edges, Project participation, and Relationship Log rows to the kept Person in one
transaction, hands over both addresses, and deletes the duplicate last. Refusals are described in [storage
models](storage-models.md#people).

A firm admin deactivates a departed Person from Admin → People; reactivating undoes it.

## Firm membership

A Firm's Admin DRI is set when the Firm is created: `store::firms::create` takes `admin_dri_person_id` and refuses an
ineligible Person, so no Firm exists without one. `store::firms::appoint_admin_dri` is the only writer afterward: an
Owner-only, one-transaction transfer that clears the outgoing DRI and sets the incoming one, so a reader never observes
zero or two. An Owner appointed to a Firm where they hold no row gets the `admin` membership in the same transaction; an
Admin must already hold one. The Owner uses the Admin DRI picker on `/app/admin/firms/{id}/edit`. An Owner who is a
Firm's Admin DRI holds that Firm's DRI-only capabilities (integration secrets, Brand creation).

Every membership-removal door consults `store::firms::refuse_admin_dri_orphaning` before deleting a row or changing it
away from `admin`. `store::firms::admin_dri_invariant_report`, printed by `hudson ops firms doctor`, scans for a Firm
that is missing, has several, or holds an ineligible designation. Neither repairs a row; a human fixes a reported Firm
through the Owner surface.

`store::people_commands::create_person` grants a new Lawyer or Clerk membership right after the Person write, in the
Firm the creating surface names or, by default, the deployment's anchor Firm (`store::firms::anchor_firm`). It grants no
Owner or Admin membership and never offers a Client one. The canonical seed's fixture people are seeded `client` and
promoted afterward, so the seed's own `seed_firm_memberships` sweep adds theirs.

The Firm page (`/app/admin/firms/{id}`) shows each member's `added_by` and last sign-in
(`person_sign_in.last_signed_in_at`), from `store::firm_membership_records`.

## Project participation

`navigator site person create --project <code>` creates the Person and then adds the participation row; when the
participation is refused it exits non-zero and names the created Person and the `navigator project participant add`
command that finishes the link. `navigator project participant add <person-id>` adds the row for an existing Person.

The `person_project_role` seed model (`seeds/PersonProjectRole.yaml`) keys on the two foreign keys and names each by a
lookup:

```yaml
lookup_fields: [person_id, project_id]
records:
  - person: { email: client@example.com }
    project: { code: sample-estate }
```

## Phone numbers

`site import person` accepts a `phone:` primary-mobile shorthand and a `phones:` list with `number`, `label`, and
`primary` on each entry. Without `--overwrite` an import adds new numbers and keeps saved numbers and the primary
designation; `--overwrite` also updates the label and primary flag of a matching number.

`navigator site person phone add --email <email> --phone <number> --label mobile` adds a number to an existing Person;
`--dry-run` previews it. The command reads the number back and prints `navigator project setup --all`, which syncs
Member Contacts before its scheduled run. `navigator site person show --email <email>` lists saved numbers primary
first. For a Person a Project Reference names on a Project where you participate as a lawyer, use their primary email.

## Addresses

`navigator site import address` accepts a Person address with lookup fields `person_id`, `line1`, and `postal_code`. The
record names the owner by `person.email` and gives `line1`, optional `line2`, `city`, `region`, `postal_code`, and
`country`. For an Entity address, declare lookup fields `entity_id`, `street`, and `zip`, name the owner by
`entity.name`, and supply `street`, `city`, `state`, `zip`, and `country`. Include `entity.entity_type.name` when the
Entity name alone is ambiguous. An existing owner, street, and postal code match is left unchanged.

### Web displays

- Project Contacts and the lawyer Contacts directory load Person and Entity addresses after Project access.
- Admin Addresses and Mailrooms load their addresses under the directory's Owner/Admin gate.
- Letter details resolve the destination Mailroom after checking access to the Letter's Project.
- The Project roster's postal service entries and the signing ceremony's place use the authorized Project lens.
- Brand letterhead configuration uses the Admin gate. The public Firm footer renders only its configured offices.

### Map infrastructure

Set `NAVIGATOR_NOMINATIM_URL` to the base URL of a self-hosted Nominatim service in the deployment's network. Navigator
accepts a loopback IP for local development or a Kubernetes service name ending in `svc.cluster.local`. Use a service
that queries its own OpenStreetMap data and has no forwarding, request logging, or external fallback. The geocoder
accepts an unambiguous building-level result. The point is stored on the Address and reused until its postal fields
change.

Mount a read-only, privately hosted OpenStreetMap raster corpus under `NAVIGATOR_OSM_DIRECTORY`. Use standard XYZ PNG
tiles at zoom 16. The preview is an inline raster in the authorized page, with no separate browser tile request. For
published and Project-authored address text, provision the verified location as `longitude,latitude` in
`addresses/<sha256>` under this directory. Hash the displayed postal lines joined with LF and no trailing newline.
Provision private entries and imagery inside the same infrastructure as the application. The geocoder and tile corpus
are optional; missing coverage leaves the address readable.

## Relationship observations

A signed-in lawyer records an observation about an existing Person or Entity on a Project with `navigator relationship
add`, using `--project <code>` or the current Project checkout. Supply `--person <id>` or `--entity <id>`, a type such
as `witness` or `adverse_to` with `--type`, and `--detail <text>`. Use `--request-id <uuid>` to retry the same
observation without appending it twice.

An operator appends rows through the `relationship_log` model of `navigator site import`, keyed by the subject Person's
email, the action, and the detail, so re-importing an identical row appends nothing. A Project-scoped seed session
stamps its own Project and refuses a row naming another. `navigator project docket ingest` writes one row per person per
filing from a court notice's Service List and stamps the checkout's Project.
