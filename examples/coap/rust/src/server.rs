//! The contract's server: /3303/0 (SenML readings: GET, Observe, POST) and
//! /config (GET, PUT), with /.well-known/core.
//!
//! coap-rs's server answers an observation itself, from the payload of the
//! last PUT to that path, with no Content-Format: not what the contract asks
//! (a POST changes the readings, and every response has a Content-Format). So
//! this is a small server on coap-lite, coap-rs's message layer: one
//! function, `handle`, answers a request; UDP and DTLS only carry packets.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coap_lite::{CoapOption, MessageClass, MessageType, Packet, RequestType, ResponseType};
use tokio::net::UdpSocket;
use webrtc_util::conn::{Conn, Listener};

use crate::model::{self, DeviceConfig, SenmlPack};
use crate::oscore::{Oscore, Refusal};
use crate::transports::{Kind, Pki, Transport};

pub const SENML_CBOR: u32 = 112;
pub const CBOR: u32 = 60;
const LINK_FORMAT: u32 = 40;
const TEXT_PLAIN: u32 = 0;

const LINKS: &str =
    "</3303/0>;ct=112;obs;title=\"Temperature\",</config>;ct=60;title=\"Device configuration\",\
                     </stats>;ct=60;title=\"Requests processed\"";

/// RFC 7252 §4.8.2: how long a Message ID can come back.
const EXCHANGE_LIFETIME: Duration = Duration::from_secs(247);

/// How many recent answers to keep for duplicates.
const RECENT_MAX: usize = 65_536;

/// Block2's size when the client doesn't ask for one: 1024 bytes (SZX 6).
const DEFAULT_SZX: u32 = 6;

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
    /// Requests processed (/stats).
    posts: u64,
    puts: u64,
    /// The answer to each recent request, by peer and Message ID: a
    /// duplicate gets the same answer and isn't processed again (RFC 7252 §4.5).
    recent: HashMap<(SocketAddr, u16), Option<Packet>>,
    /// `recent`'s keys, oldest first, to forget them in order.
    recent_order: VecDeque<(Instant, (SocketAddr, u16))>,
    /// Block1 uploads in progress, by peer and path (RFC 7959 §2.5).
    uploads: HashMap<(SocketAddr, String), Vec<u8>>,
    /// Block2 downloads of a GET in progress, by peer and path: the whole
    /// response, so every block comes from the same representation even
    /// when a POST changes the resource part-way through (RFC 7959 §2.4).
    downloads: HashMap<(SocketAddr, String), (Instant, Packet)>,
    /// OSCORE contexts, when the server has oscore.conf.
    oscore: Option<Oscore>,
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
            posts: 0,
            puts: 0,
            recent: HashMap::new(),
            recent_order: VecDeque::new(),
            uploads: HashMap::new(),
            downloads: HashMap::new(),
            oscore: None,
        }
    }

    /// With OSCORE contexts: protected requests are unprotected for
    /// `handle`, and their responses protected (plain requests still work).
    pub fn with_oscore(mut self, oscore: Option<Oscore>) -> Self {
        self.oscore = oscore;
        self
    }

    /// The answer to a packet: duplicates first, then OSCORE, then
    /// block-wise, then the request itself.
    fn respond(&mut self, req: &Packet, peer: &Peer) -> (Option<Packet>, Vec<(Peer, Packet)>) {
        let is_request = matches!(req.header.code, MessageClass::Request(_));
        let key = (peer.addr(), req.header.message_id);
        if is_request {
            if let Some(answer) = self.recent.get(&key) {
                return (answer.clone(), vec![]);
            }
        }
        let (resp, notes) = match self.oscore.as_mut().and_then(|o| o.unprotect(req)) {
            None => self.blockwise(req, peer),
            Some(Err(refusal)) => {
                let (code, why) = match refusal {
                    Refusal::Unauthorized(w) => (ResponseType::Unauthorized, w),
                    Refusal::BadRequest(w) => (ResponseType::BadRequest, w),
                };
                let mut r = self.reply_to(req);
                set(&mut r, code, Some(TEXT_PLAIN), why.as_bytes().to_vec());
                (Some(r), vec![])
            }
            Some(Ok((inner, ex))) => {
                let (r, n) = self.blockwise(&inner, peer);
                let protected = r.map(|r| self.oscore.as_ref().expect("contexts").protect(&r, &ex));
                (protected, n)
            }
        };
        if is_request {
            // Forget answers older than EXCHANGE_LIFETIME, or the oldest
            // beyond RECENT_MAX: a Message ID wraps after 65,536 requests
            // from one peer anyway.
            let now = Instant::now();
            while let Some(&(t, k)) = self.recent_order.front() {
                if now.duration_since(t) < EXCHANGE_LIFETIME && self.recent_order.len() < RECENT_MAX
                {
                    break;
                }
                self.recent_order.pop_front();
                self.recent.remove(&k);
            }
            if self.recent.insert(key, resp.clone()).is_none() {
                self.recent_order.push_back((now, key));
            }
        }
        (resp, notes)
    }

    /// A response to `req`: a piggybacked ACK for a CON, else a NON.
    fn reply_to(&mut self, req: &Packet) -> Packet {
        let mut resp = Packet::new();
        if req.header.get_type() == MessageType::Confirmable {
            resp.header.set_type(MessageType::Acknowledgement);
            resp.header.message_id = req.header.message_id;
        } else {
            resp.header.set_type(MessageType::NonConfirmable);
            resp.header.message_id = self.next_mid();
        }
        resp.set_token(req.get_token().to_vec());
        resp
    }

    /// Block-wise transfers (RFC 7959) around `handle`: a Block1 upload is
    /// put back together before the request is handled, and a response
    /// larger than a block, or to a request with Block2, goes out a block at
    /// a time, in whatever size the client asks for (late negotiation too).
    fn blockwise(&mut self, req: &Packet, peer: &Peer) -> (Option<Packet>, Vec<(Peer, Packet)>) {
        let mut full = None;
        let block1 = option_uint(req, CoapOption::Block1);
        if let Some(b1) = block1 {
            let (num, more, szx) = (b1 >> 4, b1 & 0x8 != 0, b1 & 0x7);
            let size = 16usize << szx;
            let key = (peer.addr(), path(req));
            let buf = self.uploads.entry(key.clone()).or_default();
            if num == 0 {
                buf.clear();
            }
            if buf.len() != num as usize * size {
                self.uploads.remove(&key);
                let mut r = self.reply_to(req);
                set(&mut r, ResponseType::RequestEntityIncomplete, None, vec![]);
                return (Some(r), vec![]);
            }
            buf.extend_from_slice(&req.payload);
            if more {
                let mut r = self.reply_to(req);
                r.header.code = MessageClass::Response(ResponseType::Continue);
                r.add_option(CoapOption::Block1, uint(b1));
                return (Some(r), vec![]);
            }
            let mut whole = req.clone();
            whole.payload = self.uploads.remove(&key).unwrap_or_default();
            whole.clear_option(CoapOption::Block1);
            full = Some(whole);
        }
        let block2 = option_uint(req, CoapOption::Block2);
        let get = req.header.code == MessageClass::Request(RequestType::Get) && block1.is_none();
        let download = (peer.addr(), path(req));
        // A later block of a GET's transfer comes from the response its first
        // block was cut from.
        let stored = match block2 {
            Some(b) if get && b >> 4 > 0 => self.downloads.get(&download).map(|(_, p)| p.clone()),
            _ => None,
        };
        let (resp, notes) = match stored {
            Some(mut whole) => {
                let r = self.reply_to(req);
                let code = whole.header.code;
                whole.header = r.header;
                whole.header.code = code;
                whole.set_token(req.get_token().to_vec());
                (Some(whole), vec![])
            }
            None => self.handle(full.as_ref().unwrap_or(req), peer),
        };
        let Some(mut resp) = resp else {
            return (None, notes);
        };
        if let Some(b1) = block1 {
            resp.add_option(CoapOption::Block1, uint(b1));
        }
        let szx = block2.map(|b| b & 0x7).unwrap_or(DEFAULT_SZX).min(6);
        let size = 16usize << szx;
        if block2.is_some() || resp.payload.len() > size {
            let num = block2.map(|b| b >> 4).unwrap_or(0) as usize;
            let total = resp.payload.len();
            let start = (num * size).min(total);
            let end = (start + size).min(total);
            let more = end < total;
            if get && num == 0 && more {
                // Keep it for the later blocks, and forget transfers a client
                // gave up on.
                let now = Instant::now();
                self.downloads
                    .retain(|_, (t, _)| now.duration_since(*t) < EXCHANGE_LIFETIME);
                self.downloads.insert(download.clone(), (now, resp.clone()));
            } else if get && !more {
                self.downloads.remove(&download);
            }
            resp.payload = resp.payload[start..end].to_vec();
            resp.add_option(
                CoapOption::Block2,
                uint(((num as u32) << 4) | (u32::from(more) << 3) | szx),
            );
            if num == 0 {
                resp.add_option(CoapOption::Size2, uint(total as u32));
            }
        }
        (Some(resp), notes)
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
                            self.posts += 1;
                            set(&mut resp, ResponseType::Changed, None, vec![]);
                            notes = self.notifications();
                        }
                    }
                }
            }
            ("/stats", RequestType::Get) => {
                // A device-stats map, for the load test's duplicate check.
                if acceptable(req, &mut resp, CBOR) {
                    let stats = model::DeviceStats {
                        posts: self.posts,
                        puts: self.puts,
                    };
                    set(
                        &mut resp,
                        ResponseType::Content,
                        Some(CBOR),
                        model::encode(&stats),
                    );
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
                            self.puts += 1;
                            set(&mut resp, ResponseType::Changed, None, vec![]);
                        }
                    }
                }
            }
            ("/3303/0" | "/config" | "/stats" | "/.well-known/core", _) => {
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

/// A UDP socket on 0.0.0.0:port that has joined `group` on `iface`.
fn join_group(group: Ipv4Addr, port: u16, iface: &str) -> Result<UdpSocket, String> {
    use socket2::{Domain, InterfaceIndexOrAddress, Protocol, Socket, Type};
    let name = std::ffi::CString::new(iface).map_err(|e| e.to_string())?;
    // SAFETY: if_nametoindex reads a NUL-terminated string and nothing else.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 {
        return Err(format!("no interface {iface}"));
    }
    let sock =
        Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).map_err(|e| e.to_string())?;
    sock.set_reuse_address(true).map_err(|e| e.to_string())?;
    sock.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())
        .map_err(|e| e.to_string())?;
    sock.join_multicast_v4_n(&group, &InterfaceIndexOrAddress::Index(index))
        .map_err(|e| format!("join {group} on {iface}: {e}"))?;
    sock.set_nonblocking(true).map_err(|e| e.to_string())?;
    UdpSocket::from_std(sock.into()).map_err(|e| e.to_string())
}

/// Answers one packet from a peer, and sends what it causes.
async fn serve_packet(device: &Shared, bytes: &[u8], peer: Peer) {
    let Ok(req) = Packet::from_bytes(bytes) else {
        return;
    };
    let (resp, notes) = device.lock().unwrap().respond(&req, &peer);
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
    multicast: Option<(Ipv4Addr, u16, &str)>,
) -> Result<Vec<String>, String> {
    let mut uris = vec![];
    if let Some((group, port, iface)) = multicast {
        // Every address, on the group's port, joined to the group on the
        // interface; it answers from that socket (RFC 7252 §8.2).
        let sock = join_group(group, port, iface)?;
        let sock = Arc::new(sock);
        let d = device.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                serve_packet(&d, &buf[..n], Peer::Udp(sock.clone(), from)).await;
            }
        });
    }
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
                            loop {
                                match conn.recv(&mut buf).await {
                                    Ok(n) => {
                                        serve_packet(&d, &buf[..n], Peer::Dtls(conn.clone(), from))
                                            .await
                                    }
                                    // Why the session ended, for the log: a
                                    // client closing, or an error.
                                    Err(e) => {
                                        eprintln!("dtls {from}: session ended: {e}");
                                        break;
                                    }
                                }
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
