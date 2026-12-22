# CoAP reference application: Rust

A CoAP device service and client, with the types and CBOR codec cddlc
generates from [`../schema/coap-device.cddl`](../schema/coap-device.cddl) in
`build.rs`. It follows the [shared contract](../README.md): any other
language's client works with its server, and its client with theirs.

- **Client:** [coap-rs](https://github.com/Covertness/coap-rs) 0.29 (`coap`).
- **Server:** a small server on [coap-lite](https://github.com/martinjohndyer/coap-lite)
  0.13, coap-rs's message layer. The README says why below.
- **DTLS:** [webrtc-dtls](https://github.com/webrtc-rs/webrtc) 0.8.

## Build and run

You need Rust (cargo).

```bash
cd examples/coap/rust
cargo build

./target/debug/coap-device transports   # udp yes, tcp no ..., dtls yes, tls no ..., ...

../pki/make-pki.sh /tmp/pki ca
../pki/make-pki.sh /tmp/pki node localhost 127.0.0.1
./target/debug/coap-device loopback --pki /tmp/pki

./target/debug/coap-device server --pki /tmp/pki     # coap :5683, coaps :5684
./target/debug/coap-device client --uri coaps://localhost:5684 --pki /tmp/pki get-config
./target/debug/coap-device scenario --uri coap://other-host:5683
```

The fixtures are read from `../schema/fixtures`; set `COAP_FIXTURES=DIR` to
read them from another directory.

## How the generated code comes in

[`build.rs`](build.rs) generates the module into `OUT_DIR` on each build, and
again whenever the schema changes:

```rust
cddlc::Build::new().file("../schema/coap-device.cddl").generate().expect("cddlc");
```

[`src/model.rs`](src/model.rs) includes it:
`include!(concat!(env!("OUT_DIR"), "/coap_device.rs"))`.

- **Dependencies.** In this repository, [`Cargo.toml`](Cargo.toml) takes
  `cddlc` by path, so the app uses this checkout's generator. Elsewhere, use
  `cddlc = "1"`. The generated code needs `minicbor` with `derive` and
  `alloc`.
- **The `alloc` feature.** The generated module builds for `no_std` too. It
  puts its decode errors and its `Vec`-based types behind
  `#[cfg(feature = "alloc")]`, so the crate that includes it declares an
  `alloc` feature and turns it on by default. Without that feature, `SenmlPack`
  would be a `heapless::Vec` and the decode errors wouldn't exist.

`model::decode::<T>(bytes)` decodes all of a payload. Its error is the
decoder's message: where, what was expected, and what was found.
`model::encode(&v)` encodes with minicbor.

- **Member names.** Members are named after the labels' rules in the schema:
  `base_name` is `bn` (-2), `name` is `n` (0), `value` is `v` (2).
- **The value choice.** `senml-record`'s optional value choice becomes one
  struct per alternative, and `SenmlRecord` says which: `SenmlRecord::Alt2`
  has a numeric `value`.
- **Numbers.** A `number` member gets an enum of its own:
  `SenmlRecordAlt2Value::Float(23.5)`.

## The server

coap-rs has a server, but its Observe support doesn't fit the contract. It
answers an observation itself, from the payload of the last PUT to that path,
and puts no Content-Format on it. The contract changes the readings with a
POST, and every response carries a Content-Format.

So [`src/server.rs`](src/server.rs) is a small server on coap-lite, coap-rs's
message layer.

- **Requests.** `Device::handle` answers one request: a piggybacked ACK for a
  confirmable request, a non-confirmable response for a non-confirmable one.
  UDP and DTLS only carry the packets.
- **Errors.** It returns 4.06 for an Accept it can't produce and 4.15 for a
  wrong Content-Format. A payload that doesn't decode, or a value that breaks
  a constraint (`interval .le 3600`), gets 4.00 with the decoder's message.
- **Observe.**
  - A GET with Observe 0 registers the observer's address and token, and a GET
    with Observe 1 removes them. So does a Reset (RFC 7641 §3.6), or the end
    of a DTLS connection.
  - A POST sends each observer a non-confirmable notification with the next
    sequence number.
  - `Device::tick` is the simulated sensor (`--tick-ms N`, off by default).
- **Stored state.** The server keeps the last payload each resource accepted.
  Each GET decodes it into the generated types and encodes them again.

The client is coap-rs's: `CoAPClient::send`, and `observe_with` for Observe.

## Transports

| Transport | |
|---|---|
| `udp` (`coap://`) | coap-rs's UDP client; a tokio `UdpSocket` for the server |
| `dtls` (`coaps://`) | webrtc-dtls: coap-rs's DTLS client, and `webrtc_dtls::listener` for the server |
| `tcp`, `tls` | SKIP: coap-rs has no CoAP over TCP (RFC 8323) |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | SKIP: no SCTP transport |

**Mutual DTLS:**
- **Server:** it requires the client's certificate
  (`ClientAuthType::RequireAndVerifyClientCert`, `client_cas` from `--pki`).
  A client whose handshake fails, such as one with a certificate from another
  CA, ends only its own connection: the listener keeps accepting.
- **Client name check:** webrtc-dtls checks a server's certificate only
  against a DNS name, and `coaps://127.0.0.1` has none, so its own check is
  off. rustls's `WebPkiVerifier` does the check instead, from
  `verify_peer_certificate`. It checks the chain against the CA, and the name
  or IP address in subjectAltName.

## The server's side of the load test

The coap-lite server does what a library would, and takes every phase
(`capabilities`):

- **Duplicates.** Each request's answer is kept by peer and Message ID, and a
  duplicate gets the same answer without being processed again (RFC 7252
  §4.5). Answers are forgotten after `EXCHANGE_LIFETIME` (247 s), or the
  oldest first once there are 65,536; a queue in arrival order keeps that
  cheap.
- **Block-wise (RFC 7959).**
  - A Block1 upload is put back together by peer and path. Each block but the
    last gets 2.31 Continue, and a block out of order gets 4.08.
  - A response larger than a block, or one to a request with Block2, goes out
    a block at a time: 1024 bytes unless the client asks for a size, and
    smaller blocks part-way through (late negotiation) are fine.
  - A GET's later blocks come from the response its first block was cut
    from, kept by peer and path until the last block goes. The load test
    found that a POST part-way through a transfer otherwise gave a client
    pieces of two packs, which don't decode.
- **Multicast.** `--mcast GROUP:PORT --mcast-if IFACE` opens a socket2 socket
  on `0.0.0.0:PORT` that joins the group on the interface.
- **OSCORE (RFC 8613).** coap-rs has none, so [`src/oscore.rs`](src/oscore.rs)
  does the server's side on RustCrypto's AES-CCM and HKDF:
  - key derivation, the nonce, the AAD and a replay window of 32;
  - the plain request handed to the server;
  - the response protected with the request's nonce, under an outer 2.04.

  A request it can't decrypt gets 4.00. Observe notifications aren't
  protected, since the load test doesn't observe over OSCORE.

## The client's side: `load`

`coap-device load --uri URI` is the contract's load test, in
[`src/load.rs`](src/load.rs). It runs the mix (confirmable), `/non`,
`/observe` and `/block`, with the same output and checks as the other apps'
load tests. `/dedup`, `/multicast` and `/oscore` are in
[`src/load_phases.rs`](src/load_phases.rs), over UDP:

- `/dedup` and `/multicast` build their datagrams with coap-lite and send
  them from a plain socket, since coap-rs's client gives every message a new
  Message ID and sends one copy. `/multicast` sends with
  `set_multicast_if_v4`, using `--mcast-if`'s IPv4 address from
  `getifaddrs`, and TTL 1.
- `/oscore` is the client half of [`src/oscore.rs`](src/oscore.rs), next to
  the server's, on the same key derivation, nonce and AAD.
  - `ClientOscore::protect` seals the inner code, class E options and
    payload under an outer POST with the OSCORE option.
  - `unprotect` opens the response with the request's nonce, or with the
    server's Sender ID and the response's Partial IV when it has one
    (RFC 8613 §8.4).
  - Sequence numbers start from the clock, as the other apps' do.
  - The wrong-key client has a Sender ID of its own.
- Every request has a token of its own: a random prefix per client, then a
  count. coap-rs leaves the token empty unless observing. Californium finds
  a response's OSCORE context by token, so two clients' empty tokens got
  each other's responses, which didn't decrypt.

- Each client is a tokio task with its own coap-rs client, so its own socket
  and DTLS session. They all start when every one has done an untimed GET.
- coap-rs has UDP and DTLS only, so TCP and TLS are SKIP.
- `/non` builds its requests with `confirmable(false)`.
- `/observe` registers with coap-rs's `observe_with` and counts each
  notification; each must decode as a pack. Every observer must see at least
  two notifications: the registration's response and one change.
- **Block1 is the client's own, not coap-rs's**, in 512-byte blocks
  ([`src/client.rs`](src/client.rs)):
  - coap-rs fails a transfer whose server asks for smaller blocks
    ("negotiating block size is currently unsupported"), and Californium and
    libcoap both ask for 512.
  - coap-rs wants Block1 in the final response, and libcoap 4.3.5b leaves it
    out (as [`../python/README.md`](../python/README.md) notes too).

  Block2 downloads are still coap-rs's.

## On another machine

`../run.sh` copies the binary built here to a remote host of the same OS and
architecture. Building on the host would need cddlc's source, which
`build.rs` uses by path.
