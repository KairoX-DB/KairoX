#!/usr/bin/env bash
# KairoX installer for Linux.
#
#   sudo ./install.sh                 install, or upgrade an existing install
#   sudo ./install.sh --port 8081     serve the web UI and API on another port
#   sudo ./install.sh --secure        every data request needs a login or API key
#   sudo ./install.sh --beast-mode    long queries may use every CPU core
#   sudo ./install.sh --yes           take the defaults without asking
#   sudo ./install.sh --help
#
# What it does: installs Docker if it is missing, loads the KairoX image that
# ships in this folder, pulls Cassandra 5.0, writes the install to
# /opt/kairox (+ /etc/kairox for settings, /var/lib/kairox for data), starts
# both containers, waits until they are healthy, sets a generated admin
# password, creates an API key and prints how to reach everything.
# Running it again upgrades in place and keeps data, settings and passwords.
set -euo pipefail

# ---------------------------------------------------------------- settings --
APP_DIR=/opt/kairox
CONFIG_DIR=/etc/kairox
DATA_DIR=""
DATA_DIR_DEFAULT=/var/lib/kairox
PORT=""
ACCESS_MODE=""
BEAST_MODE=""
CASSANDRA_IMAGE_OPT=""
CASSANDRA_IMAGE_DEFAULT="cassandra:5.0"
MIN_CASSANDRA="5.0.7"
ASSUME_YES=no
answer=""
KAIROX_UID=10001                       # the user the KairoX image runs as
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# ------------------------------------------------------------------ output --
if [ -t 1 ]; then B=$'\e[1m'; G=$'\e[32m'; Y=$'\e[33m'; R=$'\e[31m'; C=$'\e[36m'; N=$'\e[0m'; else B='' G='' Y='' R='' C='' N=''; fi
step() { printf '\n%s==>%s %s%s%s\n' "$C" "$N" "$B" "$*" "$N"; }
ok()   { printf '    %s✓%s %s\n' "$G" "$N" "$*"; }
warn() { printf '    %s!%s %s\n' "$Y" "$N" "$*"; }
die()  { printf '\n%sError:%s %s\n' "$R" "$N" "$*" >&2; exit 1; }
trap 'die "the installer stopped at line $LINENO. Nothing was removed; fix the problem and run it again."' ERR

usage() {
  sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
  cat <<EOF

Options:
  --port N        port for the web UI and API (default 8080, or the one already installed)
  --secure        require a login or API key for every data request
  --open          anyone who can reach the port can read and write (KairosDB behaviour; default)
  --beast-mode    turn on Beast mode: long queries use every CPU core, one after the
                  other (default off; change it later in Settings > Performance)
  --cassandra-image IMAGE   Cassandra image to use (default $CASSANDRA_IMAGE_DEFAULT, 5.0.7 or newer)
  --data PATH     data folder (default $DATA_DIR_DEFAULT, or the one already installed)
  -y, --yes       do not ask; use the options given and the defaults
  -h, --help      this help
EOF
}

if [ "$(id -u)" -ne 0 ]; then
  if command -v sudo >/dev/null 2>&1; then exec sudo bash "$0" "$@"; fi
  die "run this as root, for example: sudo ./install.sh"
fi

while [ $# -gt 0 ]; do
  case "$1" in
    --port) PORT="${2:?--port needs a number}"; shift 2 ;;
    --port=*) PORT="${1#*=}"; shift ;;
    --secure) ACCESS_MODE=authenticated; shift ;;
    --open) ACCESS_MODE=passwordless; shift ;;
    --beast-mode) BEAST_MODE=yes; shift ;;
    --cassandra-image) CASSANDRA_IMAGE_OPT="${2:?}"; shift 2 ;;
    --data) DATA_DIR="${2:?}"; shift 2 ;;
    -y|--yes) ASSUME_YES=yes; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage; die "unknown option: $1" ;;
  esac
done

# --------------------------------------------------------------- checks ----
[ "$(uname -s)" = Linux ] || die "this installer is for Linux."

VERSION="$(cat "$HERE/VERSION" 2>/dev/null || echo unknown)"
IMAGE_TAR="$(ls "$HERE"/kairox-image*.tar* 2>/dev/null | head -n1 || true)"
[ -n "$IMAGE_TAR" ] || die "kairox-image.tar.gz is missing. Unpack the whole release zip and run install.sh from inside it."

ARCH="$(uname -m)"
case "$ARCH" in x86_64|amd64) ARCH=amd64 ;; aarch64|arm64) ARCH=arm64 ;; esac
BUNDLE_ARCH="$(cat "$HERE/ARCH" 2>/dev/null || echo "$ARCH")"
[ "$BUNDLE_ARCH" = "$ARCH" ] || die "this release is built for $BUNDLE_ARCH, but this server is $ARCH. Download the $ARCH zip."

printf '%sKairoX %s installer%s\n' "$B" "$VERSION" "$N"

# A previous install keeps its port, access mode and Cassandra image.
ENV_FILE="$APP_DIR/.env"
prev() { [ -f "$ENV_FILE" ] && sed -n "s/^$1=//p" "$ENV_FILE" | tail -n1 || true; }
UPGRADE=no; [ -f "$ENV_FILE" ] && UPGRADE=yes
# A first install run from a terminal asks for what was not given as an option.
ask() { # ask VAR "question" default
  local reply
  read -r -p "    $2 [$3]: " reply </dev/tty || reply=""
  printf -v "$1" '%s' "${reply:-$3}"
}
if [ "$UPGRADE" = no ] && [ "$ASSUME_YES" = no ] && [ -t 0 ] && [ -r /dev/tty ]; then
  step "Settings (press Enter to keep the default)"
  while :; do
    if [ -z "$DATA_DIR" ]; then
      ask DATA_DIR "Data folder for the database and write-ahead log; put it on your largest disk" "$DATA_DIR_DEFAULT"
    fi
    case "$DATA_DIR" in
      /*) break ;;
      *) warn "the data folder must be a full path such as /data/kairox"; DATA_DIR="" ;;
    esac
  done
  if [ -z "$PORT" ]; then
    while :; do
      ask PORT "Port for the web UI and API" 8080
      case "$PORT" in ''|*[!0-9]*) warn "the port must be a number" ;; *) break ;; esac
    done
  fi
  if [ -z "$ACCESS_MODE" ]; then
    ask answer "Require a login or API key for every data request? (y/N)" n
    case "$answer" in [yY]*) ACCESS_MODE=authenticated ;; *) ACCESS_MODE=passwordless ;; esac
  fi
  if [ -z "$BEAST_MODE" ]; then
    echo "    Beast mode lets charts over years of history use every CPU core of this server."
    ask answer "Turn on Beast mode? You can change it later in Settings > Performance (y/N)" n
    case "$answer" in [yY]*) BEAST_MODE=yes ;; *) BEAST_MODE=no ;; esac
  fi
  printf '\n    Data folder: %s\n    Port:        %s\n    Access:      %s\n    Beast mode:  %s\n' "$DATA_DIR" "$PORT" \
    "$([ "$ACCESS_MODE" = authenticated ] && echo 'login or API key required' || echo 'open (like KairosDB)')" \
    "$([ "$BEAST_MODE" = yes ] && echo on || echo off)"
  ask answer "Install with these settings? (Y/n)" y
  case "$answer" in [nN]*) die "nothing was installed. Run it again, or pass the settings as options (see --help)." ;; esac
fi
PORT="${PORT:-$(prev KAIROX_PORT)}"; PORT="${PORT:-8080}"
ACCESS_MODE="${ACCESS_MODE:-$(prev KAIROX_ACCESS_MODE)}"; ACCESS_MODE="${ACCESS_MODE:-passwordless}"
CASSANDRA_IMAGE="${CASSANDRA_IMAGE_OPT:-$(prev CASSANDRA_IMAGE)}"; CASSANDRA_IMAGE="${CASSANDRA_IMAGE:-$CASSANDRA_IMAGE_DEFAULT}"
DATA_DIR="${DATA_DIR:-$(prev KAIROX_DATA_DIR)}"; DATA_DIR="${DATA_DIR:-$DATA_DIR_DEFAULT}"
case "$PORT" in ''|*[!0-9]*) die "--port must be a number" ;; esac

step "Checking this server"
mem_mb=$(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo)
# Inside a container or VM slice with a memory limit, the limit is what counts.
for f in /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do
  lim=$(cat "$f" 2>/dev/null || true)
  case "$lim" in ''|max|*[!0-9]*) ;; *) [ $(( lim / 1048576 )) -lt "$mem_mb" ] && mem_mb=$(( lim / 1048576 )) ;; esac
done
[ "$mem_mb" -ge 1800 ] || die "KairoX with Cassandra needs at least 2 GB of memory; this server has ${mem_mb} MB."
[ "$mem_mb" -ge 3800 ] || warn "only ${mem_mb} MB of memory: fine for a trial, give it 4 GB or more for real use."
ok "memory ${mem_mb} MB"
mkdir -p "$DATA_DIR"
free_mb=$(df -Pm "$DATA_DIR" | awk 'NR==2 {print $4}')
[ "$free_mb" -ge 2048 ] || die "the data folder $DATA_DIR has only ${free_mb} MB free; at least 2 GB is needed (use --data to pick another disk)."
ok "$DATA_DIR has $((free_mb / 1024)) GB free"

# Something other than KairoX already on the port?
port_busy() {
  if command -v ss >/dev/null 2>&1; then [ -n "$(ss -ltnH "sport = :$1" 2>/dev/null)" ];
  else (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; fi
}
ours_on_port() {
  command -v docker >/dev/null 2>&1 || return 1
  # Older installs published the port; now KairoX uses the host network and
  # listens on it itself, with the port in its environment.
  grep -q ":$1->" <<<"$(docker ps --filter label=com.docker.compose.project=kairox --format '{{.Ports}}' 2>/dev/null)" && return 0
  local c
  c=$(docker ps -q --filter label=com.docker.compose.project=kairox --filter label=com.docker.compose.service=kairox 2>/dev/null | head -n1)
  [ -n "$c" ] && docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$c" 2>/dev/null | grep -qx "KAIROX_PORT=$1"
}
if port_busy "$PORT" && ! ours_on_port "$PORT"; then
  die "port $PORT is already used by another program. Pick a free one, for example: sudo ./install.sh --port 8081"
fi
ok "port $PORT is free"

# ---------------------------------------------------------------- docker ----
step "Docker"
have() { command -v "$1" >/dev/null 2>&1; }
pkg_install() {
  if have apt-get; then DEBIAN_FRONTEND=noninteractive apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@" >/dev/null;
  elif have dnf; then dnf install -y -q "$@" >/dev/null;
  elif have yum; then yum install -y -q "$@" >/dev/null;
  elif have zypper; then zypper --non-interactive install "$@" >/dev/null;
  else return 1; fi
}
start_docker() {
  if have systemctl && [ -d /run/systemd/system ]; then systemctl enable --now docker >/dev/null 2>&1 || true;
  elif have service; then service docker start >/dev/null 2>&1 || true; fi
  for _ in $(seq 1 30); do docker info >/dev/null 2>&1 && return 0; sleep 1; done
  return 1
}
have curl || pkg_install curl ca-certificates || die "curl is missing and could not be installed; install curl and run this again."
if ! have docker; then
  warn "Docker is not installed; installing it from get.docker.com (takes a minute or two)"
  curl -fsSL https://get.docker.com -o /tmp/get-docker.sh || die "could not download the Docker installer. Check the internet connection, or install Docker yourself (https://docs.docker.com/engine/install/)."
  sh /tmp/get-docker.sh >/tmp/kairox-docker-install.log 2>&1 \
    || die "the Docker installer failed (log: /tmp/kairox-docker-install.log). Install Docker yourself (https://docs.docker.com/engine/install/) and run this again."
  rm -f /tmp/get-docker.sh
fi
docker info >/dev/null 2>&1 || start_docker || die "Docker is installed but not running. Start it (systemctl start docker) and run this again."
ok "Docker $(docker version --format '{{.Server.Version}}' 2>/dev/null)"
if ! docker compose version >/dev/null 2>&1; then
  warn "Docker Compose is missing; installing it"
  pkg_install docker-compose-plugin >/dev/null 2>&1 || pkg_install docker-compose-v2 >/dev/null 2>&1 || true
  docker compose version >/dev/null 2>&1 || die "could not install Docker Compose. Install the docker-compose-plugin package and run this again."
fi
ok "Docker Compose $(docker compose version --short 2>/dev/null)"

# ---------------------------------------------------------------- images ----
step "Container images"
loaded=$(docker load -i "$IMAGE_TAR" | sed -n 's/^Loaded image: //p' | tail -n1)
[ -n "$loaded" ] || die "docker load did not report an image from $IMAGE_TAR"
KAIROX_IMAGE="$loaded"
ok "loaded $KAIROX_IMAGE"
echo "    pulling $CASSANDRA_IMAGE (about 200 MB the first time)"
# A copy already on the server only gets a short wait for Docker Hub.
pull_wait=900; docker image inspect "$CASSANDRA_IMAGE" >/dev/null 2>&1 && pull_wait=60
if ! timeout "$pull_wait" docker pull -q "$CASSANDRA_IMAGE" >/dev/null 2>&1; then
  docker image inspect "$CASSANDRA_IMAGE" >/dev/null 2>&1 \
    || die "could not download $CASSANDRA_IMAGE. Check the internet connection and run this again."
  warn "Docker Hub is not reachable; using the copy of $CASSANDRA_IMAGE already on this server"
fi
cass_ver=$(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$CASSANDRA_IMAGE" | sed -n 's/^CASSANDRA_VERSION=//p')
if [ -n "$cass_ver" ] && [ "$(printf '%s\n%s\n' "$MIN_CASSANDRA" "$cass_ver" | sort -V | head -n1)" != "$MIN_CASSANDRA" ]; then
  die "$CASSANDRA_IMAGE is Cassandra $cass_ver; KairoX needs $MIN_CASSANDRA or newer. Set CASSANDRA_IMAGE in $ENV_FILE to a newer tag."
fi
ok "Cassandra ${cass_ver:-$CASSANDRA_IMAGE}"

# ----------------------------------------------------------------- files ----
step "Installing to $APP_DIR"
mkdir -p "$APP_DIR" "$CONFIG_DIR" "$DATA_DIR/kairox" "$DATA_DIR/cassandra"
# The data folders hold the security records, the write-ahead log and the
# database: no access for others (IQ check iq:data-dir). Also fixes folders
# an older installer made 0755, on upgrade.
chown "$KAIROX_UID:$KAIROX_UID" "$DATA_DIR" "$DATA_DIR/kairox"
chmod 0750 "$DATA_DIR" "$DATA_DIR/kairox" "$DATA_DIR/cassandra"

# Cassandra's settings are files in $CONFIG_DIR/cassandra, copied from its
# image the first time. Alone, it listens only on 127.0.0.1; joining a cluster
# (Cluster > Add a server) has the storage helper change these files.
CASS_CONF="$CONFIG_DIR/cassandra"
if [ ! -f "$CASS_CONF/cassandra.yaml" ]; then
  mkdir -p "$CASS_CONF"
  cid=$(docker create "$CASSANDRA_IMAGE")
  docker cp "$cid:/etc/cassandra/." "$CASS_CONF/" >/dev/null
  docker rm "$cid" >/dev/null
  sed -i -E \
    -e "s/^cluster_name:.*/cluster_name: 'kairox'/" \
    -e 's/^listen_address:.*/listen_address: 127.0.0.1/' \
    -e 's/^rpc_address:.*/rpc_address: 127.0.0.1/' \
    -e 's/^endpoint_snitch:.*/endpoint_snitch: GossipingPropertyFileSnitch/' \
    -e 's/^( *- seeds:).*/\1 "127.0.0.1"/' \
    "$CASS_CONF/cassandra.yaml"
  # Each server is its own rack, so copies of a point land on different servers.
  rack=$(hostname -s 2>/dev/null | tr -c 'A-Za-z0-9_\n-' '-')
  printf 'dc=dc_write\nrack=%s\n' "${rack:-rack1}" > "$CASS_CONF/cassandra-rackdc.properties"
  ok "Cassandra settings in $CASS_CONF"
fi
chown -R 999:999 "$CASS_CONF" "$DATA_DIR/cassandra"
install -m 0644 "$HERE/docker-compose.yml" "$APP_DIR/docker-compose.yml"
install -m 0755 "$HERE/install.sh" "$APP_DIR/install.sh"
install -m 0755 "$HERE/uninstall.sh" "$APP_DIR/uninstall.sh"
install -m 0755 "$HERE/kairoxctl" /usr/local/bin/kairoxctl
[ -f "$HERE/README.txt" ] && install -m 0644 "$HERE/README.txt" "$APP_DIR/README.txt"
echo "$VERSION" > "$APP_DIR/VERSION"
if [ -f "$CONFIG_DIR/kairox.toml" ]; then
  if ! cmp -s "$HERE/kairox.toml" "$CONFIG_DIR/kairox.toml"; then
    install -m 0644 "$HERE/kairox.toml" "$CONFIG_DIR/kairox.toml.new"
    ok "kept your $CONFIG_DIR/kairox.toml (this version's default is in kairox.toml.new)"
  fi
else
  install -m 0644 "$HERE/kairox.toml" "$CONFIG_DIR/kairox.toml"
  ok "settings file $CONFIG_DIR/kairox.toml"
fi

# Cassandra heap: a quarter of memory, between 512 MB and 8 GB.
heap_mb=$(( mem_mb / 4 )); [ "$heap_mb" -lt 512 ] && heap_mb=512; [ "$heap_mb" -gt 8192 ] && heap_mb=8192
umask 077
cat > "$ENV_FILE" <<EOF
# Written by install.sh. Edit, then run: kairoxctl restart
KAIROX_IMAGE=$KAIROX_IMAGE
KAIROX_VERSION=$VERSION
KAIROX_PORT=$PORT
KAIROX_ACCESS_MODE=$ACCESS_MODE
KAIROX_CONFIG_DIR=$CONFIG_DIR
KAIROX_DATA_DIR=$DATA_DIR
CASSANDRA_IMAGE=$CASSANDRA_IMAGE
CASSANDRA_HEAP=${heap_mb}M
CASSANDRA_HEAP_NEW=$(( heap_mb / 4 ))M
EOF
umask 022
ok "program files in $APP_DIR, data in $DATA_DIR"

# ----------------------------------------------------------------- start ----
step "Starting KairoX (Cassandra takes 1 to 3 minutes the first time)"
compose() { docker compose --project-directory "$APP_DIR" -f "$APP_DIR/docker-compose.yml" --env-file "$ENV_FILE" "$@"; }
compose up -d --remove-orphans 2>&1 | sed 's/^/    /' || true

cid() { compose ps -aq "$1" 2>/dev/null | head -n1 || true; }
restarts() { local id; id=$(cid "$1"); [ -n "$id" ] && docker inspect -f '{{.RestartCount}}' "$id" 2>/dev/null || echo 0; }
health() {
  local id; id=$(cid "$1"); [ -n "$id" ] || { echo missing; return; }
  docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$id" 2>/dev/null || echo missing
}
deadline=$(( $(date +%s) + 600 )); last=""
while :; do
  c=$(health cassandra); k=$(health kairox)
  now="cassandra: $c, kairox: $k"
  [ "$now" != "$last" ] && echo "    $now" && last="$now"
  [ "$c" = healthy ] && [ "$k" = healthy ] && break
  if [ "$c" = exited ] || [ "$c" = dead ]; then
    compose logs --no-log-prefix --tail 30 cassandra 2>&1 | sed 's/^/      /'
    die "Cassandra stopped. Its last log lines are above; see more with: kairoxctl logs cassandra"
  fi
  if [ "$c" = healthy ] && [ "$k" = missing ]; then compose up -d >/dev/null 2>&1 || true; fi
  if [ "$(restarts kairox)" -ge 3 ]; then
    compose logs --no-log-prefix --tail 30 kairox 2>&1 | sed 's/^/      /'
    die "KairoX keeps restarting. Its last log lines are above; fix the cause (often $CONFIG_DIR/kairox.toml) and run the installer again."
  fi
  if [ "$(date +%s)" -gt "$deadline" ]; then
    compose logs --no-log-prefix --tail 30 kairox 2>&1 | sed 's/^/      /'
    die "KairoX did not become healthy within 10 minutes. Check: kairoxctl status; kairoxctl logs"
  fi
  sleep 5
done
ok "both containers are healthy"

# ------------------------------------------------------------ credentials --
step "Admin password and API key"
API="http://127.0.0.1:$PORT"
CRED="$CONFIG_DIR/credentials.txt"
saved() { [ -f "$CRED" ] && sed -n "s/^$1=//p" "$CRED" | tail -n1 || true; }
ADMIN_PASSWORD="$(saved admin_password)"
API_KEY="$(saved api_key)"

status=""
for _ in $(seq 1 30); do
  status=$(curl -fsS "$API/api/v1/auth/status" 2>/dev/null || true)
  grep -q '"ready":true' <<<"$status" && break
  sleep 2
done
grep -q '"ready":true' <<<"$status" || die "KairoX's security records are not ready. Check: kairoxctl logs"

if grep -q '"setup_required":true' <<<"$status"; then
  # The setup token is written to the log on first start.
  token=$(compose logs --no-log-prefix kairox 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | grep -o 'setup_token=[A-Za-z0-9_-]*' | tail -n1 | cut -d= -f2)
  [ -n "$token" ] || die "could not find the setup token in the KairoX log. Open $API and set the admin password there."
  ADMIN_PASSWORD="$(tr -dc 'A-HJ-NP-Za-km-z2-9' </dev/urandom | head -c 20 || true)"
  code=$(curl -sS -o /tmp/kairox-setup.out -w '%{http_code}' -H 'Content-Type: application/json' \
    -d "{\"token\":\"$token\",\"password\":\"$ADMIN_PASSWORD\"}" "$API/api/v1/auth/setup")
  [ "$code" = 204 ] || die "setting the admin password failed (HTTP $code): $(cat /tmp/kairox-setup.out)"
  rm -f /tmp/kairox-setup.out
  API_KEY=""
  ok "admin password set"
elif [ -n "$ADMIN_PASSWORD" ]; then
  ok "admin password unchanged (kept from the earlier install)"
else
  warn "an admin password was set before, outside this installer; it is unchanged"
fi

if [ -z "$API_KEY" ] && [ -n "$ADMIN_PASSWORD" ]; then
  resp=$(curl -sS -u "admin:$ADMIN_PASSWORD" -H 'Content-Type: application/json' \
    -d '{"name":"installer","permission":"read_write"}' "$API/api/v1/apikeys" || true)
  API_KEY=$(echo "$resp" | grep -o '"secret":"[^"]*"' | cut -d'"' -f4)
  if [ -n "$API_KEY" ]; then ok "API key 'installer' created (read and write, every metric)";
  else warn "could not create an API key ($resp); make one on the Security page"; fi
fi

# Through the API, not the config file: the switch in the web UI stays in charge.
if [ "$BEAST_MODE" = yes ]; then
  code=000
  if [ -n "$ADMIN_PASSWORD" ]; then
    code=$(curl -sS -o /dev/null -w '%{http_code}' -X PATCH -u "admin:$ADMIN_PASSWORD" -H 'Content-Type: application/json' \
      -d '{"values":{"performance.beast_mode":true}}' "$API/api/v1/settings" || true)
  fi
  if [ "$code" = 200 ]; then ok "Beast mode is on (change it in Settings > Performance)";
  else warn "could not turn on Beast mode (HTTP $code); turn it on in Settings > Performance"; fi
fi

umask 077
cat > "$CRED" <<EOF
# KairoX credentials, written by install.sh on $(date -u '+%Y-%m-%d %H:%M UTC').
# Readable by root only. Change the admin password on the web UI (top right);
# this file is not updated when you do.
admin_user=admin
admin_password=$ADMIN_PASSWORD
api_key=$API_KEY
EOF
umask 022

# ----------------------------------------------------------------- summary --
# Every address of this server, leaving out Docker's own bridges.
ips=$(ip -4 -o addr show scope global 2>/dev/null | awk '$2 !~ /^(docker|br-|veth|virbr|cni|flannel|cali)/ {sub(/\/.*/, "", $4); print $4}' || true)
[ -n "$ips" ] || ips=$(hostname -I 2>/dev/null | tr ' ' '\n' | grep -v '^172\.1[7-9]\.' || true)
[ -n "$ips" ] || ips=127.0.0.1
ip=$(head -n1 <<<"$ips")
urls=""; for a in $ips; do urls="$urls${urls:+$'\n'                   }http://$a:$PORT"; done
running=$(curl -fsS "$API/api/v1/version" 2>/dev/null | grep -o '"version":"[^"]*"' | cut -d'"' -f4 | sed 's/^KairoX //' || true)
case "$ACCESS_MODE" in
  authenticated) mode_text="secure: every data request needs a login or the API key" ;;
  mixed) mode_text="mixed: open, except metrics named by an access rule" ;;
  *) mode_text="open: anyone who can reach the port can read and write data (KairosDB behaviour)" ;;
esac

cat <<EOF

${G}${B}KairoX ${running:-$VERSION} is running.${N}

  Web UI and API   ${B}$urls${N}
  Admin user       ${B}admin${N}
  Admin password   ${B}${ADMIN_PASSWORD:-(unchanged; not known to the installer)}${N}
  API key          ${B}${API_KEY:-(none)}${N}
                   send it as the header:  Authorization: Bearer <key>
  Data access      $mode_text

  Saved to         $CRED (root only)
  Settings         $CONFIG_DIR/kairox.toml, install options in $ENV_FILE
  Data             $DATA_DIR
  Program          $APP_DIR

  Manage it with   kairoxctl status | logs | restart | stop | start | info | uninstall

Write a test point:
  curl -X POST http://$ip:$PORT/api/v1/datapoints \\
    -H 'Content-Type: application/json' -H 'Authorization: Bearer ${API_KEY:-<key>}' \\
    -d '[{"name":"demo.temperature","datapoints":[[$(date +%s)000, 21.5]],"tags":{"site":"test"}}]'
EOF
if have ufw && grep -q 'Status: active' <<<"$(ufw status 2>/dev/null)"; then
  printf '\n%sThe ufw firewall is on.%s To reach KairoX from other machines: sudo ufw allow %s/tcp\n' "$Y" "$N" "$PORT"
fi
[ "$UPGRADE" = yes ] && printf '\nUpgraded in place; your data and settings were kept.\n'
exit 0
