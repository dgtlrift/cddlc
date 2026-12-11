//! The contract's server: /3303/0 (SenML readings: GET, Observe, POST) and
//! /config (GET, PUT), with /.well-known/core.
//!
//! coap-rs's server answers an observation itself, from the payload of the
//! last PUT to that path, with no Content-Format: not what the contract asks
//! (a POST changes the readings, and every response has a Content-Format). So
//! this is a small server on coap-lite, coap-rs's message layer: one
//! function, `handle`, answers a request; UDP and DTLS only carry packets.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use coap_lite::{CoapOption, MessageClass, MessageType, Packet, RequestType, ResponseType};
use tokio::net::UdpSocket;
use webrtc_util::conn::{Conn, Listener};

use crate::model::{self, DeviceConfig, SenmlPack};
use crate::transports::{Kind, Pki, Transport};

pub const SENML_CBOR: u32 = 112;
pub const CBOR: u32 = 60;
const LINK_FORMAT: u32 = 40;
const TEXT_PLAIN: u32 = 0;

const LINKS: &str =
    "</3303/0>;ct=112;obs;title=\"Temperature\",</config>;ct=60;title=\"Device configuration\"";

/// Where a packet goes back to: a UDP peer, or a DTLS connection.
#[derive(Clone)]
pub enum Peer {
    Udp(Arc<UdpSocket>, SocketAddr),
    Dtls(Arc<dyn Conn + Send + Sync>, SocketAddr),
}

impl Peer {
    fn addr(&self) -> SocketAddr {
        match self {
            Peer::Udp(_, a) | Peer::Dtls(_, a) => *a,
        }
    }

    async fn send(&self, p: &Packet) {
        let Ok(bytes) = p.to_bytes() else { return };
        match self {
            Peer::Udp(s, a) => {
                let _ = s.send_to(&bytes, a).await;
            }
            Peer::Dtls(c, _) => {
                let _ = c.send(&bytes).await;
            }
        }
    }
}

/// The device's state: the last payload each resource accepted (each GET
/// decodes it into the generated types and encodes them again), and the
/// observers of /3303/0.
pub struct Device {
    pack: Vec<u8>,
    config: Vec<u8>,
    observers: HashMap<(SocketAddr, Vec<u8>), Peer>,
    seq: u32,
    ticks: i64,
    mid: u16,
}

pub fn uint(v: u32) -> Vec<u8> {
    let b = v.to_be_bytes();
    let skip = b.iter().take_while(|x| **x == 0).count();
    b[skip..].to_vec()
}

pub fn option_uint(p: &Packet, o: CoapOption) -> Option<u32> {
    let v = p.get_option(o)?.front()?;
    Some(v.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)))
}

fn path(p: &Packet) -> String {
    let mut s = String::new();
    if let Some(segs) = p.get_option(CoapOption::UriPath) {
        for seg in segs {
            s.push('/');
            s.push_str(&String::from_utf8_lossy(seg));
        }
    }
    s
}

fn set(resp: &mut Packet, code: ResponseType, format: Option<u32>, payload: Vec<u8>) {
    resp.header.code = MessageClass::Response(code);
    if let Some(f) = format {
        resp.add_option(CoapOption::ContentFormat, uint(f));
    }
    resp.payload = payload;
}

/// 4.06 when the client accepts only a format this resource doesn't serve.
fn acceptable(req: &Packet, resp: &mut Packet, format: u32) -> bool {
    match option_uint(req, CoapOption::Accept) {
        Some(a) if a != format => {
            set(resp, ResponseType::NotAcceptable, None, vec![]);
            false
        }
        _ => true,
    }
}

/// 4.15 when the payload isn't in this resource's format.
fn supported(req: &Packet, resp: &mut Packet, format: u32) -> bool {
    if option_uint(req, CoapOption::ContentFormat) != Some(format) {
        set(resp, ResponseType::UnsupportedContentFormat, None, vec![]);
        return false;
    }
    true
}

/// 4.00 with the decoder's message: the generated decode fails for bytes that
/// don't decode and for a value that breaks a constraint.
fn bad_request(resp: &mut Packet, why: String) {
    set(
        resp,
        ResponseType::BadRequest,
        Some(TEXT_PLAIN),
        why.into_bytes(),
    );
}

impl Device {
    pub fn new() -> Self {
        Device {
            pack: model::encode(&model::initial_pack()),
            config: model::fixture("config-default"),
            observers: HashMap::new(),
            seq: 0,
            ticks: 0,
            mid: 1,
        }
    }

    fn readings_payload(&self) -> Result<Vec<u8>, String> {
        model::decode::<SenmlPack>(&self.pack).map(|p| model::encode(&p))
    }

    /// The response to a request, and the notifications it causes.
    fn handle(&mut self, req: &Packet, peer: &Peer) -> (Option<Packet>, Vec<(Peer, Packet)>) {
        match req.header.get_type() {
            // A client rejecting a notification has forgotten its observation
            // (RFC 7641 §3.6).
            MessageType::Reset => {
                self.observers.retain(|(a, _), _| *a != peer.addr());
                return (None, vec![]);
            }
            MessageType::Acknowledgement => return (None, vec![]),
            _ => {}
        }
        let MessageClass::Request(method) = req.header.code else {
            return (None, vec![]);
        };
        let mut resp = Packet::new();
        if req.header.get_type() == MessageType::Confirmable {
            resp.header.set_type(MessageType::Acknowledgement);
            resp.header.message_id = req.header.message_id;
        } else {
            resp.header.set_type(MessageType::NonConfirmable);
            resp.header.message_id = self.next_mid();
        }
        resp.set_token(req.get_token().to_vec());
        let mut notes = vec![];
        match (path(req).as_str(), method) {
            ("/.well-known/core", RequestType::Get) => set(
                &mut resp,
                ResponseType::Content,
                Some(LINK_FORMAT),
                LINKS.as_bytes().to_vec(),
            ),
            ("/3303/0", RequestType::Get) => {
                if acceptable(req, &mut resp, SENML_CBOR) {
                    let key = (peer.addr(), req.get_token().to_vec());
                    match req.get_observe_value() {
                        Some(Ok(0)) => {
                            self.observers.insert(key, peer.clone());
                            resp.set_observe_value(self.seq);
                        }
                        Some(Ok(1)) => {
                            self.observers.remove(&key);
                        }
                        _ => {}
                    }
                    match self.readings_payload() {
                        Ok(b) => set(&mut resp, ResponseType::Content, Some(SENML_CBOR), b),
                        Err(e) => set(
                            &mut resp,
                            ResponseType::InternalServerError,
                            Some(TEXT_PLAIN),
                            e.into_bytes(),
                        ),
                    }
                }
            }
            ("/3303/0", RequestType::Post) => {
                if supported(req, &mut resp, SENML_CBOR) {
                    match model::decode::<SenmlPack>(&req.payload) {
                        Err(why) => bad_request(&mut resp, why),
                        Ok(_) => {
                            self.pack = req.payload.clone();
                            set(&mut resp, ResponseType::Changed, None, vec![]);
                            notes = self.notifications();
                        }
                    }
                }
            }
            ("/config", RequestType::Get) => {
                if acceptable(req, &mut resp, CBOR) {
                    match model::decode::<DeviceConfig>(&self.config) {
                        Ok(c) => set(
                            &mut resp,
                            ResponseType::Content,
                            Some(CBOR),
                            model::encode(&c),
                        ),
                        Err(e) => set(
                            &mut resp,
                            ResponseType::InternalServerError,
                            Some(TEXT_PLAIN),
                            e.into_bytes(),
                        ),
                    }
                }
            }
            ("/config", RequestType::Put) => {
                if supported(req, &mut resp, CBOR) {
                    // decode checks every constraint (interval .le 3600): a bad
                    // value never reaches the device's state.
                    match model::decode::<DeviceConfig>(&req.payload) {
                        Err(why) => bad_request(&mut resp, why),
                        Ok(_) => {
                            self.config = req.payload.clone();
                            set(&mut resp, ResponseType::Changed, None, vec![]);
                        }
                    }
                }
            }
            ("/3303/0" | "/config" | "/.well-known/core", _) => {
                set(&mut resp, ResponseType::MethodNotAllowed, None, vec![])
            }
            _ => set(&mut resp, ResponseType::NotFound, None, vec![]),
        }
        (Some(resp), notes)
    }

    fn next_mid(&mut self) -> u16 {
        self.mid = self.mid.wrapping_add(1);
        self.mid
    }

    /// A notification of the current readings for each observer:
    /// non-confirmable, with the next sequence number.
    fn notifications(&mut self) -> Vec<(Peer, Packet)> {
        self.seq += 1;
        let Ok(payload) = self.readings_payload() else {
            return vec![];
        };
        let observers: Vec<_> = self
            .observers
            .iter()
            .map(|((_, t), p)| (t.clone(), p.clone()))
            .collect();
        observers
            .into_iter()
            .map(|(token, peer)| {
                let mut n = Packet::new();
                n.header.set_type(MessageType::NonConfirmable);
                n.header.message_id = self.next_mid();
                n.set_token(token);
                n.set_observe_value(self.seq);
                set(
                    &mut n,
                    ResponseType::Content,
                    Some(SENML_CBOR),
                    payload.clone(),
                );
                (peer, n)
            })
            .collect()
    }

    /// The simulated sensor (--tick-ms): a new reading while observed. A real
    /// device reads its sensor here, or wherever a new value arrives.
    fn tick(&mut self) -> Vec<(Peer, Packet)> {
        if self.observers.is_empty() {
            return vec![];
        }
        self.ticks += 1;
        self.pack = model::encode(&model::reading(self.ticks));
        self.notifications()
    }
}

pub type Shared = Arc<Mutex<Device>>;

/// Answers one packet from a peer, and sends what it causes.
async fn serve_packet(device: &Shared, bytes: &[u8], peer: Peer) {
    let Ok(req) = Packet::from_bytes(bytes) else {
        return;
    };
    let (resp, notes) = device.lock().unwrap().handle(&req, &peer);
    if let Some(r) = resp {
        peer.send(&r).await;
    }
    for (p, n) in notes {
        p.send(&n).await;
    }
}

/// Listens over each transport; returns one URI each.
pub async fn start(
    device: Shared,
    host: &str,
    base_port: u16,
    ts: &[Transport],
    pki: Option<&Pki>,
    tick_ms: u64,
) -> Result<Vec<String>, String> {
    let mut uris = vec![];
    for t in ts {
        let port = if base_port == 0 {
            0
        } else {
            base_port + t.port_offset
        };
        let bind = format!(
            "{}:{port}",
            if host.contains(':') {
                format!("[{host}]")
            } else {
                host.to_string()
            }
        );
        let local = match t.kind {
            Kind::Udp => {
                let sock = Arc::new(
                    UdpSocket::bind(&bind)
                        .await
                        .map_err(|e| format!("{bind}: {e}"))?,
                );
                let local = sock.local_addr().map_err(|e| e.to_string())?;
                let d = device.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                        serve_packet(&d, &buf[..n], Peer::Udp(sock.clone(), from)).await;
                    }
                });
                local
            }
            Kind::Dtls => {
                let config = pki
                    .ok_or("dtls needs certificates: --pki DIR")?
                    .dtls_server()?;
                let listener = webrtc_dtls::listener::listen(bind.clone(), config)
                    .await
                    .map_err(|e| format!("{bind}: {e}"))?;
                let local = listener.addr().await.map_err(|e| e.to_string())?;
                let d = device.clone();
                tokio::spawn(async move {
                    // Each client is a connection. A failed handshake (a
                    // certificate from another CA, say) is an error from
                    // accept() that ends only that one.
                    loop {
                        let (conn, from) = match listener.accept().await {
                            Ok(c) => c,
                            Err(webrtc_util::Error::ErrClosedListener) => break,
                            Err(_) => continue,
                        };
                        let d = d.clone();
                        tokio::spawn(async move {
                            let mut buf = vec![0u8; 2048];
                            while let Ok(n) = conn.recv(&mut buf).await {
                                serve_packet(&d, &buf[..n], Peer::Dtls(conn.clone(), from)).await;
                            }
                            d.lock().unwrap().observers.retain(|(a, _), _| *a != from);
                        });
                    }
                });
                local
            }
            Kind::None => return Err(t.unsupported.unwrap_or("unsupported").to_string()),
        };
        let h = if local.ip().is_ipv6() {
            format!("[{}]", local.ip())
        } else {
            local.ip().to_string()
        };
        uris.push(format!("{}://{h}:{}", t.scheme, local.port()));
    }
    if tick_ms > 0 {
        tokio::spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_millis(tick_ms));
            every.tick().await;
            loop {
                every.tick().await;
                let notes = device.lock().unwrap().tick();
                for (p, n) in notes {
                    p.send(&n).await;
                }
            }
        });
    }
    Ok(uris)
}
