---
title: "Forge"
description: "The service hosting a Project's repository and merge loop: review request, check, and deployment run."
---

A Project's repository lives on its Firm's Forgejo, at `<firm-org>/<code>` under the deployment's
`NAVIGATOR_FORGEJO_ROOT_URL`. A forge owns the nouns the landing lane reads: the review request that carries a branch's
change to a base, merge-when-green (the forge's own queue for merging a request once its required check passes), the
required check that must be green before the merge, the merge commit a merge produces, and the deployment run the merge
commit starts. On Forgejo the required check is `gate / gate (pull_request)`, posted by `.forgejo/workflows/gate.yml`,
and the deployment run is `.forgejo/workflows/cd.yml` on the merge commit.

The [Project](project.md) records its repository as a URL in `repository_url`, and the checkout's `origin` names the
same URL. `navigator jj push` lands a change through the Forgejo seam — `cli/src/projects/forge.rs` with its
`forge_forgejo.rs` backend — and follows the gate, the merge and the `cd` run for the exact merge commit.
`navigator forgejo login` gives the checkout a short-lived Git credential for the Forgejo origin.

The report distinguishes a merged review request from the exact commit's successful deployment run. A missing run
remains unverified.
