#!/usr/bin/env bash
# Install a bundle on this machine the way a user would, check it works,
# run the installer again (upgrade path), then remove everything.
#   scripts/release/smoke-test.sh dist/kairox-0.3.0-linux-amd64.zip 0.3.0 [port [install.sh options]]
# Needs Docker (or lets install.sh install it), root or sudo, curl, unzip.
set -euo pipefail
ZIP="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; WANT="${2:?expected version}"; PORT="${3:-18080}"; shift $(( $# < 3 ? $# : 3 ))
W="$(mktemp -d)"; trap 'sudo /opt/kairox/uninstall.sh --purge </dev/null >/dev/null 2>&1 || true; rm -rf "$W"' EXIT
fail() { echo "SMOKE TEST FAILED: $*" >&2; sudo docker compose --project-directory /opt/kairox --env-file /opt/kairox/.env logs --tail 50 2>&1 || true; exit 1; }

cd "$W" && unzip -q "$ZIP" && cd kairox-*/
sudo ./install.sh --port "$PORT" "$@" | tee "$W/install.log"

cred() { sudo sed -n "s/^$1=//p" /etc/kairox/credentials.txt; }
PW="$(cred admin_password)"; KEY="$(cred api_key)"
[ -n "$PW" ] || fail "no admin password saved"
[ -n "$KEY" ] || fail "no API key saved"
grep -q "$PW" "$W/install.log" || fail "the admin password was not printed"
U="http://127.0.0.1:$PORT"

v=$(curl -fsS "$U/api/v1/version"); echo "version: $v"
grep -q "\"KairoX $WANT\"" <<<"$v" || fail "server reports $v, expected $WANT"
[ "$(curl -sS -o /dev/null -w '%{http_code}' "$U/")" = 200 ] || fail "web UI not served"
curl -fsS -u "admin:$PW" "$U/api/v1/apikeys" >/dev/null || fail "admin login failed"
m=$(curl -fsS -u "admin:$PW" "$U/metrics")
grep -q '^kairox_daily_compression 1' <<<"$m" || fail "daily compression is not on after a new install"
case " $* " in *" --beast-mode "*) want=1 ;; *) want=0 ;; esac
grep -q "^kairox_beast_mode $want" <<<"$m" || fail "beast mode should be $want"

now=$(( $(date +%s) * 1000 ))
curl -fsS -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d "[{\"name\":\"smoke.test\",\"datapoints\":[[$now,42]],\"tags\":{\"host\":\"ci\"}}]" "$U/api/v1/datapoints" \
  || fail "write failed"
got=""
for _ in $(seq 1 20); do
  got=$(curl -fsS -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
    -d '{"start_relative":{"value":1,"unit":"hours"},"metrics":[{"name":"smoke.test"}]}' "$U/api/v1/datapoints/query" || true)
  grep -q '42' <<<"$got" && break; sleep 1
done
grep -q '42' <<<"$got" || fail "point not read back: $got"

echo "--- running the installer again (upgrade path)"
# shellcheck disable=SC2024  # the log is ours, not root's
sudo ./install.sh >"$W/install2.log" || { cat "$W/install2.log"; fail "second install failed"; }
[ "$(cred admin_password)" = "$PW" ] || fail "admin password changed on reinstall"
[ "$(cred api_key)" = "$KEY" ] || fail "API key changed on reinstall"
curl -fsS -u "admin:$PW" "$U/api/v1/apikeys" >/dev/null || fail "admin login failed after reinstall"
sudo kairoxctl info
echo "SMOKE TEST PASSED"
