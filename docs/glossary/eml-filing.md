---
title: ".eml Filing"
description: ".eml filing records a raw RFC 822 message as a matter Communication, server-side, with each
attachment filed as a linked document."
---

The CLI files a Gmail message or saved RFC 822 message as a Project [Communication](communication.md). It uploads the
original and non-inline attachments through the document lane, writes their dated pointers in the Project checkout, and
posts the Communication with the document IDs. The Message-ID (or content digest) identifies the message across either
input. Repeating the filing reuses the documents and the Communication.

The raw RFC 822 variant of `POST /app/api/projects/{id}/mail/eml` parses and files server-side. Its Gmail import callers
may supply a provider message ID and mailbox for a source reference of `gmail:<mailbox>:<message-id>`. The reference
variant accepts uploaded document IDs. Both variants use the existing `communication` table. The firm mailbox or Gmail's
SENT label determines outbound direction. The shared correspondence parser strips quoted history and signatures from the
Communication body.
