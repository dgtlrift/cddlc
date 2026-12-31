# CoAP reference application: C++

A CoAP device service and client in C++17. It is built on
[libcoap](https://libcoap.net/) 4.3 with OpenSSL, through a small RAII layer,
and uses the types and CBOR codec that cddlc generates from
[`../schema/coap-device.cddl`](../schema/coap-device.cddl). The codec is built
on NanoCBOR. The app follows the [shared contract](../README.md): any other
language's client works with its server, and its client with theirs.

## Build and run

You need a C++17 compiler, CMake, pkg-config, curl, OpenSSL's headers, and
cddlc. On Debian or Ubuntu:
`apt install build-essential cmake pkg-config curl libssl-dev`.

```bash
cd examples/coap/cpp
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
| `build/generated/` | what cddlc generates: a CMake library, `coap-device_cbor_cpp`, which fetches NanoCBOR |
| `build/libcoap/` | libcoap 4.3.5b with OpenSSL, built from source once. It isn't built when there's a libcoap 4.3 CMake package or `libcoap-3-openssl` pkg-config module to use, or when the C app ([`../c`](../c)) has already built the same one |
| `build/coap-device` | the app |

The fixtures are read from `../schema/fixtures` (`COAP_FIXTURES=DIR` for
another place). `./build.sh app` builds without running cddlc, from
`build/generated` as it is. `../run.sh` uses it on a remote host, which has
the generated code but no cddlc.

libcoap is built without `-DNDEBUG`, as for C: its name-check callback gets
the server's certificate from inside an `assert()` (see
[`../c/README.md`](../c/README.md), obgm/libcoap#2323).

## How the generated code comes in

```bash
cddlc generate ../schema/coap-device.cddl --lang cpp --alloc heap --output build/generated
```

This writes `coap-device.hpp` and `coap-device.cpp`, in namespace
`coap_device`. Each type is a struct with `operator==`, and has
`encode(nanocbor_encoder_t *, const T &)` and
`decode(nanocbor_value_t *, T &, callbacks, ctx)`, plus
`decode_bytes(data, len, T &, callbacks, ctx, DecodeError *)` for a whole
buffer. Nothing generated is checked in; change the schema and rebuild.

`--alloc heap` makes a CDDL array a `std::vector`, so a pack holds as many
records as it's sent. The default (`arena`) is a fixed `std::array` of 16,
for a device that can't allocate.

[`app.hpp`](src/app.hpp) wraps the codec for whole CoAP payloads:
- `decode_all(bytes, value, why)`: every byte has to be used, and `why` is
  the decoder's message (`DecodeError::message()`: path, expected, found).
- `encode_value(value)`: NanoCBOR writes into a fixed buffer and counts what
  didn't fit, so this grows the buffer to the count and encodes again.

[`server.cpp`](src/server.cpp) shows building a pack:
- **Members** are named after the labels' rules in the schema: `base_name` is
  `bn` (-2), `name` is `n` (0), `value` is `v` (2). An optional member is a
  `std::optional`.
- **Numbers.** A `number` is `std::variant<int64_t, double>`.
- **The value choice.** `senml-record`'s optional value choice becomes one
  struct per alternative (`SenmlRecordAlt1` has no value, `Alt2` a numeric
  one, `Alt3` a string, ...). `SenmlRecord` is the choice, made with
  `SenmlRecord::make_Alt2(...)`.
- **Strings** are `std::string_view`, pointing into the buffer they were
  decoded from. So the server keeps the payload it accepted, and decodes it
  again for each GET.

## libcoap from C++

libcoap is a C library. [`app.hpp`](src/app.hpp) keeps the layer over it
small:

| C handle | C++ |
|---|---|
| `coap_context_t *` | `Context`, a `std::unique_ptr` that calls `coap_free_context` |
| `coap_session_t *` | `Session`, a `std::unique_ptr` that clears its app data and calls `coap_session_release` |
| a request handler | a static member function of `Server`, which gets its `Server` back from the resource's user data |
| a response handler | a static member function of `Client`, which gets its `Client` back from the session's app data |
| a body libcoap keeps | a heap `Bytes` copy, deleted in libcoap's release callback (a captureless lambda) |

**Lifetimes.** A context owns its resources, and they point at their
`Server`. So a `Server` is declared before its `Context`, and C++ destroys
the context first. A `Client` is declared after its context, and goes first.
Everything else is plain C calls.

## Handlers: CoAP to the codec

[`server.cpp`](src/server.cpp):

| Request | Handling |
|---|---|
| GET | `get_value<T>`: `acceptable()` checks Accept (4.06), then decodes the stored payload and encodes it again, with Content-Format 112 / 60 |
| PUT / POST | `accept_value<T>`: `supported()` checks Content-Format (4.15), then `decode_all` |
| A decode error | the generated decoder fails for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); `bad_request()` answers 4.00 with its message |
| `/.well-known/core` | libcoap makes it from the resources' attributes (`ct`, `title`, `obs`) |

**Observe:**
- **Registration:** `/3303/0` is observable
  (`coap_resource_set_get_observable`), and libcoap registers and drops
  observers itself.
- **Notifications:** `coap_resource_notify_observers()` after a POST sends
  each observer a notification, which libcoap builds by calling the GET
  handler.
- **Sensor:** `Server::poll()` is the simulated sensor (`--tick-ms N`, off by
  default). A real device reads its sensor there, or wherever a new value
  arrives.

One libcoap context can be a server and a client at once. `loopback` uses one
context for both, so one thread runs both ends.

## Transports

[`transport.cpp`](src/transport.cpp):

| Transport | libcoap |
|---|---|
| `udp` (`coap://`) | `COAP_PROTO_UDP` |
| `tcp` (`coap+tcp://`) | `COAP_PROTO_TCP` |
| `dtls` (`coaps://`) | `COAP_PROTO_DTLS`, OpenSSL |
| `tls` (`coaps+tcp://`) | `COAP_PROTO_TLS`, OpenSSL |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | SKIP: libcoap has no SCTP transport |

**Mutual authentication** is set up as in the C app:
- Both ends set up `coap_dtls_pki_t` from the PEM files in `--pki`
  (`Pki::server()`, `Pki::client(host)`).
- A server requires the client's certificate, from the same CA.
- libcoap 4.3.5b doesn't check that the server's certificate names the host
  in the URI, so the client's `check_name` callback does, with OpenSSL's
  `X509_check_ip_asc` and `X509_check_host`.

## The server's side of the load test

`capabilities` lists what the server supports:

| Phase | C++ server |
|---|---|
| `/stats` | yes: counts the POSTs and PUTs it processed |
| con, non, observe | yes |
| block | yes: 512-byte blocks |
| dedup | **no:** libcoap 4.3.5b runs the handler again for a duplicate CON request; develop has fixed it (obgm/libcoap#1993) |
| multicast | yes: `--mcast GROUP:PORT --mcast-if IFACE` adds a UDP endpoint on the group's port and calls `coap_join_mcast_group_intf`; the resources carry `COAP_RESOURCE_FLAGS_HAS_MCAST_SUPPORT`, without which libcoap doesn't answer a multicast request |
| oscore | **no:** libcoap's server has one Sender ID for all its recipients |

`COAP_LOG_LEVEL=7 ./build/coap-device server …` shows libcoap's debug log.

## The client's side: `load`

`coap-device load --uri URI` is the contract's load test, in
[`src/load.cpp`](src/load.cpp). It runs all seven phases, with the same
output and checks as the other apps' load tests: the mix (confirmable),
`/non`, `/observe` and `/block`, then `/dedup` and `/multicast`
([`src/load_phases.cpp`](src/load_phases.cpp)) and `/oscore`. The last three
run over UDP.

- **`/dedup` and `/multicast`** send their own datagrams from a plain
  socket (a small `Socket` class that closes it), since libcoap gives every
  message of a session a new Message ID and sends one copy. A small encoder
  and decoder there cover what they send and read. `/multicast` sets
  `IP_MULTICAST_IF` to `--mcast-if`'s IPv4 address, from `getifaddrs`, with
  TTL 1.
- **`/oscore`** opens each client with `coap_new_client_session_oscore`
  (`Client::open` with an OSCORE configuration).
  - Client `i`'s configuration (`OscoreConf::client`) is libcoap's text
    format: the master secret and salt, Sender ID `i`, and the server's
    `server_id_base + i` as its Recipient ID.
  - `start_seq_num` comes from the clock, as in the other apps; a retried
    setup starts 5,000 further on.
  - First, a client with a wrong key (a Sender ID of its own) must be
    refused: a 4.xx, or no answer.
- **Tokens are the client's own:** a random 8-byte base per client, then a
  count, as in the C app. libcoap 4.3.5b's own tokens count from 1 in every
  session, and Californium finds a response's OSCORE context by token.

- **Threads.** The client in [`src/client.cpp`](src/client.cpp) is
  synchronous, so each load client is a `std::thread` with its own libcoap
  context and session. libcoap is built thread-safe, and contexts aren't
  shared. Two barriers (a small one of its own, since C++17 has no
  `std::barrier`) start the clock once every client has done its setup.
- **Setup.** A client's setup is its session, an untimed GET and, for
  `/observe`, the registration. It gets up to 3 tries, each on a new session,
  with a `SETUP` line on stderr for each failed try (dgtlrift/cddlc#526). So
  does the one POST of the large pack before `/block`.
- `/non` sends its requests as `COAP_MESSAGE_NON`.
- `/observe` registers on the client's own session (`Client::observe_start`).
  Each notification comes back through the response handler, by its token,
  while that client's requests go on, and each must decode as a pack.
- Over TCP and TLS, `/observe`'s latency jumps to about 40 ms at p90, as in
  the C app: the delayed ACK meeting Nagle's algorithm, since libcoap 4.3.5b
  doesn't set `TCP_NODELAY`.
