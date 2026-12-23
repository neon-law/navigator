---
name: deploy-staging
description: >-
  Roll the staging deployment onto a Navigator release tag by hand and verify it, or verify staging is wholly on a tag
  without changing anything. Use when the user wants staging updated, rolled, re-rolled, restarted after a secret
  change, or recovered outside release-deploy.yml: "push the hotfix to staging", "put staging on 26.9.30", "verify
  staging". Staging goes first; for both rows, run this, verify it, then use deploy-production.
---

# Roll staging

Roll `$NAVIGATOR_STAGING_DEPLOYMENT` onto a release tag. The tag is the argument, for example `26.9.30-rc.1`. If none
was given, ask; never infer it from today's date.

`.github/workflows/release-deploy.yml` rolls every publishable tag to staging. Use this skill when a person rolls
instead for a recovery, a re-roll, or a secret-only restart. Check for an in-flight run for the tag with `gh run list
--workflow release-deploy.yml --limit 5`. Avoid hand rolls while it runs.

`NAVIGATOR_STAGING_DEPLOYMENT` is the staging row's directory name under `deployments/`. Export it before starting; if
it is unset, ask.

Follow [the rollout guide](../../../docs/manual-roll.md) with `ROW=$NAVIGATOR_STAGING_DEPLOYMENT`.

## Why staging first

Staging serves synthetic matters on its single host, `www.neonlaw.com`. The `neonlaw.com` apex also belongs to staging.
Use this domain for staging checks. The known host resolves `NAVIGATOR_STAGING` and `NAVIGATOR_SIMULATED_MATTERS` to
`true`. Explicit values must agree. Both release tiers run the same binary under the `production` runtime profile.

## Verify

```bash
./.agents/skills/deploy-staging/scripts/verify-row.sh "$NAVIGATOR_STAGING_DEPLOYMENT" <tag>
```

Read every line rather than the exit status alone. Capture the outgoing tag before you start.

## When release-deploy fails at `ops ship`

The workflow runs `ops ship --quiet`, so the Actions log says only `ship FAILED (exit N) — id <run>-<attempt> …
transcript saved to the private sink`. Read that transcript with the gcloud CLI: ask the user to authenticate it
(`gcloud auth login`) if it is not already, pin the staging project for the shell, and never run `gcloud config set`.

```bash
gsutil ls -r gs://<sink-bucket>/ship/ | grep <run-id>
gsutil cat gs://<sink-bucket>/ship/<row>/<run-id>-<attempt>.log | tail -40
```

The bucket is the `STAGING_SHIP_LOG_SINK` secret on the `staging-deploy` environment; when it is not to hand, `gsutil
ls` the staging project's buckets and look for the one holding `ship/`. The last `Error:` line is the cause. Keep
project and bucket names out of PRs, issues, and commits.

## When staging looks wrong

Two things that look like regressions are not:

- **The webapp bundle answers `303` to `/auth/login`.** The bundle sits behind the session boundary, so an anonymous
  request is redirected.
- **A brief load-balancer warning during the roll**, such as `endpoint count cannot be zero`, is the NEG swapping
  endpoints while pods replace, not a failure.

Before rolling back, run the same verification against the tag that was running. If the symptom reproduces there, the
tag is not the cause and a rollback will not fix it.

## Finishing

Report which row is on which tag, what verified, and anything left outstanding, then remove the
`$NAVIGATOR_STAGING_DEPLOYMENT` kubectl context as `docs/manual-roll.md` step 9 describes.
