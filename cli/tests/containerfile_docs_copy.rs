//! Guard against a recurring image-build drift: the `views` crate bakes in
//! files that live OUTSIDE its own crate dir — `include_str!(concat!(
//! CARGO_MANIFEST_DIR, "/../docs/lsp/*.md"))` — so any Docker builder that
//! compiles `views` must stage the `docs` tree, or `cargo build` fails at
//! `couldn't read .../docs/lsp/README.md`. Every worker Containerfile stages the
//! whole workspace (including `views`) to satisfy Cargo's workspace member
//! resolution, so the checkable invariant is: if a Containerfile copies
//! `views`, it must also copy `docs`. This asserts exactly that across every
//! `images/Containerfile.*`, so a new image (or a new crate that pulls `views`
//! into an existing one) can't reintroduce the missing-`docs` build failure.

use std::fs;
use std::path::PathBuf;

/// The `images/` directory at the workspace root (this test crate is `cli`).
fn images_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("images")
}

/// `dx` writes the wasm client to `target/dx/webapp/<profile>/web/public`.
///
/// That `web` is Dioxus's **platform** directory, not a crate — so a sweep that
/// renames the `web` crate silently rewrites it, and nothing notices: the CLI
/// bails only when someone runs `dev build-webapp`, and the image copies an
/// empty directory into `/app/public/dioxus`. #860 corrupted exactly this.
///
/// So pin that `deploy/src/devx/webapp.rs` and the host images name the same path.
#[test]
fn the_dx_bundle_path_agrees_between_the_cli_and_the_images() {
    const PLATFORM_DIR: &str = "web/public";

    let cli_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../deploy/src/devx/webapp.rs");
    let body =
        fs::read_to_string(&cli_src).unwrap_or_else(|e| panic!("read {}: {e}", cli_src.display()));
    assert!(
        body.contains(&format!("join(\"{PLATFORM_DIR}\")")),
        "{} must join dx's platform dir `{PLATFORM_DIR}` — it is Dioxus's own name, \
         not the `web` crate, so it does not follow a crate rename",
        cli_src.display()
    );

    for file in BRAND_IMAGES.map(|brand| format!("Containerfile.{brand}")) {
        let path = images_dir().join(&file);
        let image =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        assert!(
            image.contains(&format!("target/dx/webapp/release/{PLATFORM_DIR}")),
            "{} must stage the dx bundle from `target/dx/webapp/release/{PLATFORM_DIR}`, \
             the same path `cli::devx::webapp` writes it to",
            path.display()
        );
    }
}

/// Every release wasm client build must turn dx's `--debug-symbols` OFF.
///
/// That flag defaults to **true** in dioxus-cli, `--release` included, and it is
/// the single input that decides whether wasm-opt is invoked with `--debuginfo`
/// or with `--strip-debug`. Left at its default, three things follow in order:
/// dx's ad-hoc `wasm-release` profile sets `strip=false`, so ~340 KB of DWARF
/// survives into the module; wasm-opt is then asked to re-emit that DWARF and
/// binaryen aborts doing it (`UNREACHABLE executed at DWARFEmitter.cpp:201`,
/// SIGABRT, core dumped); and dioxus-cli, which treats a failed wasm-opt as
/// non-fatal, copies the UNOPTIMIZED module through as the bundle.
///
/// So the whole failure is silent. `build navigator-web` stayed green through
/// every deploy while publishing a 941 KB `webapp_bg.wasm` in place of the
/// 534 KB one `-Oz --strip-debug` produces — a 43% tax on every visitor who
/// hydrates a page, paid for months because an ERROR line in a 6,000-line image
/// log is not a check.
///
/// Nothing else can catch this: the workspace suite never builds a bundle, and
/// the wasm lane in `ci.yml` is a `cargo check`, which does not reach wasm-opt.
/// So assert the flag itself, in all three places that spell the build out.
#[test]
fn the_release_wasm_client_build_strips_debug_symbols() {
    const FLAG: &str = "--debug-symbols false";

    let cli_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../deploy/src/devx/webapp.rs");
    let body =
        fs::read_to_string(&cli_src).unwrap_or_else(|e| panic!("read {}: {e}", cli_src.display()));
    assert!(
        body.contains(r#".arg("--debug-symbols").arg("false")"#),
        "{} must pass `{FLAG}` to `dx build --release`: dx defaults it to true, \
         which makes wasm-opt rewrite DWARF instead of stripping it, abort, and \
         leave dioxus-cli to ship the unoptimized module",
        cli_src.display()
    );

    for file in BRAND_IMAGES.map(|brand| format!("Containerfile.{brand}")) {
        let path = images_dir().join(&file);
        let image =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        // Anchor on the RUN instruction, not any line mentioning the command:
        // the comment block above it explains dx's tool staging and says
        // `dx build` in prose.
        let dx_build = dx_build_run(&image)
            .unwrap_or_else(|| panic!("{} has no `RUN … dx build` instruction", path.display()));
        assert!(
            dx_build.contains(FLAG),
            "{} must build the release bundle with `{FLAG}`, or it publishes an \
             unoptimized wasm module carrying DWARF. Found: {dx_build}",
            path.display()
        );
        assert!(
            image.contains(".debug_info"),
            "{} must also assert no `.debug_info` section survives into the staged \
             bundle. dioxus-cli swallows a wasm-opt failure, so the flag alone is \
             not proof — the image build is the only place that can check the bytes",
            path.display()
        );
    }
}

/// True when the Containerfile has a `COPY <src> <crate>` line staging the
/// named workspace crate into the build context.
fn copies_crate(body: &str, crate_name: &str) -> bool {
    body.lines().any(|line| {
        let line = line.trim();
        if !line.starts_with("COPY ") {
            return false;
        }
        // `COPY views views` / `COPY docs docs` — the crate name is a
        // whitespace-delimited token on the line (source and/or dest).
        line.split_whitespace().skip(1).any(|tok| tok == crate_name)
    })
}

#[test]
fn every_containerfile_that_copies_views_also_copies_docs() {
    let dir = images_dir();
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in entries {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        checked += 1;
        if copies_crate(&body, "views") && !copies_crate(&body, "docs") {
            offenders.push(name);
        }
    }

    assert!(checked > 0, "no Containerfiles found in {}", dir.display());
    assert!(
        offenders.is_empty(),
        "these Containerfiles stage the `views` crate but not `docs`, so a \
         build that compiles `views` fails on its include_str! of \
         `docs/lsp/*.md`; add `COPY docs docs`: {offenders:?}"
    );
}

/// `sandbox-skills` embeds the vendored legal-aid plugin's skills with
/// `include_str!("../../vendor/legal-aid-plugin/skills/*/SKILL.md")`, a tree
/// outside any crate dir. Every image stages `sandbox-skills` for workspace
/// resolution, and deploy run 41431655963 failed because `neon` compiles it
/// without `vendor/legal-aid-plugin` staged.
#[test]
fn every_containerfile_that_copies_sandbox_skills_also_copies_the_vendored_plugin() {
    let lib_rs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sandbox-skills/src/lib.rs");
    let lib_body =
        fs::read_to_string(&lib_rs).unwrap_or_else(|e| panic!("read {}: {e}", lib_rs.display()));
    assert!(
        lib_body.contains("../../vendor/legal-aid-plugin/"),
        "{} no longer embeds the vendored legal-aid plugin; if that is deliberate, drop this guard",
        lib_rs.display()
    );

    let dir = images_dir();
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in entries {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        if copies_crate(&body, "sandbox-skills") {
            checked += 1;
            if !copies_crate(&body, "vendor/legal-aid-plugin") && !copies_crate(&body, "vendor") {
                offenders.push(name);
            }
        }
    }

    assert!(
        checked > 0,
        "no Containerfile stages `sandbox-skills` — this guard has lost its subject"
    );
    assert!(
        offenders.is_empty(),
        "these Containerfiles stage `sandbox-skills` but not the vendored plugin, so a \
         build that compiles it fails on its include_str! of \
         `vendor/legal-aid-plugin/skills/*/SKILL.md`; add \
         `COPY vendor/legal-aid-plugin vendor/legal-aid-plugin`: {offenders:?}"
    );
}

/// `Cargo.lock`'s package dependency graph: crate name -> the names of the
/// crates it depends on. `dependencies` entries disambiguate a duplicate crate
/// name with a trailing " <version>" (e.g. `"base64 0.23.1"`); only the bare
/// name identifies the workspace member, so that suffix is dropped.
fn lockfile_dependency_graph() -> std::collections::HashMap<String, Vec<String>> {
    let lock = workspace_root().join("Cargo.lock");
    let body = fs::read_to_string(&lock).unwrap_or_else(|e| panic!("read {}: {e}", lock.display()));

    let mut graph: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut current: Option<String> = None;
    let mut in_deps = false;
    for line in body.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            current = None;
            in_deps = false;
            continue;
        }
        if in_deps {
            if line == "]" {
                in_deps = false;
                continue;
            }
            let Some(current) = &current else { continue };
            if let Some(dep) = line.strip_prefix('"') {
                // Each entry is `"name",` (trailing comma) except a lockfile's
                // last dependency before the closing `]`, which has none.
                let dep = dep.strip_suffix(',').unwrap_or(dep);
                let dep = dep.strip_suffix('"').unwrap_or(dep);
                let dep_name = dep.split_whitespace().next().unwrap_or(dep);
                graph
                    .entry(current.clone())
                    .or_default()
                    .push(dep_name.to_string());
            }
            continue;
        }
        if let Some(name) = line
            .strip_prefix("name = \"")
            .and_then(|s| s.strip_suffix('"'))
        {
            if current.is_none() {
                current = Some(name.to_string());
                graph.entry(name.to_string()).or_default();
            }
            continue;
        }
        if line == "dependencies = [" {
            in_deps = true;
        }
    }
    graph
}

/// Every crate name that depends on `target`, directly or transitively — a
/// reverse reachability closure over the lockfile dependency graph.
fn crates_depending_on(
    graph: &std::collections::HashMap<String, Vec<String>>,
    target: &str,
) -> std::collections::HashSet<String> {
    let mut dependents = std::collections::HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (name, deps) in graph {
            if dependents.contains(name) {
                continue;
            }
            if deps
                .iter()
                .any(|dep| dep == target || dependents.contains(dep))
            {
                dependents.insert(name.clone());
                changed = true;
            }
        }
    }
    dependents
}

/// `webapp/build.rs` reads `../examples/deploy/k8s/exports/kustomization.yaml`
/// at build time to derive the schedules console's `CronJob` table (#349). Any
/// Containerfile whose `cargo build -p <crate>` compiles `webapp` itself, or a
/// crate that depends on it (`neon` directly; `portal` and, through it, `cli`
/// transitively), must stage `examples` too — or the build fails at "reading
/// .../kustomization.yaml: No such file or directory". `Containerfile.trigger`
/// and `Containerfile.runner` already stage `examples` for an unrelated reason
/// (`cli`'s own `include_dir!` of it), which is why only `Containerfile.neon`
/// was exposed.
///
/// No PR check builds an image, so this gap rode from the PR that added the
/// build script through several merges, only failing once a release deploy
/// finally exercised a real image build (run 33934682600).
#[test]
fn every_containerfile_that_builds_a_webapp_dependent_crate_also_copies_examples() {
    let graph = lockfile_dependency_graph();
    assert!(
        graph.contains_key("webapp"),
        "Cargo.lock has no `webapp` package — this guard has lost its subject"
    );
    let dependents = crates_depending_on(&graph, "webapp");

    let dir = images_dir();
    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for target in regex_lite_build_targets(&body) {
            if target != "webapp" && !dependents.contains(&target) {
                continue;
            }
            checked += 1;
            if !copies_crate(&body, "examples") {
                offenders.push(format!("{name} builds `-p {target}`"));
            }
        }
    }

    assert!(
        checked > 0,
        "no Containerfile builds `webapp` or a crate depending on it — this guard has lost its subject"
    );
    assert!(
        offenders.is_empty(),
        "these Containerfiles build a crate whose graph compiles `webapp`'s build.rs but \
         do not stage `examples`, so the build fails reading \
         examples/deploy/k8s/exports/kustomization.yaml; add `COPY examples examples`: \
         {offenders:?}"
    );
}

/// The site image publishes its content from disk, so it must stage the bundled
/// content tree and point the binary at it.
///
/// Only the roots the binary reads are asserted. `NAVIGATOR_MARKETING_DIR` and
/// `NAVIGATOR_FOUNDATION_DIR` name directories absent from the image, and
/// nothing in the workspace reads either variable, so the image must not set
/// them.
#[test]
fn the_site_image_maps_bundled_content_to_its_runtime_dir() {
    let path = images_dir().join("Containerfile.neon");
    let body = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

    assert!(
        body.contains("COPY --from=builder /src/server/content /app/content"),
        "{} must copy the bundled site content into the runtime image",
        path.display()
    );
    let root = "NAVIGATOR_WORKSHOPS_DIR=/app/content/workshops";
    assert!(
        body.contains(root),
        "{} must point the binary at its bundled content ({root})",
        path.display()
    );
    // A content root naming a directory the tree does not carry is worse
    // than none: the image sets it, nothing reads it, and a reader takes it as
    // evidence the content ships.
    for retired in [
        "NAVIGATOR_BLOG_DIR",
        "NAVIGATOR_FOUNDATION_DIR",
        "NAVIGATOR_MARKETING_DIR",
    ] {
        assert!(
            !body.contains(retired),
            "{} still sets {retired}, which names a directory this tree deleted",
            path.display()
        );
    }
}

/// The PostgreSQL migrate Job runs `/app/navigator-migrate` from the same
/// release image `web` runs, so that image must build the `store` crate's
/// `navigator-migrate` binary and stage it at exactly that path.
#[test]
fn the_site_image_ships_the_postgres_migration_entrypoint() {
    let path = images_dir().join("Containerfile.neon");
    let body = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let manifest = fs::read_to_string(workspace_root().join("store/Cargo.toml")).unwrap();
    assert!(
        manifest.contains("[[bin]]\nname = \"navigator-migrate\""),
        "store declares the navigator-migrate binary"
    );
    assert!(
        body.contains("-p neon --bin neon -p store --bin navigator-migrate"),
        "{} must build navigator-migrate in the same cargo invocation as neon, so store compiles once",
        path.display()
    );
    assert!(
        body.contains(
            "cp \"target/$(cat /tmp/rust-target)/release/navigator-migrate\" /usr/local/bin/navigator-migrate"
        ),
        "{} must stage the navigator-migrate build output",
        path.display()
    );
    assert!(
        body.contains(
            "COPY --from=builder /usr/local/bin/navigator-migrate /app/navigator-migrate"
        ),
        "{} must copy navigator-migrate into the runtime image",
        path.display()
    );
    let job =
        fs::read_to_string(workspace_root().join("k8s/postgres/migrate/migrate-job.yaml")).unwrap();
    assert!(
        job.contains("command:\n            - /app/navigator-migrate\n"),
        "the migrate Job runs the path the image stages"
    );
}

/// The workspace root (this test crate is `cli`).
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The repo-relative `COPY` sources in a Containerfile.
///
/// Skips what cannot be checked against the working tree: `--from=<stage>`
/// copies (their sources are paths inside an earlier build stage, not the
/// repo), the whole-context `COPY . ./`, build-arg interpolations, globs, and
/// absolute paths. What remains is exactly the set of workspace paths the
/// build context must actually contain.
///
/// Sources are anchored on the `COPY ` prefix rather than matched as a bare
/// substring: every brand Containerfile stages
/// `target/dx/webapp/release/web/public`, which is Dioxus's own platform
/// directory and has never been the `web` crate.
fn repo_relative_copy_sources(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let Some(rest) = line.trim().strip_prefix("COPY ") else {
            continue;
        };
        let toks: Vec<&str> = rest.split_whitespace().collect();
        // `COPY --from=builder /usr/local/bin/neon /app/neon` reads out of
        // an earlier stage's filesystem, which this test cannot see.
        if toks.iter().any(|tok| tok.starts_with("--")) {
            continue;
        }
        // The last token is the destination; every token before it is a source,
        // so `COPY Cargo.toml Cargo.lock rust-toolchain.toml ./` checks three.
        let Some((_dest, sources)) = toks.split_last() else {
            continue;
        };
        for src in sources {
            let src = src.trim_matches('"');
            let uncheckable = src == "."
                || src.starts_with('/')
                || src.contains('$')
                || src.contains('*')
                || src.contains('?');
            if !uncheckable {
                out.push(src.to_string());
            }
        }
    }
    out
}

/// No Containerfile may stage a path that is not in the workspace.
///
/// The sibling guards above catch a workspace member missing from a COPY list
/// and a `cargo build -p <crate>` naming a crate that does not exist. Neither
/// catches a COPY line pointing at a *deleted* directory, and no PR check
/// builds an image (`cargo test (workspace)` never does), so that failure
/// surfaces only when the release deploy dies at
/// `failed to compute cache key: "/web": not found`.
///
/// So assert the invariant directly: every plain repo-relative COPY source
/// resolves in the tree. Deleting or renaming a directory fails here, in the
/// required workspace test, instead of at image-publish time.
#[test]
fn no_containerfile_copies_a_path_that_no_longer_exists() {
    let root = workspace_root();
    let dir = images_dir();

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for src in repo_relative_copy_sources(&body) {
            checked += 1;
            if !root.join(&src).exists() {
                offenders.push(format!("{name} copies `{src}`"));
            }
        }
    }

    assert!(
        checked > 0,
        "no repo-relative COPY sources found in {}",
        dir.display()
    );
    assert!(
        offenders.is_empty(),
        "these Containerfiles stage a path that is not in the workspace, so `docker build` fails \
         with `failed to compute cache key: not found` in the release deploy while every PR check \
         stays green; delete the stale COPY line: {offenders:?}"
    );
}

/// The workspace members declared in the root `Cargo.toml`.
fn workspace_members() -> Vec<String> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("Cargo.toml");
    let body = fs::read_to_string(&manifest)
        .unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
    let members = body
        .split_once("members = [")
        .expect("root Cargo.toml declares `members = [`")
        .1
        .split_once(']')
        .expect("the `members` array is closed")
        .0;
    members
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_end_matches(',').trim();
            let name = line.strip_prefix('"')?.strip_suffix('"')?;
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

/// Every worker Containerfile stages the whole workspace so Cargo can resolve
/// its members; a member listed in the root `Cargo.toml` but absent from the
/// build context fails `cargo build` with "failed to load manifest for
/// workspace member" — at image-build time in CI, not locally.
///
/// This reads the member list rather than pinning one crate by name, so adding
/// a workspace member cannot silently break the image builds. It runs in
/// `cargo test (workspace)`, which the image builds are not.
///
/// It also *discovers* the Containerfiles rather than listing them, and is the
/// only guard for this invariant. Discovery covers strictly more than a
/// hardcoded list and cannot rot as images come and go.
#[test]
fn every_workspace_staging_containerfile_copies_every_member() {
    let dir = images_dir();
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    let members = workspace_members();
    assert!(
        members.iter().any(|m| m == "server"),
        "expected `server` among the workspace members, got {members:?}"
    );

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in entries {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        // A Containerfile that copies `portal` stages the workspace to build a
        // Rust binary; it must therefore copy every member.
        if copies_crate(&body, "portal") {
            checked += 1;
            let missing: Vec<&str> = members
                .iter()
                .map(String::as_str)
                .filter(|member| !copies_crate(&body, member))
                .collect();
            if !missing.is_empty() {
                offenders.push(format!("{name} (missing: {})", missing.join(", ")));
            }
        }
    }

    assert!(checked > 0, "no workspace-staging Containerfiles found");
    assert!(
        offenders.is_empty(),
        "these Containerfiles stage the workspace but omit a member, so \
         `cargo build` fails to load its manifest; add the matching `COPY <member> <member>`: \
         {offenders:?}"
    );
}

/// No Containerfile may build or run a crate that is not a workspace member.
///
/// `cargo test (workspace)` never builds an image, so a Containerfile
/// pointing at a crate the workspace does not have stays green here and fails
/// the release deploy instead. The COPY-list guard above reads only staged
/// directories, so this is the check that reads the build targets themselves.
#[test]
fn no_containerfile_builds_a_crate_that_no_longer_exists() {
    let members = workspace_members();
    let dir = images_dir();
    let build = regex_lite_build_targets;

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).expect("read images dir") {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for target in build(&body) {
            checked += 1;
            if !members.contains(&target) {
                offenders.push(format!("{name} builds `-p {target}`"));
            }
        }
    }

    assert!(checked > 0, "no `cargo build -p <crate>` lines found");
    assert!(
        offenders.is_empty(),
        "these Containerfiles build a crate that is not a workspace member, so the image build \
         fails in the release deploy while every PR check stays green: {offenders:?}"
    );
}

/// Every `-p <crate>` argument on a `cargo build` line in a Containerfile.
fn regex_lite_build_targets(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if !line.contains("cargo build") {
            continue;
        }
        let mut toks = line.split_whitespace();
        while let Some(tok) = toks.next() {
            if tok == "-p" {
                if let Some(target) = toks.next() {
                    let target = target.trim_matches('"');
                    // `Containerfile.trigger` parameterises its target with a
                    // build arg (`-p ${CRATE}`); only literal names are
                    // checkable against the member list.
                    if !target.contains('$') {
                        out.push(target.to_string());
                    }
                }
            }
        }
    }
    out
}

/// The brand images this workspace publishes.
///
/// One: `neon` serves the firm at the site root, so there is nothing for a
/// second image to be. It stays a list rather than a constant because the
/// white-label tenant shape (`portal::tenant`) is a second brand waiting to
/// happen, and the guards below are written to hold whenever it arrives.
const BRAND_IMAGES: [&str; 1] = ["neon"];

/// Each brand image builds its own brand binary and runs it with no flag.
///
/// The binary *is* the site, so the defect this guards is a `Containerfile`
/// that builds one crate and publishes another under `neon-server` — an image
/// serving the wrong legal entity. Pin the whole chain: the crate built, the
/// binary staged, and the entrypoint that runs it.
#[test]
fn each_brand_image_builds_and_entrypoints_its_own_brand_binary() {
    for brand in BRAND_IMAGES {
        let path = images_dir().join(format!("Containerfile.{brand}"));
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

        assert!(
            body.contains(&format!(
                "cargo build --locked --release --target \"$(cat /tmp/rust-target)\" -p {brand}"
            )),
            "{} must build the `{brand}` brand binary",
            path.display()
        );
        assert!(
            body.contains(&format!(
                "COPY --from=builder /usr/local/bin/{brand} /app/{brand}"
            )),
            "{} must stage the `{brand}` binary into the runtime image",
            path.display()
        );
        assert!(
            body.contains(&format!("ENTRYPOINT [\"/app/{brand}\"]")),
            "{} must run `/app/{brand}` — the binary is the site, so there is no flag",
            path.display()
        );
        assert!(
            !body.contains("--site"),
            "{} must not pass `--site`; the brand binaries do not accept it",
            path.display()
        );
        for other in BRAND_IMAGES.into_iter().filter(|b| *b != brand) {
            assert!(
                !body.contains(&format!("ENTRYPOINT [\"/app/{other}\"]")),
                "{} must not serve the `{other}` brand",
                path.display()
            );
        }
    }
}

/// The version of a crate as resolved in the workspace `Cargo.lock`.
///
/// Matches the `name = "<crate>"` line exactly so `wasm-bindgen` does not
/// collide with `wasm-bindgen-backend`, `-macro`, or `-shared`.
fn locked_crate_version(crate_name: &str) -> String {
    let lock = workspace_root().join("Cargo.lock");
    let body = fs::read_to_string(&lock).unwrap_or_else(|e| panic!("read {}: {e}", lock.display()));

    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        if line.trim() != format!("name = \"{crate_name}\"") {
            continue;
        }
        for next in lines.by_ref() {
            if let Some(version) = next.trim().strip_prefix("version = ") {
                return version.trim_matches('"').to_string();
            }
            // A `[[package]]` boundary before any version means a malformed lock.
            if next.trim().starts_with('[') {
                break;
            }
        }
        panic!("{} has no version for `{crate_name}`", lock.display());
    }
    panic!("{} does not lock `{crate_name}`", lock.display());
}

/// The Containerfiles that shell `dx build` — the wasm-bundling host images.
/// Each `RUN` instruction with its `\` continuation lines joined into one.
fn run_instructions(containerfile: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let mut current: Option<String> = None;
    for line in containerfile.lines() {
        if let Some(run) = current.as_mut() {
            run.push(' ');
            run.push_str(line.trim().trim_end_matches('\\').trim_end());
        } else if line.starts_with("RUN") {
            current = Some(line.trim_end_matches('\\').trim_end().to_string());
        }
        if current.is_some() && !line.trim_end().ends_with('\\') {
            runs.extend(current.take());
        }
    }
    runs
}

/// The `RUN` instruction that invokes `dx build`.
fn dx_build_run(containerfile: &str) -> Option<String> {
    run_instructions(containerfile)
        .into_iter()
        .find(|run| run.contains("dx build"))
}

fn containerfiles_running_dx_build() -> Vec<(String, String)> {
    let dir = images_dir();
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        if body.contains("dx build") {
            out.push((name, body));
        }
    }
    assert!(
        !out.is_empty(),
        "no image runs `dx build` — this guard has lost its subject"
    );
    out
}

/// `dx build` must not reach the network for its own tooling.
///
/// `dx` resolves three binaries while building a web bundle — wasm-bindgen and
/// esbuild in `verify_web_tooling`, wasm-opt in `bundle_web` — and by default
/// downloads each one on the spot. In an image build that spot is the *last*
/// layer: it depends on the whole workspace, so it never caches and re-fetches
/// on every single build, unretried. One reset mid-body ("Failed to create
/// wasm-opt instance … connection reset") failed `publish navigator-web` and
/// published nothing that day (#935).
///
/// The fix stages all three at pinned versions in an early, cacheable layer and
/// passes `NO_DOWNLOADS=1`, which switches dioxus-cli's lookup from "download
/// into a cache dir" to `which`. Assert that wiring here so a new host image —
/// or a well-meaning cleanup of the "redundant" pins — cannot quietly reopen
/// the fetch.
#[test]
fn every_dx_build_takes_its_tooling_from_pinned_binaries_not_the_network() {
    for (name, body) in containerfiles_running_dx_build() {
        // The variable may lead a wrapper such as `flock`, which passes its
        // environment on to `dx`.
        let run = dx_build_run(&body).unwrap_or_default();
        let invocation = &run[..run.find("dx build").unwrap_or(0)];
        assert!(
            invocation.contains("NO_DOWNLOADS=1 "),
            "images/{name} must invoke `dx build` with `NO_DOWNLOADS=1` so dioxus-cli \
             resolves wasm-bindgen, esbuild, and wasm-opt from PATH instead of \
             downloading them in the final, never-cached layer (#935)"
        );
        for arg in [
            "ARG WASM_BINDGEN_VERSION=",
            "ARG BINARYEN_VERSION=",
            "ARG ESBUILD_VERSION=",
        ] {
            assert!(
                body.contains(arg),
                "images/{name} must pin its dx tooling with `{arg}…` — an unpinned \
                 tool is a network fetch inside the build"
            );
        }
        // The staged binaries are only reachable if their prefixes are on PATH;
        // `wasm-bindgen` lands in $CARGO_HOME/bin, which already is.
        for prefix in ["/opt/binaryen/bin", "/opt/esbuild/bin"] {
            assert!(
                body.contains(prefix),
                "images/{name} must put `{prefix}` on PATH so `NO_DOWNLOADS=1` can \
                 resolve the pinned binary"
            );
        }
    }
}

/// The pinned wasm-bindgen-cli must match the locked `wasm-bindgen` crate.
///
/// `dx` reads the expected version out of the resolved crate graph and then
/// runs `wasm-bindgen --version`, rejecting any mismatch outright:
/// "project requires version X but version Y is installed". So a routine
/// dependency bump of the `wasm-bindgen` *crate* breaks the image build unless
/// the pinned *CLI* moves with it — and because no PR check builds an image,
/// that break would first surface in the release deploy. Catch it in the
/// required workspace test instead.
#[test]
fn the_pinned_wasm_bindgen_cli_matches_the_locked_wasm_bindgen_crate() {
    let locked = locked_crate_version("wasm-bindgen");

    for (name, body) in containerfiles_running_dx_build() {
        let pinned = body
            .lines()
            .find_map(|line| line.trim().strip_prefix("ARG WASM_BINDGEN_VERSION="))
            .unwrap_or_else(|| panic!("images/{name} has no ARG WASM_BINDGEN_VERSION"))
            .trim()
            .to_string();

        assert_eq!(
            pinned, locked,
            "images/{name} pins wasm-bindgen-cli {pinned} but Cargo.lock resolves the \
             `wasm-bindgen` crate to {locked}. `dx` compares the two and refuses to \
             build on a mismatch, so move the ARG with the dependency bump."
        );
    }
}

/// A Containerfile that compiles `cli` must stage the root files `cli` bakes in.
///
/// The same class of drift as the `views`/`docs` invariant above, one crate
/// over: `cli/src/commands.rs` carries `include_str!("../../LICENSE")`,
/// `include_str!("../../LICENSE-MIT")`, `include_str!("../../LICENSE-APACHE-2")`,
/// `include_str!("../../NOTICE")`, and
/// `include_str!("../../THIRD-PARTY-NOTICES.txt")` so a downloaded binary can
/// print its own terms and attributions with no accompanying files. All of them
/// live at the workspace root, outside the crate directory, so any builder that
/// stages `cli` without them fails at `couldn't read .../LICENSE` — and because
/// no PR check builds an image, the break would first surface in the release
/// deploy.
#[test]
fn images_that_copy_cli_also_copy_the_root_files_it_embeds() {
    let embedded = [
        "LICENSE",
        "LICENSE-MIT",
        "LICENSE-APACHE-2",
        "NOTICE",
        "THIRD-PARTY-NOTICES.txt",
    ];

    // Pin the reason this test exists: if the embeds move or are removed, this
    // fails first and points at the guard rather than at eight image builds.
    let main_rs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/commands.rs");
    let main_body =
        fs::read_to_string(&main_rs).unwrap_or_else(|e| panic!("read {}: {e}", main_rs.display()));
    for file in embedded {
        assert!(
            main_body.contains(&format!("include_str!(\"../../{file}\")")),
            "cli/src/commands.rs no longer embeds `{file}`; if that is deliberate, drop it \
             from this guard and from the images' COPY lists"
        );
    }

    let mut offenders = Vec::new();
    let entries = fs::read_dir(images_dir()).expect("read images/");
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("Containerfile.") {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        if !body.lines().any(|l| l.trim_start().starts_with("COPY cli")) {
            continue;
        }
        for file in embedded {
            let copied = body
                .lines()
                .any(|l| l.trim_start().starts_with(&format!("COPY {file}")));
            if !copied {
                offenders.push(format!("images/{name}: copies `cli` but not `{file}`"));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "`cli` embeds workspace-root files with include_str!, so every image that \
         stages `cli` must stage them too:\n  {}",
        offenders.join("\n  ")
    );
}

/// `project-scaffold/src/workspace_skills.rs` embeds the workspace review
/// councils with `include_str!("../../.agents/skills/council/SKILL.md")`
/// (and its `client-council` sibling) from the canonical
/// skill catalog, which lives outside that crate directory. Any
/// Containerfile that actually builds the `cli` binary also compiles
/// `project-scaffold` (a workspace dependency), and not staging
/// `.agents` fails `cargo build` at `couldn't read
/// .../.agents/skills/council/SKILL.md` — deploy run 33231322469 failed on
/// exactly this in `Containerfile.trigger` and `Containerfile.runner`, while
/// no PR check builds an image and so stayed green.
///
/// Every Containerfile stages the whole workspace to satisfy Cargo's manifest
/// resolution, so a `COPY` line cannot tell which images actually *compile*
/// `project-scaffold`. The lockfile can: any image whose `cargo build -p
/// <crate>` reaches `project-scaffold` must stage `.agents`. Once `store`
/// took that dependency (#239), `neon` and `workflows-service` started
/// compiling it too, and deploy run 41198940005 failed on them. Images that
/// parameterise their target (`-p ${CRATE}` in `Containerfile.trigger`) are
/// still caught by the `k8s`/`examples` pair `cli` embeds with `include_dir!`.
#[test]
fn every_containerfile_that_builds_project_scaffold_also_copies_dot_agents() {
    let scaffold_lib_rs = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../project-scaffold/src/workspace_skills.rs");
    let scaffold_body = fs::read_to_string(&scaffold_lib_rs)
        .unwrap_or_else(|e| panic!("read {}: {e}", scaffold_lib_rs.display()));
    assert!(
        scaffold_body.contains("include_str!(\"../../.agents/skills/council/SKILL.md\")"),
        "{} no longer embeds the council skill; if that is deliberate, drop this guard",
        scaffold_lib_rs.display()
    );

    let graph = lockfile_dependency_graph();
    let dependents = crates_depending_on(&graph, "project-scaffold");
    assert!(
        dependents.contains("store"),
        "Cargo.lock no longer has `store` depending on `project-scaffold`; \
         re-check which images this guard should cover"
    );

    let dir = images_dir();
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));

    let mut checked = 0;
    let mut offenders = Vec::new();
    for entry in entries {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if !name.starts_with("Containerfile") {
            continue;
        }
        let body =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let builds_scaffold = regex_lite_build_targets(&body)
            .iter()
            .any(|target| target == "project-scaffold" || dependents.contains(target));
        let builds_cli = copies_crate(&body, "k8s") && copies_crate(&body, "examples");
        if builds_scaffold || builds_cli {
            checked += 1;
            if !copies_crate(&body, ".agents") {
                offenders.push(name);
            }
        }
    }

    assert!(
        checked > 0,
        "no Containerfile builds a crate reaching `project-scaffold` — this guard has lost its subject"
    );
    assert!(
        offenders.is_empty(),
        "these Containerfiles build a crate that compiles `project-scaffold` but do not \
         stage `.agents`, so the build fails on its include_str! of \
         `.agents/skills/*/SKILL.md`; add `COPY .agents .agents`: {offenders:?}"
    );
}

/// Private runtime files must be removed before Docker receives the context,
/// even when a Containerfile only copies selected source directories.
#[test]
fn docker_context_excludes_private_runtime_files_and_keeps_env_examples() {
    let path = images_dir().join("../.dockerignore");
    let body = fs::read_to_string(&path).expect("read Docker context exclusions");
    let patterns: Vec<_> = body.lines().map(str::trim).collect();
    for required in [
        ".devx/",
        "**/.devx/",
        ".env",
        ".env.*",
        "**/.env",
        "**/.env.*",
        "!.env.example",
        "!**/.env.example",
    ] {
        assert!(
            patterns.contains(&required),
            "missing Docker context rule {required}"
        );
    }
    for (excluded, example) in [
        (".env.*", "!.env.example"),
        ("**/.env.*", "!**/.env.example"),
    ] {
        assert!(
            patterns.iter().position(|rule| *rule == excluded)
                < patterns.iter().position(|rule| *rule == example),
            "example exception must follow its exclusion"
        );
    }
}

/// `rules` embeds the Firm Assumptions schema with
/// `include_str!("../../assumptions/schema.yaml")`, a file outside the crate
/// directory. Every image that stages `rules` must stage `assumptions`, or
/// `cargo build` fails at `couldn't read .../assumptions/schema.yaml` — the
/// 26.11.9 KIND fixture failed on `Containerfile.workflows-service` this way,
/// and no PR check builds an image.
#[test]
fn every_containerfile_that_stages_rules_also_copies_assumptions() {
    let keys_rs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rules/src/assumption_keys.rs");
    let keys_body =
        fs::read_to_string(&keys_rs).unwrap_or_else(|e| panic!("read {}: {e}", keys_rs.display()));
    assert!(
        keys_body.contains("include_str!(\"../../assumptions/schema.yaml\")"),
        "{} no longer embeds assumptions/schema.yaml; if that is deliberate, drop this guard",
        keys_rs.display()
    );

    let mut checked = 0;
    for entry in fs::read_dir(images_dir()).unwrap() {
        let path = entry.unwrap().path();
        if !path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Containerfile")
        {
            continue;
        }
        let body = fs::read_to_string(&path).unwrap();
        if copies_crate(&body, "rules") {
            checked += 1;
            assert!(
                copies_crate(&body, "assumptions"),
                "{} stages `rules` but not `assumptions`, so a build that compiles \
                 `rules` fails on its include_str! of `assumptions/schema.yaml`; add \
                 `COPY assumptions assumptions`",
                path.display()
            );
        }
    }
    assert!(
        checked > 0,
        "no Containerfile stages `rules` — this guard has lost its subject"
    );
}

/// Rules embeds the Project Skill catalog for both the CLI and MCP tools.
#[test]
fn every_containerfile_that_stages_rules_also_copies_project_skills() {
    let mut checked = 0;
    for entry in fs::read_dir(images_dir()).unwrap() {
        let path = entry.unwrap().path();
        if !path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Containerfile")
        {
            continue;
        }
        let body = fs::read_to_string(&path).unwrap();
        if copies_crate(&body, "rules") {
            checked += 1;
            assert!(
                copies_crate(&body, "skills"),
                "{} must stage the embedded Project Skill catalog",
                path.display()
            );
        }
    }
    assert!(checked > 0);
}

/// Static musl trigger and operator images have no musl OpenSSL to link.
/// Every HTTP and TLS client uses rustls. Cargo resolves the whole workspace for
/// the image target, so this guard also covers clients outside the image's
/// direct crate. `Cargo.lock` cannot answer this: it lists every platform, and
/// the macOS window toolkit names `native-tls`, which is Apple's TLS there.
#[test]
fn no_crate_links_openssl_so_the_musl_images_can_build() {
    let output = std::process::Command::new(env!("CARGO"))
        .current_dir(workspace_root())
        .args(["tree", "--locked", "--workspace", "--prefix", "none"])
        .args(["--target", "x86_64-unknown-linux-musl"])
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).expect("cargo tree prints UTF-8");
    assert!(
        tree.lines().any(|line| line.starts_with("rustls v")),
        "the image target resolves no rustls; this guard has lost its subject"
    );
    assert!(
        !tree.lines().any(|line| line.starts_with("openssl-sys v")),
        "the musl images cannot link `openssl-sys`; find it with `cargo tree --workspace \
         --target x86_64-unknown-linux-musl -i openssl-sys`, turn off that dependency's \
         default `native-tls`, and enable its rustls feature instead"
    );
}

#[test]
fn neon_caches_native_dependencies_before_copying_the_workspace() {
    let body = fs::read_to_string(images_dir().join("Containerfile.neon")).unwrap();
    let (source, dependencies_and_build) = body
        .split_once("FROM build-tools AS native-dependencies\n")
        .unwrap();
    let (dependencies, build) = dependencies_and_build
        .split_once("FROM native-dependencies AS builder\n")
        .unwrap();
    assert!(source.contains("RUN cargo chef prepare --recipe-path /tmp/cargo-recipe.json"));
    assert!(dependencies
        .contains("COPY --from=workspace /tmp/cargo-recipe.json /tmp/cargo-recipe.json"));
    let dependency_copies: Vec<_> = dependencies
        .lines()
        .filter(|line| line.starts_with("COPY "))
        .collect();
    assert_eq!(
        dependency_copies,
        ["COPY --from=workspace /tmp/cargo-recipe.json /tmp/cargo-recipe.json"]
    );
    assert!(dependencies.contains("cargo chef cook --locked --release --target"));
    assert!(build.starts_with("COPY --from=workspace /src/ /src/\n"));
    assert!(build.contains("cargo build --locked --release --target"));
}

/// Consume the build-only runtime proof without shipping its probe.
#[test]
fn the_site_image_consumes_git_runtime_proof_without_shipping_the_probe() {
    let body = fs::read_to_string(images_dir().join("Containerfile.neon")).unwrap();
    let (_, runtime_base) = body.split_once(" AS runtime-base\n").unwrap();
    let (base, checks) = runtime_base
        .split_once("FROM runtime-base AS repo-runtime-check")
        .unwrap();
    assert!(
        !base.contains("repo-runtime-smoke"),
        "the production base must not contain the probe"
    );
    let (check, final_stage) = checks.split_once("FROM runtime-base AS runtime").unwrap();
    assert!(check.contains("USER nonroot:nonroot\nRUN /usr/local/bin/repo-runtime-smoke"));
    let mutations: Vec<_> = final_stage
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("COPY ") || line.starts_with("RUN ") || line.starts_with("ENV ")
        })
        .collect();
    assert_eq!(mutations, ["COPY --from=repo-runtime-check /tmp/navigator-git-runtime-proof /app/git-runtime-proof"],
        "the final image must consume the proof without changing the tested runtime");
    assert!(final_stage.contains("USER nonroot:nonroot"));
    assert!(final_stage.contains("ENTRYPOINT [\"/app/neon\"]"));
}
