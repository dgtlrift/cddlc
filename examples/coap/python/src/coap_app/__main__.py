"""The contract's command line (examples/coap/README.md)."""

from __future__ import annotations

import asyncio
import logging
import os
import signal
import sys
from typing import Optional

import coap_device as model

from . import load, oscore_ctx, senml
from .client import DeviceClient, Reply
from .scenario import Scenario
from .server import CBOR, SENML_CBOR, DeviceServer
from .transports import TRANSPORTS, Pki, Transport, by_id, by_scheme

USAGE = """\
usage:
  coap-device server     [--host H] [--port P] [--transports LIST] [--pki DIR] [--node NAME] [--tick-ms N] [--detach]
                         [--mcast GROUP:PORT --mcast-if IFACE]
  coap-device client     --uri URI [--pki DIR] [--node NAME] COMMAND
      get-readings | post-readings | get-config | put-config [FIXTURE] | observe [--count N] | discover
  coap-device scenario   --uri URI [--pki DIR] [--node NAME]
  coap-device loopback   [--transports LIST] [--pki DIR] [--node NAME]
  coap-device load       --uri URI [--pki DIR] [--node NAME] [--clients N] [--seconds S] [--rate R] [--max-errors PCT]
                         [--features LIST] [--timeout-ms N]
  coap-device transports
  coap-device capabilities

LIST is a comma-separated list of udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp
(default: all). URI schemes: coap (UDP), coap+tcp, coap+sctp, coaps (DTLS),
coaps+tcp (TLS), coaps+sctp, coaps+sctp-group.
--pki DIR holds DIR/NAME.key, DIR/NAME.crt and DIR/ca.crt (pki/make-pki.sh);
NAME defaults to localhost. --port P: coap on P, coaps on P+1 (default 5683;
0 picks free ports).
"""


class Args:
    """The options every command takes, before or after the command."""

    def __init__(self, argv: list[str]) -> None:
        self.command: Optional[str] = None
        self.host = "127.0.0.1"
        self.port = 5683
        self.transports = ",".join(t.id for t in TRANSPORTS)
        self.pki_dir: Optional[str] = None
        self.node = "localhost"
        self.uri: Optional[str] = None
        self.count = 3
        self.tick_ms = 0
        self.timeout = 10.0
        self.detach = False
        self.mcast: Optional[str] = None
        self.mcast_if: Optional[str] = None
        self.rest: list[str] = []
        # The load test's.
        self.clients = 8
        self.seconds = 10.0
        self.rate = 0.0
        self.max_errors = 0.1
        self.features = ",".join(load.FEATURES)
        it = iter(argv)
        for a in it:
            if a == "--host":
                self.host = next(it)
            elif a == "--port":
                self.port = int(next(it))
            elif a == "--transports":
                self.transports = next(it)
            elif a == "--pki":
                self.pki_dir = next(it)
            elif a == "--node":
                self.node = next(it)
            elif a == "--uri":
                self.uri = next(it)
            elif a == "--count":
                self.count = int(next(it))
            elif a == "--tick-ms":
                self.tick_ms = int(next(it))
            elif a == "--timeout-ms":
                self.timeout = int(next(it)) / 1000
            elif a == "--detach":
                self.detach = True
            elif a == "--mcast":
                self.mcast = next(it)
            elif a == "--mcast-if":
                self.mcast_if = next(it)
            elif a == "--clients":
                self.clients = int(next(it))
            elif a == "--seconds":
                self.seconds = float(next(it))
            elif a == "--rate":
                self.rate = float(next(it))
            elif a == "--max-errors":
                self.max_errors = float(next(it))
            elif a == "--features":
                self.features = next(it)
            elif self.command is None:
                self.command = a
            else:
                self.rest.append(a)
        self.pki = Pki.load(self.pki_dir, self.node)

    def transport_list(self) -> list[Transport]:
        return [by_id(t.strip()) for t in self.transports.split(",") if t.strip()]


def usage(why: str = "") -> int:
    if why:
        print(f"coap-device: {why}", file=sys.stderr)
    print(USAGE, end="", file=sys.stderr)
    return 2


def skip_reason(t: Transport, pki: Optional[Pki]) -> Optional[str]:
    if t.unsupported:
        return t.unsupported
    if t.secure and pki is None:
        return "no certificates (--pki DIR)"
    return None


# What this app does beyond the scenario, as a server and as a load-test
# client: "<role> <feature> yes" or "<role> <feature> no <why>". run.sh runs a
# load-test phase when the client and the server both have it.
CAPABILITIES = """\
server con yes
server non yes
server observe yes
server dedup yes
server block yes
server multicast yes
server oscore yes
client con yes
client non yes
client observe yes
client dedup yes
client block yes
client multicast yes
client oscore yes
"""


def capabilities() -> int:
    print(CAPABILITIES, end="")
    return 0


def transports() -> int:
    """One line per transport: ``udp yes`` or ``sctp no <why>``."""
    for t in TRANSPORTS:
        print(t.id + (" yes" if t.unsupported is None else f" no {t.unsupported}"))
    return 0


async def server(a: Args) -> int:
    """Prints ``LISTEN <uri>`` for each transport, then ``READY``, and serves
    until stdin closes or the process is stopped."""
    serve = []
    for t in a.transport_list():
        why = skip_reason(t, a.pki)
        if why:
            print(f"SKIP {t.id}: {why}")
        else:
            serve.append(t)
    s = DeviceServer()
    multicast = None
    if a.mcast:
        group, _, port = a.mcast.rpartition(":")
        if not a.mcast_if:
            return usage("--mcast needs --mcast-if IFACE")
        multicast = (group, int(port), a.mcast_if)
    await s.start(a.host, a.port, serve, a.pki, a.tick_ms, oscore_ctx.load(a.pki_dir), multicast)
    for u in s.uris:
        print(f"LISTEN {u}")
    print("READY", flush=True)

    loop = asyncio.get_running_loop()
    stop = asyncio.Event()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)

    if not a.detach:
        # stdin closing stops the server: from the event loop, not a thread
        # blocked in read(), so stopping on a signal doesn't wait for it.
        def on_stdin() -> None:
            try:
                data = os.read(0, 4096)
            except BlockingIOError:
                return
            except OSError:
                data = b""
            if not data:
                loop.remove_reader(0)
                stop.set()

        os.set_blocking(0, False)
        loop.add_reader(0, on_stdin)
    await stop.wait()
    await s.close()
    return 0


def show(r: Reply) -> None:
    """A response's code, then its payload decoded with the generated types."""
    print(r.code)
    if not r.payload:
        return
    try:
        if r.format == SENML_CBOR:
            print(model.SenmlPack.decode(r.payload))
        elif r.format == CBOR:
            print(model.DeviceConfig.decode(r.payload))
        else:
            print(r.text())
    except ValueError as e:
        print(f"{r.payload.hex()} ({e})")


async def client(a: Args) -> int:
    if a.uri is None or not a.rest:
        return usage("client needs --uri and a command")
    cmd = a.rest[0]
    async with DeviceClient(a.uri, a.pki, a.timeout) as c:
        if cmd == "discover":
            for link in await c.discover():
                print(link)
            return 0
        if cmd == "observe":
            for n in await c.observe("/3303/0", a.count, a.timeout * a.count):
                show(n)
            return 0
        if cmd == "get-readings":
            r = await c.get("/3303/0", SENML_CBOR)
        elif cmd == "get-config":
            r = await c.get("/config", CBOR)
        elif cmd == "post-readings":
            r = await c.post("/3303/0", senml.fixture("readings"), SENML_CBOR)
        elif cmd == "put-config":
            r = await c.put(
                "/config", senml.fixture(a.rest[1] if len(a.rest) > 1 else "config-update"), CBOR
            )
        else:
            return usage(f"unknown client command '{cmd}'")
        show(r)
        return 0 if r.code.startswith("2.") else 1


async def scenario(a: Args) -> int:
    if a.uri is None:
        return usage("scenario needs --uri")
    t = by_scheme(a.uri)
    why = skip_reason(t, a.pki)
    if why:
        print(f"SKIP {t.id}: {why}")
        return 0
    async with DeviceClient(a.uri, a.pki, a.timeout) as c:
        return 0 if await Scenario(c, t.id).run() else 1


async def load_test(a: Args) -> int:
    """Every phase asked for, one line each; 0 when every phase passes."""
    if a.uri is None:
        return usage("load needs --uri")
    t = by_scheme(a.uri)
    why = skip_reason(t, a.pki)
    if why:
        print(f"SKIP {t.id}: {why}")
        return 0
    # libcoap 4.3.5b leaves the Block1 option off its response to the last
    # block (RFC 7959 §2.3 says to echo it); aiocoap accepts that with a
    # warning per transfer, thousands under load. Only that one is dropped.
    logging.basicConfig(format="%(name)s: %(message)s")
    for h in logging.getLogger().handlers:
        h.addFilter(lambda r: "Block1 option completely ignored" not in r.getMessage())
    features = {f.strip() for f in a.features.split(",") if f.strip()}
    unknown = features - set(load.FEATURES)
    if unknown:
        return usage(f"unknown feature '{sorted(unknown)[0]}' {load.FEATURES}")
    ok = True
    test = load.LoadTest(
        a.uri,
        a.pki,
        a.clients,
        a.seconds,
        a.rate,
        a.timeout,
        features,
        mcast=a.mcast,
        mcast_if=a.mcast_if,
        osc=oscore_ctx.read_conf(a.pki_dir),
    )
    for r in await test.run(t, a.max_errors / 100):
        line = r.line
        if line.startswith("LOAD "):
            line += " result=" + ("PASS" if r.passed else "FAIL")
        print(line, flush=True)
        ok &= r.passed
    return 0 if ok else 1


async def loopback(a: Args) -> int:
    """Its own server, on free ports, and its own client, over each transport."""
    ok = True
    for t in a.transport_list():
        why = skip_reason(t, a.pki)
        if why:
            print(f"SKIP {t.id}: {why}")
            continue
        s = DeviceServer()
        await s.start("127.0.0.1", 0, [t], a.pki, a.tick_ms)
        try:
            async with DeviceClient(s.uris[0], a.pki, a.timeout) as c:
                ok &= await Scenario(c, t.id).run()
        finally:
            await s.close()
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    if not argv:
        return usage()
    try:
        a = Args(argv)
    except (ValueError, StopIteration) as e:
        return usage(str(e) or "an option needs a value")
    commands = {
        "server": server,
        "client": client,
        "scenario": scenario,
        "loopback": loopback,
        "load": load_test,
    }
    if a.command == "transports":
        return transports()
    if a.command == "capabilities":
        return capabilities()
    if a.command not in commands:
        return usage(f"unknown command '{a.command}'" if a.command else "no command")
    return asyncio.run(commands[a.command](a))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
