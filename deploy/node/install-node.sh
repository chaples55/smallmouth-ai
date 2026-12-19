#!/bin/sh
# Run INSIDE a container as root, from an unpacked release directory (…/releases/<version>/install-node.sh).
# Idempotent: safe to re-run. Environment (all optional):
#   VIP=<shared virtual IP> SELF_IP=<this CT's IP> PEER_IP=<other router's IP> VRRP_PRIORITY=150|100   → installs keepalived
#   ROLE=primary|replica HA_TOKEN=<primary's sync token> HA_PEER=<primary control URL>                   → first-run HA seeding
set -eu
REL=$(cd "$(dirname "$0")" && pwd)
VER=$(basename "$REL")
BASE=/opt/smallmouth
ROLE="${ROLE:-primary}"
export DEBIAN_FRONTEND=noninteractive

PKGS="ca-certificates curl"
[ -n "${VIP:-}" ] && PKGS="$PKGS keepalived"
apt-get update -qq && apt-get install -y -qq $PKGS >/dev/null

id smallmouth >/dev/null 2>&1 || useradd --system --home /var/lib/smallmouth --shell /usr/sbin/nologin smallmouth
mkdir -p "$BASE/slots" "$BASE/releases" /var/lib/smallmouth /etc/smallmouth
chown -R smallmouth: /var/lib/smallmouth

# Allow Linux 5.14+ to migrate queued SO_REUSEPORT handshakes on graceful slot swap (best-effort in LXC)
if [ -w /proc/sys/net/ipv4/tcp_migrate_req ]; then
  echo 'net.ipv4.tcp_migrate_req = 1' > /etc/sysctl.d/99-smallmouth.conf
  sysctl -q -w net.ipv4.tcp_migrate_req=1 2>/dev/null || true
fi

# secrets/env — created once, never overwritten
if [ ! -f /etc/smallmouth/router.env ]; then
  TOKEN=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  CTL_HOST="127.0.0.1"
  [ -n "${PEER_IP:-}" ] || [ -n "${VIP:-}" ] && CTL_HOST="0.0.0.0"
  {
    echo "DATA_DIR=/var/lib/smallmouth"
    echo "API_HOST=0.0.0.0"
    echo "API_PORT=8000"
    echo "CONTROL_HOST=$CTL_HOST"
    echo "CONTROL_PORT=8002"
    echo "ROUTER_CONTROL=http://127.0.0.1:8002"
    echo "DASH_HOST=0.0.0.0"
    echo "DASH_PORT=8001"
    echo "CONTROL_TOKEN=$TOKEN"
    if [ "$ROLE" = replica ]; then
      echo "HA_ROLE=replica"
      echo "HA_PEER=${HA_PEER:-http://${PEER_IP:-}:8002}"
      echo "HA_TOKEN=${HA_TOKEN:-}"
    fi
  } > /etc/smallmouth/router.env
  chmod 640 /etc/smallmouth/router.env
  chown root:smallmouth /etc/smallmouth/router.env
fi

cp "$REL"/systemd/*.service /etc/systemd/system/
systemctl daemon-reload

ln -sfn "$REL/sm-node" /usr/local/bin/sm-node
chmod +x "$REL/sm-node" "$REL/smallmouth-router" "$REL/smallmouth-dashboard"
"$REL/sm-node" dashboard "$VER"
"$REL/sm-node" activate "$VER"

# Configure and start keepalived AFTER the router is healthy and restart drop-in is in place
if [ -n "${VIP:-}" ]; then
  sed -e "s|@VIP@|$VIP|g" -e "s|@SELF_IP@|${SELF_IP:?SELF_IP required with VIP}|g" -e "s|@PEER_IP@|${PEER_IP:?PEER_IP required with VIP}|g" \
      -e "s|@PRIORITY@|${VRRP_PRIORITY:-100}|g" -e "s|@API_PORT@|8000|g" "$REL/keepalived.conf.tmpl" > /etc/keepalived/keepalived.conf
  mkdir -p /etc/systemd/system/keepalived.service.d
  printf '[Service]\nRestart=always\nRestartSec=1\n' > /etc/systemd/system/keepalived.service.d/restart.conf
  systemctl daemon-reload
  systemctl enable keepalived >/dev/null 2>&1
  systemctl restart keepalived
fi

echo
[ -f /var/lib/smallmouth/first-run.txt ] && { echo "== first-run credentials =="; cat /var/lib/smallmouth/first-run.txt; }
/usr/local/bin/sm-node status
