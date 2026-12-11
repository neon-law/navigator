---
name: trademark-center-filing
description: >-
  File a United States trademark application from a Project's `trademarks/<slug>.yaml` with `navigator project trademark
  file`, entering USPTO Trademark Center in the lawyer's browser up to the signature screen and stopping there. Use when
  the lawyer asks to file, submit, or enter a trademark application, or to record its serial number and filing receipt.
metadata:
  kind: filing-guide
---

# File a trademark application through Trademark Center

Before naming a table, field, state, or UI concept, follow the **Find the term first** section in `AGENTS.md`, then read
the terms themselves:

```bash
navigator glossary show "Trademark Application"
navigator glossary show "Trademark Filing Run"
```

The CLI decides everything that can be decided: the rules, the fee quote, every field and its order, the Deadlines, the
Task, and the invoice lines. The agent's one job is typing the fields into Trademark Center, in the order the CLI gives
them. Never draft, reword, or reorder a value.

## 1. Start or resume the run

From the Project checkout:

```bash
navigator project trademark file trademarks/<slug>.yaml --firm-fee-per-class <dollars>
```

The command refuses an application `check` fails, and a specimen whose bytes `navigator project sync` has not brought
down. Fix what it names and run it again; it resumes at the step it stopped on.

## 2. Enter Trademark Center, then stop

Use the lawyer's signed-in browser as the [`browser-handoff`](../browser-handoff/SKILL.md) skill describes. Read the
fields in order from:

```bash
navigator project trademark sheet trademarks/<slug>.yaml --json
```

Enter each field's `value` on its `screen`, in array order. Attach the specimen files the `file` command listed. When a
screen asks for something the sheet marks as from the owner's Entity record, read it from the Entity in Navigator;
anything else missing is a reason to stop and ask.

Stop at the signature screen. The signatory signs the verified statement through Trademark Center's e-signature, and the
lawyer pays and submits. Never sign, pay, submit, accept terms, or enter a payment method. If a login, second factor, or
CAPTCHA appears, hand the tab to the lawyer.

## 3. Record the submission

After the lawyer submits, save the filing receipt outside the repository and run:

```bash
navigator project trademark file trademarks/<slug>.yaml --serial <serial> --receipt <receipt.pdf>
```

The command stages the receipt, writes the serial number, imports the TSDR record, queues the Deadlines for review,
opens a status Task, and prints the draft invoice command. Run `navigator project sync` to upload the staged documents,
confirm each Deadline in Court date review, and send the invoice only after the lawyer reviews the draft.
