# syntax=docker/dockerfile:1.7
#
# Shared trigger image — one thin CronJob entrypoint, parameterized by the
# crate whose scheduled-job binary it ships. Build with `--build-arg CRATE=…`:
#   archives          → starts the `Archives` nightly-export workflow
#   billing-workflows → starts the `BillingCanary` workflow
#   cli               → runs the operational SurrealDB archive
#
# Workflow triggers start one DBOS workflow through the
# web process; the SurrealDB archive instead runs in its own CronJob pod.
# Built as a static musl
# binary; runs on `gcr.io/distroless/cc` because reqwest's TLS needs the
# dynamic loader. The whole workspace is copied (the build context is the
# repo root) so the same Containerfile builds any scheduled-job binary.

FROM rust:1.100-bookworm AS builder

# Which crate's scheduled binary to build. Required — no sensible default.
ARG CRATE
RUN test -n "$CRATE" \
    || (echo "build-arg CRATE is required (archives|billing-workflows|workflows-service)" && false)

# Which binary within the crate. The default selects Archives or BillingCanary;
# BillingCanary uses its unique Cargo target name to avoid workspace collisions.
# billing-workflows also ships `reconcile-trigger`. The `navigator-ops` image
# does not build here: the release wraps the `hudson` archive binary instead.
ARG BIN=trigger

RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Full parallelism with `portal` and the final link compiled alone; see the script.
COPY scripts/rustc-heavy-lock.sh /usr/local/bin/rustc-heavy-lock
ENV RUSTC_WRAPPER=/usr/local/bin/rustc-heavy-lock

WORKDIR /src

# `rust-toolchain.toml` must land BEFORE `rustup target add`: the override
# pins a specific 1.98.0 toolchain that rustup re-syncs the first time cargo
# runs in this dir. Adding the target beforehand (against the base image's
# default toolchain) leaves the re-synced toolchain without the musl std,
# and `cargo build --target …-musl` then fails with `can't find crate for
# std`. Adding it here attaches the target to the toolchain the build uses.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN rustup target add x86_64-unknown-linux-musl
COPY model             model
COPY rules             rules
COPY project-scaffold project-scaffold
COPY store             store
COPY repos             repos
COPY cli               cli
COPY deploy            deploy
COPY desktop           desktop
COPY scorpio           scorpio
COPY LICENSE        LICENSE
COPY LICENSE-MIT    LICENSE-MIT
COPY LICENSE-APACHE-2 LICENSE-APACHE-2
COPY NOTICE         NOTICE
COPY THIRD-PARTY-NOTICES.txt THIRD-PARTY-NOTICES.txt
COPY portal            portal
COPY server            server
COPY neon              neon
COPY webapp            webapp
COPY views             views
COPY README.md         README.md
COPY telemetry         telemetry
COPY typesafe          typesafe
COPY forms             forms
COPY workflows         workflows
COPY workflows-service workflows-service
COPY word              word
COPY cloud             cloud
COPY live-inquiry      live-inquiry
COPY mcp               mcp
COPY features          features
COPY lsp               lsp
COPY pdf               pdf
COPY document-text     document-text
COPY templates templates
COPY archives          archives
COPY import            import
COPY billing           billing
COPY billing-workflows billing-workflows
COPY gateway gateway
COPY sandbox-skills sandbox-skills
COPY ephemeris ephemeris
COPY geotime geotime
# `sandbox-skills` embeds the vendored legal-aid plugin's SKILL.md files with
# include_str!("../../vendor/legal-aid-plugin/..."), outside the crate dir,
# so that tree must be staged too (deploy run 41431655963 failed on it).
COPY vendor/legal-aid-plugin vendor/legal-aid-plugin
# Every scheduled-job crate (workflows-service, archives, billing-workflows, cli)
# reaches the `views` crate through `workflows`, and
# `views` bakes in `docs/lsp/*.md` with include_str!(concat!(
# CARGO_MANIFEST_DIR, "/../docs/…")). Those files live outside any crate
# dir, so `docs` must be staged explicitly or the builder fails to resolve
# the include paths.
COPY docs              docs
# The Hudson operator package additionally
# embeds the deployment manifests with include_dir!: `k8s/base`,
# `k8s/components`, `k8s/overlays`, and `examples/deploy/k8s/*` all
# resolve at compile time (deploy run 142339796 failed on the first
# missing directory). Containerfile.runner already stages both trees.
COPY k8s               k8s
COPY examples          examples
# The Project-repository skill sync in cli/src/projects/repository.rs
# embeds the review-council skills with include_str! from the canonical
# `.agents/skills/` catalog, so that tree must be staged too.
COPY .agents            .agents
# The Project Skill catalog in cli/src/projects/skill.rs embeds
# `skills/<jurisdiction>/<practice_area>.md` with include_dir!, so that
# tree must be staged too (build 36157231129 failed on the missing dir).
COPY skills             skills
# `rules` embeds `assumptions/schema.yaml` with include_str!, outside the crate
# dir, so that tree must be staged too (the 26.11.9 KIND fixture failed on it).
COPY assumptions        assumptions

RUN if [ "$CRATE" = "billing-workflows" ] && [ "$BIN" = "trigger" ]; then BIN=billing-canary-trigger; fi \
    && cargo build --release --target x86_64-unknown-linux-musl -p "${CRATE}" --bin "${BIN}" \
    && cp "target/x86_64-unknown-linux-musl/release/${BIN}" /trigger-bin

# ---------- Stage 2: runtime ----------

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime

WORKDIR /app

COPY --from=builder /trigger-bin /app/trigger

ENV RUST_LOG=info

# Identify the release. The daily `deploy.yml` passes `--build-arg
# RELEASE_TAG=$YY.M.D`; `telemetry::init` reads `NAVIGATOR_RELEASE_TAG`
# and tags every span/metric/log with `service.version`, so each trigger
# run self-reports which release fired it. A local build reports `unknown`.
ARG RELEASE_TAG=unknown
ENV NAVIGATOR_RELEASE_TAG=$RELEASE_TAG

# An image someone pulled is a copy, and its holder has neither the repository
# nor a release archive. Stage the project's license and attribution files
# beside the binary so downstream recipients can retain them in distributions.
LABEL org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.vendor="Guieb & Shook P.C." \
      org.opencontainers.image.source="https://github.com/neon-law/navigator"

COPY LICENSE /app/LICENSE
COPY LICENSE-MIT /app/LICENSE-MIT
COPY LICENSE-APACHE-2 /app/LICENSE-APACHE-2
COPY NOTICE  /app/NOTICE

USER nonroot:nonroot

ENTRYPOINT ["/app/trigger"]
