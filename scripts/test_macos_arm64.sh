#!/usr/bin/env bash
# Run manually from a trusted checkout. A temporary clone keeps your changes
# separate, but build scripts and tests run with your Mac account's permissions.
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/.."

die() { echo "$*" >&2; exit 1; }

ref=${1:-}
expected=${2:-}
if [[ $ref == HEAD && $# == 1 ]]; then
  label="local HEAD"
elif [[ $ref =~ ^[1-9][0-9]*$ && ( $# == 1 || ( $# == 2 && $expected =~ ^[0-9a-f]{40}$ ) ) ]]; then
  label="PR #$ref"
else
  die "Usage: $0 HEAD | PR_NUMBER [REVIEWED_HEAD_SHA]"
fi
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] ||
  die "Run this in a native Apple silicon terminal on macOS."

work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
trap 'rm -rf -- "$work"' EXIT
git init -q "$work/source"
if [[ $ref == HEAD ]]; then
  git -C "$work/source" fetch --quiet --depth=1 --no-tags "$PWD" HEAD
  cd "$work/source"
  commit=$(git rev-parse FETCH_HEAD)
  echo "Testing local HEAD at $commit (committed files only)."
else
  # Fetch both refs together without changing the original checkout or FETCH_HEAD.
  origin=$(git remote get-url origin)
  cd "$work/source"
  git fetch --quiet --depth=2 --no-tags "$origin" \
    "refs/pull/$ref/head:refs/nit/head" "refs/pull/$ref/merge:refs/nit/merge" ||
    die "Could not fetch the proposed merge. Check origin and that PR #$ref is open and mergeable."
  head=$(git rev-parse refs/nit/head)
  commit=$(git rev-parse refs/nit/merge)
  base=$(git rev-parse "$commit^1")
  [[ $(git rev-parse "$commit^2") == "$head" ]] ||
    die "GitHub is updating the proposed merge. Try again in a moment."
  printf 'PR #%s\nHead   %s\nBase   %s\nMerge  %s\n' "$ref" "$head" "$base" "$commit"

  if [[ -z $expected ]]; then
    [[ -t 0 ]] || die "Pass the full reviewed head SHA when running without a terminal."
    read -r -p "If you reviewed and trust this code, type ${head:0:8} to run it on your Mac: " answer
    [[ $answer == "${head:0:8}" ]] || die "Cancelled before checkout."
  else
    [[ $expected == "$head" ]] || die "The PR head differs from the reviewed commit. Review it again."
  fi
fi

git checkout -q --detach "$commit"
unset RUSTUP_TOOLCHAIN RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER CARGO_BUILD_TARGET
rustc -vV | grep -Fx 'host: aarch64-apple-darwin' ||
  die "Install a native aarch64-apple-darwin Rust toolchain."
export CARGO_TARGET_DIR="$work/target"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export NIT_SNAPSHOT_QUEUE=64 RUST_BACKTRACE=1
cargo test --workspace --locked --no-fail-fast --target aarch64-apple-darwin
for dir in .nit crates/*/.nit; do
  [[ ! -e $dir ]] || die "Tests wrote session data to $dir."
done
echo "Apple silicon tests passed for $label at $commit."
