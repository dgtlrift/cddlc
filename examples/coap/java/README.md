# CoAP reference application: Java

A CoAP device service and client on [Eclipse Californium](https://eclipse.dev/californium/)
3.14, with the types and CBOR codec cddlc generates from
[`../schema/coap-device.cddl`](../schema/coap-device.cddl). It follows the
[shared contract](../README.md): any other language's client works with its
server, and its client with theirs.

## Build and run

Java 17 or later, Maven, and cddlc:

```bash
cd examples/coap/java
mvn package                                  # cddlc on PATH
mvn package -Dcddlc=../../../target/debug/cddlc

java -jar target/coap-device.jar transports  # udp yes, tcp yes, sctp no ..., dtls yes, tls yes, dtls-sctp no ..., dtls-group-sctp no ...

../pki/make-pki.sh /tmp/pki ca
../pki/make-pki.sh /tmp/pki node localhost 127.0.0.1
java -jar target/coap-device.jar loopback --pki /tmp/pki

java -jar target/coap-device.jar server --pki /tmp/pki          # coap :5683, coap+tcp :5683, coaps :5684, coaps+tcp :5684
java -jar target/coap-device.jar client --uri coaps+tcp://localhost:5684 --pki /tmp/pki get-config
java -jar target/coap-device.jar scenario --uri coap://other-host:5683
```

`target/coap-device.jar` holds everything, the fixtures included, so it runs
on any machine with Java.

## How the generated code comes in

[`pom.xml`](pom.xml) runs cddlc in `generate-sources`, and adds what it writes
as a source root:

```bash
cddlc generate ../schema/coap-device.cddl --lang java --namespace example.coap.model \
    --output target/generated-sources/cddlc
```

That's package `example.coap.model`: `SenmlPack`, `SenmlRecord`,
`DeviceConfig`, `DeviceConfigMode`, and `Cddl` (the codec). Nothing generated
is checked in; change the schema and rebuild. The CBOR codec needs no
library.

Two things about the generated types (see [`Senml.java`](src/main/java/example/coap/Senml.java)):

- **Integer labels** are named after their rules in the schema
  (`base-name = -2`): `baseName` is `bn` (-2), `name` is `n` (0), `value` is
  `v` (2).
- **`senml-record`'s optional value choice** becomes one record type per
  alternative: `SenmlRecord.Alt1` (no value) to `Alt5` (`vd`).
  `Senml.temperature(name, celsius, time)` shows building one.

## Handlers: CoAP to the codec

[`DeviceServer.java`](src/main/java/example/coap/DeviceServer.java):

| Request | Handling |
|---|---|
| GET | `acceptable()` checks Accept (4.06), then `config.encode()` / `pack.encode()` with Content-Format 60 / 112 |
| PUT / POST | `supported()` checks Content-Format (4.15), then `DeviceConfig.decode(payload)` / `SenmlPack.decode(payload)` |
| A decode error | `decode()` throws `IllegalArgumentException` (a `Cddl.DecodeError` saying where and why) for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); `badRequest()` answers 4.00 with its message |

The server stores the decoded value, not the bytes, and encodes it again for
each GET: what a client reads back went through the generated codec both
ways.

**Observe:** `/3303/0` is observable (`setObservable(true)`), and each change
calls `changed()`, which Californium turns into a notification for every
observer. `Readings.tick()` is the simulated sensor (`--tick-ms N`, off by default): a real device reads its
sensor there, or wherever a new value arrives, stores it with `replace()` and
calls `changed()`.

## Transports

[`Transport.java`](src/main/java/example/coap/Transport.java) makes a
Californium endpoint for each:

| Transport | Server | Client |
|---|---|---|
| `udp` (`coap://`) | `UDPConnector` | `UDPConnector` on port 0 |
| `tcp` (`coap+tcp://`) | `TcpServerConnector`, sending a CSM | `TcpClientConnector`, sending a CSM |
| `dtls` (`coaps://`) | Scandium `DTLSConnector`, `DTLS_CLIENT_AUTHENTICATION_MODE = NEEDED` | `DTLSConnector`, `CLIENT_ONLY` |
| `tls` (`coaps+tcp://`) | `TlsServerConnector`, `TLS_CLIENT_AUTHENTICATION_MODE = NEEDED`, sending a CSM | `TlsClientConnector`, sending a CSM |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | Californium has no SCTP connector: SKIP | |

**CSM:** RFC 8323 §5.3 has each end of a TCP or TLS connection send a
Capabilities and Settings Message first, and treat a connection without one
as an error. Californium 3.14 doesn't send one, so stacks that check, such as
aiocoap (Python), abort the connection. [`Csm.java`](src/main/java/example/coap/Csm.java)
subclasses the four connectors and adds a Netty handler that writes an empty
CSM (`00 e1`: every setting at its default) when the connection comes up.
Californium already ignores the CSM it receives.

Both ends present an X.509 certificate from `--pki DIR`
([`Pki.java`](src/main/java/example/coap/Pki.java) reads the PEM files with
Californium's `SslContextUtil`), and both check the other's against the CA.
The client also checks the server's certificate names the host in the URI.

## Load test

```bash
java -jar target/coap-device.jar load --uri coap://localhost:5683 --pki /tmp/pki --clients 32 --seconds 30
java -jar target/coap-device.jar load --uri coap://localhost:5683 --features con,block,dedup
java -jar target/coap-device.jar server --pki /tmp/pki --mcast 239.255.56.83:56830 --mcast-if eth0
```

[`LoadTest.java`](src/main/java/example/coap/LoadTest.java) runs every phase
of the contract's load test, against any server. The Java server supports
every phase too (`capabilities`).

- **Clients.** Each is a thread with its own `DeviceClient`, so its own
  Californium endpoint and DTLS or TLS session. Each keeps one `CoapClient`
  per path. Latency is recorded per client in nanoseconds, and the
  percentiles come from all of them, sorted.
- **non.** `Request.setConfirmable(false)`.
- **observe.** `DeviceClient.observeAll` keeps a `CoapObserveRelation` per
  client for the whole phase, then cancels it with `proactiveCancel()`.
- **block.** Californium splits the 3,784-byte pack into blocks and puts it
  back together itself. The server keeps whole bodies up to its
  `MAX_RESOURCE_BODY_SIZE`.
- **dedup.** The duplicates bypass Californium's client: a request is
  serialized with `UdpDataSerializer` and sent twice from a plain
  `DatagramSocket`, and the responses are read with `UdpDataParser`. Before
  and after, it reads `/stats` (`DeviceServer.Stats`, from atomic counters in
  the POST and PUT handlers). Californium's deduplicator keeps the second copy
  from reaching the handler.
  - The server's endpoints use `PEERS_MARK_AND_SWEEP`, which keeps the last
    64 exchanges per peer (`Configs.server()`). The default, `MARK_AND_SWEEP`,
    keeps every exchange for 247 s, requests and responses included. Under the
    fast load tests that reached 3 GB of live heap in three minutes, and on a
    4-CPU CI runner the server slowed in garbage collection until the later
    clients timed out.
- **multicast.**
  - The server adds a `UdpMulticastConnector` (`--mcast`, `--mcast-if`) as a
    receiver of its unicast `UDPConnector`, which sends the answers.
  - Californium 3.14's client has no handler for several responses to one
    request, so the load test sends from a `MulticastSocket` (TTL 1) and
    reads the responses with `UdpDataParser`.
- **oscore.** `cf-oscore`: [`Oscore.java`](src/main/java/example/coap/Oscore.java)
  reads `oscore.conf`.
  - The server's UDP endpoint uses `OSCoreCoapStackFactory`, with a
    `HashMapCtxDB` holding a context per client ID.
  - Each client has its own context, with sequence numbers starting from the
    clock, and sets the OSCORE option on every request.

On one 8-CPU machine, with the load test and the server on it together, 8
clients and no `--rate`, the Java server answered about 7,600 requests a
second over UDP, 6,600 over DTLS, 5,000 over TCP and 3,000 over TLS, with no
errors. 64 DTLS clients ran at about 6,400 requests a second.

## Talking to another language

```bash
java -jar target/coap-device.jar server --host 192.0.2.10 --pki DIR --node myhost
<other-app> scenario --uri coaps://192.0.2.10:5684 --pki DIR --node theirhost
```

`--host` is the address to listen on, and the certificate `myhost.pem` has to
name the address or name the client uses. Or let [`../run.sh`](../run.sh) run
every pair, certificates included.
