---
title: "Project Calendar Guest Override"
description: "A Project Calendar Guest Override records the participants chosen for one shared Calendar event."
---

A lawyer can save a guest list for one event on a [Project Calendar](project-calendar.md). The list can be empty.
Navigator checks the selected People against the current eligible [Project](project.md) roster on each reconciliation.
Removing the override restores the Project setting.

The table is `project_calendar_guest_override`. Its key contains the Project ID, Calendar ID, and provider event ID.
Google's private event properties record which addresses Navigator added. They travel in the same update as the guests.
