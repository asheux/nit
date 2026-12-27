#!/usr/bin/env bash
# Invoked by cargo test with a disposable HOME. Never modify a developer's rc.
set -euo pipefail
nit="$1"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
export HOME="$root/home" TMPDIR="$root/tmp" PATH="$root/tools:/usr/bin:/bin"
export XDG_CONFIG_HOME="$HOME/.config" ZDOTDIR="$HOME"
export NIT_DOWNLOAD_BASE="file://$root/releases"
tag=v99.88.77
release="$root/releases/$tag"
mkdir -p "$release" "$HOME" "$TMPDIR" "$root/tools"
cat > "$root/tools/uname" <<'EOF'
#!/bin/sh
case "$1" in
  -s) echo "$OS" ;;
  -m) echo "$ARCH" ;;
  *) /usr/bin/uname "$@" ;;
esac
EOF
chmod +x "$root/tools/uname"
for target in aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu universal-apple-darwin; do
  asset="nit-$tag-$target"
  mkdir "$release/$asset"
  cat > "$release/$asset/nit" <<'EOF'
#!/bin/sh
[ "$#" = 1 ] && [ "$1" = --version ] || exit 2
case "$0" in
  */.nit-install.*/nit)
    [ "${NIT_NO_VERSION_CHECK:-}" = 1 ] || exit 2
    if [ "${TEST_INCOMPATIBLE:-}" = 1 ]; then
      echo 'GLIBC_2.39 not found' >&2
      exit 1
    fi
    ;;
esac
EOF
  printf "echo '%s'\n" "$target" >> "$release/$asset/nit"
  printf 'server' > "$release/$asset/nit-mcp-server"
  (
    cd "$release"
    tar czf "$asset.tar.gz" "$asset"
    if command -v sha256sum >/dev/null; then
      sha256sum "$asset.tar.gz"
    else
      shasum -a 256 "$asset.tar.gz"
    fi >> SHA256SUMS
  )
done
printf '{"tag": "%s"}\n' "$tag" > "$root/releases/latest.json"
export OS=Linux ARCH=aarch64 NIT_NO_MODIFY_PATH=0
export NIT_INSTALL_DIR="$HOME/Robin's nit bin"
for kind in bash zsh fish unknown; do
  case "$kind" in
    bash) rc="$HOME/.bashrc" ;;
    zsh) rc="$HOME/.zshrc" ;;
    fish) rc="$HOME/.config/fish/config.fish" ;;
    *) rc="$HOME/.profile" ;;
  esac
  mkdir -p "$(dirname "$rc")"
  printf '# keep me' > "$rc"
  export SHELL="/bin/$kind"
  for _ in 1 2; do
    bash install.sh > "$root/log" 2>&1 || { cat "$root/log"; exit 1; }
    grep -Fq "Done. Run '$HOME/Robin'\\''s nit bin/nit' --version" "$root/log"
    if grep -q $'\033' "$root/log"; then exit 1; fi
    [ "$("$NIT_INSTALL_DIR/nit" --version)" = aarch64-unknown-linux-gnu ]
    [ "$(cat "$NIT_INSTALL_DIR/nit-mcp-server")" = server ]
    [ -z "$(ls -A "$TMPDIR")" ]
    [ -z "$(find "$NIT_INSTALL_DIR" -name '.nit-install.*')" ]
  done
  grep -Fxq '# keep me' "$rc"
  [ "$(grep -Fxc '# >>> nit >>>' "$rc")" = 1 ]
  [ "$(grep -Fxc '# <<< nit <<<' "$rc")" = 1 ]
  if [ "$kind" = fish ]; then
    grep -q 'set -gx PATH' "$rc"
  else
    # shellcheck disable=SC2016
    /bin/bash -c 'before="$PATH"; . "$1"; . "$1"; [ "$PATH" = "$NIT_INSTALL_DIR:$before" ]' bash "$rc"
    if [ "$kind" = zsh ] && [ -x /bin/zsh ]; then
      # shellcheck disable=SC2016
      /bin/zsh -fc 'before="$PATH"; source "$1"; source "$1"; [[ "$PATH" = "$NIT_INSTALL_DIR:$before" ]]' zsh "$rc"
    fi
  fi
done

export SHELL=/bin/bash
rm "$HOME/.bashrc"
NIT_NO_MODIFY_PATH=1 ARCH=x86_64 bash install.sh
[ ! -e "$HOME/.bashrc" ]
[ "$("$NIT_INSTALL_DIR/nit" --version)" = x86_64-unknown-linux-gnu ]
PATH="$NIT_INSTALL_DIR:$PATH" OS=Darwin ARCH=arm64 bash install.sh
[ ! -e "$HOME/.bashrc" ]
[ "$("$NIT_INSTALL_DIR/nit" --version)" = universal-apple-darwin ]

# A stale NIT_VERSION must not override a self-update. No request is made
# to a live server. Running with a file:// base uses the fixtures above.
NIT_VERSION=v0.0.1 "$nit" self-update
[ "$("$NIT_INSTALL_DIR/nit" --version)" = aarch64-unknown-linux-gnu ]
[ ! -e "$HOME/.bashrc" ]
# Fault injection after the server has been published. The installer must
# restore an existing server and remove a server from a failed first install.
cat > "$root/tools/mv" <<'EOF'
#!/bin/sh
if [ "$3" = "$NIT_INSTALL_DIR/nit" ]; then
  [ "$(cat "$NIT_INSTALL_DIR/nit-mcp-server")" = server ] || exit 2
  echo "injected CLI rename failure" >&2
  exit 1
fi
exec /bin/mv "$@"
EOF
chmod +x "$root/tools/mv"
assert_unchanged() {
  if [ "$1" = existing ]; then
    [ "$(cat "$NIT_INSTALL_DIR/nit")" = 'previous CLI' ]
    [ "$(cat "$NIT_INSTALL_DIR/nit-mcp-server")" = 'previous server' ]
    [ -x "$NIT_INSTALL_DIR/nit-mcp-server" ]
  else
    [ ! -e "$NIT_INSTALL_DIR/nit" ]
    [ ! -e "$NIT_INSTALL_DIR/nit-mcp-server" ]
  fi
  [ ! -e "$HOME/.bashrc" ]
  [ -z "$(find "$NIT_INSTALL_DIR" -name '.nit-install.*')" ]
}

for previous in existing absent; do
  if [ "$previous" = existing ]; then
    printf 'previous CLI' > "$NIT_INSTALL_DIR/nit"
    printf 'previous server' > "$NIT_INSTALL_DIR/nit-mcp-server"
  else
    rm "$NIT_INSTALL_DIR/nit" "$NIT_INSTALL_DIR/nit-mcp-server"
  fi
  # A verified download may still require a newer runtime. Fail before
  # either rename, even on first install, and leave shell startup alone.
  for method in install update; do
    if [ "$method" = install ]; then
      cmd=(bash install.sh)
    else
      cmd=("$nit" self-update)
    fi
    if TEST_INCOMPATIBLE=1 "${cmd[@]}" > "$root/log" 2>&1; then exit 1; fi
    grep -Fq 'GLIBC_2.39 not found' "$root/log"
    grep -Fq 'glibc 2.36 or later' "$root/log"
    grep -Fq 'No binaries were replaced' "$root/log"
    if grep -Eq 'injected CLI rename failure|Done\.' "$root/log"; then exit 1; fi
    assert_unchanged "$previous"
  done
  if bash install.sh > "$root/log" 2>&1; then exit 1; fi
  grep -Fq 'injected CLI rename failure' "$root/log"
  grep -Fq 'Rolled back' "$root/log"
  assert_unchanged "$previous"
done
rm "$root/tools/mv"
mkdir "$NIT_INSTALL_DIR/nit"
if bash install.sh > "$root/log" 2>&1; then exit 1; fi
grep -Fq 'Invalid executable path' "$root/log"
[ ! -e "$NIT_INSTALL_DIR/nit-mcp-server" ]
rmdir "$NIT_INSTALL_DIR/nit"

printf 'preserve' > "$NIT_INSTALL_DIR/nit"
for invalid in corrupt absent; do
  if [ "$invalid" = corrupt ]; then
    printf 'invalid archive' > "$release/nit-$tag-aarch64-unknown-linux-gnu.tar.gz"
  else
    rm "$release/nit-$tag-aarch64-unknown-linux-gnu.tar.gz"
  fi
  if "$nit" self-update; then exit 1; fi
  [ "$(cat "$NIT_INSTALL_DIR/nit")" = preserve ]
  [ -z "$(ls -A "$TMPDIR")" ]
done
printf '{"tag":"v0.0.1"}' > "$root/releases/latest.json"
"$nit" update
"$nit" upgrade
[ "$(cat "$NIT_INSTALL_DIR/nit")" = preserve ]
printf '{"tag":"v99.bad.tag"}' > "$root/releases/latest.json"
if "$nit" self-update; then exit 1; fi
