# CoAP → S3 → consumer → CoAP: a CBOR cloud pipeline

A reference pipeline for CBOR over CoAP into cloud object storage, built to
scale with containers ([#384](https://github.com/dgtlrift/cddlc/issues/384)).
Devices speak CoAP; the work happens in services that scale on their own; the
data passes through an S3 bucket, encoded and checked by code cddlc generates
from one CDDL schema (`../schema/coap-device.cddl`).

```
CoAP client ──POST /3303/0 (SenML CBOR)──▶ gateway (Californium)
   ▲                                          │ check the pack, wrap it in a pipeline-request
   │                                          │ PUT coap-requests/<gateway>/<id>.cbor
   │                                          ▼
   │                                   S3 (Ceph RGW / versitygw / AWS)
   │                                          │ notification: object created
   │                                          ▼
   │                                       consumer ── GET, decode, work out a reading-ack
   │                                          │ PUT coap-responses/<gateway>/<id>.cbor
   │                                          ▼
   │                                   S3 ── notification (prefix <gateway>/) ──▶ that gateway
   │                                                                               │ GET the ack
   └──── 2.04 + reading-ack (separate response), or a /results/<id> notification ──┘
```

## The objects (`coap-device.cddl`)

| Type | Written by | Where |
|---|---|---|
| `pipeline-request` | gateway | `coap-requests/<gateway>/<id>.cbor`: the ID, gateway, resource, time received, reply mode, and the SenML pack itself (not bytes in bytes) |
| `reading-ack` | consumer | `coap-responses/<gateway>/<id>.cbor`: records with a number, their min, max and mean, and whether one is over the alert threshold |
| `job-status` | gateway | `GET /results/<id>`: `pending`, then `done` with the ack, or `failed` with a reason |

Keys start with the gateway's name. With several gateways, each one's
notifications go to it alone: a Ceph notification per gateway, filtered by
that prefix. That's what lets the gateways scale, since each keeps its own
CoAP exchanges.

## Answering the client

- **Separate response** (default). The gateway acknowledges the CON request
  at once, so the client doesn't retransmit while the pipeline works. The
  `reading-ack` comes later in a separate 2.04 response (RFC 7252 §5.2.2).
  With no ack within `--timeout-ms`, the client gets 5.04 Gateway Timeout.
- **Observe** (`POST /3303/0?reply=observe`). The gateway answers 2.01 Created
  at once, with Location-Path `results/<id>` and a pending `job-status`. The
  client observes `/results/<id>`, which notifies `done` with the ack, or
  `failed`. It suits work that takes longer than a client should hold a
  request open.

## Commands (the Java app)

```
coap-device s3-gateway  --s3 URL [--name NAME] [--port P] [--events-port P] [--timeout-ms N] [--create-buckets]
coap-device s3-consumer --s3 URL [--name NAME] [--events-port P] [--threads N] [--alert-above X]
coap-device s3-relay    --route BUCKET[/PREFIX]=URL ... [--events-port P]
coap-device s3-load     --uri URI [--clients N] [--seconds S] [--modes separate,observe]
```

- **The store.** `--s3` is the S3 API's URL. Credentials come from
  `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. The client is the AWS SDK
  for Java, path-style, so the same code runs against Ceph RGW, versitygw or
  AWS S3.
- **Notifications.** Each service takes the store's notifications on
  `--events-port` (HTTP), in the S3 event format that Ceph, versitygw and AWS
  share. Delivery is at least once, and both services take a repeated
  notification in their stride.
- **Names.** `--name` defaults to `HOSTNAME`, which in a StatefulSet is the
  pod's name (`gateway-0`).
- **The relay** is for stores with a single webhook, like versitygw. Ceph
  routes by bucket and prefix itself.
- **`s3-load`** prints a `LOAD s3/<mode>` line per mode:
  - requests, errors, timeouts and requests per second;
  - round-trip percentiles;
  - `up_p50_ms` (client to consumer) and `down_p50_ms` (consumer back to the
    client), split at the ack's `processed` time.

## Running it

- **One machine** (also CI, in the Java job): `s3/local.sh` starts versitygw as the store, the
  relay, a consumer and a gateway, then runs `s3-load`. It needs `versitygw`
  on `PATH` (or `VERSITYGW=`) and `java/target/coap-device.jar`.
- **k3s with Rook/Ceph:** to come (#384). The pieces:
  - the image, built without Docker by Jib as an OCI image and pushed to a
    registry k3s pulls from: `mvn compile jib:build` (by default
    `-Dimage=localhost:5443/cddlc/coap-device:dev`, a local registry over TLS;
    Jib won't send credentials over plain HTTP);
  - a CephObjectStore, and buckets with an expiry rule;
  - a notification topic per bucket, and per gateway prefix;
  - the gateway as a StatefulSet, and the consumer as a Deployment;
  - a UDP Service with ClientIP affinity, so a client's retransmissions reach
    the same gateway.

## Against AWS IoT Core

AWS's path for the same job is MQTT → IoT Core → a rule → S3 → an event →
Lambda, with replies back over MQTT. Here:

- **The device protocol.** CoAP over UDP or DTLS, with CBOR. That's lighter
  than MQTT over TCP and TLS for constrained devices.
- **The payloads.** Typed and checked at each hop by code generated from one
  schema, rather than by hand-written JSON.
- **Portability.** The same containers run on any S3 and any Kubernetes.

Throughput and latency come from `s3-load` on our own hardware. They aren't a
measurement of AWS.
