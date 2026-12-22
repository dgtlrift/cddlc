# CoAP reference application: C

A CoAP device service and client on [libcoap](https://libcoap.net/) 4.3 with
OpenSSL, using the types and CBOR codec that cddlc generates from
[`../schema/coap-device.cddl`](../schema/coap-device.cddl). The codec is
built on NanoCBOR. The app follows the [shared contract](../README.md): any
other language's client works with its server, and its client with theirs.

## Build and run

You need a C compiler, CMake, pkg-config, curl, OpenSSL's headers, and
cddlc. On Debian or Ubuntu:
`apt install build-essential cmake pkg-config curl libssl-dev`.

```bash
cd examples/coap/c
./build.sh                                     # cddlc on PATH
CDDLC=../../../target/debug/cddlc ./build.sh   # or a given cddlc

./build/coap-device transports   # udp yes, tcp yes, sctp no ..., dtls yes, tls yes, ...

../pki/make-pki.sh /tmp/pki ca
../pki/make-pki.sh /tmp/pki node localhost 127.0.0.1
./build/coap-device loopback --pki /tmp/pki

./build/coap-device server --pki /tmp/pki      # coap :5683, coap+tcp :5683, coaps :5684, coaps+tcp :5684
./build/coap-device client --uri coaps://localhost:5684 --pki /tmp/pki get-config
./build/coap-device scenario --uri coap+tcp://other-host:5683
```

[`build.sh`](build.sh) runs cddlc, then CMake ([`CMakeLists.txt`](CMakeLists.txt)):

| | |
|---|---|
| `build/generated/` | what cddlc generates: a CMake library, `coap-device_cbor`, which fetches NanoCBOR |
| `build/libcoap/` | libcoap 4.3.5b with OpenSSL, built from source once, when there's no libcoap 4.3 CMake package or `libcoap-3-openssl` pkg-config module to use |
| `build/coap-device` | the app |

The fixtures are read from `../schema/fixtures` (`COAP_FIXTURES=DIR` for
another place). `./build.sh app` builds without running cddlc, from
`build/generated` as it is. `../run.sh` uses it on a remote host, which has
the generated code but no cddlc.

**libcoap and `NDEBUG`.** libcoap 4.3.5b (and its develop branch) fills in
the certificate it passes to the name-check callback inside an `assert()`.
Built with `-DNDEBUG`, as CMake's Release type is, the callback gets an empty
buffer and every DTLS and TLS handshake fails. So `build.sh` builds libcoap
with `-O2` but without `-DNDEBUG`. A libcoap from elsewhere has to be built
that way too.

## How the generated code comes in

```bash
cddlc generate ../schema/coap-device.cddl --lang c --output build/generated
```

This writes `coap-device.h` and `coap-device.c`. Each type has
`coap_device_<type>_encode(nanocbor_encoder_t *, const T *)` and
`coap_device_<type>_decode(nanocbor_value_t *, T *, callbacks, ctx)`.
[`model.c`](src/model.c) wraps them for whole CoAP payloads: a decode must
use every byte, and its error is the decoder's message
(`coap_device_decode_error`: path, expected, found). Nothing generated is
checked in; change the schema and rebuild.

[`server.c`](src/server.c) shows building a pack:
- **Members** are named after the labels' rules in the schema: `base_name` is
  `bn` (-2), `name` is `n` (0), `value` is `v` (2). An optional member has a
  `_present` flag.
- **Numbers.** A `number` member is `{kind, as}`: `kind` 0 for `as.alt0`, an
  `int64_t`, and 1 for `as.alt1`, a `double`.
- **The value choice.** `senml-record`'s optional value choice becomes one
  struct per alternative, and the record's `tag` says which:
  `SENML_RECORD_ALT2` is `value.alt2`.
- **Strings** (`cbor_str_t`) point into the buffer they were decoded from. So
  the server keeps the payload it accepted, and decodes it again for each GET.

## Handlers: CoAP to the codec

[`server.c`](src/server.c):

| Request | Handling |
|---|---|
| GET | `acceptable()` checks Accept (4.06), then decode the stored payload and encode it again, with Content-Format 112 / 60 |
| PUT / POST | `supported()` checks Content-Format (4.15), then `decode_pack()` / `decode_config()` |
| A decode error | the generated decoder fails for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); `bad_request()` answers 4.00 with its message |
| `/.well-known/core` | libcoap makes it from the resources' attributes (`ct`, `title`, `obs`) |

**Observe:**
- **Registration:** `/3303/0` is observable
  (`coap_resource_set_get_observable`), and libcoap registers and drops
  observers itself.
- **Notifications:** `coap_resource_notify_observers()` after a POST sends each
  observer a notification, which libcoap builds by calling the GET handler.
- **Sensor:** `server_poll()` is the simulated sensor (`--tick-ms N`, off by
  default). A real device reads its sensor there, or wherever a new value
  arrives.

One libcoap context can be a server and a client at once. `loopback` uses one
context for both, so one thread runs both ends.

## Transports

[`transport.c`](src/transport.c):

| Transport | libcoap |
|---|---|
| `udp` (`coap://`) | `COAP_PROTO_UDP` |
| `tcp` (`coap+tcp://`) | `COAP_PROTO_TCP` |
| `dtls` (`coaps://`) | `COAP_PROTO_DTLS`, OpenSSL |
| `tls` (`coaps+tcp://`) | `COAP_PROTO_TLS`, OpenSSL |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | SKIP: libcoap has no SCTP transport |

**Mutual authentication.** Both ends set up `coap_dtls_pki_t` with the PEM
files from `--pki`, plus `verify_peer_cert` and `check_common_ca`. A server
then requires the client's certificate, from the same CA. libcoap doesn't
check that the server's certificate names the host in the URI (libcoap 4.3.5b;
develop does, obgm/libcoap#2073), so the client does that itself. Its `validate_cn_call_back` (`check_name`) checks the leaf
certificate's subjectAltName with OpenSSL's `X509_check_ip_asc` and
`X509_check_host`, as the other apps' TLS stacks do.

libcoap sends the CSM that RFC 8323 asks for over TCP and TLS.

## The server's side of the load test

`capabilities` lists what the server supports:

| Phase | C server |
|---|---|
| `/stats` | yes: counts the POSTs and PUTs it processed |
| multicast | yes: `--mcast GROUP:PORT --mcast-if IFACE` adds a UDP endpoint on the group's port and calls `coap_join_mcast_group_intf`; the resources carry `COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT`, without which libcoap doesn't answer a multicast request |
| block | yes: 512-byte blocks, bodies up to 8 KB |
| dedup | **no:** libcoap 4.3.5b runs the handler again for a duplicate CON request; develop has fixed it (obgm/libcoap#1993) |
| oscore | **no:** libcoap's server has one Sender ID for all its recipients (`coap_new_oscore_recipient`), and the contract gives each client its own |

`COAP_LOG_LEVEL=7 ./build/coap-device server …` shows libcoap's debug log.

## The client's side: `load`

`coap-device load --uri URI` is the contract's load test, in
[`src/load.c`](src/load.c). It runs the mix (confirmable), `/non`, `/observe`
and `/block`, with the same output and checks as the other apps' load tests.
`/dedup` and `/multicast` are in [`src/load_phases.c`](src/load_phases.c),
and `/oscore` is in `load.c`, since it runs the mix. All three run over UDP.

- **`/dedup` and `/multicast`** send their own datagrams from a plain
  socket, since libcoap gives every message of a session a new Message ID
  and sends one copy. A small encoder and decoder there cover what they send
  and read. `/multicast` sets `IP_MULTICAST_IF` to `--mcast-if`'s IPv4
  address, from `getifaddrs`, with TTL 1.
- **`/oscore`** opens each client with `coap_new_client_session_oscore`.
  - Client `i`'s configuration (`oscore_client`) is libcoap's text format:
    the master secret and salt, Sender ID `i`, and the server's
    `server_id_base + i` as its Recipient ID.
  - `start_seq_num` comes from the clock, as in the other apps.
  - The wrong-key client has a Sender ID of its own.
- **Tokens are the client's own:** a random 8-byte base per client, then a
  count. libcoap 4.3.5b's `coap_session_new_token` counts from 1 in every
  session unless `coap_session_init_token` sets a start. Against Californium, which finds a response's OSCORE
  context by token, two or more OSCORE clients got 4.01 ("Context is null",
  "Replay detected" in its log).

- The client in [`src/client.c`](src/client.c) is synchronous, so each load
  client is a POSIX thread with its own libcoap context and session. libcoap
  is built thread-safe (`COAP_THREAD_SAFE`), and contexts aren't shared. Two
  barriers start the clock once every client has done an untimed GET.
- `/non` sends its requests as `COAP_MESSAGE_NON`.
- `/observe` registers on the client's own session, and each notification
  comes back through the response handler, by its token, while that client's
  requests go on. Each must decode as a pack.
- Block-wise is libcoap's own (`COAP_BLOCK_USE_LIBCOAP`), in 512-byte blocks
  from the start, as for the server.
- Over TCP and TLS, `/observe`'s latency jumps to about 40 ms at p90, against
  under 1 ms for the plain mix. That's the delayed ACK meeting Nagle's
  algorithm, since notifications and responses share one connection.
  libcoap 4.3.5b doesn't set `TCP_NODELAY`.
