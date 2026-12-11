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
use coap_lite::{CoapOption, MessageClass, Packet, ResponseType};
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
        let secret = hex(kv.get("master_secret").copied().unwrap_or(""))?;
        let salt = hex(kv.get("master_salt").copied().unwrap_or(""))?;
        let base = u8::from_str_radix(kv.get("server_id_base").copied().unwrap_or("80"), 16)
            .map_err(|e| e.to_string())?;
        let clients: u8 = kv
            .get("clients")
            .copied()
            .unwrap_or("64")
            .parse()
            .map_err(|_| "clients")?;
        let common: [u8; 13] = derive(&secret, &salt, &[], "IV", 13).try_into().unwrap();
        let mut contexts = HashMap::new();
        for i in 1..=clients {
            let (sender, recipient) = (vec![base.wrapping_add(i)], vec![i]);
            contexts.insert(
                recipient.clone(),
                Context {
                    sender_key: derive(&secret, &salt, &sender, "Key", 16)
                        .try_into()
                        .unwrap(),
                    recipient_key: derive(&secret, &salt, &recipient, "Key", 16)
                        .try_into()
                        .unwrap(),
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
