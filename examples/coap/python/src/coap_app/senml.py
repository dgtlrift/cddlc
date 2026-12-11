"""Building SenML packs with the generated types, and the contract's fixtures.

cddlc turns ``senml-record``'s optional value choice into one dataclass per
alternative: ``SenmlRecordAlt1`` has no value, ``SenmlRecordAlt2`` a numeric
``value`` (label 2), ``Alt3`` a ``string_value`` (3), ``Alt4`` a
``bool_value`` (4), ``Alt5`` a ``data_value`` (8). ``SenmlRecord`` says which
(``SenmlRecord.make_Alt2(...)``). Members are named after the labels' rules in
the schema: ``base_name`` is ``bn`` (-2), ``name`` is ``n`` (0).
"""

from __future__ import annotations

import os
from pathlib import Path

import coap_device as model


def temperature(name: str, celsius: float, time: int) -> model.SenmlRecord:
    """A temperature record: ``{0: name, 6: time, 2: celsius}``."""
    return model.SenmlRecord.make_Alt2(model.SenmlRecordAlt2(name=name, time=time, value=celsius))


def initial() -> model.SenmlPack:
    """What the server holds before anything is posted."""
    return model.SenmlPack(
        items=[
            model.SenmlRecord.make_Alt2(
                model.SenmlRecordAlt2(
                    base_name="urn:dev:ow:10e2073a01080063:",
                    base_unit="Cel",
                    name="temp",
                    time=0,
                    value=21.0,
                )
            )
        ]
    )


def reading(n: int) -> model.SenmlPack:
    """The simulated sensor's nth reading."""
    return model.SenmlPack(items=[temperature("temp", 21.0 + (n % 8) * 0.25, n)])


def default_config() -> model.DeviceConfig:
    return model.DeviceConfig.decode(fixture("config-default"))


def fixture(name: str) -> bytes:
    """A fixture's bytes: from COAP_FIXTURES (build/fixtures), or the schema's."""
    d = os.environ.get("COAP_FIXTURES")
    base = Path(d) if d else Path(__file__).resolve().parents[3] / "schema" / "fixtures"
    return (base / f"{name}.cbor").read_bytes()
