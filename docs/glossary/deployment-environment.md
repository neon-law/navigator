---
title: "Deployment Environment"
description: "A Deployment Environment is the infrastructure profile selected by NAVIGATOR_ENVIRONMENT."
---

The infrastructure profile selected by `NAVIGATOR_ENVIRONMENT`. Local Kind uses exact `dev`. Hosted staging and
production use exact `production`, which is also the default for an empty or unset value. The parser rejects every other
value. `NAVIGATOR_CI_HARNESS` adds fake providers to the `dev` profile for automated tests.

Code: `store::config::DeploymentEnvironment`.

Every profile applies the canonical seed and the [Brand Seed](brand-seed.md). The `dev` profile also applies the [Sample
Matter Fixture](sample-matter-fixture.md) at boot. Hosted staging loads its synthetic Project portfolio through an
explicit operator apply.

The registered public or canonical host determines the release tier. `neonlaw.com` belongs to staging. `guiebshook.com`
and the consumer Brand domains belong to production. Staging carries simulated matters, labels Slack messages `from
Staging`, and blocks social publishing. The renderer sets `NAVIGATOR_STAGING` and `NAVIGATOR_SIMULATED_MATTERS` from the
tier. An explicit value on a registered host must agree. A custom host can use explicit flags to select staging and
override the profile's simulated-matter default.
