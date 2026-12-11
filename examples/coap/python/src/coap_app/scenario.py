"""The contract's scenario (examples/coap/README.md), against one server. Each
step prints one line, ``PASS <transport> <step>`` or ``FAIL <transport> <step>: ...``."""

from __future__ import annotations

from typing import Awaitable, Callable, Optional

import coap_device as model

from . import senml
from .client import DeviceClient, Reply
from .server import CBOR, SENML_CBOR


def _expect(what: str, r: Reply) -> str:
    s = f"expected {what}, got {r.code}"
    return f"{s} ({r.text()})" if r.code.startswith("4.") and r.payload else s


class Scenario:
    def __init__(self, client: DeviceClient, label: str) -> None:
        self.client = client
        self.label = label + " " if label else ""
        self.failed = 0

    async def run(self) -> bool:
        await self._step("discover", self.discover)
        await self._step("put-config default", lambda: self.put_config("config-default"))
        await self._step("put-config update", lambda: self.put_config("config-update"))
        await self._step("put-config constraint", self.put_invalid)
        await self._step("put-config content-format", self.put_wrong_format)
        await self._step("post-readings", self.post_readings)
        await self._step("observe", self.observe)
        return self.failed == 0

    async def _step(self, name: str, check: Callable[[], Awaitable[Optional[str]]]) -> None:
        try:
            why = await check()
        except Exception as e:  # a step's failure, whatever raised it
            why = f"{type(e).__name__}: {e}"
        if why is None:
            print(f"PASS {self.label}{name}", flush=True)
        else:
            self.failed += 1
            print(f"FAIL {self.label}{name}: {why}", flush=True)

    async def discover(self) -> Optional[str]:
        links = await self.client.discover()
        for want in ("/3303/0", "/config"):
            if want not in links:
                return f"expected {want} in /.well-known/core, got {links}"
        return None

    async def _config_is(self, want: bytes) -> Optional[str]:
        get = await self.client.get("/config", CBOR)
        if get.code != "2.05":
            return _expect("2.05", get)
        if get.format != CBOR:
            return f"expected Content-Format 60, got {get.format}"
        if get.payload != want:
            return f"expected {want.hex()}, got {get.payload.hex()}"
        model.DeviceConfig.decode(get.payload)
        return None

    async def put_config(self, fixture: str) -> Optional[str]:
        """PUT a fixture, then GET: the same bytes."""
        want = senml.fixture(fixture)
        put = await self.client.put("/config", want, CBOR)
        if put.code != "2.04":
            return _expect("2.04", put)
        return await self._config_is(want)

    async def put_invalid(self) -> Optional[str]:
        """interval 7200 breaks `.le 3600`: 4.00, and the configuration stays as it was."""
        put = await self.client.put("/config", senml.fixture("config-invalid"), CBOR)
        if put.code != "4.00":
            return _expect("4.00", put)
        return await self._config_is(senml.fixture("config-update"))

    async def put_wrong_format(self) -> Optional[str]:
        """CBOR sent as text/plain: 4.15."""
        put = await self.client.put("/config", senml.fixture("config-default"), 0)
        if put.code != "4.15":
            return _expect("4.15", put)
        return await self._config_is(senml.fixture("config-update"))

    async def post_readings(self) -> Optional[str]:
        """POST the readings fixture, then GET: the same pack, byte for byte."""
        want = senml.fixture("readings")
        post = await self.client.post("/3303/0", want, SENML_CBOR)
        if post.code != "2.04":
            return _expect("2.04", post)
        get = await self.client.get("/3303/0", SENML_CBOR)
        if get.code != "2.05":
            return _expect("2.05", get)
        if get.format != SENML_CBOR:
            return f"expected Content-Format 112, got {get.format}"
        if get.payload != want:
            return f"expected {want.hex()}, got {get.payload.hex()}"
        return None

    async def observe(self) -> Optional[str]:
        """Observe, then POST the readings fixture twice: three notifications
        (the registration's, then one per POST), each a pack that decodes, the
        last the fixture's bytes."""
        want = senml.fixture("readings")
        got = await self.client.observe(
            "/3303/0", 3, 15, lambda: self.client.post("/3303/0", want, SENML_CBOR)
        )
        if len(got) < 3:
            return f"expected 3 notifications, got {len(got)}"
        for r in got:
            if r.code != "2.05":
                return _expect("2.05", r)
            model.SenmlPack.decode(r.payload)
        if got[2].payload != want:
            return f"expected the last notification {want.hex()}, got {got[2].payload.hex()}"
        return None
