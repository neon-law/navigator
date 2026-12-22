"""Builds a Navigator workspace crate with the dependencies Cargo resolves for it."""

load("@cargo_deps//:defs.bzl", "aliases", "all_crate_deps")
load("@navigator_version//:defs.bzl", _VERSION = "VERSION")
load("@rules_rust//rust:defs.bzl", "rust_binary", "rust_library")

VERSION = _VERSION

def _common(compile_data):
    return dict(
        srcs = native.glob(["src/**/*.rs"]),
        compile_data = native.glob(
            ["**"],
            exclude = ["src/**/*.rs", "BUILD.bazel", "target/**"],
        ) + compile_data,
        aliases = aliases(),
        proc_macro_deps = all_crate_deps(proc_macro = True),
        edition = "2021",
        version = VERSION,
    )

def navigator_lib(crate_name, deps = [], crate_features = [], compile_data = [], rustc_env = {}, rustc_env_files = []):
    rust_library(
        name = native.package_name(),
        crate_name = crate_name,
        crate_root = "src/lib.rs",
        crate_features = crate_features,
        rustc_env = rustc_env,
        rustc_env_files = rustc_env_files,
        deps = all_crate_deps(normal = True) + deps,
        visibility = ["//visibility:public"],
        **_common(compile_data)
    )

def navigator_bin(name, crate_root, deps = [], rustc_env = {}, compile_data = []):
    rust_binary(
        name = name,
        crate_root = crate_root,
        deps = all_crate_deps(normal = True) + deps,
        rustc_env = rustc_env,
        **_common(compile_data)
    )
