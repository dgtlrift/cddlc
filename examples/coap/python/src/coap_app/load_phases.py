"""The load test's phases beyond the mix (``load.py``): ``dedup``,
``multicast`` and ``oscore``, as the Java app's
(``../java/src/main/java/example/coap/LoadTest.java``).

``dedup`` and ``multicast`` send datagrams that aiocoap builds
(``Message.encode``) from a plain socket, in a thread: aiocoap's own client
gives each message a fresh Message ID, and sends one copy."""

from __future__ import annotations

import asyncio
import os
import socket
import struct
import time
from typing import TYPE_CHECKING, Optional
from urllib.parse import urlsplit

import coap_device as model
from aiocoap import CON, GET, NON, POST, Message

from .client import DeviceClient
from .server import CBOR, SENML_CBOR

if TYPE_CHECKING:
    from .load import LoadTest, Result


def quote(s: str) -> str:
    return s.replace('"', "'")


async def posts(test: "LoadTest") -> int:
    """``/stats``'s count of POSTs processed."""
    async with test.client() as c:
        r = await c.get("/stats", CBOR)
    if r.code != "2.05":
        raise RuntimeError(f"GET /stats: {r.code}")
    return model.DeviceStats.decode(r.payload).posts


def dedup_socket() -> socket.socket:
    """The dedup phase's socket, on a random port from 20000 to 32767: outside
    the ephemeral ports (Linux 32768 to 60999, macOS from 49152), so no earlier
    client of this run can have just used it. A server keeps each exchange by
    address and Message ID for EXCHANGE_LIFETIME (247 s); a reused port whose
    Message IDs it has seen gets the old answers, and the POSTs aren't
    processed."""
    for _ in range(50):
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            sock.bind(("0.0.0.0", 20000 + int.from_bytes(os.urandom(2), "big") % 12768))
            return sock
        except OSError:
            sock.close()
    raise OSError("no free port from 20000 to 32767")


def _dedup_pairs(test: "LoadTest", pairs: int) -> tuple[int, int, int, Optional[str]]:
    """Each confirmable POST's datagram twice; (answered, both, identical, why)."""
    u = urlsplit(test.uri)
    to = (u.hostname, u.port)
    answered = both = identical = 0
    first_error: Optional[str] = None
    wait = min(test.timeout, 2.0)
    mid = int.from_bytes(os.urandom(2), "big")
    with dedup_socket() as sock:
        for _ in range(pairs):
            mid = (mid + 1) & 0xFFFF
            m = Message(mtype=CON, mid=mid, token=os.urandom(4), code=POST, payload=test.readings)
            m.opt.uri_path = ("3303", "0")
            m.opt.content_format = SENML_CBOR
            dgram = m.encode()
            sock.sendto(dgram, to)
            sock.sendto(dgram, to)
            got: list[bytes] = []
            sock.settimeout(wait)
            while len(got) < 2:
                try:
                    data = sock.recv(2048)
                except socket.timeout:
                    break
                # A server may answer the copy too (with the same ACK) or not,
                # if it came while the first was being processed: either is
                # right (RFC 7252 §4.5), so don't wait long for it.
                sock.settimeout(0.1)
                try:
                    r = Message.decode(data)
                except Exception:  # noqa: BLE001: not a CoAP message; not ours
                    continue
                if r.mid != mid:
                    continue
                if r.code.dotted != "2.04":
                    first_error = first_error or f"expected 2.04, got {r.code.dotted}"
                    continue
                got.append(data)
            if got:
                answered += 1
            if len(got) == 2:
                both += 1
                identical += got[0] == got[1]
    return answered, both, identical, first_error


async def dedup(test: "LoadTest", label: str) -> "Result":
    """Confirmable POSTs, each datagram sent twice, as a network that
    duplicates would. The server must process each once (RFC 7252 §4.5) and
    answer both copies (or the first)."""
    from .load import Result

    pairs = int(max(20, min(500, test.seconds * 20)))
    try:
        before = await posts(test)
    except Exception as e:  # noqa: BLE001: the phase reports it
        return Result(f'LOAD {label} first_error="{quote(str(e))}"', False)
    t0 = time.perf_counter()
    answered, both, identical, first_error = await asyncio.to_thread(_dedup_pairs, test, pairs)
    elapsed = time.perf_counter() - t0
    try:
        processed = await posts(test) - before
    except Exception as e:  # noqa: BLE001
        return Result(f'LOAD {label} first_error="{quote(str(e))}"', False)
    errors = abs(processed - pairs) + (pairs - answered)
    if processed != pairs and first_error is None:
        first_error = f"the server processed {processed} POSTs for {pairs} (each sent twice)"
    line = (
        f"LOAD {label} duplicates={pairs} processed={processed} answered={answered} "
        f"answered_twice={both} identical={identical} errors={errors} seconds={elapsed:.1f}"
    )
    if first_error:
        line += f' first_error="{quote(first_error)}"'
    return Result(line, errors == 0)


def _iface_addr(name: str) -> str:
    """The IPv4 address of an interface (SIOCGIFADDR)."""
    import fcntl

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        packed = fcntl.ioctl(s.fileno(), 0x8915, struct.pack("256s", name.encode()[:15]))
    return socket.inet_ntoa(packed[20:24])


def _multicast(test: "LoadTest", pace: float) -> tuple[int, dict[bytes, int], int, int, Optional[str]]:
    group, _, port = test.mcast.rpartition(":")
    to = (group, int(port))
    answers: dict[bytes, int] = {}
    responses = errors = 0
    first_error: Optional[str] = None
    requests = 0
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("0.0.0.0", 0))
        if test.mcast_if:
            sock.setsockopt(
                socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(_iface_addr(test.mcast_if))
            )
        sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 1)
        sock.setblocking(False)

        def drain() -> None:
            nonlocal responses, errors, first_error
            while True:
                try:
                    data = sock.recv(2048)
                except BlockingIOError:
                    return
                try:
                    r = Message.decode(data)
                except Exception:  # noqa: BLE001
                    continue
                if r.token not in answers or not r.code.is_response():
                    continue
                responses += 1
                answers[r.token] += 1
                why = None
                if r.code.dotted != "2.05":
                    why = f"expected 2.05, got {r.code.dotted}"
                else:
                    try:
                        model.DeviceConfig.decode(r.payload)
                    except Exception as e:  # noqa: BLE001
                        why = str(e)
                if why:
                    errors += 1
                    first_error = first_error or why

        mid = int.from_bytes(os.urandom(2), "big")
        end = time.monotonic() + test.seconds
        nxt = time.monotonic()
        while time.monotonic() < end:
            mid = (mid + 1) & 0xFFFF
            tok = os.urandom(6)
            m = Message(mtype=NON, mid=mid, token=tok, code=GET)
            m.opt.uri_path = ("config",)
            m.opt.accept = CBOR
            answers[tok] = 0
            sock.sendto(m.encode(), to)
            requests += 1
            nxt += 1 / pace
            while time.monotonic() < nxt:
                drain()
                time.sleep(min(0.005, max(0, nxt - time.monotonic())))
        # A server waits a random leisure, up to 5 s by default, before it
        # answers a multicast request (RFC 7252 §8.2).
        until = time.monotonic() + 5.5
        while time.monotonic() < until:
            drain()
            time.sleep(0.01)
    return requests, answers, responses, errors, first_error


async def multicast(test: "LoadTest", label: str, max_error_rate: float) -> "Result":
    """Non-confirmable GET /config to the group, 50 a second (a modest pace,
    whatever --rate says: multicast reaches every host on the link), then the
    servers' leisure. Each must be answered by a response that decodes."""
    from .load import Result

    pace = 50.0
    try:
        requests, answers, responses, errors, first_error = await asyncio.to_thread(
            _multicast, test, pace
        )
    except OSError as e:
        return Result(f'LOAD {label} group={test.mcast} first_error="{quote(str(e))}"', False)
    answered = sum(1 for n in answers.values() if n > 0)
    missing = 1 - answered / requests if requests else 1.0
    line = (
        f"LOAD {label} group={test.mcast} requests={requests} answered={answered} "
        f"responses={responses} errors={errors} timeouts={requests - answered} "
        f"rps={pace:.1f} seconds={test.seconds:.1f}"
    )
    if first_error:
        line += f' first_error="{quote(first_error)}"'
    return Result(line, requests > 0 and errors == 0 and missing <= max_error_rate)


async def oscore(test: "LoadTest", label: str, max_error_rate: float) -> "Result":
    """First, a client whose key is wrong must be refused: a 4.xx, or no
    answer (RFC 8613 §8.2: a server that can't decrypt a request "MUST stop
    processing" it and only "MAY" answer). Then the mix, every request and
    response protected, client i with Sender ID i+1."""
    from .load import MIX, Result

    conf = test.osc
    refused: Optional[str] = None
    # A Sender ID of its own: a mix client's context, made in the same second,
    # would start at the same sequence number (oscore_ctx.Conf.client), and
    # the server could take it for a replay.
    bad_id = test.clients + 1 if test.clients < conf.clients else test.clients
    try:
        async with DeviceClient(test.uri, test.pki, 3.0, oscore=conf.client(bad_id, True)) as c:
            r = await c.get("/config", CBOR)
        if not (r.code.startswith("4.") or r.code == "timeout"):
            refused = f"a request with a wrong OSCORE key got {r.code}, not 4.xx or no answer"
    except Exception:  # noqa: BLE001: aiocoap refusing the unprotected answer is a refusal too
        pass
    result = await test.mix(
        label,
        MIX,
        False,
        False,
        max_error_rate,
        make=lambda i: DeviceClient(test.uri, test.pki, test.timeout, oscore=conf.client(i + 1)),
    )
    if refused is None:
        return result
    return Result(result.line + f' oscore_error="{quote(refused)}"', False)
