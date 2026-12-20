---
title: "Client Project Open"
description: "A Client Project Open records a client opening a Project's page on one day."
---

A Client Project Open records that a client [Person](person.md) opened a [Project](project.md)'s page in the
[Portal](portal.md). The database keeps at most one record per client, Project and UTC day, so a reload or a second tab
records nothing new. The first record for a client and Project marks a first sign-in.

Code: `store::client_project_opens::ClientProjectOpen`, `store::client_project_opens::record`.

Each record posts one notice to the Project's private Slack channel. The notice states only that a client opened the
matter page, the time, and whether it was a first sign-in; it names no person, email address or document. A Firm user,
including one previewing the client page, records nothing. A Project with no private channel posts nothing and records
one telemetry event.

The table is `client_project_open`.

Schema: [`client_project_open`](../../store/postgres/schema.sql).
