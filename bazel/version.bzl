"""Exposes `[workspace.package].version` from Cargo.toml as `@navigator_version//:defs.bzl` VERSION."""

def _version_repo_impl(rctx):
    rctx.file("BUILD.bazel", "")
    rctx.file("defs.bzl", "VERSION = %r\n" % rctx.attr.version)

_version_repo = repository_rule(
    implementation = _version_repo_impl,
    attrs = {"version": attr.string(mandatory = True)},
)

def _workspace_version(text):
    in_section = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_section = stripped == "[workspace.package]"
        elif in_section and stripped.startswith("version") and "=" in stripped:
            return stripped.split("=", 1)[1].strip().strip('"')
    fail("Cargo.toml has no [workspace.package] version")

def _version_impl(mctx):
    _version_repo(
        name = "navigator_version",
        version = _workspace_version(mctx.read(Label("//:Cargo.toml"))),
    )

version = module_extension(implementation = _version_impl)
