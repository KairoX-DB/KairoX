#!/usr/bin/env bash
# Build the Linux install bundle (zip + tar.gz) from a KairoX image that is
# already in the local Docker.
#
#   scripts/release/build-bundle.sh <version> <arch> <image> [out-dir]
#   scripts/release/build-bundle.sh 0.3.0 amd64 kairox:0.3.0 dist
#
# <arch> is amd64 or arm64 and must match the image. Writes
# <out-dir>/kairox-<version>-linux-<arch>.{zip,tar.gz} and .sha256 files.
set -euo pipefail
VERSION="${1:?version}"; ARCH="${2:?arch (amd64|arm64)}"; IMAGE="${3:?image}"; OUT="${4:-dist}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
NAME="kairox-${VERSION}-linux-${ARCH}"
case "$ARCH" in amd64|arm64) ;; *) echo "arch must be amd64 or arm64" >&2; exit 1 ;; esac

img_arch=$(docker image inspect -f '{{.Architecture}}' "$IMAGE")
[ "$img_arch" = "$ARCH" ] || { echo "$IMAGE is $img_arch, not $ARCH" >&2; exit 1; }

mkdir -p "$OUT"; OUT="$(cd "$OUT" && pwd)"
STAGE="$(mktemp -d)"; trap 'rm -rf "$STAGE"' EXIT
D="$STAGE/$NAME"; mkdir -p "$D"

# The image inside the bundle is always called kairox:<version>.
[ "$IMAGE" = "kairox:$VERSION" ] || docker tag "$IMAGE" "kairox:$VERSION"
docker save "kairox:$VERSION" | gzip -6 > "$D/kairox-image.tar.gz"

B="$ROOT/deploy/bundle"
install -m 0755 "$B/install.sh" "$B/uninstall.sh" "$B/kairoxctl" "$D/"
install -m 0644 "$B/docker-compose.yml" "$B/README.txt" "$D/"
# The default settings file comes from the image itself, so it always matches
# the binary inside.
cid=$(docker create "kairox:$VERSION"); docker cp "$cid:/etc/kairox/kairox.toml" "$D/kairox.toml"; docker rm "$cid" >/dev/null
chmod 0644 "$D/kairox.toml"
install -m 0644 "$ROOT/LICENSE" "$D/LICENSE"
echo "$VERSION" > "$D/VERSION"
echo "$ARCH" > "$D/ARCH"

rm -f "$OUT/$NAME.zip" "$OUT/$NAME.tar.gz"
(cd "$STAGE" && zip -qr -0 "$OUT/$NAME.zip" "$NAME")     # the image is already compressed
tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" "$NAME"
(cd "$OUT" && sha256sum "$NAME.zip" > "$NAME.zip.sha256" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
ls -l "$OUT/$NAME".*
