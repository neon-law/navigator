---
title: "Service List"
description: >-
  A Service List is the set of people a court notice is electronically mailed to, each named with the party they appear
  for.
---

The people a [Notice of Electronic Filing](notice-of-electronic-filing.md) was electronically mailed to. Each entry is a
name, often the party that person appears for (`… on behalf of Creditor …`), and one or more email addresses.

Code: `cli::projects::docket::service_list::status`.

A Service List supplies observations for conflict checks. After filing the documents and recording the numbered Docket
Entries, `navigator project docket ingest` queues one job per [Person](person.md) on each entry's list. The job uses the
recipient's first email address, resolves known aliases, and appends the Person's [Relationship
Log](relationship-log.md) observations. An example is `<name> appears for <party> in <case>, per D.I. <n>`. The
observations supply evidence for authorized [Relationship Edge](relationship-edge.md) commands.

A Service List never creates a [Person–Project Role](personproject-role.md). Participation follows `person.role`, which
defaults to `client`, so a project role would put opposing counsel on the client side of the matter.
