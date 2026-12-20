---
title: "DocuSign completion cursor"
description: "The DocuSign completion cursor records how far Navigator has scanned a Firm's DocuSign account."
---

The scheduled poll records the end of the last successfully scanned time range. The next poll uses that checkpoint to
resume scanning for [DocuSign completions](docusign-completion.md). The same account row records the most recent
acknowledged [Connect delivery](../docusign-esignature.md#connect-health-and-recovery) and when Navigator last attempted
an operations notice. A delivery or notice can precede the first completed scan.

Code: `store::docusign_completion::cursor`, `store::docusign_completion::checkpoint`.

The table is `docusign_completion_cursor`.
