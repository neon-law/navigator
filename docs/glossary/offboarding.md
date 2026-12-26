---
title: "Offboarding"
description: "A Notation that closes a matter."
---

The codebase term for the [Notation](notation.md) that **closes a matter**, the mirror of onboarding. With clients it is
the **closing letter**: the firm-signed letter confirming the representation is concluded, seeded as
[`offboarding__letter`](../../templates/notations/neon_law/offboarding__letter.md) (the filename stem is its stable
template code). An open Project with no Notations is a pitch, and its offboarding letter may be its first Notation so it
can close without an engagement.

Code: `rules::kind::Kind::Offboarding`, `rules::kind::Kind::closes_a_matter`, `store::projects::matter_lifecycle_sets`,
`cli::projects::lifecycle::offboard`.

- Completing the questionnaire parks the Notation at [Lawyer Review](lawyer-review.md) for the Project's lawyer
  [Directly Responsible Individual](directly-responsible-individual-dri.md). The Project closes when the lawyer confirms
  delivery. Archiving the repository as a [Closed Repository](closed-repository.md) is a separate step this close never
  gates. Commands: [Project lifecycle commands](../project-repositories.md#project-lifecycle-commands).
- The lifecycle flag keys off the declared `kind: offboarding`, never the template `code`, so a bespoke closing letter
  counts. The Projects-list indicator reads presence, not execution: it reads no signature state, so it says `onboarding
  on file`, never a status word such as `live`.
- The filed letter sits in the `Engagement` [Matter Folder](matter-folder.md), and `navigator.yaml` names its
  [Pointer](pointer.md) as `project.offboarding`.
- The workflow step names in the template's `workflow:` block (`generate_pdf__closing_letter`,
  `firm_signature__closing_letter`) and the `closing_letter_storage_key` prefix are frozen: a step name is part of a
  durable journal and the prefix already holds objects.
