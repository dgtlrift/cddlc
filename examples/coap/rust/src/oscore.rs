//! OSCORE (RFC 8613), the server's side, on RustCrypto's AES-CCM and HKDF:
//! coap-rs has no OSCORE.
//!
//! The contexts come from `DIR/oscore.conf` (`pki/make-pki.sh DIR oscore`):
//! client `i` (1 to `clients`) has Sender ID `i`, one byte, and the server's
//! Sender ID toward it is `server_id_base + i`. AES-CCM-16-64-128 and
//! HKDF-SHA-256, no ID Context.
//!
//! A protected request is unprotected into a plain one for `Device::handle`,
//! and its response is protected with the request's nonce (RFC 8613 §8.3:
//! the server's own Partial IV isn't needed). Sequence numbers and replay
//! windows are in memory, as a test server's may be (RFC 8613 Appendix B).

use std::collections::HashMap;
use std::path::Path;

use aes::Aes128;
use ccm::aead::generic_array::GenericArray;
use ccm::aead::{Aead, KeyInit, Payload};
use ccm::consts::{U13, U8};
use ccm::Ccm;
use coap_lite::{CoapOption, MessageClass, Packet, RequestType, ResponseType};
use hkdf::Hkdf;
use sha2::Sha256;

type AesCcm = Ccm<Aes128, U8, U13>;

/// COSE algorithm AES-CCM-16-64-128.
const ALG_AEAD: u8 = 10;

/// A replay window of 32 (RFC 8613 §7.4).
#[derive(Default)]
struct Replay {
    highest: Option<u64>,
    seen: u32,
}

impl Replay {
    fn fresh(&self, seq: u64) -> bool {
        match self.highest {
            None => true,
            Some(h) if seq > h => true,
            Some(h) => h - seq < 32 && self.seen & (1 << (h - seq)) == 0,
        }
    }

    fn mark(&mut self, seq: u64) {
        match self.highest {
            Some(h) if seq <= h => self.seen |= 1 << (h - seq),
            Some(h) => {
                let shift = seq - h;
                self.seen = if shift >= 32 {
                    1
                } else {
                    (self.seen << shift) | 1
                };
                self.highest = Some(seq);
            }
            None => {
                self.highest = Some(seq);
                self.seen = 1;
            }
        }
    }
}

struct Context {
    recipient_id: Vec<u8>,
    sender_key: [u8; 16],
    recipient_key: [u8; 16],
    common_iv: [u8; 13],
    replay: Replay,
}

/// What a protected request needs for its response: the request's kid,
/// Partial IV and nonce.
pub struct Exchange {
    kid: Vec<u8>,
    piv: Vec<u8>,
    nonce: [u8; 13],
}

/// Why a protected request isn't processed: the answer to send, if any.
pub enum Refusal {
    /// 4.01 Unauthorized: no context for the kid, or a replay.
    Unauthorized(&'static str),
    /// 4.00 Bad Request: it didn't decrypt.
    BadRequest(&'static str),
}

pub struct Oscore {
    contexts: HashMap<Vec<u8>, Context>,
}

/// HKDF-SHA-256 with RFC 8613 §3.2.1's info: [id, id_context, alg_aead, type, L].
fn derive(secret: &[u8], salt: &[u8], id: &[u8], kind: &str, len: usize) -> Vec<u8> {
    let mut info = Vec::new();
    let mut e = minicbor::Encoder::new(&mut info);
    e.array(5)
        .unwrap()
        .bytes(id)
        .unwrap()
        .null()
        .unwrap()
        .u8(ALG_AEAD)
        .unwrap();
    e.str(kind).unwrap().u32(len as u32).unwrap();
    let mut out = vec![0u8; len];
    Hkdf::<Sha256>::new(Some(salt), secret)
        .expand(&info, &mut out)
        .expect("a valid HKDF length");
    out
}

/// The AEAD nonce (RFC 8613 §5.2): the Common IV, XORed with the ID's length
/// (byte 0), the ID padded to 7 bytes (bytes 1 to 7) and the Partial IV padded
/// to 5 (bytes 8 to 12). It starts from the Common IV, not a zeroed buffer, so
/// no step of it is a fixed value.
fn nonce(common_iv: &[u8; 13], id: &[u8], piv: &[u8]) -> [u8; 13] {
    let mut n = *common_iv;
    n[0] ^= id.len() as u8;
    for (b, x) in n[8 - id.len()..8].iter_mut().zip(id) {
        *b ^= x;
    }
    for (b, x) in n[13 - piv.len()..].iter_mut().zip(piv) {
        *b ^= x;
    }
    n
}

/// The AAD (RFC 8613 §5.4): Enc_structure ["Encrypt0", h'', external_aad],
/// external_aad being [1, [alg_aead], request_kid, request_piv, h''].
fn aad(kid: &[u8], piv: &[u8]) -> Vec<u8> {
    let mut external = Vec::new();
    let mut e = minicbor::Encoder::new(&mut external);
    e.array(5)
        .unwrap()
        .u8(1)
        .unwrap()
        .array(1)
        .unwrap()
        .u8(ALG_AEAD)
        .unwrap();
    e.bytes(kid)
        .unwrap()
        .bytes(piv)
        .unwrap()
        .bytes(&[])
        .unwrap();
    let mut out = Vec::new();
    let mut e = minicbor::Encoder::new(&mut out);
    e.array(3)
        .unwrap()
        .str("Encrypt0")
        .unwrap()
        .bytes(&[])
        .unwrap()
        .bytes(&external)
        .unwrap();
    out
}

impl Oscore {
    /// None without `dir/oscore.conf`.
    pub fn load(dir: Option<&str>) -> Result<Option<Oscore>, String> {
        let Some(conf) = Conf::read(dir)? else {
            return Ok(None);
        };
        let common = conf.common_iv();
        let mut contexts = HashMap::new();
        for i in 1..=conf.clients {
            let (sender, recipient) = (vec![conf.base.wrapping_add(i)], vec![i]);
            contexts.insert(
                recipient.clone(),
                Context {
                    sender_key: conf.key(&sender),
                    recipient_key: conf.key(&recipient),
                    recipient_id: recipient,
                    common_iv: common,
                    replay: Replay::default(),
                },
            );
        }
        Ok(Some(Oscore { contexts }))
    }

    /// The plain request inside a protected one, or why it's refused. None
    /// when the request isn't protected.
    pub fn unprotect(&mut self, req: &Packet) -> Option<Result<(Packet, Exchange), Refusal>> {
        let value = req.get_option(CoapOption::Oscore)?.front()?.clone();
        Some(self.open(req, &value))
    }

    fn open(&mut self, req: &Packet, value: &[u8]) -> Result<(Packet, Exchange), Refusal> {
        // The OSCORE option (RFC 8613 §6.1): flags, Partial IV, kid context, kid.
        let flags = *value
            .first()
            .ok_or(Refusal::BadRequest("Decryption failed"))?;
        let n = (flags & 0x07) as usize;
        let mut at = 1;
        let piv = value
            .get(at..at + n)
            .ok_or(Refusal::BadRequest("Decryption failed"))?
            .to_vec();
        at += n;
        if flags & 0x10 != 0 {
            let s = *value
                .get(at)
                .ok_or(Refusal::BadRequest("Decryption failed"))? as usize;
            at += 1 + s;
        }
        let kid = if flags & 0x08 != 0 {
            value.get(at..).unwrap_or(&[]).to_vec()
        } else {
            vec![]
        };
        let ctx = self
            .contexts
            .get_mut(&kid)
            .ok_or(Refusal::Unauthorized("Security context not found"))?;
        let seq = piv.iter().fold(0u64, |s, b| (s << 8) | u64::from(*b));
        if piv.is_empty() || !ctx.replay.fresh(seq) {
            return Err(Refusal::Unauthorized("Replay detected"));
        }
        let nonce = nonce(&ctx.common_iv, &ctx.recipient_id, &piv);
        let plain = AesCcm::new(GenericArray::from_slice(&ctx.recipient_key))
            .decrypt(
                GenericArray::from_slice(&nonce),
                Payload {
                    msg: &req.payload,
                    aad: &aad(&kid, &piv),
                },
            )
            .map_err(|_| Refusal::BadRequest("Decryption failed"))?;
        ctx.replay.mark(seq);
        // The plaintext is the inner code, options and payload: put it in a
        // message with the outer header and token to read it with coap-lite.
        let (&code, rest) = plain
            .split_first()
            .ok_or(Refusal::BadRequest("Decryption failed"))?;
        let token = req.get_token();
        let ty = req.header.get_type() as u8;
        let mut raw = vec![0x40 | (ty << 4) | token.len() as u8, code];
        raw.extend_from_slice(&req.header.message_id.to_be_bytes());
        raw.extend_from_slice(token);
        raw.extend_from_slice(rest);
        let mut inner =
            Packet::from_bytes(&raw).map_err(|_| Refusal::BadRequest("Decryption failed"))?;
        inner.header.set_type(req.header.get_type());
        Ok((inner, Exchange { kid, piv, nonce }))
    }

    /// The protected response to a request that came protected: the inner
    /// code, options and payload encrypted with the server's key and the
    /// request's nonce, under an outer 2.04 (RFC 8613 §4.2).
    pub fn protect(&self, resp: &Packet, ex: &Exchange) -> Packet {
        let ctx = &self.contexts[&ex.kid];
        let bytes = resp.to_bytes().expect("a response that encodes");
        let header = 4 + resp.get_token().len();
        let mut plain = vec![u8::from(resp.header.code)];
        plain.extend_from_slice(&bytes[header..]);
        let sealed = AesCcm::new(GenericArray::from_slice(&ctx.sender_key))
            .encrypt(
                GenericArray::from_slice(&ex.nonce),
                Payload {
                    msg: &plain,
                    aad: &aad(&ex.kid, &ex.piv),
                },
            )
            .expect("AES-CCM encrypts");
        let mut out = Packet::new();
        out.header.set_type(resp.header.get_type());
        out.header.message_id = resp.header.message_id;
        out.set_token(resp.get_token().to_vec());
        out.header.code = MessageClass::Response(ResponseType::Changed);
        out.add_option(CoapOption::Oscore, vec![]);
        out.payload = sealed;
        out
    }
}

/// `DIR/oscore.conf`.
#[derive(Clone)]
pub struct Conf {
    secret: Vec<u8>,
    salt: Vec<u8>,
    /// server_id_base: the server's Sender ID toward client i is base + i.
    base: u8,
    pub clients: u8,
}

impl Conf {
    /// None without `dir/oscore.conf`.
    pub fn read(dir: Option<&str>) -> Result<Option<Conf>, String> {
        let Some(dir) = dir else { return Ok(None) };
        let path = Path::new(dir).join("oscore.conf");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(None);
        };
        let kv: HashMap<&str, &str> = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        let hex = |s: &str| -> Result<Vec<u8>, String> {
            (0..s.len() / 2)
                .map(|i| {
                    u8::from_str_radix(&s[2 * i..2 * i + 2], 16)
                        .map_err(|e| format!("{}: {e}", path.display()))
                })
                .collect()
        };
        Ok(Some(Conf {
            secret: hex(kv.get("master_secret").copied().unwrap_or(""))?,
            salt: hex(kv.get("master_salt").copied().unwrap_or(""))?,
            base: u8::from_str_radix(kv.get("server_id_base").copied().unwrap_or("80"), 16)
                .map_err(|e| e.to_string())?,
            clients: kv
                .get("clients")
                .copied()
                .unwrap_or("64")
                .parse()
                .map_err(|_| "clients")?,
        }))
    }

    fn key(&self, id: &[u8]) -> [u8; 16] {
        derive(&self.secret, &self.salt, id, "Key", 16)
            .try_into()
            .unwrap()
    }

    fn common_iv(&self) -> [u8; 13] {
        derive(&self.secret, &self.salt, &[], "IV", 13)
            .try_into()
            .unwrap()
    }

    /// Client `i`'s side (1 to `clients`): Sender ID `i`, and the server's
    /// Sender ID toward it as its Recipient ID. `wrong_key` flips a bit of
    /// the master secret, so the server can't decrypt.
    pub fn client(&self, i: u8, wrong_key: bool) -> ClientOscore {
        let mut conf = self.clone();
        if wrong_key {
            if let Some(b) = conf.secret.first_mut() {
                *b ^= 1;
            }
        }
        let server = [conf.base.wrapping_add(i)];
        ClientOscore {
            sender_id: vec![i],
            recipient_id: server.to_vec(),
            sender_key: conf.key(&[i]),
            recipient_key: conf.key(&server),
            common_iv: conf.common_iv(),
            seq: clock_sequence(),
        }
    }
}

/// Where a client's sequence numbers start. A server remembers the sequence
/// numbers it has seen from a Sender ID, so a later load test (another run,
/// or another app's) mustn't start over at 0: it starts from the clock,
/// 10,000 numbers a second, above what an earlier one could have used. It
/// wraps every ~2.3 days. The Java, Go and Python apps do the same.
fn clock_sequence() -> u64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    secs % 200_000 * 10_000
}

/// A client's security context: it protects each request with the next
/// sequence number, and opens the response with that request's nonce.
pub struct ClientOscore {
    sender_id: Vec<u8>,
    /// The server's Sender ID toward this client.
    recipient_id: Vec<u8>,
    sender_key: [u8; 16],
    recipient_key: [u8; 16],
    common_iv: [u8; 13],
    seq: u64,
}

/// What a protected request's response is opened with.
pub struct ClientExchange {
    piv: Vec<u8>,
    nonce: [u8; 13],
}

/// The options that stay outside (RFC 8613 §4.1: class U, and OSCORE).
fn outer(o: CoapOption) -> bool {
    matches!(
        o,
        CoapOption::UriHost
            | CoapOption::UriPort
            | CoapOption::ProxyUri
            | CoapOption::ProxyScheme
            | CoapOption::Oscore
    )
}

/// A message's options and payload as they go on the wire, after its
/// header and token: the plaintext after the code (RFC 8613 §5.3).
fn options_and_payload(p: &Packet) -> Vec<u8> {
    let bytes = p.to_bytes().expect("a message that encodes");
    bytes[4 + p.get_token().len()..].to_vec()
}

/// The message inside a plaintext (code, options, payload), with `outer`'s
/// header and token, read with coap-lite.
fn inner_of(outer: &Packet, plain: &[u8]) -> Result<Packet, String> {
    let (&code, rest) = plain.split_first().ok_or("an empty plaintext")?;
    let token = outer.get_token();
    let ty = outer.header.get_type() as u8;
    let mut raw = vec![0x40 | (ty << 4) | token.len() as u8, code];
    raw.extend_from_slice(&outer.header.message_id.to_be_bytes());
    raw.extend_from_slice(token);
    raw.extend_from_slice(rest);
    let mut inner = Packet::from_bytes(&raw).map_err(|e| format!("the plaintext: {e:?}"))?;
    inner.header.set_type(outer.header.get_type());
    Ok(inner)
}

impl ClientOscore {
    /// The protected request (RFC 8613 §8.1): the inner code, class E
    /// options and payload, sealed with the next sequence number, under an
    /// outer POST with the OSCORE option.
    pub fn protect(&mut self, req: &Packet) -> (Packet, ClientExchange) {
        let seq = self.seq;
        self.seq += 1;
        let piv: Vec<u8> = {
            let b = seq.to_be_bytes();
            let skip = b.iter().take_while(|x| **x == 0).count().min(7);
            b[skip..].to_vec()
        };
        let mut inner = Packet::new();
        inner.header.code = req.header.code;
        for (num, values) in req.options() {
            let o = CoapOption::from(*num);
            if !outer(o) {
                for v in values {
                    inner.add_option(o, v.clone());
                }
            }
        }
        inner.payload = req.payload.clone();
        let mut plain = vec![u8::from(req.header.code)];
        plain.extend_from_slice(&options_and_payload(&inner));
        let nonce = nonce(&self.common_iv, &self.sender_id, &piv);
        let sealed = AesCcm::new(GenericArray::from_slice(&self.sender_key))
            .encrypt(
                GenericArray::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: &aad(&self.sender_id, &piv),
                },
            )
            .expect("AES-CCM encrypts");
        // The OSCORE option: flags (n, k), Partial IV, kid.
        let mut value = vec![0x08 | piv.len() as u8];
        value.extend_from_slice(&piv);
        value.extend_from_slice(&self.sender_id);
        let mut out = Packet::new();
        out.header = req.header.clone();
        out.header.code = MessageClass::Request(RequestType::Post);
        out.set_token(req.get_token().to_vec());
        for (num, values) in req.options() {
            let o = CoapOption::from(*num);
            if outer(o) && o != CoapOption::Oscore {
                for v in values {
                    out.add_option(o, v.clone());
                }
            }
        }
        out.add_option(CoapOption::Oscore, value);
        out.payload = sealed;
        (out, ClientExchange { piv, nonce })
    }

    /// The response inside a protected one (RFC 8613 §8.4). Its nonce is
    /// the request's, unless the response carries a Partial IV of its own
    /// (Californium's do): then it's the server's Sender ID and that Partial
    /// IV (§5.2). The AAD is the request's either way. A response without
    /// the OSCORE option is the server's own refusal (4.01, 4.00), which
    /// comes as it is.
    pub fn unprotect(&self, resp: &Packet, ex: &ClientExchange) -> Result<Packet, String> {
        let Some(value) = resp
            .get_option(CoapOption::Oscore)
            .and_then(|v| v.front().cloned())
        else {
            return Ok(resp.clone());
        };
        let n = value.first().map(|f| (f & 0x07) as usize).unwrap_or(0);
        let nonce = match value.get(1..1 + n) {
            Some(piv) if n > 0 => nonce(&self.common_iv, &self.recipient_id, piv),
            _ => ex.nonce,
        };
        let plain = AesCcm::new(GenericArray::from_slice(&self.recipient_key))
            .decrypt(
                GenericArray::from_slice(&nonce),
                Payload {
                    msg: &resp.payload,
                    aad: &aad(&self.sender_id, &ex.piv),
                },
            )
            .map_err(|_| "the response didn't decrypt".to_string())?;
        inner_of(resp, &plain)
    }
}
