#!/usr/bin/env bash
# The CoAP pipeline on k3s with Rook/Ceph (README.md). Idempotent: run it again
# after a change.
#
#   k3s/setup.sh --device loop12 [--node NAME] [--pull-user U --pull-password-file F]
#
# 1. the Rook operator (helm), 2. a one-node Ceph cluster with an OSD on the
# loop device, 3. the object store and its user, 4. the pipeline's namespace,
# its Secrets and the gateways and consumers.
#
# Needs: KUBECONFIG (cluster-admin), helm, and the image pushed to the local
# registry (java/: mvn compile jib:build). The pull login comes from
# ~/k3s/registry/credentials (user "pull") unless given.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
device=
node=$(kubectl get nodes -o jsonpath='{.items[0].metadata.name}')
pull_user=pull
pull_password_file=
registry=localhost:5000
rook_version=v1.21.3

while [ $# -gt 0 ]; do
  case $1 in
    --device) device=${2#/dev/}; shift 2 ;;
    --node) node=$2; shift 2 ;;
    --pull-user) pull_user=$2; shift 2 ;;
    --pull-password-file) pull_password_file=$2; shift 2 ;;
    *) echo "setup.sh: unknown option $1" >&2; exit 2 ;;
  esac
done
[ -n "$device" ] || { echo "setup.sh: --device loopN (the Ceph OSD's loop device)" >&2; exit 2; }

say() { echo "== $*"; }

# Waits for a jsonpath to give a value matching a regex.
wait_for() {
  local what=$1 path=$2 want=$3 tries=${4:-120} got=
  for _ in $(seq 1 "$tries"); do
    got=$(kubectl get $what -o jsonpath="$path" 2>/dev/null || true)
    [[ $got =~ $want ]] && return 0
    sleep 5
  done
  echo "setup.sh: $what: $path is '$got', not /$want/" >&2
  return 1
}

say "Rook operator $rook_version"
helm repo add rook-release https://charts.rook.io/release >/dev/null 2>&1 || true
helm upgrade --install rook-ceph rook-release/rook-ceph --version "$rook_version" \
  -n rook-ceph --create-namespace -f "$here/rook/operator-values.yaml" >/dev/null
kubectl -n rook-ceph rollout status deploy/rook-ceph-operator --timeout=300s

say "Ceph cluster: node $node, OSD on /dev/$device"
sed -e "s/NODE_NAME/$node/" -e "s/LOOP_DEVICE/$device/" "$here/rook/cluster.yaml" | kubectl apply -f -
wait_for "-n rook-ceph cephcluster/rook-ceph" '{.status.phase}' '^Ready$' 180
wait_for "-n rook-ceph cephcluster/rook-ceph" '{.status.ceph.health}' '^HEALTH_(OK|WARN)$' 60
kubectl -n rook-ceph get cephcluster rook-ceph

say "Object store and user"
kubectl apply -f "$here/rook/object-store.yaml"
wait_for "-n rook-ceph cephobjectstore/coap" '{.status.phase}' '^Ready$' 120
wait_for "-n rook-ceph secret/rook-ceph-object-user-coap-coap-pipeline" '{.data.AccessKey}' '.' 60

say "Pipeline namespace and Secrets"
kubectl apply -f - <<EOF
apiVersion: v1
kind: Namespace
metadata:
  name: cddlc-coap
EOF
secret() { kubectl -n rook-ceph get secret rook-ceph-object-user-coap-coap-pipeline -o jsonpath="{.data.$1}" | base64 -d; }
kubectl -n cddlc-coap create secret generic s3-credentials \
  --from-literal=AWS_ACCESS_KEY_ID="$(secret AccessKey)" \
  --from-literal=AWS_SECRET_ACCESS_KEY="$(secret SecretKey)" \
  --dry-run=client -o yaml | kubectl apply -f -
if [ -n "$pull_password_file" ]; then
  pull_password=$(cat "$pull_password_file")
else
  pull_password=$(awk -v u="$pull_user" '$1==u{print $2}' "$HOME/k3s/registry/credentials")
fi
[ -n "$pull_password" ] || { echo "setup.sh: no password for registry user $pull_user" >&2; exit 2; }
kubectl -n cddlc-coap create secret docker-registry zot-pull --docker-server="$registry" \
  --docker-username="$pull_user" --docker-password="$pull_password" \
  --dry-run=client -o yaml | kubectl apply -f -

say "Gateways and consumers"
kubectl apply -f "$here/coap/pipeline.yaml"
kubectl -n cddlc-coap rollout status statefulset/gateway --timeout=300s
kubectl -n cddlc-coap rollout status deploy/consumer --timeout=300s
kubectl -n cddlc-coap get pods -o wide
