#!/usr/bin/env bash
# Keep the glibc baseline independent of the hosted runner image. Build on
# the target architecture and export only binaries we can run on Debian 12.
set -euo pipefail
case "${TARGET:?set TARGET}" in
  aarch64-unknown-linux-gnu|x86_64-unknown-linux-gnu) ;;
  *) echo "Unsupported Linux release target: $TARGET" >&2; exit 1 ;;
esac
image=rust:1.88.0-bookworm@sha256:af306cfa71d987911a781c37b59d7d67d934f49684058f96cf72079c3626bfe0
out="$PWD/target/$TARGET/release"
mkdir -p "$out"
docker run --rm --user "$(id -u):$(id -g)" \
  --mount "type=bind,src=$PWD,dst=/src,readonly" \
  --mount "type=bind,src=$out,dst=/out" --workdir /src \
  -e NIT_SOURCE_REVISION="${NIT_SOURCE_REVISION:-$(git rev-parse HEAD)}" \
  -e HOME=/tmp -e CARGO_HOME=/tmp/cargo -e CARGO_TARGET_DIR=/tmp/target \
  -e CARGO_NET_RETRY=10 -e RUSTUP_TOOLCHAIN=1.88.0 -e TARGET="$TARGET" \
  "$image" bash -euo pipefail -c '
    test "$(rustc -vV | sed -n "s/^host: //p")" = "$TARGET"
    cargo build --jobs 4 --release --locked --workspace --target "$TARGET" --bin nit --bin nit-mcp-server
    cd "$CARGO_TARGET_DIR/$TARGET/release"
    NIT_NO_VERSION_CHECK=1 ./nit --version
    NIT_MCP_BACKCHANNEL_SOCKET=/tmp/unused ./nit-mcp-server </dev/null
    cp nit nit-mcp-server /out/
  '
