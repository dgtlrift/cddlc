# CoAP reference application: Go

A CoAP device service and client on [go-coap](https://github.com/plgd-dev/go-coap)
v3.9 and [pion/dtls](https://github.com/pion/dtls) v3, with the types and
CBOR codec cddlc generates from [`../schema/coap-device.cddl`](../schema/coap-device.cddl).
It follows the [shared contract](../README.md): any other language's client
works with its server, and its client with theirs.

## Build and run

Go 1.26 or later, which go-coap 3.9 needs: an older `go` with
`GOTOOLCHAIN=auto` (the default) downloads it. You also need cddlc.

```bash
cd examples/coap/go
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

`build/coap-device` is one static binary, with the fixtures built into it, so
it runs on any machine of its platform with nothing installed. Build it for
another platform with `GOOS=linux GOARCH=arm64 ./build.sh`; `../run.sh` does
that for each remote host, from the host's `uname`.

## How the generated code comes in

[`build.sh`](build.sh) runs cddlc first:

```bash
cddlc generate ../schema/coap-device.cddl --lang go --output build/generated
```

That writes the module `coap-device-cbor` (package `coapdevice`), and
[`go.mod`](go.mod) points to it:

```
require coap-device-cbor v0.0.0
replace coap-device-cbor => ./build/generated/coap-device-cbor
```

The app imports it as `model "coap-device-cbor"`. Each type has `Encode()`
and `DecodeT(data)`; the CBOR is fxamacker/cbor's. Nothing generated is
checked in; change the schema and rebuild. `go.sum` is checked in, covering
the generated module's dependency too.

[`senml.go`](senml.go) shows building a pack:

- Members are named after the labels' rules in the schema: `BaseName` is `bn`
  (-2), `Name` is `n` (0), `Value` is `v` (2).
- An optional member is a pointer. A `number` member is `any`: an `int64`,
  `uint64` or `float64`.
- `senml-record`'s optional value choice is one struct per alternative, and
  `NewSenmlRecordAlt2(SenmlRecordAlt2{...})` says which.

## Handlers: CoAP to the codec

[`server.go`](server.go) routes the contract's URIs with go-coap's
`mux.Router`:

| Request | Handling |
|---|---|
| GET | `acceptable()` checks Accept (4.06), then `pack.Encode()` / `config.Encode()` with Content-Format 112 / 60 |
| PUT / POST | `supported()` checks Content-Format (4.15), then `DecodeSenmlPack()` / `DecodeDeviceConfig()` |
| A decode error | `Decode...` returns an error (a `*DecodeError` saying where and why) for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); `badRequest()` answers 4.00 with its message |
| `/.well-known/core` | go-coap doesn't make it, so `wellKnownCore()` serves the links |

**Observe:** go-coap leaves observations to the app.
- **Register:** a GET with Observe 0 records the connection and token. A GET
  with Observe 1, or the connection closing, removes them.
- **Notify:** `replace()` stores a new pack and sends each observer a
  notification with the next sequence number, from a goroutine per observer.
  Over UDP a confirmable notification waits for an acknowledgement, and a
  client that has gone never sends one, until the retransmissions give up. So
  each observer has at most one notification on its way (RFC 7641 §4.5.2): a
  change meanwhile marks it stale, and its sender then sends the latest pack.
  A notification that fails drops its observer.
  - Without that limit, a client that leaves without deregistering (aiocoap's
    `cancel()` doesn't deregister) gathered a waiting goroutine per change:
    under load, thousands a second, and gigabytes within a minute.
- **Sensor:** `tick()` is the simulated sensor (`--tick-ms N`, off by default).
  A real device reads its sensor there, or wherever a new value arrives.

## Transports

[`transports.go`](transports.go), [`server.go`](server.go), [`client.go`](client.go):

| Transport | Server | Client |
|---|---|---|
| `udp` (`coap://`) | `net.NewListenUDP`, `udp.NewServer` | `udp.Dial` |
| `tcp` (`coap+tcp://`) | `net.NewTCPListener`, `tcp.NewServer` | `tcp.Dial` |
| `dtls` (`coaps://`) | `net.NewDTLSListener` with a pion `dtls.Config`, `dtls.NewServer` | `dtls.Dial` |
| `tls` (`coaps+tcp://`) | `net.NewTLSListener`, `tcp.NewServer` | `tcp.Dial` with `options.WithTLS` |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | go-coap has no SCTP transport: SKIP | |

**Mutual authentication:**
- Servers require the client's certificate: `ClientAuth:
  RequireAndVerifyClientCert`, in both crypto/tls and pion/dtls.
- Clients present theirs and check the server's against the URI's host
  (`ServerName`).
- TLS uses ALPN `coap` (RFC 8323 §4.2).
- go-coap sends the CSM RFC 8323 asks for over TCP and TLS.

A client connection gets no context: go-coap ends a connection when the
context it was dialed with ends. Each request has its own timeout instead.

## The server's side of the load test

The server takes every phase of the contract's load test (`capabilities`):

- **`/stats`:** counts the POSTs and PUTs it processed. go-coap answers a
  duplicate CON itself and doesn't call the handler again.
- **Multicast:** `--mcast GROUP:PORT --mcast-if IFACE` adds a UDP listener on
  `:PORT` that joins the group (`UDPConn.JoinGroup`).
- **OSCORE:** with `oscore.conf` in `--pki DIR`, [`oscore.go`](oscore.go)
  builds an `oscore.Processor`, attached with `options.WithOSCORE`.
  - It holds a context per client, and takes plain requests too
    (`PlaintextAllowed`).
  - go-coap refuses two contexts with one Sender Key, which is why the
    contract gives the server a distinct Sender ID per client.
  - A request it can't decrypt gets no answer, which RFC 8613 §8.2 allows.

## The client's side: `load`

`coap-device load --uri URI` is the contract's load test, in [`load.go`](load.go):
the mix (confirmable), `/non`, `/observe` and `/block`, with the same output
and checks as the Java app's. Each client is a goroutine with its own
connection, so its own DTLS or TLS session.

The UDP-only phases are in [`load_phases.go`](load_phases.go):

- **`/dedup`** builds each confirmable POST with go-coap's UDP coder and
  sends the datagram twice from a plain socket. `/stats`, before and after,
  must count each POST once, and each must be answered.
- **`/multicast`** sends non-confirmable GET `/config` to the group, 50 a
  second, from a socket whose multicast interface is `--mcast-if`
  (`golang.org/x/net/ipv4`), with TTL 1. It then waits 5.5 s, the servers'
  leisure (RFC 7252 §8.2), for the answers.
  - go-coap's decoder fills a preallocated options slice, so a message to
    decode into needs one ("too small options buffer" otherwise).
- **`/oscore`** gives client `i` an `oscore.Processor` with one context:
  Sender ID `i`, and the server's `server_id_base + i` as its Recipient ID.
  It's attached with `options.WithOSCORE`, so every request is protected and
  only protected responses are taken. A client whose master secret has one
  bit flipped must be refused first: a 4.xx, no answer, or an error from
  go-coap, which takes only protected responses, all count.

Two go-coap v3.9.2 bugs show up under this load; both are fixed in v3.10.0,
but v3.10.0 fails block transfers in new ways here (the Java client's large
POST to the Go server gets 4.08; the Go client's over TCP to libcoap hangs),
so the app stays on v3.9.2 with workarounds for now:

- **Block size.** Blockwise over UDP and DTLS starts at 512-byte blocks, not
  go-coap's 1024. Californium and libcoap ask for 512 in their 2.31 Continue,
  and v3.9.2 then sends the next block from the wrong offset (its block
  number at the new size, plus one block, rather than the bytes it already
  sent), so the server answers 4.08. Starting at 512 leaves nothing to
  renegotiate. (libcoap 4.3.5b also mishandles that renegotiation itself:
  with v3.10.0 it answers the last block with an empty ACK and never sends
  the response.)
- **Request contexts.** A request's context isn't canceled when the request
  returns; it runs out at the timeout. v3.9.2 ends the whole DTLS session,
  without an error, when a datagram arrives for a request whose context was
  canceled. Under load against libcoap's server, that was one client's
  session in about half the runs of `dtls/block`.
