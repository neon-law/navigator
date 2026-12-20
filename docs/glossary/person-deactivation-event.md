---
title: "Person Deactivation Event"
description: "An immutable record that a firm deactivated a Person who left it, or reactivated them, and who did."
---

Each event names the [Person](person.md), the actor, whether the Person was deactivated or reactivated, and when. A
deactivated Person, such as a former employee, cannot sign in, and every session they hold ends at once. People lists
and person pickers leave them out, and they come off their matters. Their record and history stay, and Admin → People →
Former members lists them for reactivation.

Code: `store::persons::deactivation`.

The table is `person_deactivation_events`.

Schema: [`person_deactivation_events`](../../store/postgres/schema.sql).
