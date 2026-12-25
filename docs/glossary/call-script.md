---
title: Call Script
description: "What a caller hears on a Brand Phone Number: a greeting, the extensions that forward, and a fallback."
---

A **Call Script** is what a caller hears when a [Brand Phone Number](brand-phone-number.md) picks up: an opening
greeting, one extension per person who takes calls, and the fallback message everyone else hears before the line hangs
up. An extension is the digits a caller keys, ended with the pound key, the name the greeting speaks, and the phone the
call forwards to. A forwarded call carries the caller's own number as caller ID.

A Twilio Function or a Twilio Studio Flow runs the script. The Function for the shared voice line, +1 510 800 2090, is
`deploy/twilio/shared-line.js`: it answers a single key without the pound key and offers one option per Brand. For a
number on a Studio Flow, `hudson ops call-script` renders the Flow from flags, compares it with the published one, and
publishes a new revision only with `--apply`. A forwarding destination that is a person's own phone is an operator's
flag or a Twilio environment variable, never a value in this repository, and the command does not echo it.

- [Shared voice line menu](../third-party-integrations.md#the-shared-voice-line) ·
  [`deploy/twilio/shared-line.js`](../../deploy/twilio/shared-line.js)
- [`deploy/src/devx/call_script.rs`](../../deploy/src/devx/call_script.rs) ·
  [Twilio integration](../third-party-integrations.md)
