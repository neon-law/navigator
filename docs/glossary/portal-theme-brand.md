---
title: "Portal Theme Brand"
description: "The Firm-owned Brand selected for the Firm's base website URL."
---

A [Firm](firm.md) can select one of its [Brands](brand.md) for the website link on its overview. The selection is stored
in `firm.portal_theme_brand_key`. The overview uses the selected Brand's approved website URL or registered public host.
If that Brand has no website, it uses the first owned Brand with a website, ordered by name.

Clerks, Lawyers, Admins, and Owners share Navigator's workspace appearance across Firms. The sidebar identifies the
Firm. Clients see the Brand of the host where they sign in and the Brand of their Project in its portal. All signed-in
workspaces use Plus Jakarta Sans.

An Owner or the Firm's own Admin can select an owned Brand under **Base Firm URL** on the Firm edit page. An Owner can
change the approved website URL in Brand settings.

Schema: [`firm`](../../store/postgres/schema.sql).
