#!/usr/bin/env bash
# Remove KairoX. Keeps the data and settings unless --purge is given.
#   sudo /opt/kairox/uninstall.sh            remove containers and program files
#   sudo /opt/kairox/uninstall.sh --purge    also delete all data and settings
set -euo pipefail
APP_DIR="${KAIROX_APP_DIR:-/opt/kairox}"
if [ "$(id -u)" -ne 0 ]; then exec sudo KAIROX_APP_DIR="$APP_DIR" bash "$0" "$@"; fi
PURGE=no; [ "${1:-}" = --purge ] && PURGE=yes
[ -f "$APP_DIR/.env" ] || { echo "KairoX is not installed in $APP_DIR."; exit 0; }
val() { sed -n "s/^$1=//p" "$APP_DIR/.env" | tail -n1; }
CONFIG_DIR="$(val KAIROX_CONFIG_DIR)"; DATA_DIR="$(val KAIROX_DATA_DIR)"; IMAGE="$(val KAIROX_IMAGE)"

if [ "$PURGE" = yes ] && [ -t 0 ]; then
  read -r -p "Delete ALL KairoX data in $DATA_DIR and settings in $CONFIG_DIR? This cannot be undone. Type yes: " a
  [ "$a" = yes ] || { echo "Nothing removed."; exit 1; }
fi
docker compose --project-directory "$APP_DIR" -f "$APP_DIR/docker-compose.yml" --env-file "$APP_DIR/.env" down --remove-orphans || true
docker image rm "$IMAGE" >/dev/null 2>&1 || true
rm -f /usr/local/bin/kairoxctl
rm -rf "$APP_DIR"
if [ "$PURGE" = yes ]; then
  rm -rf "$DATA_DIR" "$CONFIG_DIR"
  echo "KairoX, its data and its settings are removed."
else
  echo "KairoX is removed. Data is kept in $DATA_DIR and settings in $CONFIG_DIR;"
  echo "installing again picks them up. Delete them with: sudo rm -rf $DATA_DIR $CONFIG_DIR"
fi
