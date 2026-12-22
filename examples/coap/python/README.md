# CoAP reference application: Python

A CoAP device service and client on [aiocoap](https://aiocoap.readthedocs.io/)
0.4.17, with the types and CBOR codec cddlc generates from
[`../schema/coap-device.cddl`](../schema/coap-device.cddl). It follows the
[shared contract](../README.md): any other language's client works with its
server, and its client with theirs.

## Build and run

Python 3.11 or later, pip, and cddlc:

```bash
cd examples/coap/python
./build.sh                                     # cddlc on PATH
CDDLC=../../../target/debug/cddlc ./build.sh   # or a given cddlc

./coap-device transports      # udp yes, tcp yes, sctp no ..., dtls no ..., tls yes, ...

../pki/make-pki.sh /tmp/pki ca
../pki/make-pki.sh /tmp/pki node localhost 127.0.0.1
./coap-device loopback --pki /tmp/pki

./coap-device server --pki /tmp/pki            # coap :5683, coap+tcp :5683, coaps+tcp :5684
./coap-device client --uri coaps+tcp://localhost:5684 --pki /tmp/pki get-config
./coap-device scenario --uri coap://other-host:5683
```

`build.sh` puts everything in `build/`. `coap-device` runs it with
`PYTHONPATH` set, so nothing is installed into your Python.

| | |
|---|---|
| `build/generated/` | what cddlc generates |
| `build/lib/` | aiocoap and cbor2, from [`requirements.txt`](requirements.txt) |
| `build/fixtures/` | the contract's fixtures |

`cbor2` is compiled code, so `build/lib` only works on this machine's
platform. On another machine, copy the rest and run `./build.sh libs` there;
that's what `../run.sh` does for a remote host.

## How the generated code comes in

```bash
cddlc generate ../schema/coap-device.cddl --lang python --output build/generated
```

This writes the module `coap_device` (`build/generated/coap-device-cbor/src/coap_device.py`),
with dataclasses for `SenmlPack`, `SenmlRecord`, `DeviceConfig` and
`DeviceConfigMode`. Each has `encode()` and `decode(data)`, using `cbor2`.
Nothing generated is checked in; change the schema and rebuild.

[`senml.py`](src/coap_app/senml.py) shows building a pack:

- Members are named after the labels' rules in the schema: `base_name` is
  `bn` (-2), `name` is `n` (0), `value` is `v` (2).
- `senml-record`'s optional value choice is one dataclass per alternative,
  and `SenmlRecord` says which: `SenmlRecord.make_Alt2(SenmlRecordAlt2(name=..., time=..., value=...))`.

## Handlers: CoAP to the codec

[`server.py`](src/coap_app/server.py):

| Request | Handling |
|---|---|
| GET | `not_acceptable()` checks Accept (4.06), then `pack.encode()` / `config.encode()` with Content-Format 112 / 60 |
| PUT / POST | `unsupported()` checks Content-Format (4.15), then `SenmlPack.decode()` / `DeviceConfig.decode()` |
| A decode error | `decode()` raises `ValueError` (a `DecodeError` saying where and why) for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); `bad_request()` answers 4.00 with its message |

The server stores the decoded value and encodes it again for each GET.

**Observe:** `Readings` is an aiocoap `ObservableResource`. Calling
`updated_state()` sends a notification to every observer, and
`update_observation_count()` tells it how many observers there are.
`Readings.tick()` is the simulated sensor (`--tick-ms N`, off by default); a real device reads its sensor
there, or wherever a new value arrives.

## Transports

[`transports.py`](src/coap_app/transports.py):

| Transport | aiocoap | |
|---|---|---|
| `udp` (`coap://`) | `udp6` | |
| `tcp` (`coap+tcp://`) | `tcpserver`, `tcpclient` | |
| `tls` (`coaps+tcp://`) | `tlsserver`, `tlsclient` | mutual: see below |
| `dtls` (`coaps://`) | SKIP | aiocoap's DTLS (tinydtls) has pre-shared keys only, not X.509 certificates |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | SKIP | aiocoap has no SCTP transport |

**Mutual TLS:**
- The server's `ssl.SSLContext` requires the client's certificate
  (`CERT_REQUIRED`, CA from `--pki`), with ALPN `coap` (RFC 8323 §4.2). aiocoap
  takes it through `create_server_context(..., _ssl_context=...)`.
- aiocoap's TLS client can be given a CA, but not a certificate of its own.
  `use_client_certificate()` replaces its `TLSClient._ssl_context_factory` to
  return a context that presents one.

Two aiocoap details the app works around:
- Given a port `P`, aiocoap's TLS server listens on `P + 1`, coaps' place next
  to coap. The app gives it one less.
- aiocoap doesn't report the port it bound when given `0`. With `--port 0`,
  the app asks the system for a free port first.

## The server's side of the load test

The server takes every phase of the contract's load test (`capabilities`):

- **`/stats`:** counts the POSTs and PUTs it processed. aiocoap answers a
  duplicate CON itself, with the same answer, and doesn't call the handler
  again.
- **Multicast:** `--mcast GROUP:PORT --mcast-if IFACE` adds a context bound to
  `::` and the group's port, with `multicast=[(group, iface)]`.
- **OSCORE:** with `oscore.conf` in `--pki DIR`, the site goes inside aiocoap's
  `OscoreSiteWrapper`, and the server's credentials hold a context per client
  ([`oscore_ctx.py`](src/coap_app/oscore_ctx.py)).
  - aiocoap's `FilesystemSecurityContext` writes its sequence numbers to disk
    on every message, which a load test can't afford, so these contexts keep
    them in memory.
  - OSCORE needs aiocoap's `[oscore]` extra (`requirements.txt`).

## The client's side: `load`

`coap-device load --uri URI` is the contract's load test, in
[`src/coap_app/load.py`](src/coap_app/load.py): the mix (confirmable), `/non`,
`/observe` and `/block`, with the same output and checks as the Java app's.

- Each client is an asyncio task with its own aiocoap context, so its own TLS
  session. They share one event loop, as an aiocoap application would, so the
  numbers are one Python process's: a fraction of what the Go or Java load
  test drives.
- `/non` sets the request's type to NON (`Message.mtype`).
- `/observe` registers with `observe=0` and counts each notification from
  `pr.observation.register_callback`; each must decode as a pack.
- DTLS is SKIP, as for the server: aiocoap's DTLS (tinydtls) has pre-shared
  keys only.
- `/dedup`, `/multicast` and `/oscore` are in
  [`src/coap_app/load_phases.py`](src/coap_app/load_phases.py), over UDP:
  - `/dedup` and `/multicast` build their datagrams with aiocoap's
    `Message.encode()` and send them from a plain socket, in a thread.
    aiocoap's own client gives every message a fresh Message ID and sends one
    copy, so it can't send a duplicate. `/multicast` sets `IP_MULTICAST_IF`
    to `--mcast-if`'s address, with TTL 1.
  - `/oscore` gives client `i` an in-memory context (`oscore_ctx.Conf.client`):
    Sender ID `i`, and the server's `server_id_base + i` as its Recipient ID.
    It goes in the context's `client_credentials` for the URI, with the
    `oscore` transport ahead of UDP. Sequence numbers start from the clock,
    as the Java and Go apps' do, so a later app's load test isn't taken for a
    replay. The wrong-key client gets a Sender ID no mix client uses: a
    context made in the same second would start at the same number.
- Over UDP and DTLS, uploads start at 512-byte blocks, not aiocoap's 1024
  (`request.remote.maximum_block_size_exp = 5`). Californium and libcoap ask
  for 512 in their 2.31 Continue, and libcoap 4.3.5b, after that
  renegotiation, answers the last block with an empty ACK and never sends the
  response. libcoap also leaves the Block1 option off its final response;
  aiocoap warns about that once per upload, and `load` drops that one warning.
- Over TCP and TLS, uploads use 512-byte blocks too, and not BERT (RFC 8323
  §6), which aiocoap starts with (SZX 7).
  - A server without BERT, such as go-coap, asks for 1024 in its 2.31.
    aiocoap then sends block 2, not block 1, and the server rightly answers
    4.08
    ([chrysn/aiocoap#438](https://github.com/chrysn/aiocoap/issues/438)).
  - libcoap asks for 512 over TCP as well, and, as over UDP, never answers
    the last block after that renegotiation.

  A TCP remote's `maximum_block_size_exp` is read-only, so the client sets
  the size with a Block1 of block 0 and SZX 5 on the request. That's
  aiocoap's older, deprecated hint, and the client silences its warning.
- Before `/block`, one POST stores the large pack. If it fails, the phase is
  a FAIL that says so, rather than GETs failing on the old pack.
- `observation.cancel()` doesn't deregister with the server; the server learns
  the client has gone when a notification goes unanswered. A server has to
  cope with that (the Go server's notifications did not, until it kept one per
  observer in flight).

## Talking to Californium (Java)

aiocoap follows RFC 8323 §5.3: each end of a TCP or TLS connection sends a
Capabilities and Settings Message (CSM) first, and a connection without one is
aborted ("No CSM received"). Californium 3.14 doesn't send one, so the Java
app sends it itself (`examples/coap/java`, `Csm.java`). Any other CoAP over
TCP peer has to send a CSM to talk to this app.
