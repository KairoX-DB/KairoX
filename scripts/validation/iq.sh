#!/usr/bin/env bash
# Installation qualification (IQ): is KairoX installed as specified?
# Run on the server, as root or the kairox user. Prints one line per step:
#   PASS|FAIL|SKIP <step>: detail
# and exits 1 if a step failed. Save the output as evidence:
#   scripts/validation/iq.sh --expect-version 1.0.0 | tee iq-$(hostname)-$(date +%F).txt
#
# Options (defaults in brackets):
#   --binary PATH          [/usr/bin/kairox]
#   --config PATH          [/etc/kairox/kairox.toml]
#   --url URL              [http://127.0.0.1:8080]
#   --expect-version V     version the IQ protocol specifies (e.g. 1.0.0)
#   --sha256-file FILE     the release's .sha256 file for the binary or archive
#   --data-dir PATH        [/var/lib/kairox]
#   --service NAME         [kairox] systemd unit
#   --cacert FILE          CA for an https --url
set -uo pipefail

binary=/usr/bin/kairox config=/etc/kairox/kairox.toml url=http://127.0.0.1:8080
expect="" sumfile="" data_dir=/var/lib/kairox service=kairox cacert=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) binary=$2; shift ;;
    --config) config=$2; shift ;;
    --url) url=${2%/}; shift ;;
    --expect-version) expect=$2; shift ;;
    --sha256-file) sumfile=$2; shift ;;
    --data-dir) data_dir=$2; shift ;;
    --service) service=$2; shift ;;
    --cacert) cacert=$2; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

failed=0
pass() { echo "PASS $1: $2"; }
fail() { echo "FAIL $1: $2"; failed=1; }
skip() { echo "SKIP $1: $2"; }
curl_() { curl -sS --max-time 10 ${cacert:+--cacert "$cacert"} "$@"; }
mode() { stat -c '%a' "$1" 2>/dev/null; }

echo "# KairoX IQ on $(hostname) at $(date -u +%FT%TZ)"

# iq:binary - present, executable, checksum
if [[ -x "$binary" ]]; then
  sum=$(sha256sum "$binary" | cut -d' ' -f1)
  pass iq:binary "$binary sha256 $sum"
  if [[ -n "$sumfile" ]]; then
    if grep -q "$sum" "$sumfile"; then pass iq:checksum "matches $sumfile"
    else skip iq:checksum "binary not listed in $sumfile (it may list the archive: check the archive before unpacking)"; fi
  fi
else
  fail iq:binary "$binary missing or not executable"
fi

# iq:version - the binary and the running server report the specified version
bin_v=$("$binary" --version 2>/dev/null | head -1)
srv_v=$(curl_ "$url/api/v1/version" 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])' 2>/dev/null)
if [[ -z "$srv_v" ]]; then
  fail iq:version "no answer from $url/api/v1/version (binary: ${bin_v:-?})"
elif [[ -n "$expect" && "$srv_v" != *"$expect"* ]]; then
  fail iq:version "server reports '$srv_v', expected $expect (binary: $bin_v)"
elif [[ -n "$bin_v" && "$bin_v" != *"${srv_v#KairoX }"* ]]; then
  fail iq:version "binary '$bin_v' differs from the running server '$srv_v' (restart needed?)"
else
  pass iq:version "$srv_v"
fi

# iq:config - present, not writable by others, the expected sections
if [[ -f "$config" ]]; then
  m=$(mode "$config")
  if (( 8#$m & 8#022 )); then fail iq:config "$config is writable by group or others (mode $m)"
  else pass iq:config "$config mode $m, sha256 $(sha256sum "$config" | cut -d' ' -f1)"; fi
  grep -E '^\s*access_mode\s*=' "$config" | sed 's/^/    /'
  grep -E '^\s*backend\s*=' "$config" | sed 's/^/    /'
else
  skip iq:config "$config not found (settings may come from the environment)"
fi

# iq:service - systemd unit enabled and running
if command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files "$service.service" >/dev/null 2>&1; then
  act=$(systemctl is-active "$service" 2>/dev/null); en=$(systemctl is-enabled "$service" 2>/dev/null)
  if [[ "$act" == active && "$en" == enabled ]]; then pass iq:service "$service active and enabled"
  else fail iq:service "$service is '$act' and '$en'"; fi
else
  skip iq:service "no systemd unit $service (container or manual start)"
fi

# iq:data-dir - exists, not readable by others, security file 0600
if [[ -d "$data_dir" ]]; then
  m=$(mode "$data_dir")
  if (( 8#$m & 8#007 )); then fail iq:data-dir "$data_dir is open to others (mode $m)"
  else pass iq:data-dir "$data_dir mode $m owner $(stat -c %U "$data_dir")"; fi
  if [[ -f "$data_dir/security.json" ]]; then
    m=$(mode "$data_dir/security.json")
    [[ "$m" == 600 ]] && pass iq:security-file "security.json mode 600" || fail iq:security-file "security.json mode $m, expected 600"
  fi
else
  skip iq:data-dir "$data_dir not found"
fi

# iq:health - storage reachable
code=$(curl_ -o /dev/null -w '%{http_code}' "$url/api/v1/health/check")
if [[ "$code" == 204 ]]; then pass iq:health "health check 204"
else fail iq:health "health check answered $code"; curl_ "$url/api/v1/health/status" | sed 's/^/    /'; fi

# iq:tls - certificate valid for 30 more days (https only)
if [[ "$url" == https://* ]]; then
  host=${url#https://}; host=${host%%/*}
  [[ "$host" == *:* ]] || host="$host:443"
  if end=$(echo | openssl s_client -connect "$host" -servername "${host%%:*}" 2>/dev/null | openssl x509 -noout -enddate 2>/dev/null); then
    if echo | openssl s_client -connect "$host" -servername "${host%%:*}" 2>/dev/null | openssl x509 -noout -checkend $((30 * 86400)) >/dev/null; then
      pass iq:tls "${end#notAfter=}"
    else fail iq:tls "certificate expires within 30 days: ${end#notAfter=}"; fi
  else
    fail iq:tls "could not read the certificate of $host"
  fi
else
  skip iq:tls "$url is plain HTTP (see hardening guide H1)"
fi

# iq:clock - time synchronised
if command -v timedatectl >/dev/null 2>&1; then
  s=$(timedatectl show -p NTPSynchronized --value 2>/dev/null)
  [[ "$s" == yes ]] && pass iq:clock "NTP synchronised" || fail iq:clock "NTP not synchronised ($s)"
else
  skip iq:clock "timedatectl not available"
fi

echo "# IQ $([[ $failed == 0 ]] && echo PASSED || echo FAILED)"
exit $failed
