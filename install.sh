#!/usr/bin/env bash
# Copyright (c) 2026 nit contributors
# SPDX-License-Identifier: GPL-3.0-or-later
# Terms and prior notices: https://github.com/asheux/nit/blob/main/NOTICE
#
# nit installer for macOS / Linux / WSL.
#
# Usage:
#   curl -fsSL https://download.nit.tools/install.sh | bash
#
# Environment overrides:
#   NIT_VERSION       Tag to install (default: latest). Example: v0.1.0.
#   NIT_INSTALL_DIR   Where to put the binaries (default: $HOME/.nit/bin).
#   NIT_DOWNLOAD_BASE Override the download host (default: https://download.nit.tools).
#                     Useful for staging buckets or air-gapped mirrors.
#   NIT_NO_MODIFY_PATH  Set to 1 to leave shell startup files alone.

set -euo pipefail

NIT_VERSION="${NIT_VERSION:-latest}"
NIT_INSTALL_DIR="${NIT_INSTALL_DIR:-$HOME/.nit/bin}"
NIT_DOWNLOAD_BASE="${NIT_DOWNLOAD_BASE:-https://download.nit.tools}"

log() {
  if [ -t 1 ] && [ -t 2 ]; then
    printf '\033[1;%sm%s:\033[0m %s\n' "$1" "$2" "$3" >&2
  else
    printf '%s: %s\n' "$2" "$3" >&2
  fi
}
err() { log 31 error "$*"; exit 1; }
info() { log 34 info "$*"; }
warn() { log 33 warn "$*"; }

need() { command -v "$1" >/dev/null 2>&1 || err "$1 is required but not installed."; }

need uname
need tar
need mkdir
if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL --retry 3 --retry-delay 2 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q -O "$2" "$1"; }
else
  err "curl or wget is required."
fi

detect_target() {
  local os arch os_tag arch_tag
  os="$(uname -s)"
  arch="$(uname -m)"

  # macOS ships a single universal Mach-O — both arm64 and Intel Macs use
  # the same `universal-apple-darwin` asset, so we skip arch detection
  # entirely on Darwin.
  if [ "$os" = "Darwin" ]; then
    echo "universal-apple-darwin"
    return
  fi

  case "$os" in
    Linux)  os_tag="unknown-linux-gnu" ;;
    *)      err "Unsupported OS: $os. nit currently ships binaries for macOS and Linux." ;;
  esac

  case "$arch" in
    arm64|aarch64) arch_tag="aarch64" ;;
    x86_64|amd64)  arch_tag="x86_64" ;;
    *)             err "Unsupported architecture: $arch." ;;
  esac

  echo "${arch_tag}-${os_tag}"
}

resolve_tag() {
  if [ "$NIT_VERSION" != "latest" ]; then
    echo "$NIT_VERSION"
    return
  fi
  # `latest.json` is published to the bucket by release.yml after every
  # non-prerelease ship. Shape: {"tag":"v0.1.0","version":"0.1.0","published_at":"..."}.
  # No GitHub API auth required — works whether the source repo is public or private.
  local manifest_url="${NIT_DOWNLOAD_BASE}/latest.json"
  local tmp="$tmp_dir/latest.json" tag
  fetch "$manifest_url" "$tmp" || err "Failed to fetch $manifest_url"
  tag="$(sed -nE 's/.*"tag"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' "$tmp")"
  [ -n "$tag" ] || err "Could not parse 'tag' from ${manifest_url}."
  echo "$tag"
}

verify_sha256() {
  local file="$1" expected="$2"
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  else
    err "Install sha256sum or shasum to verify the download."
  fi
  if [ "$actual" != "$expected" ]; then
    err "Checksum mismatch for $(basename "$file"): expected $expected, got $actual"
  fi
}

# Shell literals must also work when an install path contains spaces,
# apostrophes or characters with a meaning to the shell.
quote_path() {
  local value="$1"
  if [ "${SHELL##*/}" = fish ]; then
    value="${value//\\/\\\\}"
  fi
  printf "'%s'" "$(printf '%s' "$value" | sed "s/'/'\\\\''/g")"
}

configure_path() {
  [ "${NIT_NO_MODIFY_PATH:-0}" != 1 ] || return 0
  case ":$PATH:" in *":$NIT_INSTALL_DIR:"*) return 0 ;; esac

  local rc dir
  case "${SHELL##*/}" in
    zsh)  rc="${ZDOTDIR:-$HOME}/.zshrc" ;;
    bash) rc="$HOME/.bashrc" ;;
    fish) rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish" ;;
    *)    rc="$HOME/.profile" ;;
  esac
  if [ -f "$rc" ] && grep -Fqx '# >>> nit >>>' "$rc"; then
    info "Found an existing nit block in $rc. Check it if you changed install directories."
    return
  fi
  dir="$(quote_path "$NIT_INSTALL_DIR")"
  if ! mkdir -p "${rc%/*}" || ! {
    printf '\n# >>> nit >>>\n'
    # shellcheck disable=SC2016
    if [ "${SHELL##*/}" = fish ]; then
      printf 'if not contains -- %s $PATH\n    set -gx PATH %s $PATH\nend\n' "$dir" "$dir"
    else
      printf 'case ":$PATH:" in\n  *:%s:*) ;;\n  *) export PATH=%s:"$PATH" ;;\nesac\n' "$dir" "$dir"
    fi
    printf '# <<< nit <<<\n'
  } >> "$rc"; then
    warn "Could not update $rc. Add $NIT_INSTALL_DIR to PATH manually."
    return
  fi
  info "Added nit to $rc. Open a new shell or run: source $(quote_path "$rc")"
}

main() {
  local target tag asset asset_url sums_url
  SHELL="${SHELL:-}"
  tmp_dir="$(mktemp -d)"
  # Keep these paths in scope until the process exits, including after main.
  stage=""
  trap 'rm -rf "$tmp_dir"; if [ -n "$stage" ]; then rm -rf "$stage"; fi' EXIT
  target="$(detect_target)"
  tag="$(resolve_tag)"
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$ ]] || err "Invalid release tag."
  case "$NIT_INSTALL_DIR" in
    *:*|*$'\n'*|*$'\r'*) err "Install directory cannot contain a colon or newline." ;;
    /*) ;;
    *) NIT_INSTALL_DIR="$PWD/$NIT_INSTALL_DIR" ;;
  esac
  asset="nit-${tag}-${target}.tar.gz"
  asset_url="${NIT_DOWNLOAD_BASE}/${tag}/${asset}"
  sums_url="${NIT_DOWNLOAD_BASE}/${tag}/SHA256SUMS"

  info "Tag:           ${tag}"
  info "Target:        ${target}"
  info "Download base: ${NIT_DOWNLOAD_BASE}"
  info "Install dir:   ${NIT_INSTALL_DIR}"

  info "Downloading ${asset}..."
  fetch "$asset_url" "$tmp_dir/$asset" || err "Failed to download $asset_url"

  info "Verifying checksum..."
  fetch "$sums_url" "$tmp_dir/SHA256SUMS" || err "Failed to download $sums_url"
  local expected
  expected="$(awk -v file="$asset" '$2 == file {print $1}' "$tmp_dir/SHA256SUMS")"
  [ -n "$expected" ] || err "Asset $asset missing from SHA256SUMS."
  verify_sha256 "$tmp_dir/$asset" "$expected"

  info "Extracting..."
  tar -xzf "$tmp_dir/$asset" -C "$tmp_dir"
  local extracted="$tmp_dir/nit-${tag}-${target}"
  [ -d "$extracted" ] || err "Unexpected archive layout: $extracted not found"

  mkdir -p "$NIT_INSTALL_DIR"
  # Stage both executables before replacing either. Renaming in the same
  # filesystem allows the running nit process to finish on the old inode.
  stage="$(mktemp -d "$NIT_INSTALL_DIR/.nit-install.XXXXXXXX")"
  for bin in nit nit-mcp-server; do
    [ -f "$extracted/$bin" ] && [ ! -d "$NIT_INSTALL_DIR/$bin" ] || err "Invalid executable path for $bin."
    install -m 0755 "$extracted/$bin" "$stage/$bin"
  done
  # Check the loader and runtime on the destination filesystem before
  # replacing either binary. Keep the loader's diagnostic on stderr.
  if ! NIT_NO_VERSION_CHECK=1 "$stage/nit" --version </dev/null >/dev/null; then
    local hint="Check that the install directory allows execution."
    if [[ "$target" == *-linux-gnu ]]; then
      hint="Linux builds require glibc 2.36 or later. On older systems, build nit from source."
    fi
    err "Could not run nit $tag for $target. No binaries were replaced. $hint"
  fi
  # Keep a copy of the first destination until the second rename succeeds.
  # Preserve symlinks and permissions when backing up a previous installation.
  local server="$NIT_INSTALL_DIR/nit-mcp-server"
  if [ -e "$server" ] || [ -L "$server" ]; then
    [ -f "$server" ] || [ -L "$server" ] || err "Invalid executable path for nit-mcp-server."
    cp -pPR "$server" "$stage/server.old"
  fi
  mv -f "$stage/nit-mcp-server" "$server"
  if ! mv -f "$stage/nit" "$NIT_INSTALL_DIR/nit"; then
    if [ -e "$stage/server.old" ] || [ -L "$stage/server.old" ]; then
      if ! mv -f "$stage/server.old" "$server"; then
        # Leave the only backup intact for manual recovery.
        local backup="$stage/server.old"
        stage=""
        err "Could not restore $server. Previous version saved at $backup."
      fi
    else
      rm -f "$server" || err "Could not roll back $server."
    fi
    err "Could not install nit. Rolled back $server."
  fi
  info "Installed $server"
  info "Installed $NIT_INSTALL_DIR/nit"

  configure_path
  printf 'Done. Run %s --version to verify.\n' "$(quote_path "$NIT_INSTALL_DIR/nit")"
}

main "$@"
