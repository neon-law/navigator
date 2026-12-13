---
title: "Address"
description: "An Address is a postal location attached to a Person, an Entity, or neither."
---

A postal address attached to a Person, to an Entity, or to neither (the mailroom placeholder). The person/entity
exclusivity is enforced by the application, not the schema.

- Schema and queries: [`store::addresses`](../../store/src/addresses.rs) —
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)

The table is `address`.

Schema: [`address`](../../store/postgres/schema.sql).

`navigator site import address` accepts a Person address with lookup fields `person_id`, `line1`, and `postal_code`. The
record names the owner by `person.email` and gives `line1`, optional `line2`, `city`, `region`, `postal_code`, and
`country`. For an Entity address, declare lookup fields `entity_id`, `street`, and `zip`. Name the owner by
`entity.name` and supply `street`, `city`, `state`, `zip`, and `country`. Include `entity.entity_type.name` when the
Entity name alone is ambiguous. An existing owner, street, and postal code match is left unchanged.

An Address can hold a WGS84 point. The point belongs to the same access scope as the postal lines. Changing any postal
field clears the point in the same write. For a resolved Address, Navigator renders nearby OpenStreetMap imagery with
attribution if the configured tile corpus covers the point. The postal lines remain visible for every Address, including
a PO box or an ambiguous lookup.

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
accepts an unambiguous building-level result. Geocoding takes place in Navigator after the address read is authorized.
The point is stored on the Address and reused until its postal fields change.

Mount a read-only, privately hosted OpenStreetMap raster corpus under `NAVIGATOR_OSM_DIRECTORY`. Use standard XYZ PNG
tiles at zoom 16. The preview is an inline raster in the authorized page, with no separate browser tile request. For
published and Project-authored address text, provision the verified location as `longitude,latitude` in
`addresses/<sha256>` under this directory. Hash the displayed postal lines joined with LF and no trailing newline.
Provision private entries and imagery inside the same infrastructure as the application. The geocoder and tile corpus
are optional and missing coverage leaves the address readable.
