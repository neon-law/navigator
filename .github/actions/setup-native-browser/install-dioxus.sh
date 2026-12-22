#!/usr/bin/env bash
set -euo pipefail

tools="$(mktemp -d "$RUNNER_TEMP/navigator-dx-0.7.10.XXXXXX")"
trap 'rm -f "$tools/dx.tar.gz"' EXIT
curl --fail --show-error --silent --location --retry 5 --retry-delay 2 --retry-all-errors \
  https://github.com/DioxusLabs/dioxus/releases/download/v0.7.10/dx-x86_64-unknown-linux-gnu.tar.gz \
  --output "$tools/dx.tar.gz"
echo '4363e4ed2a3f1eb7f4d38d2d59aed59ce43271c44c16b425e92c89a64761fbe7'"  $tools/dx.tar.gz" | sha256sum --check --strict
ruby -rrubygems/package -rzlib - "$tools" <<'RUBY'
tools = ARGV.fetch(0)
binary = nil
Zlib::GzipReader.open(File.join(tools, 'dx.tar.gz')) do |gzip|
  Gem::Package::TarReader.new(gzip).each do |entry|
    unless binary.nil? && entry.full_name == 'dx' && entry.file?
      abort 'unexpected Dioxus CLI archive layout'
    end
    binary = entry.read
    abort 'incomplete Dioxus CLI archive entry' unless binary.bytesize == entry.header.size
  end
end
abort 'unexpected Dioxus CLI archive layout' if binary.nil?
File.open(File.join(tools, 'dx'), 'wbx', 0o700) { |file| file.write(binary) }
RUBY
version="$("$tools/dx" --version)"
test "${version%% (*}" = 'dioxus 0.7.10'
"$tools/dx" build --help > "$tools/build-help.txt"
grep -Fq -- '--force-sequential' "$tools/build-help.txt"
echo "$version"
sha256sum "$tools/dx"
echo "$tools" >> "$GITHUB_PATH"
