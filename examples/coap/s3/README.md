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
coap-device s3-gateway  --s3 URL [--name NAME] [--port P] [--events-port P] [--timeout-ms N] [--create-buckets [--expire-days N]]
coap-device s3-consumer --s3 URL [--name NAME] [--events-port P] [--threads N] [--alert-above X] [--create-buckets [--expire-days N]]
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
- **Expiry.** `--expire-days N` (with `--create-buckets`) puts a lifecycle
  rule on the buckets, so the store deletes each object N days after it's
  written. The services delete each object once it's used, unless `--keep`;
  expiry catches the rest (a request that timed out, a service that stopped
  mid-way, or everything under `--keep`). In k3s it's one day.
- **The relay** is for stores with a single webhook, like versitygw. Ceph
  routes by bucket and prefix itself.
- **`s3-load`** prints a `LOAD s3/<mode>` line per mode:
  - requests, errors, timeouts and requests per second;
  - round-trip percentiles;
  - `up_p50_ms` (client to consumer) and `down_p50_ms` (consumer back to the
    client), split at the ack's `processed` time.

## Running it

- **One machine** (also CI, in the Java job): `run.sh -s s3 java`, or
  `s3/local.sh` by itself. It starts versitygw as the store, the relay, a
  consumer and a gateway, then runs `s3-load`. It needs `versitygw` on `PATH`
  (or `VERSITYGW=`) and `java/target/coap-device.jar`.
- **k3s with Rook/Ceph:** [`../k3s/README.md`](../k3s/README.md). The gateways
  as a StatefulSet and the consumers as a Deployment, with Ceph RGW's bucket
  notifications in place of the relay: each service subscribes itself at start
  (`--notify URL`).

## Against AWS IoT Core

AWS's managed path for the same job: the device publishes over MQTT to IoT
Core, a rule writes the message to S3, the S3 event invokes a Lambda, and the
Lambda publishes the reply to a topic the device subscribes to. Piece by piece:

| Job | AWS IoT Core | This pipeline |
|---|---|---|
| Device protocol | MQTT 3.1.1/5 over TCP and TLS (or over WebSockets) | CoAP over UDP or DTLS (or TCP, TLS, SCTP) |
| Payload | Any bytes; JSON is typical, CBOR possible | SenML CBOR, checked against the CDDL schema |
| Device identity | X.509 client certificates, IoT policies | X.509 client certificates (mutual DTLS/TLS), the app's own CA |
| Ingest | The broker, then a rule (SQL over the message) | The gateway (Californium): checks the pack, PUTs it |
| Storage | S3 | Any S3 API: Ceph RGW, versitygw, AWS S3 |
| Trigger | S3 event → Lambda | S3 bucket notification → the consumer's HTTP endpoint |
| Processing | Lambda | The consumer: a container, scaled as a Deployment |
| Reply to the device | Lambda publishes to an MQTT topic the device subscribed to | The same CoAP exchange: a separate response, or an Observe notification |
| Correlating the reply | Up to the application (a topic per device, a request ID) | Built in: the key's prefix picks the gateway; the ID, the exchange |
| Device waiting | Holds a TCP connection, keep-alives | Nothing open over UDP; CoAP's message layer retransmits |
| Scaling | Managed | Gateways (StatefulSet, ClientIP affinity), consumers (Deployment) |
| Where it runs | AWS | Any Kubernetes, or one machine |
| Object expiry | An S3 lifecycle rule | An S3 lifecycle rule (`--expire-days`) |

What differs in kind:

- **Connections.** An MQTT device keeps a TCP (and TLS) session to the broker
  for as long as it wants replies. A CoAP device over UDP holds nothing between
  exchanges; with DTLS, a session that can resume. This is what matters for
  devices that sleep or move between networks.
- **The reply is part of the request.** In MQTT, a reply is another publish,
  and the device must subscribe first and match it up. Here, it's the CoAP
  response to the device's own POST (or a notification on the resource the
  POST created), so the device's code is request and response.
- **Typed payloads end to end.** The same schema generates the gateway's
  check, the stored objects' types, and the consumer's decoder. A malformed
  pack stops at the gateway (4.00), not in the processing step.
- **No lock-in to one store.** The S3 API and its event format are the only
  contract with the store. The same containers ran here against versitygw
  and Ceph; AWS S3 would be a URL and credentials.

What isn't compared: the managed service's own throughput, latency and cost.
The numbers in [`../k3s/README.md`](../k3s/README.md) are this pipeline on one
laptop; nothing here measures AWS, and nothing is assumed about it.
