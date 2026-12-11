"""The contract's transports, with their URI schemes, and the aiocoap
transport that serves each one.

The secure ones authenticate both ends with X.509 certificates from one CA
(mutual TLS): the server asks for the client's certificate, and the client
checks the server's against the host in the URI.
"""

from __future__ import annotations

import socket
import ssl
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

from aiocoap.transports import tls


@dataclass(frozen=True)
class Transport:
    id: str
    scheme: str
    secure: bool
    port_offset: int
    unsupported: Optional[str] = None
    server: Optional[str] = None  # aiocoap's server transport
    client: Optional[str] = None  # aiocoap's client transport
    stream: bool = False  # TCP rather than UDP, for picking a free port


NO_SCTP = "aiocoap has no SCTP transport"

TRANSPORTS = [
    Transport("udp", "coap", False, 0, server="udp6", client="udp6"),
    Transport("tcp", "coap+tcp", False, 0, server="tcpserver", client="tcpclient", stream=True),
    Transport("sctp", "coap+sctp", False, 0, NO_SCTP),
    Transport(
        "dtls",
        "coaps",
        True,
        1,
        "aiocoap's DTLS (tinydtls) has pre-shared keys only, not X.509 certificates",
    ),
    Transport("tls", "coaps+tcp", True, 1, server="tlsserver", client="tlsclient", stream=True),
    Transport("dtls-sctp", "coaps+sctp", True, 1, NO_SCTP + ", so no DTLS over SCTP (RFC 6083)"),
    Transport(
        "dtls-group-sctp",
        "coaps+sctp-group",
        True,
        1,
        NO_SCTP + ", no SCTP multicast and no DTLS group keys",
    ),
]


def by_id(name: str) -> Transport:
    for t in TRANSPORTS:
        if t.id == name.lower():
            return t
    raise ValueError(f"unknown transport '{name}' ({', '.join(t.id for t in TRANSPORTS)})")


def by_scheme(uri: str) -> Transport:
    scheme = uri.split("://", 1)[0]
    for t in TRANSPORTS:
        if t.scheme == scheme:
            return t
    raise ValueError(f"unknown URI scheme in {uri} ({', '.join(t.scheme for t in TRANSPORTS)})")


def free_port(host: str, stream: bool) -> int:
    """A port the system says is free. aiocoap doesn't report the port it
    bound when given 0, so the app asks first (a small race: fine for tests)."""
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    with socket.socket(family, socket.SOCK_STREAM if stream else socket.SOCK_DGRAM) as s:
        s.bind((host, 0))
        return s.getsockname()[1]


@dataclass(frozen=True)
class Pki:
    """This node's key and certificate, and the CA it trusts: DIR/NAME.key,
    DIR/NAME.crt and DIR/ca.crt, as ../pki/make-pki.sh writes them."""

    key: Path
    cert: Path
    ca: Path

    @classmethod
    def load(cls, directory: Optional[str], name: str) -> Optional["Pki"]:
        if directory is None:
            return None
        d = Path(directory)
        pki = cls(d / f"{name}.key", d / f"{name}.crt", d / "ca.crt")
        for p in (pki.key, pki.cert, pki.ca):
            if not p.is_file():
                raise ValueError(f"no {p} (make it with pki/make-pki.sh)")
        return pki

    def server_context(self) -> ssl.SSLContext:
        """TLS for a server that requires the client's certificate."""
        c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        c.load_cert_chain(self.cert, self.key)
        c.load_verify_locations(self.ca)
        c.verify_mode = ssl.CERT_REQUIRED
        c.set_alpn_protocols(["coap"])  # RFC 8323 §4.2
        return c

    def client_context(self) -> ssl.SSLContext:
        """TLS for a client that presents its certificate and checks the server's."""
        c = ssl.create_default_context(cafile=str(self.ca))
        c.load_cert_chain(self.cert, self.key)
        c.set_alpn_protocols(["coap"])
        return c


def use_client_certificate(pki: Pki) -> None:
    """aiocoap's TLS client can be given a CA, but not a certificate of its
    own; this makes every coaps+tcp connection present ``pki``'s."""
    context = pki.client_context()
    tls.TLSClient._ssl_context_factory = lambda self, hostinfo: context
