"""The contract's load test (examples/coap/README.md, "Load test"), in phases.

Each phase prints one ``LOAD <transport>/<phase>`` line, or a ``SKIP`` line
when it doesn't apply:

- ``<t>``: the request mix, confirmable (over TCP and TLS, which have no
  message types, just the mix);
- ``non``: the mix, non-confirmable (UDP, DTLS);
- ``observe``: the mix, with every client also observing ``/3303/0``, the
  mix's POSTs making the notifications;
- ``block``: a ~4 KB pack up (Block1) and down (Block2).

A phase runs when its feature is asked for (``--features``): run.sh asks for
those both this client and the server under test have. ``dedup``,
``multicast`` and ``oscore`` are in ``load_phases.py``.

Each client is an asyncio task with its own aiocoap context, so its own DTLS
or TLS session; they share one event loop, as an aiocoap application would.
"""

from __future__ import annotations

import asyncio
import math
import sys
import time
from dataclasses import dataclass, field
from typing import Awaitable, Callable, Optional

import coap_device as model
from aiocoap import Code, Message

from . import load_phases, oscore_ctx, senml
from .client import DeviceClient, Reply
from .server import CBOR, SENML_CBOR
from .transports import Pki, Transport

FEATURES = ["con", "non", "observe", "dedup", "block", "multicast", "oscore"]

GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS, POST_LARGE, GET_LARGE = (
    "GET_CONFIG",
    "PUT_CONFIG",
    "POST_READINGS",
    "GET_READINGS",
    "POST_LARGE",
    "GET_LARGE",
)
MIX = [GET_CONFIG, PUT_CONFIG, POST_READINGS, GET_READINGS]
BLOCK = [POST_LARGE, GET_LARGE]
# Tries at the block phase's setup POST, each on a new session (dgtlrift/cddlc#526).
SETUP_TRIES = 3


@dataclass
class Tally:
    """What one client saw."""

    requests: int = 0
    ok: int = 0
    errors: int = 0
    timeouts: int = 0
    notifications: int = 0
    latencies: list[float] = field(default_factory=list)
    first_error: Optional[str] = None

    def error(self, why: str) -> None:
        self.errors += 1
        if self.first_error is None:
            self.first_error = why


@dataclass
class Result:
    """A phase's LOAD or SKIP line, and whether it passes."""

    line: str
    passed: bool


def skip(label: str, why: str) -> Result:
    return Result(f"SKIP {label}: {why}", True)


def pct(ordered: list[float], p: float) -> float:
    if not ordered:
        return 0.0
    i = math.ceil(p * len(ordered)) - 1
    return ordered[max(0, min(len(ordered) - 1, i))] * 1000


class LoadTest:
    def __init__(
        self,
        uri: str,
        pki: Optional[Pki],
        clients: int,
        seconds: float,
        rate: float,
        timeout: float,
        features: set[str],
        mcast: Optional[str] = None,
        mcast_if: Optional[str] = None,
        osc: Optional[oscore_ctx.Conf] = None,
    ) -> None:
        self.uri = uri
        self.pki = pki
        self.clients = clients
        self.seconds = seconds
        self.rate = rate
        self.timeout = timeout
        self.features = features
        # multicast: GROUP:PORT and the interface (--mcast, --mcast-if).
        self.mcast = mcast
        self.mcast_if = mcast_if
        # oscore: DIR/oscore.conf.
        self.osc = osc
        self.config = senml.fixture("config-update")
        self.readings = senml.fixture("readings")
        self.large = senml.fixture("readings-large")

    def client(self, non: bool = False) -> DeviceClient:
        return DeviceClient(self.uri, self.pki, self.timeout, non=non)

    async def run(self, t: Transport, max_error_rate: float) -> list[Result]:
        """Every phase asked for, against the server at the URI, over ``t``."""
        datagram = t.id in ("udp", "dtls")
        # The mix, confirmable: the baseline every server gets.
        out = [await self.mix(t.id, MIX, False, False, max_error_rate)]
        if "non" in self.features:
            out.append(
                await self.mix(t.id + "/non", MIX, True, False, max_error_rate)
                if datagram
                else skip(t.id + "/non", "TCP has no message types (RFC 8323)")
            )
        if "observe" in self.features:
            out.append(await self.mix(t.id + "/observe", MIX, False, True, max_error_rate))
        if "block" in self.features:
            # The large pack first, so a GET before any client's POST gets it.
            # It's setup, not load: a lost exchange on a busy machine gets
            # another try, on a new session, up to SETUP_TRIES in all
            # (dgtlrift/cddlc#526).
            for n in range(1, SETUP_TRIES + 1):
                async with self.client() as c:
                    r = await c.post("/3303/0", self.large, SENML_CBOR)
                if r.code == "2.04":
                    break
                print(f"SETUP {t.id}/block, try {n} of {SETUP_TRIES}: the large pack's POST got {r.code}",
                      file=sys.stderr)
            if r.code == "2.04":
                out.append(await self.mix(t.id + "/block", BLOCK, False, False, max_error_rate))
            else:
                why = f"the large pack's first POST ({SETUP_TRIES} tries): expected 2.04, got {r.code}"
                out.append(Result(f'LOAD {t.id}/block first_error="{why}"', False))
        if "dedup" in self.features:
            out.append(
                await load_phases.dedup(self, t.id + "/dedup")
                if t.id == "udp"
                else skip(t.id + "/dedup", "the load test sends duplicates over UDP only")
            )
        if "multicast" in self.features:
            if t.id != "udp":
                out.append(skip(t.id + "/multicast", "multicast is UDP only"))
            elif not self.mcast:
                out.append(
                    skip(t.id + "/multicast", "no multicast group (--mcast GROUP:PORT --mcast-if IFACE)")
                )
            else:
                out.append(await load_phases.multicast(self, t.id + "/multicast", max_error_rate))
        if "oscore" in self.features:
            if t.id != "udp":
                out.append(skip(t.id + "/oscore", "the load test uses OSCORE over UDP only"))
            elif self.osc is None:
                out.append(
                    skip(t.id + "/oscore", "no oscore.conf in --pki DIR (pki/make-pki.sh DIR oscore)")
                )
            elif self.clients > self.osc.clients:
                out.append(skip(t.id + "/oscore", f"more clients than oscore.conf's {self.osc.clients}"))
            else:
                out.append(await load_phases.oscore(self, t.id + "/oscore", max_error_rate))
        return out

    async def mix(
        self,
        label: str,
        ops: list[str],
        non: bool,
        observe: bool,
        max_error_rate: float,
        make: Optional[Callable[[int], DeviceClient]] = None,
    ) -> Result:
        """The clients, each sending ops in turn; ``make(i)`` builds client
        ``i`` (``self.client(non)`` without it)."""
        tallies = [Tally() for _ in range(self.clients)]
        setup_errors: list[str] = []
        ready = asyncio.Barrier(self.clients + 1)
        go = asyncio.Event()
        window = [0.0, 0.0]

        async def one(i: int) -> None:
            t = tallies[i]
            arrived = False
            try:
                async with (make(i) if make else self.client(non)) as c:
                    # Connect (and handshake) before the clock starts: a GET,
                    # untimed, and confirmable whatever the phase, so a lost
                    # datagram is sent again.
                    c.non = False
                    await c.get("/config", CBOR)
                    c.non = non
                    observation = None
                    if observe:
                        observation = self.observe(c, t)
                        await observation[0]
                    arrived = True
                    await ready.wait()
                    await go.wait()
                    await self.loop(c, t, i, window, ops)
                    if observation is not None:
                        # The last POSTs' notifications, then deregister.
                        await asyncio.sleep(0.3)
                        observation[1]()
                        await asyncio.sleep(0.1)
            except Exception as e:  # noqa: BLE001: a client's failure is the phase's
                setup_errors.append(f"{type(e).__name__}: {e}")
                if not arrived:
                    await ready.wait()

        tasks = [asyncio.create_task(one(i)) for i in range(self.clients)]
        await ready.wait()
        window[0] = time.perf_counter()
        window[1] = window[0] + self.seconds
        go.set()
        await asyncio.gather(*tasks)
        elapsed = max(1e-9, window[1] - window[0])

        requests = sum(t.requests for t in tallies)
        ok = sum(t.ok for t in tallies)
        errors = sum(t.errors for t in tallies)
        timeouts = sum(t.timeouts for t in tallies)
        notes = sum(t.notifications for t in tallies)
        # The registration's response, and at least one change.
        every_observer_notified = not observe or all(t.notifications >= 2 for t in tallies)
        first_error = next(
            (e for e in setup_errors + [t.first_error for t in tallies] if e), None
        )
        ordered = sorted(x for t in tallies for x in t.latencies)
        error_rate = (errors + timeouts) / requests if requests else 1.0
        passed = (
            requests > 0
            and not setup_errors
            and error_rate <= max_error_rate
            and every_observer_notified
        )
        if observe and not every_observer_notified and first_error is None:
            first_error = "an observer got no notification"
        line = (
            f"LOAD {label} clients={self.clients} seconds={elapsed:.1f} requests={requests} "
            f"ok={ok} errors={errors} timeouts={timeouts} rps={requests / elapsed:.1f} "
            f"p50_ms={pct(ordered, 0.50):.2f} p90_ms={pct(ordered, 0.90):.2f} "
            f"p99_ms={pct(ordered, 0.99):.2f} max_ms={(ordered[-1] * 1000 if ordered else 0):.2f}"
        )
        if observe:
            line += f" notifications={notes} nps={notes / elapsed:.1f}"
        if first_error:
            line += ' first_error="' + first_error.replace('"', "'") + '"'
        return Result(line, passed)

    def observe(
        self, c: DeviceClient, t: Tally
    ) -> tuple[Awaitable[object], Callable[[], None]]:
        """Observes ``/3303/0``: every notification must be a 2.05 with a pack
        that decodes. Returns the registration's response and how to cancel."""
        pr = c.ctx.request(Message(code=Code.GET, uri=c.base + "/3303/0", observe=0))

        def note(m: Message) -> None:
            t.notifications += 1
            r = Reply.of(m)
            if r.code != "2.05":
                t.error(f"notification: expected 2.05, got {r.code}")
                return
            try:
                model.SenmlPack.decode(r.payload)
            except ValueError as e:
                t.error(f"notification: {e}")

        async def registered() -> None:
            note(await asyncio.wait_for(pr.response, self.timeout))

        pr.observation.register_callback(note)

        def cancel() -> None:
            if not pr.observation.cancelled:
                pr.observation.cancel()

        return registered(), cancel

    async def loop(
        self, c: DeviceClient, t: Tally, index: int, window: list[float], ops: list[str]
    ) -> None:
        # With a rate, client i sends at start + (i + k * clients) * interval.
        interval = self.clients / self.rate if self.rate > 0 else 0.0
        next_at = window[0] + interval * index / self.clients
        o = index % len(ops)
        while True:
            now = time.perf_counter()
            if now >= window[1]:
                return
            if interval > 0 and now < next_at:
                await asyncio.sleep(next_at - now)
                continue
            next_at += interval
            op = ops[o]
            o = (o + 1) % len(ops)
            t0 = time.perf_counter()
            t.requests += 1
            try:
                r = await self.send(c, op)
            except Exception as e:  # noqa: BLE001: an error, counted
                t.error(f"{op}: {type(e).__name__}: {e}")
                continue
            latency = time.perf_counter() - t0
            if r.code == "timeout":
                t.timeouts += 1
                continue
            why = self.check(op, r)
            if why is None:
                t.ok += 1
                t.latencies.append(latency)
            else:
                t.error(f"{op}: {why}")

    async def send(self, c: DeviceClient, op: str) -> Reply:
        if op == GET_CONFIG:
            return await c.get("/config", CBOR)
        if op == PUT_CONFIG:
            return await c.put("/config", self.config, CBOR)
        if op == POST_READINGS:
            return await c.post("/3303/0", self.readings, SENML_CBOR)
        if op == POST_LARGE:
            return await c.post("/3303/0", self.large, SENML_CBOR)
        return await c.get("/3303/0", SENML_CBOR)  # GET_READINGS, GET_LARGE

    def check(self, op: str, r: Reply) -> Optional[str]:
        """None when the response is what the contract says, or why not."""
        want = "2.04" if op in (PUT_CONFIG, POST_READINGS, POST_LARGE) else "2.05"
        if r.code != want:
            return f"expected {want}, got {r.code} {r.text()}".rstrip()
        try:
            if op == GET_CONFIG:
                model.DeviceConfig.decode(r.payload)
            elif op == GET_READINGS:
                model.SenmlPack.decode(r.payload)
            elif op == GET_LARGE and r.payload != self.large:
                # Every client posts the same large pack, so that's what comes back.
                return (
                    f"expected the large pack ({len(self.large)} bytes), "
                    f"got {len(r.payload)} bytes"
                )
        except ValueError as e:
            return str(e)
        return None
