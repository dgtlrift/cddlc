"""OSCORE (RFC 8613) security contexts for the server, from ``DIR/oscore.conf``
(``pki/make-pki.sh DIR oscore``): client ``i`` (1 to ``clients``) has Sender
ID ``i``, one byte, and the server's Sender ID toward it is
``server_id_base + i``: distinct, as RFC 8613 §3.3 requires.
AES-CCM-16-64-128 and HKDF-SHA-256.

aiocoap's ``FilesystemSecurityContext`` writes its sequence numbers to a file
for every message, which a load test can't afford; this keeps them in memory,
as a test server can (a real device persists them, RFC 8613 Appendix B.1).
"""

from __future__ import annotations

import time
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

from aiocoap import credentials, oscore


class MemoryContext(oscore.CanProtect, oscore.CanUnprotect, oscore.SecurityContextUtils):
    def __init__(self, secret: bytes, salt: bytes, sender_id: bytes, recipient_id: bytes) -> None:
        self.alg_aead = oscore.algorithms["AES-CCM-16-64-128"]
        self.hashfun = oscore.hashfunctions["sha256"]
        self.sender_id = sender_id
        self.recipient_id = recipient_id
        self.id_context = None
        self.derive_keys(salt, secret)
        self.recipient_replay_window = oscore.ReplayWindow(32, lambda: None)
        self.recipient_replay_window.initialize_empty()
        self.sender_sequence_number = 0

    def post_seqnoincrease(self) -> None:
        pass  # in memory only


@dataclass
class Conf:
    """``DIR/oscore.conf``."""

    secret: bytes
    salt: bytes
    base: int  # server_id_base: the server's Sender ID toward client i is base + i
    clients: int

    def client(self, i: int, wrong_key: bool = False) -> MemoryContext:
        """Client ``i``'s context (1 to ``clients``): Sender ID ``i``, and the
        server's Sender ID toward it as its Recipient ID. ``wrong_key`` flips
        a bit of the master secret, so the server can't decrypt."""
        secret = bytes([self.secret[0] ^ 1]) + self.secret[1:] if wrong_key else self.secret
        ctx = MemoryContext(secret, self.salt, bytes([i]), bytes([self.base + i]))
        # A server remembers the sequence numbers it has seen from a Sender
        # ID, so a later load test (another run, or another app's) mustn't
        # start over at 0: it starts from the clock, 10,000 numbers a second,
        # above what an earlier one could have used. It wraps every ~2.3
        # days. The Java and Go apps do the same.
        ctx.sender_sequence_number = int(time.time()) % 200_000 * 10_000
        return ctx


def read_conf(directory: Optional[str]) -> Optional[Conf]:
    """``DIR/oscore.conf``, or None without one."""
    if directory is None:
        return None
    f = Path(directory) / "oscore.conf"
    if not f.is_file():
        return None
    kv = {}
    for line in f.read_text().splitlines():
        if "=" in line and not line.startswith("#"):
            k, v = line.split("=", 1)
            kv[k.strip()] = v.strip()
    return Conf(
        secret=bytes.fromhex(kv["master_secret"]),
        salt=bytes.fromhex(kv.get("master_salt", "")),
        base=int(kv.get("server_id_base", "80"), 16),
        clients=int(kv.get("clients", "64")),
    )


def load(directory: Optional[str]) -> Optional[credentials.CredentialsMap]:
    """The server's contexts, one per client ID; None without oscore.conf."""
    conf = read_conf(directory)
    if conf is None:
        return None
    creds = credentials.CredentialsMap()
    for i in range(1, conf.clients + 1):
        creds[f":client-{i}"] = MemoryContext(conf.secret, conf.salt, bytes([conf.base + i]), bytes([i]))
    return creds
