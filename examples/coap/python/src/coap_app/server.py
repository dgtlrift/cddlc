"""The contract's server: ``/3303/0`` (SenML readings: GET, Observe, POST)
and ``/config`` (GET, PUT), with ``/.well-known/core``, over each transport
asked for.
"""

from __future__ import annotations

import asyncio
from typing import Optional

import aiocoap
from aiocoap import Code, Message, credentials, resource
from aiocoap.oscore_sitewrapper import OscoreSiteWrapper

import coap_device as model

from . import senml
from .transports import Pki, Transport, free_port

#: application/senml+cbor (RFC 8428)
SENML_CBOR = 112
#: application/cbor (RFC 8949)
CBOR = 60


def _format(value) -> Optional[int]:
    return None if value is None else int(value)


def not_acceptable(request: Message, fmt: int) -> Optional[Message]:
    """4.06 when the client accepts only a format this resource doesn't serve."""
    accept = _format(request.opt.accept)
    if accept is not None and accept != fmt:
        return Message(code=Code.NOT_ACCEPTABLE)
    return None


def unsupported(request: Message, fmt: int) -> Optional[Message]:
    """4.15 when the payload isn't in this resource's format."""
    if _format(request.opt.content_format) != fmt:
        return Message(code=Code.UNSUPPORTED_CONTENT_FORMAT)
    return None


def bad_request(e: ValueError) -> Message:
    """4.00 with the decoder's message: the generated ``decode`` raises
    ``ValueError`` (a ``DecodeError`` saying where and why) for bytes that
    don't decode and for a value that breaks a constraint."""
    return Message(code=Code.BAD_REQUEST, payload=str(e).encode(), content_format=0)


class Readings(resource.ObservableResource):
    """``/3303/0``: IPSO Temperature object 3303, instance 0."""

    ct = SENML_CBOR
    title = "Temperature"

    def __init__(self) -> None:
        super().__init__()
        self.pack = senml.initial()
        self.observers = 0
        self.ticks = 0

    def update_observation_count(self, newcount: int) -> None:
        self.observers = newcount

    async def render_get(self, request: Message) -> Message:
        return not_acceptable(request, SENML_CBOR) or Message(
            payload=self.pack.encode(), content_format=SENML_CBOR
        )

    async def render_post(self, request: Message) -> Message:
        if (r := unsupported(request, SENML_CBOR)) is not None:
            return r
        try:
            self.pack = model.SenmlPack.decode(request.payload)
            STATS["posts"] += 1
        except ValueError as e:
            return bad_request(e)
        self.updated_state()
        return Message(code=Code.CHANGED)

    def tick(self) -> None:
        """The simulated sensor: a new reading, only while observed, so a GET
        after a POST sees what was posted. A real device reads its sensor here,
        or wherever a new value arrives, and calls updated_state()."""
        if self.observers == 0:
            return
        self.ticks += 1
        self.pack = senml.reading(self.ticks)
        self.updated_state()


# Requests processed, for the load test's duplicate check: aiocoap's message
# layer answers a duplicate without calling the handler again.
STATS = {"posts": 0, "puts": 0}


class Stats(resource.Resource):
    """``/stats``: a ``device-stats`` map."""

    ct = CBOR
    title = "Requests processed"

    async def render_get(self, request: Message) -> Message:
        stats = model.DeviceStats(posts=STATS["posts"], puts=STATS["puts"])
        return not_acceptable(request, CBOR) or Message(payload=stats.encode(), content_format=CBOR)


class Config(resource.Resource):
    """``/config``: the device configuration."""

    ct = CBOR
    title = "Device configuration"

    def __init__(self) -> None:
        super().__init__()
        self.config = senml.default_config()

    async def render_get(self, request: Message) -> Message:
        return not_acceptable(request, CBOR) or Message(
            payload=self.config.encode(), content_format=CBOR
        )

    async def render_put(self, request: Message) -> Message:
        if (r := unsupported(request, CBOR)) is not None:
            return r
        try:
            # decode() checks every constraint (interval .le 3600): a bad value
            # never reaches the device's state.
            self.config = model.DeviceConfig.decode(request.payload)
            STATS["puts"] += 1
        except ValueError as e:
            return bad_request(e)
        return Message(code=Code.CHANGED)


class DeviceServer:
    """One aiocoap context per transport, all serving the same resources."""

    def __init__(self) -> None:
        self.readings = Readings()
        self.site = resource.Site()
        self.site.add_resource(
            [".well-known", "core"], resource.WKCResource(self.site.get_resources_as_linkheader)
        )
        self.site.add_resource(["3303", "0"], self.readings)
        self.site.add_resource(["config"], Config())
        self.site.add_resource(["stats"], Stats())
        self.contexts: list[aiocoap.Context] = []
        self.uris: list[str] = []
        self._sensor: Optional[asyncio.Task] = None

    async def start(
        self,
        host: str,
        base_port: int,
        transports: list[Transport],
        pki: Optional[Pki],
        tick_ms: int,
        oscore: Optional[credentials.CredentialsMap] = None,
        multicast: Optional[tuple[str, int, str]] = None,
    ) -> None:
        """With ``oscore`` contexts, requests may be OSCORE-protected (plain
        ones still work); with ``multicast`` (group, port, interface), the
        server also answers requests sent to that group."""
        site = OscoreSiteWrapper(self.site, oscore) if oscore is not None else self.site
        for t in transports:
            port = base_port + t.port_offset if base_port else free_port(host, t.stream)
            # aiocoap's TLS server listens on the port it's given plus one (5683
            # becomes coaps' 5684), so it's given one less.
            bind_port = port - 1 if t.server == "tlsserver" else port
            ctx = await aiocoap.Context.create_server_context(
                site,
                bind=(host, bind_port),
                transports=[t.server],
                _ssl_context=pki.server_context() if t.secure else None,
                server_credentials=oscore,
            )
            self.contexts.append(ctx)
            h = f"[{host}]" if ":" in host else host
            self.uris.append(f"{t.scheme}://{h}:{port}")
        if multicast is not None:
            # A context on the group's port, every address, that joins the
            # group on the interface; it answers from its own address
            # (RFC 7252 §8.2).
            group, port, iface = multicast
            self.contexts.append(
                await aiocoap.Context.create_server_context(
                    site,
                    bind=("::", port),
                    transports=["udp6"],
                    multicast=[(group, iface)],
                    server_credentials=oscore,
                )
            )
        # The simulated sensor, when asked for (--tick-ms): off by default, so
        # nothing but a client changes the readings.
        if tick_ms > 0:
            self._sensor = asyncio.create_task(self._tick(tick_ms))

    async def _tick(self, tick_ms: int) -> None:
        while True:
            await asyncio.sleep(tick_ms / 1000)
            self.readings.tick()

    async def close(self) -> None:
        if self._sensor:
            self._sensor.cancel()
        for ctx in self.contexts:
            await ctx.shutdown()
