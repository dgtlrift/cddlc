#!/usr/bin/env bash
# The load test against the pipeline in k3s (README.md): a Job of PODS client
# pods, each with CLIENTS CoAP clients for SECONDS, both response paths.
#
#   k3s/load.sh [--pods N] [--clients N] [--seconds S] [--gateways N] [--consumers N]
#
# --gateways and --consumers scale the StatefulSet and the Deployment first.
# Prints each pod's LOAD lines and their sum per mode.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
ns=cddlc-coap
pods=2
clients=8
seconds=20
gateways=
consumers=

while [ $# -gt 0 ]; do
  case $1 in
    --pods) pods=$2; shift 2 ;;
    --clients) clients=$2; shift 2 ;;
    --seconds) seconds=$2; shift 2 ;;
    --gateways) gateways=$2; shift 2 ;;
    --consumers) consumers=$2; shift 2 ;;
    *) echo "load.sh: unknown option $1" >&2; exit 2 ;;
  esac
done

if [ -n "$gateways" ]; then
  kubectl -n $ns scale statefulset/gateway --replicas="$gateways"
  kubectl -n $ns rollout status statefulset/gateway --timeout=300s
fi
if [ -n "$consumers" ]; then
  kubectl -n $ns scale deploy/consumer --replicas="$consumers"
  kubectl -n $ns rollout status deploy/consumer --timeout=300s
fi

kubectl -n $ns delete job s3-load --ignore-not-found --wait=true >/dev/null
sed -e "s/PODS/$pods/g" -e "s/\"CLIENTS\"/\"$clients\"/" -e "s/\"SECONDS\"/\"$seconds\"/" \
  "$here/coap/load-job.yaml" | kubectl apply -f - >/dev/null
# Two phases (separate, observe) of SECONDS each, plus start-up.
deadline=$((SECONDS + seconds * 2 + 180))
status=failed
while [ $SECONDS -lt $deadline ]; do
  done_=$(kubectl -n $ns get job s3-load -o jsonpath='{.status.succeeded}/{.status.failed}')
  [ "${done_%/*}" = "$pods" ] && { status=ok; break; }
  [ -n "${done_#*/}" ] && [ "${done_#*/}" != 0 ] && break
  sleep 5
done

echo "gateways=$(kubectl -n $ns get statefulset gateway -o jsonpath='{.spec.replicas}')" \
  "consumers=$(kubectl -n $ns get deploy consumer -o jsonpath='{.spec.replicas}')" \
  "pods=$pods clients/pod=$clients seconds=$seconds"
kubectl -n $ns logs -l job-name=s3-load --prefix --tail=-1 | { grep 'LOAD ' || true; } | tee /dev/stderr |
  awk '{
    mode=$3
    for (i=4; i<=NF; i++) { split($i, kv, "="); v[kv[1]]=kv[2] }
    req[mode]+=v["requests"]; ok[mode]+=v["ok"]; err[mode]+=v["errors"]; to[mode]+=v["timeouts"]; rps[mode]+=v["rps"]
    if (v["p99_ms"] > p99[mode]) p99[mode]=v["p99_ms"]
  }
  END { for (m in req) printf "TOTAL %s requests=%d ok=%d errors=%d timeouts=%d rps=%.1f worst_p99_ms=%s\n", m, req[m], ok[m], err[m], to[m], rps[m], p99[m] }' 2>&1
[ $status = ok ] || { echo "load.sh: the load Job failed or timed out" >&2; exit 1; }
