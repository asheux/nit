#!/usr/bin/env bash
# Shared by the release and the native pre-release installer checks.
set -euo pipefail
name="nit-${TAG}-${TARGET}"
stage="$(pwd)/dist/${name}"
mkdir -p "$stage"

if [[ "$TARGET" == *windows* ]]; then
  cp "target/${TARGET}/release/nit.exe" "$stage/"
  cp "target/${TARGET}/release/nit-mcp-server.exe" "$stage/"
else
  cp "target/${TARGET}/release/nit" "$stage/"
  cp "target/${TARGET}/release/nit-mcp-server" "$stage/"
  strip "$stage/nit" "$stage/nit-mcp-server" 2>/dev/null || true
  if [[ "$TARGET" == universal-apple-darwin ]]; then
    # The native installer exercises one slice. Require both in the archive.
    for bin in nit nit-mcp-server; do
      lipo "$stage/$bin" -verify_arch arm64 x86_64
    done
  fi
fi

cp README.md LICENSE NOTICE THIRD-PARTY.txt "$stage/"
# Link the exact checkout used for this binary, including prereleases.
revision="$(git rev-parse HEAD)"
printf 'Source code and build scripts for nit %s\nhttps://github.com/asheux/nit/archive/%s.tar.gz\n' \
  "$TAG" "$revision" > "$stage/SOURCE.txt"
git ls-files -z 'vendor/*/LICENSE*' | while IFS= read -r -d '' license; do
  mkdir -p "$stage/${license%/*}"
  cp "$license" "$stage/$license"
done

cd dist
if [ "$ARCHIVE" = "zip" ]; then
  7z a "${name}.zip" "${name}" >/dev/null
  asset="${name}.zip"
else
  tar czf "${name}.tar.gz" "${name}"
  asset="${name}.tar.gz"
fi

# SHA256
if command -v sha256sum >/dev/null; then
  digest=$(sha256sum "$asset")
else
  digest=$(shasum -a 256 "$asset")
fi
# Keep the release manifest identical on hosts that emit a binary marker.
digest=${digest%% *}
[[ "$digest" =~ ^[[:xdigit:]]{64}$ ]]
printf '%s  %s\n' "$digest" "$asset" > "$asset.sha256"

{
  echo "asset=dist/${asset}"
  echo "asset_name=${asset}"
  echo "checksum=dist/${asset}.sha256"
  echo "sha=$digest"
} >> "$GITHUB_OUTPUT"
