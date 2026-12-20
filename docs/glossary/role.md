---
title: "Role"
description: "A Role is the system-wide authorization tier a Person carries in person.role."
---

The **system-wide authorization tier** a [Person](person.md) carries in `person.role`. A person holds exactly one of
five tiers; a [Participation](participation.md) then scopes them to Projects.

Code: `model::persons::Role`, `store::persons::Role`.

- **Owner** — the human who owns the system. Inherits every Admin and Lawyer capability and alone may create, edit, or
  demote an Owner identity.
- **Admin** — a licensed lawyer with system-administration authority. Cannot govern an Owner identity.
- **Lawyer** — a person licensed to practice law. Same per-Project visibility as `client`; the difference is what the
  lawyer may *do* on a visible Project (edit, sign, file) and supervising Clerk work.
- **Clerk** — a supervised non-lawyer firm worker. Clerk's read-only lens under `/app/projects` shows only firm-assigned
  Projects with a disclosed licensed-lawyer `lawyer_dri`; it never inherits lawyer-work, advice, Git, MCP, or
  `/app/lawyer` authority.
- **Client** — a person the firm represents on at least one matter. Sees only Projects with a matching
  `person_project_role` row.
- **Anonymous** — not signed in and no `person` row; sees only public pages.

Owner and Admin pass route admission and use the Project directory without a participation row, but matter-content
routes still apply the participation gate. Person deletion is client-only for every privileged tier.

`role` is read from the database at callback time, never trusted from the OIDC token. It is stored as `TEXT`, defaulting
to `client`; a verified identity creates a `client` on first sign-in, and the configured Owner email creates an `owner`.
See the [access model](../access-model.md).
