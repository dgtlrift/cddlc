#!/usr/bin/env bash
# The S3 pipeline on one machine, as CI runs it (README.md): versitygw as the
# store, the relay in place of Ceph's per-bucket notifications, a consumer and
# a gateway from the Java app, then the load test's /s3 phases.
#
#   s3/local.sh [--seconds S] [--clients N] [--max-errors PCT] [-o DIR]
#
# One consumer: versitygw has a single webhook. Scaling consumers is for k3s,
# where a Service spreads the notifications over them.
#
# Needs versitygw on PATH (or VERSITYGW=/path/to/versitygw) and the Java app
# built (java/target/coap-device.jar). Everything it starts is stopped on exit.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
jar=$here/../java/target/coap-device.jar
vgw=${VERSITYGW:-versitygw}
seconds=5
clients=8
max_errors=()
out=

while [ $# -gt 0 ]; do
  case $1 in
    --seconds) seconds=$2; shift 2 ;;
    --clients) clients=$2; shift 2 ;;
    --max-errors) max_errors=(--max-errors "$2"); shift 2 ;;
    -o) out=$2; shift 2 ;;
    *) echo "s3/local.sh: unknown option $1" >&2; exit 2 ;;
  esac
done

command -v "$vgw" >/dev/null || { echo "s3/local.sh: no versitygw (set VERSITYGW)" >&2; exit 2; }
[ -f "$jar" ] || { echo "s3/local.sh: build the Java app first (java/: mvn package)" >&2; exit 2; }

work=$(mktemp -d "${TMPDIR:-/tmp}/cddlc-s3.XXXXXX")
[ -n "$out" ] || out=$work/logs
mkdir -p "$work/data" "$out"
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  # Only the directory this run made.
  case $work in "${TMPDIR:-/tmp}"/cddlc-s3.*) rm -rf -- "$work" ;; esac
}
trap cleanup EXIT

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }

# Test-only credentials for a store that lives as long as this script.
export ROOT_ACCESS_KEY_ID=cddlc-test ROOT_SECRET_KEY=cddlc-test-secret
export AWS_ACCESS_KEY_ID=$ROOT_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY=$ROOT_SECRET_KEY

s3_port=$(free_port)
relay_port=$(free_port)
gateway_events=$(free_port)
gateway=local

# Start a Java role in the background; wait for its READY line.
start() {
  local name=$1; shift
  local fifo=$work/$name.fifo
  mkfifo "$fifo"
  java -jar "$jar" "$@" --detach > "$fifo" 2> "$out/$name.err" &
  pids+=($!)
  exec {fd}<"$fifo"
  local line
  while IFS= read -r -t 60 -u "$fd" line; do
    echo "$line" >> "$out/$name.out"
    case $line in
      LISTEN*) echo "${line#LISTEN }" > "$work/$name.uri" ;;
      EVENTS*) echo "${line#EVENTS }" > "$work/$name.events" ;;
      READY) break ;;
    esac
  done
  [ "$line" = READY ] || { echo "s3/local.sh: $name didn't start (see $out/$name.err)" >&2; exit 1; }
  # Keep draining its output so it never blocks on a full pipe.
  cat <&"$fd" >> "$out/$name.out" &
  pids+=($!)
}

# 1. The consumer.
start consumer s3-consumer --s3 "http://127.0.0.1:$s3_port" --name consumer --events-port 0

# 2. The relay: requests to the consumer, responses with the gateway's prefix
#    to the gateway.
start relay s3-relay --events-port "$relay_port" \
  --route "coap-requests=http://127.0.0.1:$(cat "$work/consumer.events")/" \
  --route "coap-responses/$gateway/=http://127.0.0.1:$gateway_events/"

# 3. The store, telling the relay of every object created.
echo '{"s3:ObjectCreated:*": true, "s3:ObjectRemoved:*": false}' > "$work/events.json"
"$vgw" --port "127.0.0.1:$s3_port" \
  --event-webhook-url "http://127.0.0.1:$relay_port/" --event-filter "$work/events.json" \
  posix "$work/data" > "$out/versitygw.out" 2>&1 &
pids+=($!)
for _ in $(seq 1 50); do
  (exec 3<>"/dev/tcp/127.0.0.1/$s3_port") 2>/dev/null && break
  sleep 0.2
done

# 4. The gateway, which makes the buckets.
start gateway s3-gateway --s3 "http://127.0.0.1:$s3_port" --name "$gateway" --port 0 \
  --events-port "$gateway_events" --create-buckets
uri=$(head -1 "$work/gateway.uri")

# 5. The load test.
java -jar "$jar" s3-load --uri "$uri" --clients "$clients" --seconds "$seconds" "${max_errors[@]}" | tee "$out/load.out"
