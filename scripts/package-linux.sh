#!/usr/bin/env bash
# Run from the repository root after building the requested edition.
set -euo pipefail
case ${1:-} in
  standard) suffix="" ;;
  cuda) suffix="-cuda" ;;
  *) echo "Usage: $0 standard|cuda" >&2; exit 2 ;;
esac

src="${CARGO_TARGET_DIR:-target}/release"
out="${DIST_DIR:-dist}"
mkdir -p "$out"
if "$src/nvctl" optimize --help >/dev/null 2>&1; then
  actual=cuda
else
  actual=standard
fi
if [[ "$actual" != "$1" ]]; then
  echo "Expected $1 binaries, found $actual CLI" >&2
  exit 1
fi
for name in nvctl nvctl-gui; do
  "$src/$name" --version
  install -s -m 755 "$src/$name" "$out/$name$suffix"
done
archive="nvctl$suffix-linux-x86_64.tar.gz"
# Keep the usual executable names inside both archives.
tar -czf "$out/$archive" README.md LICENSE nvctl-cuda/README.md \
  --transform="s/^nvctl$suffix$/nvctl/;s/^nvctl-gui$suffix$/nvctl-gui/" \
  -C "$out" "nvctl$suffix" "nvctl-gui$suffix"
(
  cd "$out"
  sha256sum "$archive" > "checksums$suffix.txt"
  sha256sum -c "checksums$suffix.txt"
)
