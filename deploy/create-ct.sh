#!/bin/sh
# Run on a PVE HOST. Creates a tiny unprivileged LXC and installs a smaLLMouth release into it.
# Usage: sh create-ct.sh CTID IP RELEASE.tar.gz [ROLE PEER_IP VIP HA_TOKEN]
#   Primary: sh create-ct.sh 201 10.0.0.21 smallmouth-0.1.0-….tar.gz primary 10.0.0.22 10.0.0.50
#   Replica: sh create-ct.sh 202 10.0.0.22 smallmouth-0.1.0-….tar.gz replica 10.0.0.21 10.0.0.50 <sync token from the primary's first-run.txt>
# The tarball comes from `node tools/rollout.ts package`. After this, all updates go through `node tools/rollout.ts update`.
set -eu
CTID="$1"; IP="$2"; TARBALL="$3"; ROLE="${4:-primary}"; PEER_IP="${5:-}"; VIP="${6:-}"; HA_TOKEN="${7:-}"
GW=${GW:-10.0.0.1}; DNS=${DNS:-1.1.1.1}; MEM=${MEM:-256}; HOSTNAME_PREFIX=${HOSTNAME_PREFIX:-smallmouth}
if [ "$ROLE" = primary ]; then PRIO=150; else PRIO=100; fi

pct status "$CTID" >/dev/null 2>&1 && { echo "CT $CTID already exists — pick another id"; exit 1; }
if ping -c2 -W1 "$IP" >/dev/null 2>&1; then echo "$IP already answers ping — pick another IP"; exit 1; fi
TPL=$(ls /var/lib/vz/template/cache 2>/dev/null | grep -E '^(debian-1[23]|ubuntu-2[24])' | tail -1 || true)
[ -n "$TPL" ] || { echo "No debian/ubuntu template in /var/lib/vz/template/cache"; exit 1; }

pct create "$CTID" "local:vztmpl/$TPL" --hostname "$HOSTNAME_PREFIX-$ROLE" --unprivileged 1 --cores 1 --memory "$MEM" --swap 0 \
  --rootfs local-lvm:2 --net0 "name=eth0,bridge=vmbr0,ip=$IP/24,gw=$GW" --nameserver "$DNS" --onboot 1 --start 1
sleep 8
B=$(basename "$TARBALL")
REL=$(tar -tzf "$TARBALL" | head -n 1 | cut -d/ -f1)
[ -n "$REL" ] || { echo "Could not read release directory from $TARBALL"; exit 1; }
pct push "$CTID" "$TARBALL" "/tmp/$B"
pct exec "$CTID" -- mkdir -p /opt/smallmouth/releases
pct exec "$CTID" -- tar -xzf "/tmp/$B" -C /opt/smallmouth/releases
pct exec "$CTID" -- rm -f "/tmp/$B"
pct exec "$CTID" -- env ROLE="$ROLE" PEER_IP="$PEER_IP" VIP="$VIP" SELF_IP="$IP" VRRP_PRIORITY="$PRIO" HA_TOKEN="$HA_TOKEN" sh "/opt/smallmouth/releases/$REL/install-node.sh"
echo; echo "Router API: http://$IP:8000/v1   Dashboard: http://$IP:8001/  (LAN only)"
