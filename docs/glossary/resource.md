---
title: "Resource"
description: "A Resource is one of the private or client-shared places where work on a Project happens."
---

One of the places work on a [Project](project.md) happens: a private Slack channel, a private Notion page, a private
Google Drive folder, the firm-side [Project Calendar](project-calendar.md), and optionally a Slack channel or Notion
page shared with the client, the client's [Booking Link](booking-link.md), and the matter's [Portal](portal.md). The
matter page's *Resources* panel lists them.

Code: `webapp::project_resources::ProjectResource`, `webapp::project_resources::visible_resources`,
`model::projects::is_valid_resource_url`.

- A resource is **firm-only or shared, and its name says which**: the private Notion page and channel hold work product
  and lawyer-only discussion. `visible_resources` is the one place the split is applied; a firm-only resource is never
  built for a client, so its URL reaches neither markup nor hydration payload.
- An unset resource is absent, never an empty slot, so a client cannot tell "none" from "kept private".
- Every firm tier, [Clerk](role.md) included, reads the private half; the lawyer tiers configure Slack, Notion, and
  Drive through the matter edit form, the one write path. Unchecking a card's "share with the client" toggle and saving
  clears the shared value. The calendar id and booking link are set with `navigator project set`.
- Five are URLs on the `project` row (`internal_slack_channel_url`, `external_slack_channel_url`,
  `private_notion_page_url`, `shared_notion_page_url`, `booking_url`), each validated because it renders as an `href`.
  Drive links `drive_folder_id` once `navigator project setup` has verified it as the root [Drive Ingest
  Folder](drive-ingest-folder.md), for the Lawyer lens only. The calendar derives from `calendar_id`; the portal exists
  with the matter.
- Navigator stores addresses, not permissions: who may open a Notion page or Drive folder is governed by that service's
  sharing, which Navigator neither reads nor enforces.
