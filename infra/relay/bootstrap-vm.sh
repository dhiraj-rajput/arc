#!/usr/bin/env bash
# Run once, as root, on a fresh Ubuntu 22.04/24.04 or Debian VM that already has its DNS name:
#
#   sudo ./bootstrap-vm.sh --hostname relay-in.example.org --contact you@example.org \
#        --bandwidth-mbps 500 --concurrent 8
#
# Installs Docker from the distribution, writes relay.toml (see gen-relay-config.sh for the
# options it accepts) and starts the relay with the same hardening as docker-compose.yml.
# Prints the access token once unless --token or --open is passed.
set -euo pipefail

[ "$(id -u)" = 0 ] || { echo "run as root (sudo)" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"
state=/opt/arc-relay
image="n0computer/iroh-relay:v1.6.0"
hostname="" has_access_arg=0 args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --hostname) hostname="${2:?}"; args+=("$1" "$2"); shift 2 ;;
    --token) has_access_arg=1; args+=("$1" "${2:?}"); shift 2 ;;
    --generate-token|--open) has_access_arg=1; args+=("$1"); shift ;;
    *) args+=("$1"); shift ;;
  esac
done
[ -n "$hostname" ] || { echo "--hostname is required" >&2; exit 2; }
if [ "$has_access_arg" = 0 ]; then
  args+=(--generate-token)
fi

if ! command -v docker >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -y && apt-get install -y docker.io
fi
systemctl enable --now docker

install -d -m 0700 "$state" "$state/certs"
if [ -f "$state/relay.toml" ]; then
  echo "keeping existing $state/relay.toml (delete it to generate a new one and a new token)"
else
  "$here/gen-relay-config.sh" "${args[@]}" --out "$state/relay.toml"
fi

# Let's Encrypt must reach port 80 on this machine's public address.
resolved="$(getent hosts "$hostname" | awk '{print $1; exit}' || true)"
echo "DNS: $hostname -> ${resolved:-not resolvable yet}  (it must be this VM's static public IP)"

docker rm -f arc-iroh-relay >/dev/null 2>&1 || true
docker run -d --name arc-iroh-relay --restart unless-stopped \
  --read-only --cap-drop ALL --cap-add NET_BIND_SERVICE --security-opt no-new-privileges:true \
  --memory 256m --pids-limit 256 --tmpfs /tmp:noexec,nosuid,size=16m \
  -p 80:80/tcp -p 443:443/tcp -p 7842:7842/udp \
  -v "$state/relay.toml:/etc/iroh-relay/config.toml:ro" \
  -v "$state/certs:/var/lib/iroh-relay/certs" \
  "$image" -c /etc/iroh-relay/config.toml

sleep 8
docker logs --tail 20 arc-iroh-relay || true
echo
echo "Check from another machine:  curl -i https://$hostname/"
echo "The access token is in $state/relay.toml (root only). Clients use ARC_RELAY_URL=https://$hostname and ARC_RELAY_TOKEN."
