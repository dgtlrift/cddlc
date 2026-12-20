# The CoAP → S3 pipeline on k3s with Rook/Ceph

The pipeline of [`../s3/README.md`](../s3/README.md) as it would run in a
cloud: Californium gateways and CBOR consumers as containers that scale on
their own, with Ceph's object gateway (RGW) between them
([#384](https://github.com/dgtlrift/cddlc/issues/384)).

```
devices ──UDP 5683──▶ Service coap (ClientIP affinity)
                         ├─▶ gateway-0 ─┐                       ┌─▶ consumer (Deployment, N)
                         └─▶ gateway-1 ─┤  PUT coap-requests/   │
                                        ▼  gateway-K/<id>.cbor  │
                             Ceph RGW (Rook) ── notification ───┘ via Service consumer
                                        ▲
                 notification per       │  PUT coap-responses/gateway-K/<id>.cbor
                 gateway, prefix        └──────────────────────── consumer
                 gateway-K/ ──▶ gateway-K.gateway:8080
```

## The pieces

| File | What |
|---|---|
| `rook/operator-values.yaml` | the Rook operator (helm chart v1.21.3), loop devices allowed; it brings the ceph-csi operator, which v1.21 needs even for object storage only |
| `rook/cluster.yaml` | one-node Ceph v20: one mon, one mgr, one OSD on a loop device, replication 1 |
| `rook/object-store.yaml` | the S3 API (RGW) and the pipeline's user |
| `coap/pipeline.yaml` | the gateways (StatefulSet), the consumers (Deployment), their Services |
| `coap/load-job.yaml` | the load test as a Job, from inside the cluster |
| `setup.sh` | all of the above, in order, with the Secrets |
| `load.sh` | scales the gateways and consumers and runs the load Job |

How the notifications work: on start, each service subscribes itself with
`--notify URL`. It creates a Ceph topic whose push endpoint is that URL, and a
notification on its bucket. Each gateway subscribes to `coap-responses` with its
own prefix and pod address. The consumers share one subscription to
`coap-requests`, addressed to their Service, so each request goes to one
consumer. No relay is needed: that is only for versitygw's single webhook.

## Running it

Once, as root at the console: a 15 GB file for the OSD, as a loop device.

```
sudo sh -c 'mkdir -p /var/lib/cddlc-ceph && fallocate -l 15G /var/lib/cddlc-ceph/osd0.img && losetup -f --show /var/lib/cddlc-ceph/osd0.img'
```

It prints the device (`/dev/loop12`, say). A loop device doesn't survive a
reboot: after one, run `sudo losetup -f --show /var/lib/cddlc-ceph/osd0.img`
again before Ceph's OSD can start.

Then, as yourself:

```
export KUBECONFIG=~/.kube/config
(cd java && mvn compile jib:build)          # the image, to the local registry
k3s/setup.sh --device loop12                # Rook, Ceph, the store, the pipeline
k3s/load.sh --pods 2 --clients 8 --seconds 20
k3s/load.sh --gateways 3 --consumers 4 --pods 6 --clients 8
```

The image goes to the local registry (`localhost:5443` to push, `localhost:5000`
for k3s to pull; see the registry's own notes for logins).

## Scaling

- **Gateways.** Each holds its clients' CoAP exchanges, so a client must keep
  reaching the same one: the Service's ClientIP affinity does that. One client
  pod therefore loads one gateway; `load.sh --pods` spreads the load over them.
- **Consumers.** Stateless: any of them can answer any request. Ceph sends each
  notification once, to the consumers' Service.
- **Ceph.** One OSD on one loop file is a test cluster. A real one has OSDs on
  their own disks across nodes, and more RGW instances.

## Removing it

```
kubectl delete ns cddlc-coap
kubectl -n rook-ceph delete cephobjectstoreuser/coap-pipeline cephobjectstore/coap
kubectl -n rook-ceph delete cephcluster/rook-ceph   # then wait for its pods to go
helm -n rook-ceph uninstall rook-ceph
```

Ceph leaves its state in `/var/lib/rook` and on the loop file. Removing them
needs root: `rm -rf /var/lib/rook`, `losetup -d /dev/loopN`, and delete
`/var/lib/cddlc-ceph/osd0.img`.
