# CoAP reference applications

A CoAP device service and client for each language, built on the types and
CBOR codec cddlc generates. Each app is a blueprint a developer can copy: how
generated code fits a real CoAP service. Together they show the data
interchange between implementations: the same CBOR, byte for byte, across
languages, transports and machines.

| Language | App | CoAP library | Transports |
|---|---|---|---|
| Java | [`java/`](java/) | [Eclipse Californium](https://eclipse.dev/californium/) 3.14 (`org.eclipse.californium:californium-core`, `scandium`, `element-connector-tcp-netty`) | udp, tcp, dtls, tls |
| Python | [`python/`](python/) | [aiocoap](https://aiocoap.readthedocs.io/) 0.4.17 (`pip install aiocoap`) | udp, tcp, tls |
| Go | [`go/`](go/) | [go-coap](https://github.com/plgd-dev/go-coap) 3.9 and [pion/dtls](https://github.com/pion/dtls) 3.1 (`github.com/plgd-dev/go-coap/v3`) | udp, tcp, dtls, tls |
| C | [`c/`](c/) | [libcoap](https://libcoap.net/) 4.3.5b with OpenSSL (built by `build.sh`; apt `libcoap3-dev`) | udp, tcp, dtls, tls |
| C++ | [`cpp/`](cpp/) | [libcoap](https://libcoap.net/) 4.3.5b with OpenSSL, through a small RAII layer (as for C) | udp, tcp, dtls, tls |
| C# | [`csharp/`](csharp/) | [Com.AugustCellars.CoAP](https://www.nuget.org/packages/Com.AugustCellars.CoAP) 1.10 on .NET 8, DTLS from BouncyCastle | udp, dtls |
| Rust | [`rust/`](rust/) | [coap-rs](https://github.com/Covertness/coap-rs) 0.29 client, a coap-lite server, webrtc-dtls 0.8 | udp, dtls |

The other languages follow (dgtlrift/cddlc#196 to #207); #195 records each
one's library choice.

Every pair of these apps passes the scenario over every transport both
support, on one machine and across two:

| Server ↓ / client → | Java | Python | Go | C | C++ | C# | Rust |
|---|---|---|---|---|---|---|---|
| **Java** | udp, tcp, dtls, tls | udp, tcp, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, dtls | udp, dtls |
| **Python** | udp, tcp, tls | udp, tcp, tls | udp, tcp, tls | udp, tcp, tls | udp, tcp, tls | udp | udp |
| **Go** | udp, tcp, dtls, tls | udp, tcp, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, dtls | udp, dtls |
| **C** | udp, tcp, dtls, tls | udp, tcp, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, dtls | udp, dtls |
| **C++** | udp, tcp, dtls, tls | udp, tcp, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, tcp, dtls, tls | udp, dtls | udp, dtls |
| **C#** | udp, dtls | udp | udp, dtls | udp, dtls | udp, dtls | udp, dtls | udp, dtls |
| **Rust** | udp, dtls | udp | udp, dtls | udp, dtls | udp, dtls | udp, dtls | udp, dtls |

The C++ and C# apps' pairs have run on one machine so far, not yet across two.

## Running them

```bash
examples/coap/run.sh                 # every scenario, every transport, every app
examples/coap/run.sh -s loopback     # one scenario
examples/coap/run.sh -t udp,dtls     # some transports
CDDLC_TEST_HOSTS="me@pi4 me@mac" examples/coap/run.sh -s remote
```

It builds each app (running cddlc on the schema), makes the run's
certificates, and prints a table, one row per server, client and transport:

```
SCENARIO  SERVER                 CLIENT                 TRANSPORT
loopback  java                   java                   udp        PASS  7 steps
local     java                   java                   tls        PASS  7 steps
remote    java@pi4               java                   dtls       PASS  7 steps
remote    java                   java@pi4               sctp       SKIP  server: Californium has no SCTP connector
```

The logs, certificates and `summary.txt` go to `target/coap-run/<time>-<pid>/`
(`-o DIR` for another). It exits 1 if anything failed; a SKIP, a transport an
app or host can't do, isn't a failure.

### Scenarios

1. **loopback**: each app's own server and client, in one process
   (`<app> loopback`).
2. **local**: each app's server in one process, and each app's client
   (its own and every other language's) in another, on this machine. Over
   each secure transport, the client also tries a certificate from another
   CA, and the server has to turn it away.
3. **remote**, when `CDDLC_TEST_HOSTS` is set (`user@host`, separated by
   spaces or commas, as for `scripts/test-all.sh`): each app's server runs on
   each host, with this machine's clients; then each app's server runs here,
   with each host's clients. The apps are copied to the host (Java: the jar,
   so the host needs only `java`), into
   `${CDDLC_TEST_REMOTE_DIR:-~/cddlc-dist-build}/coap/<run>`, which is
   removed at the end.
4. **load**, only when asked for (`-s load`): each app that has a load test
   runs it against each app's server, over each transport, here. With
   `CDDLC_TEST_HOSTS`, it also runs against each host's servers, and from each
   host against the servers here. See "Load test" below.

```bash
examples/coap/run.sh -s load                                  # 10 s, 8 clients, per server and transport
examples/coap/run.sh -s load --load-seconds 30 --load-clients 64
examples/coap/run.sh -s load --load-rate 2000 -t udp,dtls java   # a fixed 2000 requests/s
```

Each run's LOAD lines also go to `load.tsv`, beside `summary.txt`.

5. **s3**, only when asked for (`-s s3`): the CoAP → S3 → consumer → CoAP
   pipeline ([`s3/README.md`](s3/README.md)), here, with versitygw as the
   store. It needs the Java app and `versitygw` (on `PATH`, or `VERSITYGW=`);
   without either, it's a SKIP. One row per response path, with throughput,
   latency, and each direction's share. CI runs it in the Java job.

```bash
examples/coap/run.sh -s s3 java                       # 5 s per response path
examples/coap/run.sh -s s3 --load-seconds 30 --load-clients 32 java
```

A host needs:

- ssh without a prompt: `ssh -o BatchMode=yes user@host true` must succeed
  (see "Running the tests on other machines" in the top-level README);
- each app's runtime (Java 17 or later);
- the two machines able to reach each other over UDP and TCP: the servers
  listen on ports the system picks, so a firewall between them has to let
  those through.

### Transports

| Transport | URI scheme | Security | Standard |
|---|---|---|---|
| `udp` | `coap://` | clear text | RFC 7252 |
| `tcp` | `coap+tcp://` | clear text | RFC 8323 |
| `sctp` | `coap+sctp://` | clear text | none: this contract's scheme |
| `dtls` | `coaps://` | mutual DTLS, X.509 | RFC 7252 §9, DTLS 1.2 (RFC 6347) |
| `tls` | `coaps+tcp://` | mutual TLS, X.509 | RFC 8323 §9 |
| `dtls-sctp` | `coaps+sctp://` | mutual DTLS over unicast SCTP, X.509 | DTLS over SCTP (RFC 6083); the scheme is this contract's |
| `dtls-group-sctp` | `coaps+sctp-group://` | mutual DTLS, then a group key, over SCTP multicast | experimental, see below |

An app that can't do a transport says so (`<app> transports`) and the run
reports SKIP with the reason. No CoAP library chosen so far has SCTP; Linux
also needs the `sctp` kernel module (`modprobe sctp`) for it.

**`dtls-group-sctp` is experimental**, and no CoAP stack has it yet. It's
mDTLS with a group key on SCTP, which stacks two technologies:

1. **SCTP multicast.** SCTP is a unicast protocol; sending to a group needs an
   experimental extension, such as the one in
   [IEEE 5491182](https://ieeexplore.ieee.org/document/5491182).
2. **Group DTLS.** Each member authenticates with mutual DTLS (X.509, the same
   CA as the other secure transports). Members are defined in groups, and a
   group shares one bulk encryption key, which protects the group's traffic.
   With `dtls-sctp`, each record goes to one peer; here one record reaches
   every member.

The scheme `coaps+sctp-group://` is this contract's. How the group key is
distributed and rotated, and the scenario steps for group traffic (a
notification to every member, a member that has left not reading it), are
defined with the first app that implements it (dgtlrift/cddlc#368).

### Certificates

The secure transports authenticate both ends: the server asks for the
client's certificate, and the client checks the server's against the host in
the URI. Every certificate comes from one CA, made per run by
[`pki/make-pki.sh`](pki/make-pki.sh):

```bash
pki/make-pki.sh DIR ca                          # DIR/ca.key, DIR/ca.crt
pki/make-pki.sh DIR node NAME [SAN...]          # DIR/NAME.key, NAME.crt, NAME.pem (key + cert + CA)
```

Keys are EC P-256, in PEM (PKCS #8), and each node's certificate is good for
both server and client authentication, for 7 days. For the remote scenario,
`run.sh` coordinates them at start-up:

1. This machine makes the CA and keeps its key; it never leaves this machine.
2. ssh tells each end how the other reaches it (`$SSH_CONNECTION`).
3. This machine issues the host a certificate for its name and that address,
   and itself one for the address the host sees it at.
4. The host gets only its own key, its certificate, and the CA's certificate,
   alongside the apps; all of it is removed at the end of the run.

### What the apps found

Running different stacks against each other shows where they differ:

- **Californium doesn't send a CSM.** RFC 8323 §5.3 says each end of a CoAP
  over TCP or TLS connection sends a Capabilities and Settings Message first,
  and treats a connection without one as an error. aiocoap does, so it
  aborted every connection from or to Californium 3.14 ("No CSM received").
  The Java app sends an empty CSM itself, from a Netty handler on Californium's
  connectors (`java/.../Csm.java`); Californium already ignores the CSM it
  receives.
- **Californium's deduplicator grows without bound.** By default it keeps
  every exchange for EXCHANGE_LIFETIME (247 s), whatever the rate. Under
  load the Java server's heap filled, it slowed in garbage collection, and
  the clients tested last against it timed out, on CI only. It now keeps the
  last 64 exchanges per peer (`PEERS_MARK_AND_SWEEP`).
- **aiocoap's DTLS has no certificates.** It uses tinydtls with pre-shared
  keys only, so the Python app can't do mutual DTLS with X.509, and reports
  `dtls` as SKIP.
- **Observations outlive their clients.** A client that ends without
  cancelling its observation can stay registered for a while: over UDP until
  a notification is rejected, over TCP until the server notices the closed
  connection. aiocoap's client doesn't send a deregistration over TCP.
  - With a timer-driven sensor, a server kept changing the readings for an
    observer that had gone, and the next client's POST-then-GET saw a sensor
    reading. So nothing changes the readings on a timer unless `--tick-ms`
    asks for it, and the `observe` step makes its own notifications with
    POSTs.
  - A server shouldn't wait on a notification to a client that may have gone.
    The Go app sends each one on its own goroutine.
- **The C codec wrote floats at their shortest width.** NanoCBOR's float
  writers shorten a value that fits, so `30.5` went out as a half float
  (`f9 4fa0`) where the other languages write the double the schema's `float`
  gives (`fb 403e…`). That broke the byte-for-byte checks, and for a
  `float64` member it isn't even what the schema allows. cddlc's C backend
  now writes each float at its width, as its C++ backend already did; dCBOR
  keeps the shortest form.
- **libcoap's certificate callback, built with `NDEBUG`.** libcoap 4.3.5b
  fills in the certificate it gives the name-check callback inside an
  `assert()`. In a Release build that's compiled out, and every DTLS and TLS
  handshake failed. The C app builds libcoap without `-DNDEBUG`.
- **Two DTLS stacks check names only as DNS names.** webrtc-dtls (Rust)
  checks a server's certificate only against a DNS name, so `coaps://127.0.0.1`
  failed there before any certificate was looked at. libcoap 4.3.5b doesn't
  check the name at all; its develop branch does (obgm/libcoap#2073). The
  Rust and C apps check the subjectAltName themselves, as the Java, Python and
  Go stacks do.
- **A failed handshake can stop a listener.** webrtc-dtls's `accept()`
  returns the error of a client whose handshake failed, such as the
  other-CA check's client. A loop that stopped on it stopped serving everyone.
- **libcoap rejects a smaller block size part-way through a transfer.**
  Californium's messages are 1,024 bytes, so it can't take a 1,024-byte
  block with its header, and asks for 512-byte blocks for the rest. RFC 7959
  §2.4 allows that, but libcoap 4.3.5b answers 4.00 "Changing blocksize during
  request invalid". The C app offers 512-byte blocks from the start
  (`coap_context_set_max_block_size`).
- **A duplicate is answered once or twice.** When a duplicate CON arrives
  while the first copy is still being processed, Californium answers only the
  first. Answering both is also allowed (RFC 7252 §4.5). Either way the POST
  is processed once, which is what the `dedup` phase checks.
- **libcoap's TCP and TLS hold back small writes.** Under observe load, the C
  server over TCP and TLS showed a p99 of about 44 ms, against 5 to 10 ms for
  the others. That's the pattern of Nagle's algorithm meeting delayed ACKs.
- **OSCORE Sender IDs.** The load test first gave the server one Sender ID
  (`00`) toward every client. go-coap refused to load contexts that share a
  Sender Key ("duplicate sender key and common IV"). It was right: RFC 8613
  §3.3 wants every Sender ID distinct among contexts with one master secret.
  Californium and aiocoap had accepted it. The server's Sender ID is now
  distinct per client.
- **OSCORE models differ.** libcoap's server has a single sender context
  for all its recipients (`coap_new_oscore_recipient` adds recipient IDs
  only), with one sequence counter. Californium, aiocoap and go-coap pair a
  sender with each recipient. Both are sound, but libcoap's can't meet the
  per-client Sender IDs that the others need, so the C server doesn't take
  part in the `oscore` phase.
- **A request that doesn't decrypt.** Californium and aiocoap answer 4.00 or
  4.01; go-coap doesn't answer at all. Both are allowed (RFC 8613 §8.2).
- **Load clients reuse what servers remember.** Once every app had a load
  client, they ran one after another against the same server, and a server
  remembers more than one client's run:
  - **OSCORE sequence numbers.** Each client starts from the clock (see
    `oscore` below). Two clients that started at 0 got "4.01 Replay
    detected".
  - **Tokens.** Californium finds a response's OSCORE context by token.
    coap-rs sent no token, and libcoap 4.3.5b counts from 1 in every
    session, so concurrent clients' tokens matched, and their responses
    went to each other. The Rust and C clients now make their own.
  - **Ports and Message IDs.** A server keeps each exchange by address and
    Message ID for EXCHANGE_LIFETIME (247 s). A `dedup` socket that the OS
    gave a port an earlier client had just used got that client's cached
    answers, 2.05s for its POSTs, and none were processed. The `dedup`
    socket now binds a random port from 20000 to 32767, outside the
    ephemeral ports.
- **libcoap 4.3.5b processes duplicates.** A CON request sent twice runs the
  handler twice in 4.3.5b (`2.01`, then `2.04`, for one PUT), against RFC 7252
  §4.5's "process ... only once". It's fixed on develop (obgm/libcoap#1993,
  where in 4.3.5b only a response cache helped).
- **Com.AugustCellars.CoAP checks no certificate.** Its DTLS raises a
  `TlsEvent` for the peer's certificate and goes on only if the app accepts
  it, so the C# app checks the chain and the subjectAltName itself. Its
  server also signs only with a key whose COSE algorithm is set (ES256).
- **Com.AugustCellars.CoAP 1.10, two endpoint bugs.** The UDP channel takes
  a second endpoint on the same address, on another port, for the first
  ("Cannot open the same address twice"), so the C# server binds by port.
  And `ProactiveCancel` sends an observation's deregistration without the
  URI's scheme, which the DTLS endpoint refuses; the C# client sends its own.
- **Com.AugustCellars.CoAP, block-wise over DTLS.** The load test's `block`
  phase found that a DTLS server answered no POST larger than a block. Its
  DTLS channel gives a request no destination, which the block-wise layer's
  Block1 path throws on, and its 2.31 Continue carries no session, which
  the DTLS channel drops. The C# server sets both from the endpoint's events.
- **Map member order.** The generated encoders write members in schema order,
  in every language, so the fixtures are in that order, and a value comes back
  byte for byte from any server.

## The contract

Every app follows it, so any client works with any server.

### Schema

[`schema/coap-device.cddl`](schema/coap-device.cddl):

- **Readings:** a SenML pack (RFC 8428), CBOR representation with integer
  labels (§6): `bn` -2, `bt` -3, `bu` -4, `n` 0, `u` 1, `t` 6, and one of
  `v` 2, `vs` 3, `vb` 4, `vd` 8.
- **Configuration:** `{ name: tstr, interval: uint .le 3600, ? threshold: float, mode: "eco" / "normal" / "boost" }`.

**Fixtures** in [`schema/fixtures/`](schema/fixtures/), as CBOR and diagnostic
notation: `readings`, `config-default`, `config-update`, and
`config-invalid` (`interval: 7200`, which breaks `.le 3600`). Floats are
float64, and map members are in schema order, the order the generated
encoders write them; so a value that decodes and encodes again comes back
byte for byte.

### Resources

| Method | URI | Content-Format | |
|---|---|---|---|
| GET | `/.well-known/core` | 40 | the resources (RFC 6690) |
| GET | `/3303/0` | 112 (`application/senml+cbor`) | the current readings (IPSO Temperature, object 3303, instance 0) |
| GET + Observe | `/3303/0` | 112 | a notification for each new reading (RFC 7641) |
| POST | `/3303/0` | 112 | replaces the readings: 2.04 |
| GET | `/config` | 60 (`application/cbor`) | the configuration |
| PUT | `/config` | 60 | replaces it: 2.04 |

- A payload that doesn't decode, or breaks a constraint: **4.00**, with the
  decoder's message as text. The stored value doesn't change.
- A missing or wrong Content-Format: **4.15**. An Accept the resource can't
  produce: **4.06**.
- The server starts with the `config-default` configuration.
- Only clients change the readings. `server --tick-ms N` turns on a simulated
  sensor, which adds a reading every N ms while `/3303/0` is observed; it's
  off by default, for the reason under "What the apps found".

### Command line

```
<app> server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
<app> client     --uri URI [--pki DIR] [--node NAME] get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
<app> scenario   --uri URI [--pki DIR] [--node NAME]
<app> loopback   [--transports LIST] [--pki DIR] [--node NAME]
<app> load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R] [--max-errors PCT]
<app> transports
<app> capabilities
```

- Options go before or after the command.
- `--port P`: the `coap` schemes on P, the `coaps` ones on P+1 (5683 and 5684
  by default); `0` lets the system pick.
- `--pki DIR --node NAME`: `DIR/NAME.pem` and `DIR/ca.crt`. Without it, the
  secure transports are SKIP.
- `server` prints `LISTEN <uri>` for each transport it serves, `SKIP <transport>: <why>`
  for each it can't, then `READY`. It stops when its stdin closes.
- `transports` prints `udp yes` or `sctp no <why>`, one line each.

### Scenario

What `scenario` and `loopback` run against a server, one line per step,
`PASS <transport> <step>` or `FAIL <transport> <step>: <what was expected and what came back>`:

1. `discover`: `/.well-known/core` lists `/3303/0` and `/config`.
2. `put-config default`: PUT `config-default`, then GET: the same bytes.
3. `put-config update`: the same with `config-update`.
4. `put-config constraint`: PUT `config-invalid`: 4.00; GET still returns
   `config-update`.
5. `put-config content-format`: PUT with Content-Format 0 (text/plain): 4.15;
   unchanged.
6. `post-readings`: POST `readings`, then GET: the same bytes.
7. `observe`: observe `/3303/0`, and after each notification but the last,
   POST `readings`: three notifications (the registration's, then one per
   POST), each a pack that decodes, the last `readings`' bytes.

The scenario sets the configuration itself (step 2), so a server can serve
any number of clients one after another.

### Load test

`load` puts a server under load with CBOR traffic and measures it, in phases.

- **Clients.** It starts `--clients` clients (default 8). Each has its own
  endpoint, so its own DTLS or TLS session. Each client connects and sends one
  untimed GET before the clock starts.
- **Phases.** Each phase runs for `--seconds` (default 10). A client sends its
  next request when the last one is answered, or, with `--rate R`, at a fixed
  pace that adds up to R requests per second across all clients.
- **Checks.** Every response is checked with the generated codec. A wrong code,
  or a payload that doesn't decode, is an error; no answer within
  `--timeout-ms` is a timeout. Latency counts only the requests that passed.
- **Setup.** What runs before a phase's clock starts gets up to 3 tries, each
  on a new session, and each failed try is logged as a `SETUP` line on stderr.
  This covers a client's connection, first GET and Observe registration (Go),
  and the one untimed POST of `readings-large` before `/block`, so a GET before
  any client's POST gets it (C, Python). A DTLS handshake on a busy machine
  sometimes stalls past `--timeout-ms` (#526). Setup that fails every try fails
  the phase. Where an app doesn't retry yet, its first try's outcome stands.

| Phase (`<transport>/…`) | Feature | What it does | Passes when |
|---|---|---|---|
| `<transport>` | `con` | the mix: GET and PUT `/config`, POST and GET `/3303/0`; confirmable over UDP and DTLS | errors ≤ `--max-errors` |
| `/non` | `non` | the mix, non-confirmable (UDP, DTLS; TCP has no message types) | the same |
| `/observe` | `observe` | the mix, with every client also observing `/3303/0`; the POSTs make the notifications | the same, every notification decodes, and every observer got one |
| `/block` | `block` | POST and GET of `readings-large` (3,784 bytes, more than a message holds): Block1 up, Block2 down (RFC 7959) | the same, and each GET returns the pack byte for byte |
| `/dedup` | `dedup` | confirmable POSTs, each datagram sent twice with one Message ID (UDP) | `/stats` counts each POST once, and each is answered |
| `/multicast` | `multicast` | non-confirmable GET `/config` to a group, 50 a second, then the 5 s leisure (UDP) | each is answered, by a response that decodes |
| `/oscore` | `oscore` | a client with a wrong key, then the mix, OSCORE-protected (RFC 8613), client `i` with Sender ID `i` (UDP) | the wrong key gets a 4.xx, and the mix passes |

Each phase prints one line, with `result=PASS` or `result=FAIL`, or a `SKIP`
line saying why it doesn't apply (`tcp/non`: TCP has no message types):

```
LOAD udp clients=8 seconds=10.0 requests=75880 ok=75880 errors=0 timeouts=0 rps=7587.9 p50_ms=0.83 p90_ms=1.54 p99_ms=3.76 max_ms=31.75 result=PASS
LOAD udp/observe clients=8 seconds=10.0 … notifications=23043 nps=7681.0 result=PASS
LOAD udp/dedup duplicates=200 processed=200 answered=200 answered_twice=0 identical=0 errors=0 seconds=20.1 result=PASS
```

`load` exits 0 when every phase passes. The numbers describe the client as
much as the server: both run on the same machines, so compare servers with
the same load test, client count and hardware.

**Capabilities.** A phase runs only when both the app driving the load and
the server under test support it. Each app says what it supports:

```
$ <app> capabilities
server con yes
server dedup no libcoap 4.3.5b runs the handler again for a duplicate CON request (RFC 7252 §4.5); fixed on develop (obgm/libcoap#1993)
client oscore no no load test yet
```

`run.sh -s load` asks both apps, passes the features they share to `load
--features`, and reports each feature either one lacks as a SKIP row, saying
which side lacks it and why.

- **`dedup` needs `/stats`.** The server has to report what it processed. GET
  `/stats` returns a `device-stats` map (`{posts, puts}`): the POSTs to
  `/3303/0` and PUTs to `/config` it processed, not the datagrams it received.
- **`multicast` is opt-in.** It needs an interface: `--mcast-if IFACE`, or
  `CDDLC_COAP_MCAST_IF`. Without one, the phase is SKIP. Multicast reaches
  every host on the link, so the load test:
  - sends to an administratively scoped group (239.255.56.83), not
    All-CoAP-Nodes, so devices on the network don't answer;
  - uses a port picked for the run;
  - holds to 50 requests a second.

  A server that can serves the group with `--mcast GROUP:PORT --mcast-if
  IFACE`, and answers from its unicast address. For now the multicast phase
  runs only between apps on this machine.
- **`oscore` uses contexts made per run.** `pki/make-pki.sh DIR oscore`
  writes `DIR/oscore.conf`: a master secret and salt, `clients=64` and
  `server_id_base=80`.
  - Client `i` (1 to 64) has Sender ID `i`; the server's Sender ID toward it
    is `server_id_base + i` (`0x81` for client 1).
  - Every Sender ID is distinct, as RFC 8613 §3.3 requires among contexts that
    share a master secret and salt. Otherwise contexts would share a Sender
    Key, and a server's own sequence numbers could reuse a nonce.
  - A server with `--pki DIR` takes OSCORE-protected requests from those
    clients as well as plain ones.
  - Each client starts its sequence numbers from the clock, so a second load
    test against the same server isn't taken for a replay.
  - A request the server can't decrypt must be refused: a 4.xx, or no answer.
    RFC 8613 §8.2 says the server "MUST stop processing" it and only "MAY"
    answer 4.00.

| | Java (Californium) | Python (aiocoap) | Go (go-coap) | C (libcoap) | C++ (libcoap) | C# (Com.AugustCellars.CoAP) | Rust |
|---|---|---|---|---|---|---|---|
| **Load test (client)** | all seven | all seven | all seven | all seven | all seven | none yet | all seven |
| **Server** | all seven | all seven | all seven | con, non, observe, block, multicast | con, non, observe, block, multicast | con, non, observe, dedup, block | all seven |

The gaps, as each app's `capabilities` says:
- **`dedup` and `oscore` on a libcoap server** (C, C++) come from libcoap:
  - `dedup`: libcoap 4.3.5b runs the handler again for a duplicate CON
    request, which develop has fixed (obgm/libcoap#1993).
  - `oscore`: libcoap's server has one Sender ID for all its recipients,
    where the contract gives each client its own.
- **The C# app** (dgtlrift/cddlc#199) has no load-test client yet, and its
  server doesn't yet join a multicast group or hold OSCORE contexts.
