#!/bin/sh
set -eu
# Preserve the placeholder before replacing it with the DOT source.
[ "$1" = "-Tpng" ] && [ "$2" = "-o" ] || exit 2
cp "$3" "$3.placeholder"
cat > "$3"
