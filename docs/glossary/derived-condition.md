---
title: "Derived Condition"
description: "A Derived Condition is a named Boolean value computed from a Notation's answers at render time."
---

A Derived Condition names a Boolean expression in a [Notation](notation.md). Its operands are declared yes-or-no states
or other Derived Conditions. A template or [Clause](clause.md) can read the name in its body. A [Questionnaire
route](questionnaire-route.md) can branch on the name: the true result takes that edge, and `_` takes the false or
incomplete result. An [Eligibility Checklist](eligibility-checklist.md) shows each operand and the result. Navigator
evaluates it when rendering and leaves it blank until its operands have answers. The underlying answers remain the
records used for lawyer review.
