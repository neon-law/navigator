---
title: "Question Type"
description: "A Question Type names the value type used by a questionnaire State."
---

The `<type>` half of a questionnaire [State](state.md) name (`<type>__<role>`) — a closed set defined by
[`store::question_registry::QuestionType`](../../model/src/question_registry.rs). Each type is a **record** (creates or
links a `store::entity` row — `person`, `entity`, `address`, …), a **reference** (selects a seeded row — `jurisdiction`,
`entity_type`, `project`, …), or a **custom** primitive (`custom_text`, `custom_single_choice`, `custom_datetime`, …).
Record and reference types pair a singular with an explicit plural/aggregate (`person`→`people`). A
[Schedule](schedule.md) (`schedule`) is a custom aggregate of typed rows, not a document body. A [Questionnaire
Group](questionnaire-group.md) is a heading over states, not a type. `N113` grounds every typed state to this registry,
`N114` orders `__for_` children after their parent, `N115` resolves body paths and iterators against the declared states
while `N120` does the same for a bare `{{type__role}}` token; both require the state on every rendering [Questionnaire
Route](questionnaire-route.md). `N117` requires every `custom_text__*` role to be an allowlisted free-text primitive
(glossary nouns — names, emails, countries, phone numbers — can never be allowlisted), and `N118` requires a reachable,
acyclic routing graph with complete choice coverage and paths to `END`. Use the glossary model and its dotted fields —
`person__client` plus `{{person__client.email}}` — before reaching for a custom primitive. See
[`notation-authoring`](../notation-authoring.md).

Code: `model::question_registry::QuestionType`.
