"""The contract's client requests against one server URI (``coaps+tcp://host:port``)."""

from __future__ import annotations

import asyncio
import re
import warnings
from dataclasses import dataclass
from typing import Awaitable, Callable, Optional

import aiocoap
from aiocoap import NON, Code, Message
from aiocoap.optiontypes import BlockOption

from .transports import Pki, by_scheme, use_client_certificate

BlockwiseTuple = BlockOption.BlockwiseTuple

# The Block1 hint over TCP (below) is deprecated in favour of the remote's
# maximum_block_size_exp, which a TCP remote doesn't let us set.
warnings.filterwarnings(
    "ignore", message="Setting a block1 option in a managed", category=DeprecationWarning
)


@dataclass
class Reply:
    """A response: its code (``2.05``), Content-Format and payload."""

    code: str
    format: int
    payload: bytes

    @classmethod
    def of(cls, m: Message) -> "Reply":
        cf = m.opt.content_format
        return cls(code=m.code.dotted, format=-1 if cf is None else int(cf), payload=m.payload)

    def text(self) -> str:
        return self.payload.decode("utf-8", "replace")


class DeviceClient:
    def __init__(
        self, base: str, pki: Optional[Pki], timeout: float, non: bool = False, oscore=None
    ) -> None:
        self.base = base.rstrip("/")
        self.transport = by_scheme(base)
        if self.transport.unsupported:
            raise RuntimeError(self.transport.unsupported)
        if self.transport.secure:
            if pki is None:
                raise ValueError(f"{self.transport.id} needs certificates: --pki DIR")
            use_client_certificate(pki)
        self.timeout = timeout
        # Non-confirmable requests (UDP and DTLS; the load test's /non phase).
        self.non = non
        # An OSCORE context (oscore_ctx.Conf.client) protects every request,
        # over UDP (the load test's /oscore phase).
        self.oscore = oscore
        if oscore is not None and self.transport.id != "udp":
            raise ValueError(f"OSCORE over {self.transport.id}: the load test uses it over UDP only")
        self.ctx: Optional[aiocoap.Context] = None

    async def __aenter__(self) -> "DeviceClient":
        transports = [self.transport.client]
        if self.oscore is not None:
            transports.insert(0, "oscore")
        self.ctx = await aiocoap.Context.create_client_context(transports=transports)
        if self.oscore is not None:
            self.ctx.client_credentials[self.base + "/*"] = self.oscore
        return self

    async def __aexit__(self, *exc) -> None:
        if self.ctx:
            await self.ctx.shutdown()

    async def _send(
        self,
        code: Code,
        path: str,
        payload: bytes = b"",
        fmt: Optional[int] = None,
        accept: Optional[int] = None,
    ) -> Reply:
        req = Message(code=code, uri=self.base + path, payload=payload)
        if self.non:
            req.mtype = NON
        if self.transport.id in ("udp", "dtls"):
            # Blocks of 512 bytes, not aiocoap's 1024. Californium and libcoap
            # ask for 512 in their 2.31 Continue (RFC 7959 §2.3), and libcoap
            # 4.3.5b, after that renegotiation, answers the last block with an
            # empty ACK and never sends the response. Starting at the size they
            # want leaves nothing to renegotiate.
            req.remote.maximum_block_size_exp = 5
        elif len(payload) > 512:
            # Over TCP too, 512-byte blocks, and not BERT (RFC 8323 §6), which
            # aiocoap starts with. A server without BERT, such as go-coap's,
            # asks for 1024 in its first 2.31, and aiocoap then sends block 2,
            # not block 1, so the server answers 4.08 (chrysn/aiocoap#438).
            # libcoap asks for 512 over TCP as well, and never answers the
            # last block after that renegotiation, as over UDP. A TCP remote's
            # maximum_block_size_exp is read-only; a Block1 of block 0 is
            # aiocoap's other way to set the size.
            req.opt.block1 = BlockwiseTuple(0, False, 5)
        if fmt is not None:
            req.opt.content_format = fmt
        if accept is not None:
            req.opt.accept = accept
        try:
            resp = await asyncio.wait_for(self.ctx.request(req).response, self.timeout)
        except asyncio.TimeoutError:
            return Reply("timeout", -1, b"")
        return Reply.of(resp)

    async def get(self, path: str, accept: Optional[int] = None) -> Reply:
        return await self._send(Code.GET, path, accept=accept)

    async def put(self, path: str, payload: bytes, fmt: Optional[int]) -> Reply:
        return await self._send(Code.PUT, path, payload, fmt)

    async def post(self, path: str, payload: bytes, fmt: Optional[int]) -> Reply:
        return await self._send(Code.POST, path, payload, fmt)

    async def discover(self) -> list[str]:
        """The links in ``/.well-known/core``."""
        r = await self.get("/.well-known/core")
        return re.findall(r"<([^>]*)>", r.text())

    async def observe(
        self,
        path: str,
        count: int,
        wait: float,
        between: Optional[Callable[[], Awaitable[object]]] = None,
    ) -> list[Reply]:
        """The first ``count`` notifications of ``path``'s observation, then
        cancels it. After each notification but the last, ``between`` runs (the
        scenario POSTs there, so the next notification comes)."""
        req = Message(code=Code.GET, uri=self.base + path, observe=0)
        pr = self.ctx.request(req)
        got: list[Reply] = []

        async def next_one() -> None:
            if len(got) < count and between is not None:
                await between()

        async def collect() -> None:
            got.append(Reply.of(await pr.response))
            await next_one()
            if len(got) >= count:
                return
            async for m in pr.observation:
                got.append(Reply.of(m))
                if len(got) >= count:
                    return
                await next_one()

        try:
            await asyncio.wait_for(collect(), wait)
        except asyncio.TimeoutError:
            pass
        finally:
            if not pr.observation.cancelled:
                pr.observation.cancel()
        return got[:count]
