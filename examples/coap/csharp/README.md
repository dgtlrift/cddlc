# CoAP reference application: C#

A CoAP device service and client in C# on .NET 8. It is built on
[Com.AugustCellars.CoAP](https://www.nuget.org/packages/Com.AugustCellars.CoAP)
1.10 (the CoAP.NET line, with DTLS from BouncyCastle), and uses the types and
CBOR codec that cddlc generates from
[`../schema/coap-device.cddl`](../schema/coap-device.cddl). The codec is built
on `System.Formats.Cbor`. The app follows the [shared contract](../README.md):
any other language's client works with its server, and its client with
theirs, over UDP and DTLS.

## Build and run

You need the .NET 8 SDK and cddlc. On Debian or Ubuntu:
`apt install dotnet-sdk-8.0`. NuGet fetches the CoAP library on the first
build.

```bash
cd examples/coap/csharp
./build.sh                                     # cddlc on PATH
CDDLC=../../../target/debug/cddlc ./build.sh   # or a given cddlc

./coap-device transports   # udp yes, tcp no ..., dtls yes, tls no ...

../pki/make-pki.sh /tmp/pki ca
../pki/make-pki.sh /tmp/pki node localhost 127.0.0.1
./coap-device loopback --pki /tmp/pki

./coap-device server --pki /tmp/pki      # coap :5683, coaps :5684
./coap-device client --uri coaps://localhost:5684 --pki /tmp/pki get-config
./coap-device scenario --uri coap://other-host:5683
```

[`build.sh`](build.sh) runs cddlc, then `dotnet build`
([`coap-device.csproj`](coap-device.csproj)):

| | |
|---|---|
| `build/generated/` | what cddlc generates: a project, `coap-device-cbor`, that the app references |
| `build/app/` | the app, `coap-device.dll`, which [`coap-device`](coap-device) runs with `dotnet` |

The fixtures are read from `../schema/fixtures` (`COAP_FIXTURES=DIR` for
another place). `./build.sh app` builds without running cddlc, from
`build/generated` as it is. `../run.sh` uses it on a remote host, which has
the generated code but no cddlc.

## How the generated code comes in

```bash
cddlc generate ../schema/coap-device.cddl --lang csharp --output build/generated
```

This writes a solution: `src/CoapDevice.cs` with its project, and a test
project. The types are in namespace `CoapDevice`. Each has
`Encode(CborWriter)`, `static Decode(CborReader)`, and
`static FromCbor(byte[])` for a whole payload. Nothing generated is checked
in; change the schema and rebuild.

[`Model.cs`](src/Model.cs) wraps the codec for CoAP payloads:
- `Model.Encode(value)` runs a value's `Encode` on a `CborWriter`.
- `Model.TryDecode(T.FromCbor, bytes, out value, out why)`: `FromCbor` uses
  every byte, or throws. Its `CborDecodeException` says where and what was
  expected, and `CborValidationException` names a constraint the value
  breaks.

[`Model.cs`](src/Model.cs) also shows building a pack:
- **Members** are properties named after the labels' rules in the schema:
  `BaseName` is `bn` (-2), `Name` is `n` (0), `Value` is `v` (2). An optional
  member is nullable.
- **Numbers.** A `number` is an `object` holding a `long` or a `double`.
- **The value choice.** `senml-record`'s optional value choice becomes one
  class per alternative (`SenmlRecordAlt1` has no value, `Alt2` a numeric
  one, `Alt3` a string, ...). `SenmlRecord` is the choice, as nested classes:
  `new SenmlRecord.Alt2(record)`.

## Handlers: CoAP to the codec

[`Server.cs`](src/Server.cs): each resource is a `Resource` subclass, and
`DeviceResource` holds what they share:

| Request | Handling |
|---|---|
| GET | `Get<T>`: `Acceptable()` checks Accept (4.06), then decodes the stored payload and encodes it again, with Content-Format 112 / 60 |
| PUT / POST | `Accept<T>`: checks Content-Format (4.15), then `TryDecode` |
| A decode error | the generated decoder throws for bytes that don't decode *and* for a value that breaks a constraint (`interval .le 3600`); the handler answers 4.00 with its message |
| `/.well-known/core` | the library makes it from the resources' attributes (`ct`, `title`, `obs`) |

The library runs handlers on its thread pool, so the device's state
(`Device`) is behind a lock.

**Observe:**
- **Registration:** `/3303/0` is `Observable`, and the library registers and
  drops observers itself.
- **Notifications:** `Changed()` after a POST sends each observer a
  notification, which the library builds by calling `DoGet`.
- **Sensor:** `DeviceServer.Tick()` is the simulated sensor (`--tick-ms N`,
  off by default). A real device reads its sensor there, or wherever a new
  value arrives.

**The client** ([`Client.cs`](src/Client.cs)) sends `Request`s on its own
endpoint and waits for each response. `Observe` gives its request a
`CoapObserveRelation`, as the library's own `CoapClient` does, then takes
each new notification from the request's `Respond` event.

## Transports

[`Pki.cs`](src/Pki.cs):

| Transport | Com.AugustCellars.CoAP |
|---|---|
| `udp` (`coap://`) | `CoAPEndPoint` |
| `dtls` (`coaps://`) | `DTLSEndPoint` (server), `DTLSClientEndPoint` (client) |
| `tcp`, `tls` | SKIP: no CoAP over TCP in 1.10; its TLS package (0.2) is for an older release |
| `sctp`, `dtls-sctp`, `dtls-group-sctp` | SKIP: no SCTP transport |

**Mutual authentication:**
- Both ends load a `TlsKeyPair` from the PEM files in `--pki`: the
  certificate chain, and the key as a COSE `OneKey` (`OneKey.FromPkcs8`).
  The key has to say ES256: the DTLS server signs only with a key whose
  algorithm is set.
- The DTLS server asks for the client's certificate.
- **Cipher suites.** The library offers only the ECDHE-ECDSA CCM_8 suites,
  which pion/dtls (Go) and webrtc-dtls (Rust) don't offer unless asked to.
  The app answers the `GetCipherSuites` event with
  TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 first, then the CCM_8 ones.
- The library checks no certificate itself. It raises a `TlsEvent`
  (`ClientCertificate`, `ServerCertificate`) and goes on only when the
  handler sets `Processed`. `Pki.Verifier` checks the chain to the run's CA
  and the dates, and for a server's certificate the URI's host in its
  subjectAltName. BouncyCastle gives an IP address there as `#` and hex
  (`#7f000001`).

## What the library needed

- **Endpoints by port.** The UDP channel finds an existing socket by address
  alone when it's given an `IPEndPoint`, so a second endpoint on
  `127.0.0.1`, on another port, counts as the first and doesn't start
  ("Cannot open the same address twice"). The server binds each endpoint by
  port, on every address. `--host` is the host its `LISTEN` URIs name.
- **Deregistering an observation over DTLS.** `CoapObserveRelation.ProactiveCancel`
  copies the request's options but not its URI's scheme, and the DTLS
  endpoint refuses the result ("Schema is incorrect for the end point"). The
  client sends the deregistration itself: a GET with Observe 1 and the same
  token (RFC 7641 §3.6).
- **Block-wise POSTs over DTLS.** No POST larger than a block got past its
  first block over DTLS, for two reasons:
  - The DTLS channel doesn't report the local address a datagram came to,
    so a request's `Destination` is null. The block-wise layer's Block1
    check (`Request.IsMulticast`) throws on it, the executor drops the
    exception, and the request is never answered.
  - Its 2.31 Continue is made by `Response.CreateResponse`, which doesn't
    copy the request's session, and the DTLS channel silently drops a
    response that isn't on the session its request came in on.

  `DeviceServer.KeepSessions` hooks the endpoint's `ReceivingRequest` and
  `SendingResponse` events: it fills in the destination, keeps each peer's
  session, and puts it into any response that has none. Over UDP neither
  matters.
- **Threads.** The library's threads keep a process running, so the app
  ends with `Environment.Exit`.

## The server's side of the load test

`capabilities` lists what the server supports:

| Phase | C# server |
|---|---|
| `/stats` | yes: counts the POSTs and PUTs it processed |
| con, non, observe | yes |
| block | yes: 512-byte blocks |
| dedup | yes: the library's deduplicator answers a duplicate from its exchange |
| multicast | not yet |
| oscore | not yet |

The C# app has no load-test client yet.

`COAP_LOG_LEVEL=debug ./coap-device server …` shows the library's debug log.
