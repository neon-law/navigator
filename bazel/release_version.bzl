"""Rust compiler environment for a stamped Navigator CLI build."""

def _release_version_env_impl(ctx):
    env_file = ctx.actions.declare_file(ctx.label.name + ".env")
    ctx.actions.run_shell(
        inputs = [ctx.info_file],
        outputs = [env_file],
        arguments = [ctx.info_file.path, env_file.path, ctx.attr.fallback_version],
        command = r"""
            version="$3"
            release=""
            while read -r key value; do
                if [ "$key" = BUILD_EMBED_LABEL ] && [ -n "$value" ]; then
                    case "$value" in
                        *[!0-9A-Za-z.-]*)
                            echo "The release tag contains an invalid character" >&2
                            exit 1
                            ;;
                    esac
                    version="$value"
                    release=1
                    break
                fi
            done < "$1"

            printf 'NAVIGATOR_CLI_VERSION=%s\n' "$version" > "$2"
            if [ -n "$release" ]; then
                printf 'NAVIGATOR_CLI_VERSION_IS_RELEASE=1\n' >> "$2"
            fi
        """,
        mnemonic = "NavigatorReleaseVersion",
    )
    return [DefaultInfo(files = depset([env_file]))]

release_version_env = rule(
    implementation = _release_version_env_impl,
    attrs = {"fallback_version": attr.string(mandatory = True)},
)
